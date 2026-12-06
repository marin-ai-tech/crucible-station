//! Connection adapter: Lidgren transport ↔ core player sessions (robust-protocol §12.5).
//!
//! State machine of one connection:
//!
//! ```text
//! Lidgren Connected ─▶ AwaitingLogin ── MsgLoginStart ─▶ Handshake
//!   (guest sign-in: name, uniqueness, UserId, profile; MsgLoginSuccess, MsgStringTableEntries,
//!    MsgMapStrServerHandshake, MsgTransferInit)
//! Handshake ── strings (NeedsStrings → MsgMapStrStrings → NeedsStrings=false) ‖ MsgTransferAckInit ─▶ Connecting
//!   (core session "connecting"; MsgSyncTimeBase, MsgConVars)
//! Connecting ── MsgPlayerListReq ─▶ Connected
//!   (core session "connected"; MsgPlayerList with its own session → RunLevel Connected at the client)
//! any ── Lidgren Disconnected ─▶ (core session "disconnected")
//! ```
//!
//! Until the handshakes complete, only `MsgMapStrClientHandshake`,
//! `MsgTransferAckInit` and `MsgTransferData` are accepted from the client (the handshake filter). An error at any step is a disconnect with a
//! reason. The adapter knows nothing about the game setting: only the protocol and the core sessions.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use crucible_combat::COMBAT_INPUT_EVENT;
use crucible_crafting::{CLOSE_MACHINE_EVENT, QUEUE_RECIPE_EVENT};
use crucible_ecs::{NetEntity, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundFlow, RoundPhase, SimTime};
use crucible_map::{MapId, Transform};
use crucible_players::{
    ConnectionId, DisconnectReason, NetUserId, PlayerManager, Players, ProfileStore, SessionStatus,
};
use crucible_replication::{
    BoundClientEventPreparing, ClientEvent, InputControl, InputPayload, NeutralValue,
    ReplicationState,
};
use crucible_robust_content::{
    CommandCall, CommandExecutor, DecodedEntity, EmergencyConsoleAction, EmergencyConsoleRequest,
    InputError, LatheAction, LatheRequest, decode_entity, dispatch_command,
    validate_input_references,
};
use crucible_robust_net::{NetBuffer, NetConnectionStatus, NetDeliveryMethod, NetEvent, NetHost};
use crucible_status::PERFORM_ACTION_EVENT;

use crate::client_value::BuildError;
use crate::config::{ConfigError, RobustConfig};
use crate::examine::PendingEntityQuery;
use crate::game_state::StateTranslator;
use crate::guid::{Guid, guest_user_id};
use crate::lobby::{LobbyMessages, LobbyStatus};
use crate::login::{unique_name, validate_user_name};
use crate::messages::{
    self, CVar, LoginStart, Outgoing, PlayerListEntry, WireSessionStatus, allowed_before_handshake,
    id, message_name,
};
use crate::round_admissions::{Admission, record as record_admission};
use crate::stream::{RoundView, StreamState};
use crate::strings::StringPackage;

/// Disconnect reasons: the texts shown to the player.
pub mod reason {
    pub const DESERIALIZE: &str = "The server could not read a packet from your client.";
    pub const INVALID_ID: &str = "The server received a message of an unknown type.";
    pub const BEFORE_HANDSHAKE: &str =
        "The server received a message before the connection was ready.";
    pub const EMPTY_PACKET: &str = "The server received an empty or malformed packet.";
    pub const HANDSHAKE_ERROR: &str = "Unknown server error occured during handshake.";
    pub const SERVER_FULL: &str = "Connect denied: The server is full.";
    pub const REPLACED: &str =
        "Your account connected from another client, so this connection was closed.";
    /// Our own: a repeated string package request after it was sent (the "Handshakes" requirement).
    pub const STRINGS_TWICE: &str = "Serializer strings were requested twice.";
    /// Our own: sign-in and handshakes did not finish within `handshake_timeout`.
    pub const HANDSHAKE_TIMEOUT: &str = "Handshake timed out.";
    pub const SHUTDOWN: &str = "Server shutting down";
}

/// Connection phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Lidgren connected, waiting for `MsgLoginStart`.
    AwaitingLogin,
    /// Sign-in accepted, string and transfer handshakes are in progress.
    Handshake,
    /// Handshakes complete, the core session is "connecting"; waiting for `MsgPlayerListReq`.
    Connecting,
    /// The core session is "connected", the client has received the player list.
    Connected,
}

#[derive(Clone, Debug)]
pub(crate) struct Login {
    pub(crate) user: NetUserId,
    pub(crate) name: String,
}

