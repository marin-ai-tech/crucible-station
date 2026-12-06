use std::fmt;

use crucible_cwp::message::{DecodedMessage, EncodedMessage, MessageCodec, MessageError};
use crucible_cwp::negotiation::PeerCapabilities;
use crucible_cwp::record::Value;
use crucible_cwp::schema::{Channel, FieldType, Schema, TypeKind, WireTypeId, WireTypeIds};
use crucible_cwp::snapshot::{Snapshot, SnapshotCodec, SnapshotError, SnapshotLimits};
use crucible_cwp::transport::MAX_MESSAGE_BYTES;
use crucible_ecs::Tick;
use crucible_players::NetUserId;
use crucible_replication::{PlayerUpdate, Replication};

use crate::core_schema::CORE_COMPONENT_BINDINGS;
use crate::map_grid::stream::{CHUNK_BATCH, GRID_CATALOGUE, GRID_MANIFEST, GridStreamCodec};
use crate::map_grid::{MAP_GRID_COMPONENT, MapGridError, TileCatalogue, catalogue_feature};
use crate::station_device::{PANEL_WINDOW, StationDeviceCodec, StationDeviceError};
use crate::station_hud::{APPEARANCE, StationHudCodec, StationHudError};
use crate::station_interact::{PROGRESS, StationInteractCodec, StationInteractError};
use crate::station_round::{ROUND_STATE, StationRoundError, check_round_layout};
use crate::station_world::{DOOR, StationWorldCodec, StationWorldError};
use crate::{ProjectionError, SnapshotHistory, SnapshotProjector};

const SNAPSHOT: &str = "core.Snapshot";
const ACK: &str = "core.Ack";
const INPUT: &str = "core.Input";
const REQUEST_FULL: &str = "core.RequestFull";

#[derive(Debug, Eq, PartialEq)]
pub enum SessionError {
    IncompatibleLayout(&'static str),
    MapGridCatalogue(MapGridError),
    StationHud(StationHudError),
    StationInteract(StationInteractError),
    StationWorld(StationWorldError),
    StationDevice(StationDeviceError),
    StationRound(StationRoundError),
    Projection(ProjectionError),
    Snapshot(SnapshotError),
    Message(MessageError),
    WrongViewer,
    MissingViewer,
    UnexpectedSnapshot,
    InvalidValues(&'static str),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleLayout(name) => write!(f, "unsupported CWP schema {name}"),
            Self::MapGridCatalogue(error) => write!(f, "CWP grid catalogue error: {error}"),
            Self::StationHud(error) => write!(f, "{error}"),
            Self::StationInteract(error) => write!(f, "{error}"),
            Self::StationWorld(error) => write!(f, "{error}"),
            Self::StationDevice(error) => write!(f, "{error}"),
            Self::StationRound(error) => write!(f, "{error}"),
            Self::Projection(error) => write!(f, "{error}"),
            Self::Snapshot(error) => write!(f, "CWP snapshot error: {error:?}"),
            Self::Message(error) => write!(f, "CWP message error: {error:?}"),
            Self::WrongViewer => f.write_str("the frame belongs to another player"),
            Self::MissingViewer => {
                f.write_str("the CWP player is missing from neutral replication")
            }
            Self::UnexpectedSnapshot => f.write_str("a CWP snapshot is expected from the server"),
            Self::InvalidValues(name) => write!(f, "invalid content of message {name}"),
        }
    }
}

impl std::error::Error for SessionError {}

#[derive(Debug, Eq, PartialEq)]
pub enum QueueUpdateError<E> {
    Session(SessionError),
    Enqueue(E),
}

