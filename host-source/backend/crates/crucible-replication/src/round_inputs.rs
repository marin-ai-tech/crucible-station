//! Authoritative input dispatched during a tick, independent of the transport queue.

use std::borrow::Cow;

use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_players::{ConnectionId, NetUserId, Players, SessionStatus};
use serde::{Deserialize, Serialize};

use crate::{
    ButtonState, ClientEvent, InputCommand, InputControl, InputPayload, NetCoordinates,
    NeutralValue, PlayerInput,
};

const MAX_ENTRIES: usize = 65_536;

/// Captures commands and events after checking their connection and controlled body.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundInputs {
    entries: Vec<Entry>,
    incomplete: bool,
    #[serde(skip)]
    playback: Option<Playback>,
}

#[derive(Default)]
struct Playback {
    cursor: usize,
    error: Option<&'static str>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    tick: u32,
    user: String,
    actor: u32,
    connection: u64,
    generation: u64,
    bound_round: Option<u32>,
    track_held: bool,
    client_tick: u32,
    sub_tick: u16,
    sequence: u32,
    late: bool,
    /// Render delay of the player's client when the input was dispatched
    /// for lag compensation; absent for players without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view_delay_ms: Option<u16>,
    payload: Payload,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Payload {
    Command {
        name: String,
        pressed: bool,
        aim: Option<Aim>,
        target: Option<u32>,
    },
    Event {
        name: String,
        value: Value,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Aim {
    parent: u32,
    position: [u32; 2],
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Value {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    F32(u32),
    F64(u64),
    Text(String),
    Bytes(Vec<u8>),
    Entity(u32),
    Vec2([u32; 2]),
    List(Vec<Value>),
    Struct(Vec<(String, Value)>),
}

pub(crate) struct Dispatch {
    pub user: NetUserId,
    pub actor: EntityUid,
    pub input: PlayerInput,
    pub origin: Option<(ConnectionId, InputControl)>,
    pub late: bool,
    pub track_held: bool,
    /// Render delay of the player's client, when its adapter reported one.
    pub view_delay_ms: Option<u16>,
}

impl RoundInputs {
    /// Records all dispatches from the first tick.
    pub fn start(world: &mut World) -> Result<(), &'static str> {
        Self::install(world, Self::default())
    }

    /// Installs exact dispatches to be applied as the runtime advances through the checkpoint.
    pub fn replay(mut self, world: &mut World, through: Tick) -> Result<(), &'static str> {
        if self.incomplete
            || self.entries.len() > MAX_ENTRIES
            || self.entries.first().is_some_and(|entry| entry.tick == 0)
            || self
                .entries
                .last()
                .is_some_and(|entry| entry.tick > through.0)
            || self
                .entries
                .windows(2)
                .any(|pair| pair[0].tick > pair[1].tick)
        {
            return Err("invalid gameplay input timeline");
        }
        self.playback = Some(Playback::default());
        Self::install(world, self)
    }

    fn install(world: &mut World, journal: Self) -> Result<(), &'static str> {
        if world.current_tick() != Tick::ZERO || world.resource::<Self>().is_some() {
            return Err("gameplay input journal must start once, before the first tick");
        }
        world.insert_resource(journal);
        Ok(())
    }

    /// Switches to live recording after verifying every restored dispatch.
    pub fn finish_replay(world: &mut World) -> Result<(), &'static str> {
        let journal = world
            .resource_mut::<Self>()
            .ok_or("missing gameplay input journal")?;
        let playback = journal
            .playback
            .take()
            .ok_or("gameplay replay was not started")?;
        if let Some(error) = playback.error {
            return Err(error);
        }
        if playback.cursor != journal.entries.len() {
            return Err("gameplay replay ended before applying all recorded inputs");
        }
        Ok(())
    }