#[derive(Debug)]
pub(crate) struct Connection {
    pub(crate) remote: SocketAddr,
    pub(crate) phase: Phase,
    opened: Instant,
    pub(crate) login: Option<Login>,
    strings_sent: bool,
    strings_done: bool,
    transfer_done: bool,
    /// This connection's session exists in the core (after `begin_connect`).
    pub(crate) in_core: bool,
    /// A disconnect has already been requested: further messages are not handled.
    pub(crate) dropping: bool,
    client_cvars: Vec<CVar>,
    /// The lobby has been announced, the state stream is going to the client.
    pub(crate) streaming: bool,
    /// `TickerJoinGameEvent` has been sent to the client for the current character.
    pub(crate) in_game_view: bool,
    /// The last `TickerLobbyStatusEvent` sent to this player.
    pub(crate) last_status: Option<LobbyStatus>,
    pub(crate) last_round_end: Option<u32>,
    /// Entities whose leaving of visibility the client has already been told about.
    pub(crate) left_sent: HashSet<NetEntity>,
    pub(crate) projections: crate::projection::Projections,
    /// The last accepted full-state request.
    pub(crate) full_request_at: Option<Instant>,
    /// Times of the last chat messages (rate limit).
    pub(crate) chat_times: VecDeque<Instant>,
}

/// Adapter startup error.
#[derive(Debug)]
pub enum StartError {
    Config(ConfigError),
    Io(io::Error),
    /// The client schema does not fit the state translation (a different client build).
    Schema(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(e) => e.fmt(f),
            Self::Io(e) => write!(f, "failed to open the UDP socket: {e}"),
            Self::Schema(e) => write!(f, "client schema: {e}"),
        }
    }
}

impl std::error::Error for StartError {}

impl From<ConfigError> for StartError {
    fn from(e: ConfigError) -> Self {
        Self::Config(e)
    }
}

/// Connection snapshot for diagnostics and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionView {
    pub connection: ConnectionId,
    pub remote: SocketAddr,
    pub phase: Phase,
    pub user: Option<NetUserId>,
    pub name: Option<String>,
}

/// Robust protocol adapter: the Lidgren network thread and connecting clients to core sessions.
///
/// The caller (the server loop) calls [`pump`](Self::pump) with the world once per iteration: transport events
/// are translated into [`PlayerManager`] operations, and responses go to the network thread without waiting.
pub struct RobustServer {
    host: NetHost,
    config: RobustConfig,
    pub(crate) profiles: Box<dyn ProfileStore>,
    strings: StringPackage,
    pub(crate) connections: HashMap<ConnectionId, Connection>,
    events: Vec<NetEvent>,
    pub(crate) pending_entity_queries: Vec<PendingEntityQuery>,
    /// Translation of core frames into `GameState`.
    pub(crate) translator: StateTranslator,
    /// Lobby and chat messages.
    pub(crate) lobby: LobbyMessages,
    /// Player list, chat author keys, change marks.
    pub(crate) stream: StreamState,
    /// What clients know about the round flow (phase, countdown, lobby text).
    pub(crate) round_view: RoundView,
}

impl RobustServer {
    /// Check the configuration and open the UDP socket. A mode with mandatory (or optional)
    /// authentication is refused with [`ConfigError::AuthenticationUnsupported`].
    pub fn start(
        config: RobustConfig,
        profiles: Box<dyn ProfileStore>,
    ) -> Result<Self, StartError> {
        config.validate()?;
        let schema =
            crucible_schema::Schema::client().map_err(|e| StartError::Schema(e.to_string()))?;
        let translator = StateTranslator::new(schema)
            .map_err(|e: BuildError| StartError::Schema(e.to_string()))?;
        let host = NetHost::start(config.host_config()).map_err(StartError::Io)?;
        tracing::info!(
            target: "crucible_robust",
            address = %host.local_addr(),
            max_connections = config.max_connections,
            "Robust adapter is listening on UDP"
        );
        Ok(Self {
            host,
            config,
            profiles,
            strings: StringPackage::empty(),
            connections: HashMap::new(),
            events: Vec::new(),
            pending_entity_queries: Vec::new(),
            translator,
            lobby: LobbyMessages::new(schema),
            stream: StreamState::default(),
            round_view: RoundView::default(),
        })
    }

    /// Socket address.
    pub fn local_addr(&self) -> SocketAddr {
        self.host.local_addr()
    }

    /// Settings.
    pub fn config(&self) -> &RobustConfig {
        &self.config
    }

    /// Connections (including handshakes), ordered by identifier.
    pub fn connections(&self) -> Vec<ConnectionView> {
        let mut out: Vec<ConnectionView> = self
            .connections
            .iter()
            .map(|(id, c)| ConnectionView {
                connection: *id,
                remote: c.remote,
                phase: c.phase,
                user: c.login.as_ref().map(|l| l.user.clone()),
                name: c.login.as_ref().map(|l| l.name.clone()),
            })
            .collect();
        out.sort_by_key(|c| c.connection);
        out
    }