impl<E> From<SessionError> for QueueUpdateError<E> {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

impl<E: fmt::Display> fmt::Display for QueueUpdateError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(error) => write!(f, "{error}"),
            Self::Enqueue(error) => write!(f, "CWP outgoing queue error: {error}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for QueueUpdateError<E> {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameDisposition {
    Queued,
    Stale,
    FullStateRequested { missing_tick: u32 },
    MapGridFullStateRequested { entity: u32, from_tick: u32 },
    WaitingForFullState,
}

/// Product table axes that carry neither a client tick nor a neutral command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawInput {
    pub seq: u32,
    pub dx: i8,
    pub dy: i8,
    pub run: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ClientMessage<'schema> {
    Ack { tick: u32, applied: bool },
    FullStateRequested { applied: bool },
    Input(RawInput),
    Other(DecodedMessage<'schema>),
}

/// Codecs and bindings for players to whom the server announced this table in Welcome.
pub struct SessionCodec<'schema> {
    projector: SnapshotProjector<'schema>,
    snapshots: SnapshotCodec<'schema>,
    messages: MessageCodec<'schema>,
    station_hud: Option<StationHudCodec>,
    grid_stream: Option<GridStreamCodec>,
    station_interact: Option<StationInteractCodec>,
    station_world: Option<StationWorldCodec>,
    station_device: Option<StationDeviceCodec>,
    /// The peer negotiated `station.round` 1.0 with the server's exact layout.
    station_round: bool,
}