    /// Reads the history after a completed tick.
    pub fn recorded(world: &World) -> Result<&Self, &'static str> {
        let journal = world
            .resource::<Self>()
            .ok_or("missing gameplay input journal")?;
        if journal.incomplete || journal.playback.is_some() {
            return Err("gameplay input history is incomplete");
        }
        Ok(journal)
    }

    pub(crate) fn playback_tick(world: &mut World, queued_live: bool) -> Option<Vec<Entry>> {
        let tick = world.current_tick().0;
        let journal = world.resource_mut::<Self>()?;
        let playback = journal.playback.as_mut()?;
        if queued_live {
            playback
                .error
                .get_or_insert("live input was queued during gameplay replay");
        }
        if playback.error.is_some() {
            return Some(Vec::new());
        }
        let pending = &journal.entries[playback.cursor..];
        if pending.first().is_some_and(|entry| entry.tick < tick) {
            playback.error = Some("gameplay replay skipped a recorded input tick");
            return Some(Vec::new());
        }
        let count = pending.partition_point(|entry| entry.tick == tick);
        playback.cursor += count;
        Some(pending[..count].to_vec())
    }

    pub(crate) fn reject_replayed_input(world: &mut World, error: &'static str) {
        if let Some(playback) = world
            .resource_mut::<Self>()
            .and_then(|journal| journal.playback.as_mut())
        {
            playback.error.get_or_insert(error);
        }
    }

    pub(crate) fn record(world: &mut World, dispatch: &Dispatch) {
        if world.resource::<Self>().is_none() {
            return;
        }
        let entry = Entry::from_dispatch(world, dispatch);
        if let Some(journal) = world.resource_mut::<Self>() {
            if journal.entries.len() < MAX_ENTRIES
                && let Some(entry) = entry
            {
                journal.entries.push(entry);
            } else {
                journal.incomplete = true;
            }
        }
    }
}

impl Entry {
    fn from_dispatch(world: &World, dispatch: &Dispatch) -> Option<Self> {
        let session = world.resource::<Players>()?.session(&dispatch.user)?;
        Some(Self {
            tick: world.current_tick().0,
            user: dispatch.user.as_str().to_owned(),
            actor: world.net_entity(dispatch.actor)?.raw(),
            connection: session.connection().0,
            generation: session.control_generation(),
            bound_round: dispatch.origin.map(|(_, control)| control.round),
            track_held: dispatch.track_held,
            client_tick: dispatch.input.client_tick.0,
            sub_tick: dispatch.input.sub_tick,
            sequence: dispatch.input.sequence,
            late: dispatch.late,
            view_delay_ms: dispatch.view_delay_ms,
            payload: Payload::from_input(&dispatch.input.payload),
        })
    }

    pub(crate) fn resolve(self, world: &World) -> Result<Dispatch, &'static str> {
        let user = NetUserId::new(self.user);
        let actor = world
            .entity_by_net(NetEntity::from_raw(self.actor))
            .ok_or("recorded input body was not recovered")?;
        let connection = ConnectionId(self.connection);
        let session_matches = world
            .resource::<Players>()
            .and_then(|players| players.session(&user))
            .is_some_and(|session| {
                session.status() == SessionStatus::InGame
                    && session.entity() == Some(actor)
                    && session.connection() == connection
                    && session.control_generation() == self.generation
            });
        if !session_matches || world.terminating_or_deleted(actor) {
            return Err("recorded gameplay input does not match the recovered session");
        }
        let origin = if let Some(round) = self.bound_round {
            if !world
                .resource::<CurrentRoundPhase>()
                .is_some_and(|phase| phase.phase == RoundPhase::InRound && phase.round == round)
            {
                return Err("recorded gameplay input does not match the recovered round");
            }
            Some((
                connection,
                InputControl {
                    entity: actor,
                    generation: self.generation,
                    round,
                    track_held: self.track_held,
                },
            ))
        } else {
            None
        };
        Ok(Dispatch {
            user,
            actor,
            input: PlayerInput {
                client_tick: Tick(self.client_tick),
                sub_tick: self.sub_tick,
                sequence: self.sequence,
                payload: self.payload.into_input(),
            },
            origin,
            late: self.late,
            track_held: self.track_held,
            view_delay_ms: self.view_delay_ms,
        })
    }
}