    /// CVars sent by the client of a connection (`net.pvs_budget` and others, §12.6).
    pub fn client_cvars(&self, connection: ConnectionId) -> Option<&[CVar]> {
        self.connections
            .get(&connection)
            .map(|c| c.client_cvars.as_slice())
    }

    /// Process accumulated transport events and handshake timeouts, send the state frames
    /// built by the core (`OutgoingUpdates`). Without round flow: the lobby is not run,
    /// lobby console commands reply with a refusal. Does not block.
    pub fn pump(&mut self, world: &mut World) {
        self.pump_transport(world);
        self.stream_states(world, None);
    }

    /// The same as [`pump`](Self::pump), with the core's round flow: lobby events by round phase,
    /// readiness, late join, OOC chat.
    pub fn pump_round(&mut self, world: &mut World, rounds: &mut RoundFlow) {
        self.pump_transport(world);
        self.stream_states(world, Some(rounds));
    }

    fn pump_transport(&mut self, world: &mut World) {
        let mut events = std::mem::take(&mut self.events);
        self.host.drain_events(&mut events);
        for event in events.drain(..) {
            self.handle_event(world, event);
        }
        self.events = events;
        self.expire_handshakes();
    }

    /// Disconnect all connections (core sessions become "disconnected") and stop the network thread.
    pub fn shutdown(mut self, world: &mut World) {
        let now = sim_now(world);
        for (id, conn) in self.connections.drain() {
            if let (true, Some(login)) = (conn.in_core, &conn.login) {
                PlayerManager::disconnect(
                    world,
                    &login.user,
                    id,
                    DisconnectReason::ConnectionLost,
                    now,
                );
            }
        }
        self.host.shutdown(reason::SHUTDOWN);
    }

    pub(crate) fn send(&self, connection: ConnectionId, message: Outgoing) {
        self.host
            .send(connection, message.data, message.method, message.channel);
    }

    pub(crate) fn drop_connection(&mut self, connection: ConnectionId, why: &str) {
        if let Some(conn) = self.connections.get_mut(&connection) {
            if conn.dropping {
                return;
            }
            conn.dropping = true;
            tracing::info!(
                target: "crucible_robust",
                connection = connection.0,
                remote = %conn.remote,
                reason = why,
                "connection closed by the server"
            );
        }
        self.host.disconnect(connection, why);
    }

    fn handle_event(&mut self, world: &mut World, event: NetEvent) {
        match event {
            NetEvent::StatusChanged {
                connection,
                remote,
                status,
                reason: why,
            } => match status {
                NetConnectionStatus::Connected => {
                    tracing::debug!(target: "crucible_robust", connection = connection.0, %remote, "Lidgren connection established");
                    self.connections.insert(
                        connection,
                        Connection {
                            remote,
                            phase: Phase::AwaitingLogin,
                            opened: Instant::now(),
                            login: None,
                            strings_sent: false,
                            strings_done: false,
                            transfer_done: false,
                            in_core: false,
                            dropping: false,
                            client_cvars: Vec::new(),
                            streaming: false,
                            in_game_view: false,
                            last_status: None,
                            last_round_end: None,
                            left_sent: HashSet::new(),
                            projections: crate::projection::Projections::default(),
                            full_request_at: None,
                            chat_times: VecDeque::new(),
                        },
                    );
                }
                NetConnectionStatus::Disconnected => self.closed(world, connection, &why),
                _ => {}
            },
            NetEvent::Data(message) => {
                let Some(conn) = self.connections.get(&message.connection) else {
                    tracing::debug!(target: "crucible_robust", connection = message.connection.0, "data from an unknown connection");
                    return;
                };
                if conn.dropping {
                    return;
                }
                let phase = conn.phase;
                let mut data = message.data;
                if phase == Phase::AwaitingLogin {
                    self.on_login(world, message.connection, &mut data);
                } else {
                    self.on_message(
                        world,
                        message.connection,
                        phase,
                        (message.delivery_method, message.sequence_channel),
                        &mut data,
                    );
                }
            }
        }
    }