impl<'schema> SessionCodec<'schema> {
    pub fn new<'binding>(
        schema: &'schema Schema,
        assignments: &WireTypeIds,
        bindings: impl IntoIterator<Item = (&'binding str, &'binding str)>,
        limits: SnapshotLimits,
    ) -> Result<Self, SessionError> {
        use Channel::{ReliableOrdered, UnreliableSequenced};
        use FieldType::{Bool, Bytes, SInt, VarUInt};

        check_layout(schema, SNAPSHOT, UnreliableSequenced, &[("payload", Bytes)])?;
        check_layout(schema, ACK, UnreliableSequenced, &[("tick", VarUInt)])?;
        check_layout(
            schema,
            INPUT,
            UnreliableSequenced,
            &[
                ("seq", VarUInt),
                ("dx", SInt(2)),
                ("dy", SInt(2)),
                ("run", Bool),
            ],
        )?;
        if schema.get_type(REQUEST_FULL).is_some() {
            check_layout(schema, REQUEST_FULL, ReliableOrdered, &[])?;
        }
        Ok(Self {
            projector: SnapshotProjector::new(schema, assignments, bindings)
                .map_err(SessionError::Projection)?,
            snapshots: SnapshotCodec::new(schema, assignments, limits)
                .map_err(SessionError::Snapshot)?,
            messages: MessageCodec::new(schema, assignments, MAX_MESSAGE_BYTES, MAX_MESSAGE_BYTES)
                .map_err(SessionError::Message)?,
            station_hud: None,
            grid_stream: None,
            station_interact: None,
            station_world: None,
            station_device: None,
            station_round: false,
        })
    }

    /// Binds an active peer to its negotiated projection for the lifetime of its session.
    /// A listener opts in by supplying its catalogue. `grid.chunks` 1.0 also needs the peer's
    /// catalogue feature; 2.0 carries the catalogue in its stream and needs only the exact layout.
    /// `station.hud` is enabled when the schema carries it and the peer accepted its exact layout.
    pub fn new_for_peer(
        schema: &'schema Schema,
        assignments: &WireTypeIds,
        limits: SnapshotLimits,
        capabilities: &PeerCapabilities,
        catalogue: Option<&TileCatalogue>,
    ) -> Result<Self, SessionError> {
        let accepted = capabilities.optional_extensions();
        let codec = if let Some(catalogue) = catalogue
            && accepted.permits_type(schema, MAP_GRID_COMPONENT)
            && capabilities
                .has_feature(&catalogue_feature(catalogue).map_err(SessionError::MapGridCatalogue)?)
        {
            Self::new_with_map_grid(schema, assignments, limits, catalogue.clone())?
        } else {
            let codec = Self::new(
                schema,
                assignments,
                CORE_COMPONENT_BINDINGS.iter().copied(),
                limits,
            )?;
            if catalogue.is_some() && accepted.permits_type(schema, CHUNK_BATCH) {
                codec.with_grid_stream(schema, assignments)?
            } else {
                codec
            }
        };
        let permits = |name: &str| accepted.permits_type(schema, name);
        let mut codec = if permits(APPEARANCE) {
            codec.with_station_hud(schema, assignments)?
        } else {
            codec
        };
        if permits(PROGRESS) {
            codec.station_interact = Some(
                StationInteractCodec::new(schema, assignments)
                    .map_err(SessionError::StationInteract)?,
            );
        }
        if permits(DOOR) {
            codec.station_world = Some(
                StationWorldCodec::new(schema, assignments).map_err(SessionError::StationWorld)?,
            );
        }
        if permits(PANEL_WINDOW) {
            codec.station_device = Some(
                StationDeviceCodec::new(schema, assignments)
                    .map_err(SessionError::StationDevice)?,
            );
        }
        if permits(ROUND_STATE) {
            check_round_layout(schema, assignments).map_err(SessionError::StationRound)?;
            codec.station_round = true;
        }
        Ok(codec)
    }

    /// `station.device` component IDs when this peer negotiated that extension.
    pub fn station_device(&self) -> Option<&StationDeviceCodec> {
        self.station_device.as_ref()
    }

    /// Whether this peer negotiated `station.round` 1.0: it receives the round state and results.
    pub fn station_round(&self) -> bool {
        self.station_round
    }

    /// `station.interact` component IDs when this peer negotiated that extension.
    pub fn station_interact(&self) -> Option<&StationInteractCodec> {
        self.station_interact.as_ref()
    }

    /// `station.world` component IDs when this peer negotiated that extension.
    pub fn station_world(&self) -> Option<&StationWorldCodec> {
        self.station_world.as_ref()
    }

    /// Enables the `station.hud` 1.0 records for this codec after checking their layouts.
    pub fn with_station_hud(
        mut self,
        schema: &Schema,
        assignments: &WireTypeIds,
    ) -> Result<Self, SessionError> {
        self.station_hud =
            Some(StationHudCodec::new(schema, assignments).map_err(SessionError::StationHud)?);
        Ok(self)
    }

    /// HUD component IDs when this peer negotiated `station.hud`.
    pub fn station_hud(&self) -> Option<&StationHudCodec> {
        self.station_hud.as_ref()
    }

    /// Enables the streamed `grid.chunks` 2.0 records after checking their exact layouts. The
    /// snapshot keeps the core projection; grids go through [`crate::map_grid::stream`].
    pub fn with_grid_stream(
        mut self,
        schema: &Schema,
        assignments: &WireTypeIds,
    ) -> Result<Self, SessionError> {
        use Channel::ReliableOrdered;
        use FieldType::{Bytes, UInt, VarUInt};

        check_kind_layout(
            schema,
            GRID_MANIFEST,
            TypeKind::Component,
            &[
                ("chunk_size", UInt(8)),
                ("revision", VarUInt),
                ("chunk_count", VarUInt),
            ],
        )?;
        check_layout(schema, GRID_CATALOGUE, ReliableOrdered, &[("tiles", Bytes)])?;
        check_layout(
            schema,
            CHUNK_BATCH,
            ReliableOrdered,
            &[
                ("entity", VarUInt),
                ("kind", UInt(2)),
                ("base", VarUInt),
                ("revision", VarUInt),
                ("chunk_size", UInt(8)),
                ("replace", Bytes),
                ("remove", Bytes),
            ],
        )?;
        let Some(WireTypeId::Component(manifest)) = assignments.get(GRID_MANIFEST) else {
            return Err(SessionError::IncompatibleLayout(GRID_MANIFEST));
        };
        self.grid_stream = Some(GridStreamCodec { manifest });
        Ok(self)
    }

    /// The `grid.chunks` 2.0 records when this peer negotiated them.
    pub fn grid_stream(&self) -> Option<&GridStreamCodec> {
        self.grid_stream.as_ref()
    }

    /// Builds the opt-in `grid.chunks` 1.0 codec for peers that accepted that layout.
    /// Map state must be captured with `register_map_states_with_grid_epochs`.
    pub fn new_with_map_grid(
        schema: &'schema Schema,
        assignments: &WireTypeIds,
        limits: SnapshotLimits,
        catalogue: TileCatalogue,
    ) -> Result<Self, SessionError> {
        let grid_fields = [
            ("chunk_size", FieldType::UInt(8)),
            ("tile_catalogue", FieldType::Bytes),
            ("chunks", FieldType::Bytes),
        ];
        let grid = schema
            .get_type(MAP_GRID_COMPONENT)
            .ok_or(SessionError::IncompatibleLayout(MAP_GRID_COMPONENT))?;
        if grid.kind != TypeKind::Component
            || grid.fields.len() != grid_fields.len()
            || !grid
                .fields
                .iter()
                .zip(grid_fields)
                .all(|(field, (name, kind))| field.name == name && field.field_type == kind)
        {
            return Err(SessionError::IncompatibleLayout(MAP_GRID_COMPONENT));
        }
        let bindings = CORE_COMPONENT_BINDINGS
            .iter()
            .copied()
            .chain([("MapGrid", MAP_GRID_COMPONENT)]);
        let mut codec = Self::new(schema, assignments, bindings, limits)?;
        codec.projector.enable_map_grid(catalogue);
        Ok(codec)
    }

    pub fn messages(&self) -> &MessageCodec<'schema> {
        &self.messages
    }

    pub fn uses_map_grid(&self) -> bool {
        self.projector.uses_map_grid()
    }
}