impl Payload {
    fn from_input(input: &InputPayload) -> Self {
        match input {
            InputPayload::Command(command) => Self::Command {
                name: command.function.to_string(),
                pressed: command.state == ButtonState::Down,
                aim: command.coordinates.map(|coordinates| Aim {
                    parent: coordinates.parent.raw(),
                    position: coordinates.position.map(f32::to_bits),
                }),
                target: command.target.map(NetEntity::raw),
            },
            InputPayload::Event(event) => Self::Event {
                name: event.name.to_string(),
                value: Value::from_neutral(&event.value),
            },
        }
    }

    fn into_input(self) -> InputPayload {
        match self {
            Self::Command {
                name,
                pressed,
                aim,
                target,
            } => InputPayload::Command(InputCommand {
                function: name.into(),
                state: if pressed {
                    ButtonState::Down
                } else {
                    ButtonState::Up
                },
                coordinates: aim.map(|aim| NetCoordinates {
                    parent: NetEntity::from_raw(aim.parent),
                    position: aim.position.map(f32::from_bits),
                }),
                target: target.map(NetEntity::from_raw),
            }),
            Self::Event { name, value } => InputPayload::Event(ClientEvent {
                name: name.into(),
                value: value.into_neutral(),
            }),
        }
    }
}

impl Value {
    fn from_neutral(value: &NeutralValue) -> Self {
        match value {
            NeutralValue::Null => Self::Null,
            NeutralValue::Bool(v) => Self::Bool(*v),
            NeutralValue::Int(v) => Self::Int(*v),
            NeutralValue::UInt(v) => Self::UInt(*v),
            NeutralValue::F32(v) => Self::F32(v.to_bits()),
            NeutralValue::F64(v) => Self::F64(v.to_bits()),
            NeutralValue::Str(v) => Self::Text(v.to_string()),
            NeutralValue::Bytes(v) => Self::Bytes(v.to_vec()),
            NeutralValue::Entity(v) => Self::Entity(v.raw()),
            NeutralValue::Vec2(v) => Self::Vec2(v.map(f32::to_bits)),
            NeutralValue::List(values) => {
                Self::List(values.iter().map(Self::from_neutral).collect())
            }
            NeutralValue::Struct(fields) => Self::Struct(
                fields
                    .iter()
                    .map(|(name, value)| (name.to_string(), Self::from_neutral(value)))
                    .collect(),
            ),
        }
    }

    fn into_neutral(self) -> NeutralValue {
        match self {
            Self::Null => NeutralValue::Null,
            Self::Bool(v) => NeutralValue::Bool(v),
            Self::Int(v) => NeutralValue::Int(v),
            Self::UInt(v) => NeutralValue::UInt(v),
            Self::F32(v) => NeutralValue::F32(f32::from_bits(v)),
            Self::F64(v) => NeutralValue::F64(f64::from_bits(v)),
            Self::Text(v) => NeutralValue::Str(v.into()),
            Self::Bytes(v) => NeutralValue::Bytes(v.into()),
            Self::Entity(v) => NeutralValue::Entity(NetEntity::from_raw(v)),
            Self::Vec2(v) => NeutralValue::Vec2(v.map(f32::from_bits)),
            Self::List(values) => {
                NeutralValue::List(values.into_iter().map(Self::into_neutral).collect())
            }
            Self::Struct(fields) => NeutralValue::Struct(
                fields
                    .into_iter()
                    .map(|(name, value)| (Cow::Owned(name), value.into_neutral()))
                    .collect(),
            ),
        }
    }
}