    /// Connection closed (client, timeout, server): the core session becomes "disconnected".
    fn closed(&mut self, world: &mut World, connection: ConnectionId, why: &str) {
        let Some(conn) = self.connections.remove(&connection) else {
            return;
        };
        let name = conn.login.as_ref().map(|l| l.name.as_str()).unwrap_or("");
        tracing::info!(
            target: "crucible_robust",
            connection = connection.0,
            remote = %conn.remote,
            name,
            phase = ?conn.phase,
            reason = why,
            "client disconnected"
        );
        if let (true, Some(login)) = (conn.in_core, &conn.login) {
            self.stream.forget(&login.user);
            let now = sim_now(world);
            if PlayerManager::disconnect(
                world,
                &login.user,
                connection,
                DisconnectReason::ConnectionLost,
                now,
            ) {
                record_admission(world, &login.user, || Admission::Disconnect {
                    connection: connection.0,
                });
                tracing::info!(
                    target: "crucible_robust",
                    user = %login.user,
                    name = %login.name,
                    "core session: disconnected"
                );
            }
        }
    }

    fn expire_handshakes(&mut self) {
        let timeout = self.config.handshake_timeout;
        let expired: Vec<ConnectionId> = self
            .connections
            .iter()
            .filter(|(_, c)| {
                !c.dropping
                    && matches!(c.phase, Phase::AwaitingLogin | Phase::Handshake)
                    && c.opened.elapsed() > timeout
            })
            .map(|(id, _)| *id)
            .collect();
        for connection in expired {
            self.drop_connection(connection, reason::HANDSHAKE_TIMEOUT);
        }
    }

    /// Steps 2–5: `MsgLoginStart` → guest sign-in checks → `MsgLoginSuccess`, the message table,
    /// the start of the string and transfer handshakes.
    fn on_login(&mut self, world: &mut World, connection: ConnectionId, data: &mut NetBuffer) {
        let _ = world;
        let start = match LoginStart::read(data) {
            Ok(start) => start,
            Err(e) => {
                tracing::debug!(target: "crucible_robust", error = %e, "MsgLoginStart could not be parsed");
                self.drop_connection(connection, reason::DESERIALIZE);
                return;
            }
        };
        if let Err(e) = validate_user_name(&start.user_name) {
            self.drop_connection(connection, &e.disconnect_reason());
            return;
        }
        let logged_in = self
            .connections
            .values()
            .filter(|c| c.login.is_some())
            .count();
        if logged_in >= self.config.max_connections {
            self.drop_connection(connection, &structured_reason(reason::SERVER_FULL));
            return;
        }
        let name = unique_name(&start.user_name, |candidate| {
            self.connections
                .values()
                .any(|c| c.login.as_ref().is_some_and(|l| l.name == candidate))
        });
        let guid = guest_user_id(&name);
        let user = NetUserId::new(guid.to_string());
        match self.profiles.load_or_create(&user) {
            Ok((_, created)) => {
                tracing::debug!(target: "crucible_robust", %user, created, "player profile loaded");
            }
            Err(e) => {
                tracing::warn!(target: "crucible_robust", %user, error = %e, "player profile unavailable");
                self.drop_connection(connection, reason::HANDSHAKE_ERROR);
                return;
            }
        }
        let remote = {
            let conn = self
                .connections
                .get_mut(&connection)
                .expect("connection checked by the caller");
            conn.login = Some(Login {
                user: user.clone(),
                name: name.clone(),
            });
            conn.phase = Phase::Handshake;
            conn.remote
        };
        tracing::info!(
            target: "crucible_robust",
            connection = connection.0,
            %remote,
            requested = %start.user_name,
            name = %name,
            user = %user,
            "guest sign-in"
        );
        self.send(connection, messages::login_success(&name, guid));
        self.send(connection, messages::string_table_entries());
        self.send(
            connection,
            messages::map_str_server_handshake(&self.strings.hash),
        );
        self.send(connection, messages::transfer_init());
    }