/// State of a player after Ready. The caller binds it to one active peer.
pub struct StateSession {
    user: NetUserId,
    history: SnapshotHistory,
    waiting_for_full: bool,
}

impl StateSession {
    pub fn new(user: NetUserId, history: SnapshotHistory) -> Self {
        Self {
            user,
            history,
            waiting_for_full: false,
        }
    }

    pub fn user(&self) -> &NetUserId {
        &self.user
    }

    /// Sends a snapshot over the channel announced for core.Snapshot in Welcome.
    /// ACK refers to a snapshot applied by the client and arrives separately.
    pub fn queue_update<E>(
        &mut self,
        update: &PlayerUpdate,
        codec: &SessionCodec<'_>,
        replication: &mut Replication,
        enqueue: impl FnOnce(EncodedMessage) -> Result<(), E>,
    ) -> Result<FrameDisposition, QueueUpdateError<E>> {
        self.queue_update_with(update, codec, replication, |_| {}, enqueue)
    }

    /// Like [`Self::queue_update`], with `overlay` applied to the projected snapshot before it is
    /// encoded and retained as a baseline. The overlay must derive the whole set of components it
    /// owns from the current state, because a delta starts from the retained baseline.
    pub fn queue_update_with<E>(
        &mut self,
        update: &PlayerUpdate,
        codec: &SessionCodec<'_>,
        replication: &mut Replication,
        overlay: impl FnOnce(&mut Snapshot),
        enqueue: impl FnOnce(EncodedMessage) -> Result<(), E>,
    ) -> Result<FrameDisposition, QueueUpdateError<E>> {
        if update.user != self.user {
            return Err(SessionError::WrongViewer.into());
        }
        let Some(acked) = replication.last_acked(&self.user) else {
            return Err(SessionError::MissingViewer.into());
        };
        let frame = &update.frame;
        // An ACK can be processed after the simulation captured this frame. A superseded
        // frame must not invalidate the newer baseline or turn an accepted ACK into a reset.
        if !self.history.can_record(frame.to_tick.0) || frame.from_tick < acked {
            return Ok(FrameDisposition::Stale);
        }
        if self.waiting_for_full && !frame.is_full() {
            return Ok(FrameDisposition::WaitingForFullState);
        }
        let baseline = if frame.is_full() {
            None
        } else {
            let missing_tick = frame.from_tick.0;
            let baseline = self.history.retained(missing_tick).filter(|_| {
                !codec.projector.uses_map_grid() || self.history.last_acked() == Some(missing_tick)
            });
            let Some(baseline) = baseline else {
                self.request_full(replication)?;
                return Ok(FrameDisposition::FullStateRequested { missing_tick });
            };
            Some(baseline)
        };
        let (mut snapshot, grid_epochs) = match codec.projector.project_retained(frame, baseline) {
            Err(ProjectionError::MapGridNeedsFull(entity)) if !frame.is_full() => {
                self.request_full(replication)?;
                return Ok(FrameDisposition::MapGridFullStateRequested {
                    entity,
                    from_tick: frame.from_tick.0,
                });
            }
            result => result.map_err(SessionError::Projection)?,
        };
        overlay(&mut snapshot);
        let payload = codec
            .snapshots
            .encode(&snapshot, baseline.map(|(snapshot, _)| snapshot))
            .map_err(SessionError::Snapshot)?;
        let message = codec
            .messages
            .encode(SNAPSHOT, &[Value::Bytes(payload)])
            .map_err(SessionError::Message)?;
        enqueue(message).map_err(QueueUpdateError::Enqueue)?;

        // A full-state request may also come from neutral replication.
        if frame.is_full() && self.history.last_acked().is_some() {
            self.history.reset_for_full_state();
            self.waiting_for_full = true;
        }
        let recorded = self.history.record_projected(snapshot, grid_epochs);
        debug_assert!(recorded);
        Ok(FrameDisposition::Queued)
    }