    fn on_message(
        &mut self,
        world: &mut World,
        connection: ConnectionId,
        phase: Phase,
        delivery: (NetDeliveryMethod, u8),
        data: &mut NetBuffer,
    ) {
        let Ok(message_id) = data.read_u8() else {
            self.drop_connection(connection, reason::EMPTY_PACKET);
            return;
        };
        let Some(name) = message_name(message_id) else {
            self.drop_connection(connection, reason::INVALID_ID);
            return;
        };
        if phase == Phase::Handshake && !allowed_before_handshake(message_id) {
            tracing::debug!(target: "crucible_robust", message = name, "message before the handshake completed");
            self.drop_connection(connection, reason::BEFORE_HANDSHAKE);
            return;
        }
        match message_id {
            id::MAP_STR_CLIENT_HANDSHAKE => self.on_strings_handshake(world, connection, data),
            id::TRANSFER_ACK_INIT => {
                if let Some(conn) = self.connections.get_mut(&connection) {
                    conn.transfer_done = true;
                }
                self.try_complete_handshake(world, connection);
            }
            id::TRANSFER_DATA => {
                tracing::debug!(target: "crucible_robust", "MsgTransferData skipped: the transfer channel is not used");
            }
            id::CON_VARS => match messages::read_con_vars(data) {
                Ok((_, vars)) => {
                    if let Some(conn) = self.connections.get_mut(&connection) {
                        for var in vars {
                            match conn.client_cvars.iter_mut().find(|v| v.name == var.name) {
                                Some(old) => *old = var,
                                None => conn.client_cvars.push(var),
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!(target: "crucible_robust", error = %e, "client MsgConVars could not be parsed");
                    self.drop_connection(connection, reason::DESERIALIZE);
                }
            },
            id::CON_CMD_REG => {
                // The client request is the number 0; the answer is the declared commands.
                self.send(connection, messages::con_cmd_reg(&messages::command_info()));
            }
            id::CON_CMD => {
                let Ok(command) = data.read_string() else {
                    self.drop_connection(connection, reason::DESERIALIZE);
                    return;
                };
                let Some(user) = self
                    .connections
                    .get(&connection)
                    .and_then(|c| c.login.as_ref())
                    .map(|login| login.user.clone())
                else {
                    return;
                };
                let mut executor = WorldCommands {
                    world,
                    user,
                    connection,
                };
                if let Err(error) = dispatch_command(&command, &mut executor) {
                    tracing::debug!(target: "crucible_robust", %error, "console command rejected");
                    match messages::con_cmd_ack(&error) {
                        Ok(reply) => self.send(connection, reply),
                        Err(encode_error) => {
                            tracing::error!(target: "crucible_robust", %encode_error, "failed to build the console response")
                        }
                    }
                }
            }
            id::ENTITY => {
                let login = self
                    .connections
                    .get(&connection)
                    .and_then(|c| c.login.as_ref());
                let Some(user) = login.map(|login| login.user.clone()) else {
                    return;
                };
                let session = world.resource::<Players>().and_then(|p| p.session(&user));
                let Some(session) = session.filter(|session| session.connection() == connection)
                else {
                    return;
                };
                let in_game = session.status() == SessionStatus::InGame;
                let actor = session.entity();
                let generation = session.control_generation();
                let controlled = actor.and_then(|e| world.net_entity(e));
                let tick_rate = world
                    .resource::<SimTime>()
                    .map(SimTime::tick_rate)
                    .unwrap_or(30);
                match decode_entity(data, world.current_tick(), tick_rate, in_game, controlled) {
                    Ok(DecodedEntity::Input(mut input)) => {
                        if let InputPayload::Event(event) = &mut input.payload
                            && matches!(
                                event.name.as_ref(),
                                PERFORM_ACTION_EVENT | COMBAT_INPUT_EVENT
                            )
                        {
                            let NeutralValue::Struct(fields) = &mut event.value else {
                                return;
                            };
                            // A command may wait for a future tick and outlive a connection change.
                            fields.push(("connection".into(), NeutralValue::UInt(connection.0)));
                        }
                        if let Some(replication) = world.resource::<ReplicationState>() {
                            let mut replication = replication.lock();
                            replication.set_input_connection(&user, connection);
                            let result = validate_input_references(&input, |net| {
                                let entity =
                                    world.entity_by_net(net).ok_or(InputError::ForeignEntity)?;
                                if !replication.is_visible(&user, entity) {
                                    return Err(InputError::ForeignEntity);
                                }
                                let transform = world
                                    .get::<Transform>(entity)
                                    .ok_or(InputError::InvalidCoordinates)?;
                                if transform.map_id() == MapId::NULLSPACE {
                                    return Err(InputError::InvalidCoordinates);
                                }
                                Ok(())
                            });
                            match result {
                                Ok(()) => {
                                    if let Some(entity) = actor {
                                        let assignment = crucible_replication::InputAssignment {
                                            entity,
                                            generation,
                                            round: world
                                                .resource::<CurrentRoundPhase>()
                                                .map(|phase| phase.round),
                                        };
                                        replication
                                            .receive_assigned_input(&user, input, assignment);
                                    } else {
                                        replication.reject_input(&user, input.sequence);
                                    }
                                }
                                Err(error) => {
                                    replication.reject_input(&user, input.sequence);
                                    tracing::debug!(target: "crucible_robust", ?error, %user, "client input rejected");
                                }
                            }
                        }
                    }
                    Ok(DecodedEntity::CharacterInfo {
                        source_tick,
                        target,
                    }) => {
                        if delivery == (NetDeliveryMethod::ReliableOrdered, 0)
                            && let Ok(context) =
                                crucible_roles::AdmissionContext::capture(world, &user, connection)
                            && let Some(replication) = world.resource::<ReplicationState>()
                        {
                            let mut replication = replication.lock();
                            replication.set_input_connection(&user, connection);
                            replication.receive_ordered_event(
                                &user,
                                source_tick,
                                0,
                                crucible_roles::character_info_request(&context, target),
                            );
                        }
                    }
                    Ok(DecodedEntity::Query { source_tick, query }) => {
                        if let Some(actor) = actor {
                            self.queue_entity_query(PendingEntityQuery {
                                connection,
                                actor,
                                source_tick,
                                query,
                            });
                        }
                    }
                    Ok(DecodedEntity::Lathe {
                        source_tick,
                        sequence,
                        request,
                    }) => {
                        if delivery == (NetDeliveryMethod::ReliableOrdered, 0)
                            && let Some(actor_net) = controlled
                            && let Some(replication) = world.resource::<ReplicationState>()
                        {
                            let mut replication = replication.lock();
                            replication.set_input_connection(&user, connection);
                            if !world
                                .entity_by_net(request.machine)
                                .is_some_and(|target| replication.is_visible(&user, target))
                            {
                                replication.reject_input(&user, sequence);
                                return;
                            }
                            let event = lathe_event(actor_net, connection, source_tick, request);
                            replication.receive_ordered_event(&user, source_tick, sequence, event);
                        }
                    }
                    Ok(DecodedEntity::EmergencyConsole {
                        source_tick,
                        sequence,
                        request,
                    }) => {
                        if delivery == (NetDeliveryMethod::ReliableOrdered, 0)
                            && let Some(actor) = controlled
                            && let Some(round) = world.resource::<CurrentRoundPhase>()
                            && round.phase == RoundPhase::InRound
                            && let Some(replication) = world.resource::<ReplicationState>()
                        {
                            let mut replication = replication.lock();
                            replication.set_input_connection(&user, connection);
                            if !world
                                .entity_by_net(request.console)
                                .is_some_and(|console| replication.is_visible(&user, console))
                            {
                                replication.reject_input(&user, sequence);
                                return;
                            }
                            let event = emergency_console_event(
                                actor,
                                connection,
                                round.round,
                                source_tick,
                                request,
                            );
                            replication.receive_ordered_event(&user, source_tick, sequence, event);
                        }
                    }
                    Ok(DecodedEntity::ConsoleAnnouncement {
                        source_tick,
                        console,
                        text,
                    }) => {
                        if delivery == (NetDeliveryMethod::ReliableOrdered, 0)
                            && let Some(entity) = actor
                            && let Some(phase) = world.resource::<CurrentRoundPhase>()
                            && phase.phase == RoundPhase::InRound
                        {
                            let control = InputControl {
                                entity,
                                generation,
                                round: phase.round,
                                track_held: false,
                            };
                            queue_checked_console_event(
                                world,
                                &user,
                                (connection, control),
                                source_tick,
                                console,
                                "round-console-announce",
                                ("text", NeutralValue::str(text)),
                            );
                        }
                    }
                    Ok(DecodedEntity::ConsoleAlertConfirmation {
                        source_tick,
                        console,
                    }) => {
                        if delivery == (NetDeliveryMethod::ReliableOrdered, 0)
                            && let Some(entity) = actor
                            && let Some(phase) = world.resource::<CurrentRoundPhase>()
                            && phase.phase == RoundPhase::InRound
                        {
                            let control = InputControl {
                                entity,
                                generation,
                                round: phase.round,
                                track_held: false,
                            };
                            queue_checked_console_event(
                                world,
                                &user,
                                (connection, control),
                                source_tick,
                                console,
                                "round-console-confirm-alert",
                                ("level", NeutralValue::str("red")),
                            );
                        }
                    }
                    Err(error) => {
                        if let (Some(sequence), Some(replication)) =
                            (error.input_sequence, world.resource::<ReplicationState>())
                        {
                            let mut replication = replication.lock();
                            replication.set_input_connection(&user, connection);
                            replication.reject_input(&user, sequence);
                        }
                        tracing::debug!(target: "crucible_robust", ?error, %user, "client MsgEntity rejected");
                    }
                }
            }
            id::PLAYER_LIST_REQ => self.on_player_list_request(world, connection, phase),
            crate::lobby::id::SELECT_CHARACTER | crate::lobby::id::UPDATE_CHARACTER
                if phase == Phase::Connected =>
            {
                self.on_character_change(world, connection, message_id, data);
            }
            crate::game_state::id::STATE_ACK => match data.read_u32() {
                Ok(tick) => self.on_state_ack(world, connection, tick),
                Err(_) => self.drop_connection(connection, reason::DESERIALIZE),
            },
            crate::game_state::id::STATE_REQUEST_FULL => match (data.read_u32(), data.read_i32()) {
                (Ok(tick), Ok(missing)) => {
                    self.on_full_state_request(world, connection, tick, missing);
                }
                _ => self.drop_connection(connection, reason::DESERIALIZE),
            },
            _ => {
                tracing::debug!(target: "crucible_robust", message = name, "message is not handled yet");
            }
        }
    }

    fn on_strings_handshake(
        &mut self,
        world: &mut World,
        connection: ConnectionId,
        data: &mut NetBuffer,
    ) {
        let Ok(needs_strings) = data.read_bool() else {
            self.drop_connection(connection, reason::DESERIALIZE);
            return;
        };
        let Some(conn) = self.connections.get_mut(&connection) else {
            return;
        };
        if needs_strings {
            if conn.strings_sent {
                self.drop_connection(connection, reason::STRINGS_TWICE);
                return;
            }
            conn.strings_sent = true;
            self.send(
                connection,
                messages::map_str_strings(&self.strings.compressed),
            );
        } else {
            conn.strings_done = true;
            self.try_complete_handshake(world, connection);
        }
    }

    /// Steps 8–9: both handshakes complete → core session "connecting", time base and CVars.
    fn try_complete_handshake(&mut self, world: &mut World, connection: ConnectionId) {
        let Some(conn) = self.connections.get_mut(&connection) else {
            return;
        };
        if conn.phase != Phase::Handshake || !conn.strings_done || !conn.transfer_done {
            return;
        }
        let Some(login) = conn.login.clone() else {
            return;
        };
        conn.phase = Phase::Connecting;
        conn.in_core = true;
        let now = sim_now(world);
        let outcome =
            PlayerManager::begin_connect(world, &login.user, &login.name, connection, now);
        record_admission(world, &login.user, || Admission::Connect {
            connection: connection.0,
            name: login.name.clone(),
        });
        if let Some(old) = outcome.replaced {
            if let Some(previous) = self.connections.get_mut(&old) {
                previous.in_core = false;
            }
            self.drop_connection(old, reason::REPLACED);
        }
        tracing::info!(
            target: "crucible_robust",
            connection = connection.0,
            user = %login.user,
            name = %login.name,
            "handshakes complete, core session: connecting"
        );
        let tick = world.current_tick().0.max(1);
        let tick_rate = world
            .resource::<SimTime>()
            .map(SimTime::tick_rate)
            .unwrap_or(30);
        // The time base is "at tick 1 the time is 0" while the tick rate has not changed (§12.7, as in the reference).
        self.send(connection, messages::sync_time_base(1, 0));
        self.send(
            connection,
            messages::con_vars(tick, &self.config.replicated_cvars(tick_rate)),
        );
    }

    /// Steps 11–13: `MsgPlayerListReq` → core session "connected" → `MsgPlayerList` with its own session.
    fn on_player_list_request(
        &mut self,
        world: &mut World,
        connection: ConnectionId,
        phase: Phase,
    ) {
        let Some(login) = self
            .connections
            .get(&connection)
            .and_then(|c| c.login.clone())
        else {
            return;
        };
        if phase == Phase::Connecting {
            if let Err(e) = PlayerManager::finish_connect(world, &login.user) {
                tracing::warn!(target: "crucible_robust", error = %e, "core session did not become \"connected\"");
                self.drop_connection(connection, reason::HANDSHAKE_ERROR);
                return;
            }
            record_admission(world, &login.user, || Admission::Connected);
            if let Some(conn) = self.connections.get_mut(&connection) {
                conn.phase = Phase::Connected;
            }
            tracing::info!(
                target: "crucible_robust",
                connection = connection.0,
                user = %login.user,
                name = %login.name,
                "client connected, core session: connected"
            );
        }
        self.send(connection, messages::player_list(&player_list(world)));
        self.send(
            connection,
            messages::update_admin_status(&messages::command_info()),
        );
    }
}

fn queue_checked_console_event(
    world: &mut World,
    user: &NetUserId,
    origin: (ConnectionId, InputControl),
    source_tick: Tick,
    console: NetEntity,
    name: &'static str,
    field: (&'static str, NeutralValue),
) {
    let Some(replication) = world.resource::<ReplicationState>().cloned() else {
        return;
    };
    if world
        .entity_by_net(console)
        .is_none_or(|target| !replication.lock().is_visible(user, target))
    {
        return;
    }
    let mut request = BoundClientEventPreparing {
        event: ClientEvent {
            name: name.into(),
            value: NeutralValue::Struct(vec![
                ("console".into(), NeutralValue::Entity(console)),
                (field.0.into(), field.1),
            ]),
        },
        origin,
        source_tick,
        accepted: false,
    };
    world.raise(origin.1.entity, &mut request);
    if request.accepted {
        replication.lock().receive_bound_ordered_event(
            user,
            origin.0,
            source_tick,
            request.event,
            origin.1,
        );
    }
}

fn lathe_event(
    actor_net: NetEntity,
    connection: ConnectionId,
    source_tick: Tick,
    request: LatheRequest,
) -> ClientEvent {
    let mut fields = vec![
        ("actor".into(), NeutralValue::Entity(actor_net)),
        ("machine".into(), NeutralValue::Entity(request.machine)),
        ("connection".into(), NeutralValue::UInt(connection.0)),
        (
            "source_tick".into(),
            NeutralValue::UInt(source_tick.0.into()),
        ),
    ];
    let name = match request.action {
        LatheAction::Close => CLOSE_MACHINE_EVENT,
        LatheAction::Queue { recipe, quantity } => {
            fields.push(("recipe".into(), NeutralValue::str(recipe)));
            fields.push(("quantity".into(), NeutralValue::UInt(quantity.into())));
            QUEUE_RECIPE_EVENT
        }
    };
    ClientEvent {
        name: name.into(),
        value: NeutralValue::Struct(fields),
    }
}

fn emergency_console_event(
    actor: NetEntity,
    connection: ConnectionId,
    round: u32,
    source_tick: Tick,
    request: EmergencyConsoleRequest,
) -> ClientEvent {
    let name = match request.action {
        EmergencyConsoleAction::Call => "round-console-call",
        EmergencyConsoleAction::Recall => "round-console-recall",
        EmergencyConsoleAction::Close => "round-console-close",
    };
    ClientEvent {
        name: name.into(),
        value: NeutralValue::Struct(vec![
            ("actor".into(), NeutralValue::Entity(actor)),
            ("console".into(), NeutralValue::Entity(request.console)),
            ("connection".into(), NeutralValue::UInt(connection.0)),
            ("round".into(), NeutralValue::UInt(round.into())),
            (
                "source_tick".into(),
                NeutralValue::UInt(source_tick.0.into()),
            ),
        ]),
    }
}

struct WorldCommands<'a> {
    world: &'a mut World,
    user: NetUserId,
    connection: ConnectionId,
}

pub struct PendingCommand {
    pub user: NetUserId,
    pub connection: ConnectionId,
    pub round: Option<u32>,
    pub call: CommandCall,
}

/// Commands accepted by the protocol adapter for the game layer to execute.
#[derive(Default)]
pub struct CommandInbox {
    pending: Vec<PendingCommand>,
}

impl CommandInbox {
    pub fn drain(&mut self) -> Vec<PendingCommand> {
        std::mem::take(&mut self.pending)
    }
}

impl CommandExecutor for WorldCommands<'_> {
    fn execute(&mut self, call: CommandCall) -> Result<(), String> {
        if let Some(result) =
            crate::comms::queue_command(self.world, &self.user, self.connection, &call)
        {
            return result;
        }
        if crate::roles::queue_command(self.world, &self.user, self.connection, &call)? {
            return Ok(());
        }
        let round = self
            .world
            .resource::<CurrentRoundPhase>()
            .map(|phase| phase.round);
        if self.world.resource::<CommandInbox>().is_none() {
            self.world.insert_resource(CommandInbox::default());
        }
        self.world
            .resource_mut::<CommandInbox>()
            .expect("command inbox")
            .pending
            .push(PendingCommand {
                user: self.user.clone(),
                connection: self.connection,
                round,
                call,
            });
        Ok(())
    }
}

/// Reason in JSON form, as in the refusals of the "connecting" handlers (§12.4).
fn structured_reason(text: &str) -> String {
    serde_json::json!({ "reason": text, "redial": false }).to_string()
}

/// Simulation time for operations on sessions.
fn sim_now(world: &World) -> Duration {
    world
        .resource::<SimTime>()
        .map(SimTime::elapsed)
        .unwrap_or_default()
}

/// All server sessions except disconnected ones, by name (§13.2: the full list, including its own).
fn player_list(world: &World) -> Vec<PlayerListEntry> {
    let Some(players) = world.resource::<Players>() else {
        return Vec::new();
    };
    let mut list: Vec<PlayerListEntry> = players
        .sessions()
        .filter_map(|session| {
            let status = match session.status() {
                SessionStatus::Connecting => WireSessionStatus::Connecting,
                SessionStatus::Connected => WireSessionStatus::Connected,
                SessionStatus::InGame => WireSessionStatus::InGame,
                SessionStatus::Disconnected => return None,
            };
            Some(PlayerListEntry {
                user_id: Guid::for_user(session.user()),
                name: session.presentation_name().into_owned(),
                status: status as u8,
            })
        })
        .collect();
    list.sort_by(|a, b| a.name.cmp(&b.name).then(a.user_id.cmp(&b.user_id)));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_reason_is_json() {
        let text = structured_reason(reason::SERVER_FULL);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["reason"], "Connect denied: The server is full.");
        assert_eq!(value["redial"], false);
    }
}