    pub fn receive<'schema>(
        &mut self,
        channel: Channel,
        bytes: &[u8],
        codec: &SessionCodec<'schema>,
        replication: &mut Replication,
    ) -> Result<ClientMessage<'schema>, SessionError> {
        if !replication.has_viewer(&self.user) {
            return Err(SessionError::MissingViewer);
        }
        let message = codec
            .messages
            .decode(channel, bytes)
            .map_err(SessionError::Message)?;
        match message.descriptor.full_name.as_str() {
            ACK => {
                let [Value::Unsigned(tick)] = message.values.as_slice() else {
                    return Err(SessionError::InvalidValues(ACK));
                };
                let tick = u32::try_from(*tick).map_err(|_| SessionError::InvalidValues(ACK))?;
                let applied = self
                    .history
                    .acknowledge(tick, |tick| replication.acknowledge(&self.user, Tick(tick)));
                if applied {
                    self.waiting_for_full = false;
                }
                Ok(ClientMessage::Ack { tick, applied })
            }
            REQUEST_FULL => {
                let applied = self.request_full(replication)?;
                Ok(ClientMessage::FullStateRequested { applied })
            }
            INPUT => parse_input(&message.values).map(ClientMessage::Input),
            SNAPSHOT => Err(SessionError::UnexpectedSnapshot),
            _ => Ok(ClientMessage::Other(message)),
        }
    }

    fn request_full(&mut self, replication: &mut Replication) -> Result<bool, SessionError> {
        if self.waiting_for_full {
            return Ok(false);
        }
        if !replication.request_full_state(&self.user) {
            return Err(SessionError::MissingViewer);
        }
        self.history.reset_for_full_state();
        self.waiting_for_full = true;
        Ok(true)
    }
}

fn check_layout(
    schema: &Schema,
    name: &'static str,
    channel: Channel,
    fields: &[(&str, FieldType)],
) -> Result<(), SessionError> {
    check_kind_layout(schema, name, TypeKind::Message(channel), fields)
}

fn check_kind_layout(
    schema: &Schema,
    name: &'static str,
    kind: TypeKind,
    fields: &[(&str, FieldType)],
) -> Result<(), SessionError> {
    let descriptor = schema
        .get_type(name)
        .ok_or(SessionError::IncompatibleLayout(name))?;
    let compatible = descriptor.kind == kind
        && descriptor.fields.len() == fields.len()
        && descriptor
            .fields
            .iter()
            .zip(fields)
            .all(|(field, (name, kind))| field.name == *name && field.field_type == *kind);
    if compatible {
        Ok(())
    } else {
        Err(SessionError::IncompatibleLayout(name))
    }
}

fn parse_input(values: &[Value]) -> Result<RawInput, SessionError> {
    let [
        Value::Unsigned(seq),
        Value::Signed(dx),
        Value::Signed(dy),
        Value::Bool(run),
    ] = values
    else {
        return Err(SessionError::InvalidValues(INPUT));
    };
    let seq = u32::try_from(*seq).map_err(|_| SessionError::InvalidValues(INPUT))?;
    if seq == 0 {
        return Err(SessionError::InvalidValues(INPUT));
    }
    // Axis width is checked by the schema and when reading by MessageCodec.
    Ok(RawInput {
        seq,
        dx: *dx as i8,
        dy: *dy as i8,
        run: *run,
    })
}
