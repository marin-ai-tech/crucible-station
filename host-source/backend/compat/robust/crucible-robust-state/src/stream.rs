//! Stream of states, the lobby and chat on top of a connection (robust-protocol §13, §15).
//!
//! Once per loop iteration (after the ticks) the adapter:
//! 1. announces the lobby to clients that reached `Connected`: `TickerConnectionStatusEvent`, `TickerLobbyInfoEvent`, then entering the lobby
//!    (`TickerJoinLobbyEvent`, `TickerLobbyStatusEvent`, `TickerJobsAvailableEvent`) and
//!    `MsgPreferencesAndSettings` from the core profile; from this moment states go to the client;
//! 2. executes lobby and chat console commands from the [`CommandInbox`] queue (filled by parsing
//!    `MsgConCmd` against the `crucible-robust-content` registry): `toggleready`, `joingame`, `ooc`; `say` and
//!    `looc` are declared but currently answer "not supported";
//! 3. translates core frames (`OutgoingUpdates`) into `MsgState`/`MsgStateLeavePvs`; after a reliable
//!    send the tick is immediately considered acknowledged (§13.4);
//! 4. translates round flow changes into lobby events (round start, return to the lobby, pause and
//!    countdown delay, lobby text) and the session status change into `TickerJoinGameEvent` /
//!    `TickerJoinLobbyEvent`.
//!
//! Command replies and refusals are `MsgConCmdAck` (§14.3); an overlong OOC is a server chat message
//! (§15.3).

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crucible_ecs::{NetEntity, Tick, World};
use crucible_interaction::INTERACTION_FEEDBACK;
use crucible_loop::{
    CurrentRoundPhase, LobbyCountdown, RoundEndSource, RoundFlow, RoundPhase, SimTime,
};
use crucible_players::{ConnectionId, NetUserId, Players, SessionStatus};
use crucible_replication::{NeutralValue, OutgoingUpdates, ReplicationState};
use crucible_robust_net::{NetBuffer, NetDeliveryMethod};
use crucible_vitals::{VitalState, Vitals};

use crate::character_preferences::{CharacterChange, selected_roles};
use crate::game_state::{SessionEntry, msg_state, msg_state_leave_pvs};
use crate::guid::Guid;
use crate::lobby::{self, ChatLine, LobbyStatus, StationJobs, escape_markup, game_time};
use crate::messages::{self, Outgoing};
use crate::round_admissions::{Admission, record as record_admission};
use crate::server::{CommandInbox, PendingCommand, Phase, RobustServer};

/// Chat message length limit (`chat.max_message_length`, replicated to the client).
pub const MAX_CHAT_LENGTH: usize = 1000;
/// Chat rate limit: messages per window (`chat.rate_limit_count`, `chat.rate_limit_period`).
pub const CHAT_RATE_COUNT: usize = 10;
pub const CHAT_RATE_PERIOD: Duration = Duration::from_secs(2);
const MAX_AGENT_OOC_PENDING: usize = 8;
/// Full-state requests are accepted no more often than this (§13.5).
pub const FULL_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
/// Late-join window role (`Passenger` has no played-time requirements, §15.1).
pub const LATE_JOIN_JOB: &str = "Passenger";

/// Stream state: the player list and chat author keys.
#[derive(Default)]
pub(crate) struct StreamState {
    players: Vec<SessionEntry>,
    /// Tick of the last change to the player list (status, name, controlled entity).
    players_changed: Tick,
    /// Bodies with a controlling player and the ticks of changes to the SSD badge ([`crate::ssd`]).
    bodies: crate::ssd::PlayerBodies,
    /// OOC author key: 1 for the first author since the server started, then in order (§15.3).
    chat_keys: HashMap<NetUserId, i32>,
    agent_chat_times: HashMap<(NetUserId, ConnectionId), VecDeque<Instant>>,
    core_states: bool,
    build_errors: usize,
}

impl StreamState {
    /// The user disconnected: the chat author key is kept while the server runs.
    pub(crate) fn forget(&mut self, _user: &NetUserId) {}
}

/// What clients know about the round flow.
#[derive(Default)]
pub(crate) struct RoundView {
    phase: Option<RoundPhase>,
    countdown: Option<LobbyCountdown>,
    stations: Vec<StationJobs>,
    roles_configured: bool,
    info: String,
}

/// Snapshot of the round flow for lobby events.
struct RoundSnapshot {
    phase: RoundPhase,
    round: u32,
    countdown: Option<LobbyCountdown>,
    round_started_at: Option<Tick>,
    stations: Vec<StationJobs>,
    roles_configured: bool,
    ready: HashMap<NetUserId, bool>,
    players: usize,
    agent_notice: Option<AgentLobbyNotice>,
    /// Admission of LLM players to the hidden roles of the current round (in the lobby, of the next one).
    llm_hidden_roles: Option<bool>,
    role_consent_available: bool,
}

/// Authoritative agent admission for the lobby text.
#[derive(Clone, Copy)]
pub struct AgentLobbyNotice {
    pub llm_allowed: bool,
}

/// Source of the admission of LLM players to hidden roles for the lobby text. The server sets it together with
/// [`AgentLobbyNotice`], the adapter reads the value at every lobby snapshot: the admission is changed
/// by a command in the lobby and is reset by a new lobby without the adapter's involvement.
#[derive(Clone, Copy)]
pub struct LlmHiddenRolesSource(pub fn(&World) -> bool);

/// OOC request from a server-side agent controller with the assignment at the moment of acceptance.
pub struct AgentOoc {
    pub user: NetUserId,
    pub connection: ConnectionId,
    pub generation: u64,
    pub round: u32,
    pub text: String,
}

/// Queue of agent lines for the next iteration of the Robust adapter.
#[derive(Default)]
pub struct AgentOocQueue(Vec<AgentOoc>);

impl AgentOocQueue {
    /// Limits the queue and checks the text. The right to send is checked at delivery.
    pub fn enqueue(&mut self, mut request: AgentOoc) -> bool {
        if self.0.len() >= MAX_AGENT_OOC_PENDING {
            return false;
        }
        let Ok(text) = validate_ooc_text(&request.text) else {
            return false;
        };

        request.text = text.to_owned();
        self.0.push(request);
        true
    }

    fn drain(&mut self) -> Vec<AgentOoc> {
        std::mem::take(&mut self.0)
    }
}

enum OocTextError {
    Empty,
    TooLong,
}

fn validate_ooc_text(text: &str) -> Result<&str, OocTextError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(OocTextError::Empty);
    }
    if text.chars().take(MAX_CHAT_LENGTH + 1).count() > MAX_CHAT_LENGTH {
        return Err(OocTextError::TooLong);
    }
    Ok(text)
}

fn expire_chat_times(times: &mut VecDeque<Instant>, now: Instant) {
    while times
        .front()
        .is_some_and(|t| now.duration_since(*t) > CHAT_RATE_PERIOD)
    {
        times.pop_front();
    }
}

fn record_chat_time(times: &mut VecDeque<Instant>, now: Instant) -> bool {
    expire_chat_times(times, now);
    if times.len() >= CHAT_RATE_COUNT {
        return false;
    }
    times.push_back(now);
    true
}

fn current_agent_author<'w>(world: &'w World, request: &AgentOoc) -> Option<Cow<'w, str>> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    if phase.phase != RoundPhase::InRound
        || phase.round != request.round
        || !world.resource::<AgentLobbyNotice>()?.llm_allowed
    {
        return None;
    }
    let session = world.resource::<Players>()?.session(&request.user)?;
    if session.status() != SessionStatus::InGame
        || session.control_generation() != request.generation
        || session.presentation_badge() != Some("LLM")
    {
        return None;
    }
    let address = crucible_comms::capture_address(world, &request.user, request.connection)?;
    let vitals = world.get::<Vitals>(address.body?)?;
    (vitals.state() != VitalState::Dead).then(|| session.presentation_name())
}

fn tick_rate(world: &World) -> u32 {
    world
        .resource::<SimTime>()
        .map(SimTime::tick_rate)
        .unwrap_or(30)
}

/// All server sessions except disconnected ones, by name (§13.2). The lobby and the game on the wire are `InGame` (3).
pub(crate) fn session_entries(world: &World) -> Vec<SessionEntry> {
    let Some(players) = world.resource::<Players>() else {
        return Vec::new();
    };
    let mut list: Vec<SessionEntry> = players
        .sessions()
        .filter_map(|s| {
            let status = match s.status() {
                SessionStatus::Connecting => 1,
                SessionStatus::Connected | SessionStatus::InGame => 3,
                SessionStatus::Disconnected => return None,
            };
            Some(SessionEntry {
                user_id: Guid::for_user(s.user()),
                name: s.presentation_name().into_owned(),
                status,
                controlled: s.entity().and_then(|e| world.net_entity(e)),
            })
        })
        .collect();
    list.sort_by(|a, b| a.name.cmp(&b.name).then(a.user_id.cmp(&b.user_id)));
    list
}

impl RobustServer {
    fn user_of(&self, connection: ConnectionId) -> Option<(NetUserId, String)> {
        self.connections
            .get(&connection)
            .filter(|c| c.in_core && !c.dropping)
            .and_then(|c| c.login.as_ref())
            .map(|l| (l.user.clone(), l.name.clone()))
    }

    /// Saves a change to the player's character in the current session (robust-protocol §15.2).
    pub(crate) fn on_character_change(
        &self,
        world: &mut World,
        connection: ConnectionId,
        message: u8,
        data: &mut NetBuffer,
    ) {
        let Some((user, name)) = self.user_of(connection) else {
            return;
        };
        let current = world
            .resource::<Players>()
            .and_then(|players| players.session(&user))
            .is_some_and(|session| {
                session.connection() == connection
                    && matches!(
                        session.status(),
                        SessionStatus::Connected | SessionStatus::InGame
                    )
            });
        if !current {
            return;
        }
        let change = match message {
            lobby::id::SELECT_CHARACTER => CharacterChange::read_selection(data),
            lobby::id::UPDATE_CHARACTER => {
                CharacterChange::read_update(self.translator.schema(), data)
            }
            _ => return,
        };
        let change = match change {
            Ok(change) => change,
            Err(error) => {
                tracing::debug!(target: "crucible_robust", %user, ?message, %error, "profile change rejected");
                return;
            }
        };
        let mut profile = match self.profiles.load(&user) {
            Ok(Some(profile)) => profile,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(target: "crucible_robust", %user, %error, "player profile unavailable");
                return;
            }
        };
        let slot = match change.apply(&mut profile, &name) {
            Ok(slot) => slot,
            Err(error) => {
                tracing::debug!(target: "crucible_robust", %user, ?message, %error, "profile change rejected");
                return;
            }
        };
        if let Err(error) = self.profiles.save(&user, &profile) {
            tracing::warn!(target: "crucible_robust", %user, slot, %error, "profile change not saved");
            return;
        }
        let roles = profile.role_preferences;
        record_admission(world, &user, || Admission::SetRolePreferences {
            roles: roles.clone(),
        });
        crucible_roles::set_preferences(world, &user, roles);
        tracing::info!(target: "crucible_robust", %user, slot, message = ?messages::message_name(message), "profile change saved");
    }

    /// `MsgStateAck`: the acknowledgement is passed to the replication model (§13.4).
    pub(crate) fn on_state_ack(&mut self, world: &mut World, connection: ConnectionId, tick: u32) {
        let Some((user, _)) = self.user_of(connection) else {
            return;
        };
        if let Some(model) = world.resource::<ReplicationState>() {
            model.lock().acknowledge(&user, Tick(tick));
        }
    }

    /// `MsgStateRequestFull`: the next state is full and reliable (§13.5).
    pub(crate) fn on_full_state_request(
        &mut self,
        world: &mut World,
        connection: ConnectionId,
        tick: u32,
        missing: i32,
    ) {
        let Some((user, _)) = self.user_of(connection) else {
            return;
        };
        let now = Instant::now();
        let Some(conn) = self.connections.get_mut(&connection) else {
            return;
        };
        if conn
            .full_request_at
            .is_some_and(|at| now.duration_since(at) < FULL_REQUEST_INTERVAL)
        {
            tracing::debug!(target: "crucible_robust", %user, tick, "full-state request merged with the previous one");
            return;
        }
        conn.full_request_at = Some(now);
        conn.left_sent.clear();
        tracing::info!(target: "crucible_robust", %user, tick, missing, "client requested the full state");
        if let Some(model) = world.resource::<ReplicationState>() {
            model.lock().request_full_state(&user);
        }
    }

    /// Step after the transport: lobby, commands, states, round events.
    pub(crate) fn stream_states(&mut self, world: &mut World, mut rounds: Option<&mut RoundFlow>) {
        if !self.stream.core_states {
            crate::core_states::ensure_core_states(world);
            self.stream.core_states = world.resource::<ReplicationState>().is_some();
        }
        let tick = world.current_tick();
        let entries = session_entries(world);
        if entries != self.stream.players {
            self.stream.players = entries;
            // The first frame built after the change (the next tick) will see it: in frames of ticks that are already
            // built the list is redundant but harmless. If it were marked with the current tick, the frame
            // of the next tick with `FromSequence` = the current tick would not carry the list, and the client would
            // lose the change (a loop iteration without a tick between the change and the frame).
            self.stream.players_changed = Tick(tick.0.saturating_add(1));
        }
        self.stream.bodies.refresh(world, tick);
        let snapshot = rounds.as_deref().map(|r| self.round_snapshot(world, r));
        self.announce_lobby(world, rounds.as_deref_mut(), snapshot.as_ref(), tick);
        let calls = world
            .resource_mut::<CommandInbox>()
            .map(CommandInbox::drain)
            .unwrap_or_default();
        for call in calls {
            self.run_command(world, rounds.as_deref_mut(), call, tick);
        }
        self.send_frames(world);
        self.send_role_replies(world, tick);
        self.send_comms_events(world);
        self.send_agent_ooc(world);
        self.send_entity_query_responses(world);
        if let Some(rounds) = rounds.as_deref() {
            self.send_round_summary(world, rounds, tick);
        }
        let snapshot = rounds.as_deref().map(|r| self.round_snapshot(world, r));
        if let Some(snapshot) = &snapshot {
            self.round_events(world, snapshot, tick);
        }
        self.session_events(world, snapshot.as_ref(), tick);
    }

    fn round_snapshot(&self, world: &World, rounds: &RoundFlow) -> RoundSnapshot {
        let phase = rounds.phase();
        let hubs = crate::roles::hubs(world);
        let roles_configured = !hubs.is_empty();
        let stations = if phase != RoundPhase::InRound {
            Vec::new()
        } else if roles_configured {
            hubs.into_iter()
                .filter_map(|entity| {
                    let station = world.net_entity(entity)?;
                    let jobs = crucible_roles::vacancies(world, entity)
                        .ok()?
                        .into_iter()
                        .map(|vacancy| {
                            (
                                vacancy.role,
                                vacancy
                                    .remaining
                                    .map(|n| i32::try_from(n).unwrap_or(i32::MAX)),
                            )
                        })
                        .collect();
                    Some(StationJobs {
                        station,
                        name: self.config().hostname.clone(),
                        jobs,
                    })
                })
                .collect()
        } else {
            rounds
                .maps()
                .iter()
                .filter_map(|&entity| world.net_entity(entity))
                .map(|station| StationJobs {
                    station,
                    name: self.config().hostname.clone(),
                    jobs: vec![(LATE_JOIN_JOB.to_owned(), None)],
                })
                .collect()
        };
        RoundSnapshot {
            phase,
            round: rounds.round(),
            countdown: rounds.lobby_countdown(world),
            round_started_at: rounds.round_started_at(),
            stations,
            roles_configured,
            ready: rounds.players().map(|(p, r)| (p.clone(), r)).collect(),
            players: self.stream.players.len(),
            agent_notice: world.resource::<AgentLobbyNotice>().copied(),
            llm_hidden_roles: world
                .resource::<LlmHiddenRolesSource>()
                .map(|source| (source.0)(world)),
            role_consent_available: world
                .resource::<crucible_roles::LobbyRoleConsentAvailable>()
                .is_some(),
        }
    }

    fn lobby_info_text(&self, s: &RoundSnapshot) -> String {
        let ready = s.ready.values().filter(|r| **r).count();
        let phase = match s.phase {
            RoundPhase::Lobby => "lobby",
            RoundPhase::PreRound => "starting",
            RoundPhase::InRound => "in progress",
            RoundPhase::PostRound => "ending",
        };
        let mut text = format!(
            "Welcome to [color=white]{}[/color]!\nThe current round is: [color=white]#{}[/color]\nThe current player count is: [color=white]{}[/color] ([color=white]{}[/color] ready)\nRound: [color=white]{}[/color]",
            crate::lobby::escape_markup(&self.config().hostname),
            s.round.max(1),
            s.players,
            ready,
            phase
        );
        if let Some(notice) = s.agent_notice {
            text.push_str(if notice.llm_allowed {
                "\nLLM players: allowed. Addressed in-world chat may be sent to the model provider."
            } else {
                "\nLLM players: disabled. The model does not receive chat from this round."
            });
        }
        if let Some(allowed) = s.llm_hidden_roles {
            text.push_str(if allowed {
                "\nLLM hidden roles: allowed. LLM players can be chosen for hidden roles."
            } else {
                "\nLLM hidden roles: disabled. LLM players are not chosen for hidden roles."
            });
        }
        if s.role_consent_available && s.phase == RoundPhase::Lobby {
            text.push_str("\nHidden role volunteer for the next round: open the console and enter roleconsent true. To withdraw, enter roleconsent false. Volunteering is optional.");
        }
        text
    }

    fn lobby_status(&self, world: &World, s: &RoundSnapshot, user: &NetUserId) -> LobbyStatus {
        let rate = tick_rate(world);
        LobbyStatus {
            round_started: matches!(s.phase, RoundPhase::InRound | RoundPhase::PostRound),
            you_are_ready: s.ready.get(user).copied().unwrap_or(false),
            start_time: s.countdown.map_or(0, |c| game_time(c.start_tick, rate)),
            round_start_time: s.round_started_at.map_or(0, |t| game_time(t, rate)),
            paused: s.countdown.is_some_and(|c| c.paused),
        }
    }

    fn send_built(
        &self,
        connection: ConnectionId,
        message: Result<Outgoing, crate::client_value::BuildError>,
    ) {
        match message {
            Ok(message) => self.send(connection, message),
            Err(error) => {
                tracing::error!(target: "crucible_robust", %error, "lobby message not built");
            }
        }
    }

    fn send_lobby_status(
        &mut self,
        world: &World,
        s: &RoundSnapshot,
        connection: ConnectionId,
        user: &NetUserId,
        tick: Tick,
    ) {
        let status = self.lobby_status(world, s, user);
        self.send_built(connection, self.lobby.lobby_status(tick, &status));
        if let Some(conn) = self.connections.get_mut(&connection) {
            conn.last_status = Some(status);
        }
    }

    fn send_station_jobs(&self, connection: ConnectionId, snapshot: &RoundSnapshot, tick: Tick) {
        if snapshot.roles_configured || self.round_view.roles_configured {
            self.send_built(
                connection,
                self.lobby.stations_updated(tick, &snapshot.stations),
            );
        }
        self.send_built(
            connection,
            self.lobby.jobs_available(tick, &snapshot.stations),
        );
    }

    fn send_role_replies(&mut self, world: &mut World, tick: Tick) {
        for reply in crucible_roles::drain_admission_replies(world) {
            if !self.role_recipient(world, &reply.context) {
                continue;
            }
            let Some(error) = reply.result.err() else {
                continue;
            };
            self.reply(
                reply.context.connection,
                &format!("Cannot join the round: {error}."),
            );
        }
        for reply in crucible_roles::drain_character_info(world) {
            if !self.role_recipient(world, &reply.context)
                || !crucible_roles::is_authoritative(world, &reply.context, reply.info.body)
            {
                continue;
            }
            let Some(body) = world.net_entity(reply.info.body) else {
                continue;
            };
            self.send_built(
                reply.context.connection,
                crate::roles::character_info_message(
                    self.translator.schema(),
                    tick,
                    body,
                    reply.info,
                ),
            );
        }
    }

    fn send_comms_events(&mut self, world: &mut World) {
        use crucible_comms::{CommsEvent, drain_events, is_current_event};

        for event in drain_events(world) {
            if !is_current_event(world, &event) {
                continue;
            }
            let recipient = match &event {
                CommsEvent::Delivery(delivery) => &delivery.recipient,
                CommsEvent::Rejected { recipient, .. } => recipient,
            };
            if !self
                .connections
                .get(&recipient.connection)
                .is_some_and(|state| state.streaming && !state.dropping)
                || !self
                    .user_of(recipient.connection)
                    .is_some_and(|(user, _)| user == recipient.user)
            {
                continue;
            }
            match event {
                CommsEvent::Delivery(delivery) => {
                    let chat = crate::comms::project(
                        world,
                        &delivery.kind,
                        &delivery.author,
                        &delivery.text,
                    );
                    self.send_built(
                        delivery.recipient.connection,
                        self.lobby.chat_from(&chat.line, chat.sender, chat.color),
                    );
                }
                CommsEvent::Rejected { recipient, reason } => {
                    self.reply(
                        recipient.connection,
                        crate::comms::rejection_message(reason),
                    );
                }
            }
        }
    }

    fn role_recipient(&self, world: &World, context: &crucible_roles::AdmissionContext) -> bool {
        self.user_of(context.connection)
            .is_some_and(|(user, _)| user == context.user)
            && crucible_roles::AdmissionContext::capture(world, &context.user, context.connection)
                .is_ok_and(|current| current == *context)
    }

    /// Entering the lobby: `TickerJoinLobbyEvent`, status, text, roles (§15.1, `cold` order).
    fn enter_lobby(
        &mut self,
        world: &World,
        s: Option<&RoundSnapshot>,
        connection: ConnectionId,
        user: &NetUserId,
        tick: Tick,
    ) {
        self.send_built(connection, self.lobby.join_lobby(tick));
        if let Some(s) = s {
            self.send_lobby_status(world, s, connection, user, tick);
            let text = self.lobby_info_text(s);
            self.send_built(connection, self.lobby.lobby_info(tick, &text));
            self.send_station_jobs(connection, s, tick);
        }
    }

    /// Clients that reached `Connected`: the lobby announcement and the start of the state stream.
    fn announce_lobby(
        &mut self,
        world: &mut World,
        mut rounds: Option<&mut RoundFlow>,
        s: Option<&RoundSnapshot>,
        tick: Tick,
    ) {
        let fresh: Vec<(ConnectionId, NetUserId, String)> = self
            .connections
            .iter()
            .filter(|(_, c)| {
                c.phase == Phase::Connected && c.in_core && !c.streaming && !c.dropping
            })
            .filter_map(|(id, c)| {
                c.login
                    .as_ref()
                    .map(|l| (*id, l.user.clone(), l.name.clone()))
            })
            .collect();
        for (connection, user, name) in fresh {
            let status = world
                .resource::<Players>()
                .and_then(|p| p.session(&user))
                .map(|s| s.status());
            if let Some(rounds) = rounds.as_deref_mut() {
                rounds.add_player(user.clone());
                record_admission(world, &user, || Admission::AddToLobby);
            }
            let rate = tick_rate(world);
            let round_start = s
                .and_then(|s| s.round_started_at)
                .map_or(0, |t| game_time(t, rate));
            self.send_built(connection, self.lobby.connection_status(tick, round_start));
            if let Some(s) = s {
                let text = self.lobby_info_text(s);
                self.send_built(connection, self.lobby.lobby_info(tick, &text));
            }
            if status == Some(SessionStatus::Connected) {
                self.enter_lobby(world, s, connection, &user, tick);
            }
            match self.profiles.load_or_create(&user) {
                Ok((profile, _)) => {
                    let roles = selected_roles(&profile);
                    record_admission(world, &user, || Admission::SetRolePreferences {
                        roles: roles.clone(),
                    });
                    crucible_roles::set_preferences(world, &user, roles);
                    let prefs = self.lobby.preferences(&profile, &name);
                    self.send_built(connection, prefs);
                }
                Err(error) => {
                    tracing::warn!(target: "crucible_robust", %user, %error, "profile for preferences unavailable")
                }
            }
            if let Some(conn) = self.connections.get_mut(&connection) {
                conn.streaming = true;
            }
            tracing::info!(target: "crucible_robust", connection = connection.0, %user, name = %name, "lobby announced, state stream started");
        }
    }

    /// Core frames → `MsgState` and `MsgStateLeavePvs` (§13.4, §13.6).
    fn send_frames(&mut self, world: &mut World) {
        let updates = world
            .resource_mut::<OutgoingUpdates>()
            .map(OutgoingUpdates::drain)
            .unwrap_or_default();
        if updates.is_empty() {
            return;
        }
        let model = world.resource::<ReplicationState>().cloned();
        let world: &World = world;
        for update in updates {
            if !update.matches_live_assignment(world) {
                continue;
            }
            let Some(session) = world
                .resource::<Players>()
                .and_then(|p| p.session(&update.user))
            else {
                continue;
            };
            let connection = session.connection();
            let Some(connection_state) = self
                .connections
                .get_mut(&connection)
                .filter(|c| c.streaming && !c.dropping)
            else {
                continue;
            };
            let frame = &update.frame;
            let players = (frame.is_full() || self.stream.players_changed > frame.from_tick)
                .then_some(self.stream.players.as_slice());
            let players = players.map(<[SessionEntry]>::to_vec);
            if let Some(list) = &players {
                let me = Guid::for_user(&update.user);
                let own = list.iter().find(|s| s.user_id == me);
                tracing::debug!(
                    target: "crucible_robust",
                    user = %update.user,
                    from = frame.from_tick.0,
                    to = frame.to_tick.0,
                    entities = frame.entities.len(),
                    status = own.map(|s| s.status),
                    controlled = ?own.and_then(|s| s.controlled),
                    "player list in the state"
                );
            }
            let ssd = self.stream.bodies.changes(frame, |net| {
                let (Some(model), Some(uid)) = (&model, world.entity_by_net(net)) else {
                    return false;
                };
                model
                    .lock()
                    .visible_at_baseline(&update.user, uid, frame.from_tick)
            });
            let body = match self.translator.game_state_for_controlled(
                world,
                frame,
                players.as_deref(),
                update.controlled,
                &ssd,
                &mut connection_state.projections,
            ) {
                Ok(body) => body,
                Err(error) => {
                    self.stream.build_errors += 1;
                    if self.stream.build_errors <= 5 {
                        tracing::error!(target: "crucible_robust", %error, tick = frame.to_tick.0, "GameState not built");
                    }
                    continue;
                }
            };
            let message = msg_state(&body, frame.reliable);
            let reliable = message.method != NetDeliveryMethod::Unreliable;
            self.send(connection, message);
            if reliable && let Some(model) = &model {
                // After a reliable send the tick is considered acknowledged (§13.4).
                model.lock().acknowledge(&update.user, frame.to_tick);
            }
            let Some(conn) = self.connections.get_mut(&connection) else {
                continue;
            };
            for e in &frame.entities {
                conn.left_sent.remove(&e.entity);
            }
            let left: Vec<NetEntity> = frame
                .left_view
                .iter()
                .filter(|n| !conn.left_sent.contains(n))
                .copied()
                .collect();
            if !left.is_empty() {
                conn.left_sent.extend(left.iter().copied());
                self.send(connection, msg_state_leave_pvs(frame.to_tick, &left));
            }
            for entry in &update.events {
                if entry.event.name.as_ref() == INTERACTION_FEEDBACK
                    && let NeutralValue::Str(text) = &entry.event.value
                {
                    self.send_built(connection, self.lobby.chat(&ChatLine::server(text)));
                } else if entry.event.name.as_ref() == crate::combat::IMPACT_EVENT
                    && let Some(impact) = crate::combat::impact(&entry.event.value)
                {
                    self.send_built(
                        connection,
                        self.lobby.event(
                            entry.event.tick.unwrap_or(frame.to_tick),
                            crate::combat::IMPACT,
                            impact,
                        ),
                    );
                }
            }
        }
    }

    fn streaming_users(&self) -> Vec<(ConnectionId, NetUserId)> {
        let mut out: Vec<(ConnectionId, NetUserId)> = self
            .connections
            .iter()
            .filter(|(_, c)| c.streaming && !c.dropping)
            .filter_map(|(id, c)| c.login.as_ref().map(|l| (*id, l.user.clone())))
            .collect();
        out.sort_by_key(|(id, _)| *id);
        out
    }

    /// Round End Summary of the finished round, sent once per authenticated connection after the
    /// round ends, whether by evacuation, timer, rule or administrator.
    ///
    /// Every connected session receives it: participants, observers and sessions that stayed in
    /// the lobby. Before `PostRound` nothing is sent, so private roles are revealed only here.
    /// With an evacuation snapshot of this round the rows and lines are the frozen evacuation
    /// outcomes; otherwise the rows are the round participants and, for a timer or an
    /// administrator, one line names the end.
    fn send_round_summary(&mut self, world: &World, rounds: &RoundFlow, tick: Tick) {
        if rounds.phase() != RoundPhase::PostRound {
            return;
        }
        let (Some(summary), Some(players)) = (rounds.last_summary(), world.resource::<Players>())
        else {
            return;
        };
        if summary.round != rounds.round() {
            return;
        }
        let recipients: Vec<_> = self
            .streaming_users()
            .into_iter()
            .filter(|(connection, user)| {
                self.connections
                    .get(connection)
                    .is_some_and(|state| state.last_round_end != Some(summary.round))
                    && players.session(user).is_some_and(|session| {
                        session.connection() == *connection
                            && matches!(
                                session.status(),
                                SessionStatus::Connected | SessionStatus::InGame
                            )
                    })
            })
            .map(|(connection, _)| connection)
            .collect();
        if recipients.is_empty() {
            return;
        }

        let connected = |user: &NetUserId| {
            players.session(user).is_some_and(|session| {
                matches!(
                    session.status(),
                    SessionStatus::Connected | SessionStatus::InGame
                )
            })
        };
        let login = |user: &NetUserId| {
            players
                .session(user)
                .map_or("Participant", |session| session.name())
        };
        let evacuation = crucible_rounds::evacuation_snapshot(world)
            .filter(|evacuation| evacuation.round == summary.round);
        let mut text = String::new();
        let rows: Vec<_> = match evacuation {
            Some(evacuation) => evacuation
                .outcomes
                .iter()
                .map(|outcome| {
                    let login = login(&outcome.user);
                    let end = if outcome.evacuated {
                        "evacuated."
                    } else {
                        "stayed behind."
                    };
                    writeln!(text, "{} {end}", crate::lobby::escape_markup(login))
                        .expect("writing to a String");
                    crate::rounds::RoundEndPlayer {
                        entity: world.net_entity(outcome.body),
                        connected: connected(&outcome.user),
                        name: login,
                        login,
                        public_role: &outcome.public_role,
                    }
                })
                .collect(),
            None => {
                text.push_str(match summary.end_reason.source {
                    RoundEndSource::Policy => "The round timer ran out.\n",
                    RoundEndSource::Admin => "An administrator ended the round.\n",
                    RoundEndSource::Rule => "",
                });
                summary
                    .participants
                    .iter()
                    .map(|participant| {
                        let login = login(&participant.player);
                        crate::rounds::RoundEndPlayer {
                            entity: participant
                                .entity
                                .and_then(|entity| world.net_entity(entity)),
                            connected: connected(&participant.player),
                            name: login,
                            login,
                            public_role: &participant.role,
                        }
                    })
                    .collect()
            }
        };
        // Private roles and their objectives are revealed only in this post-round event.
        let reveal =
            crate::rounds::objective_reveal(&summary.objectives, |user| login(user).to_owned());
        if !reveal.is_empty() {
            text.push('\n');
            text.push_str(&reveal);
        }
        let title = match crucible_rounds::active_preset(world) {
            Some("StationEvacuation") => "Station Evacuation",
            Some("StationM2Playtest") => "Station M2 Playtest",
            Some(preset) => preset,
            None => &summary.rule,
        };
        let duration =
            10_000_000 / i64::from(tick_rate(world).max(1)) * i64::from(summary.duration_ticks);
        match crate::rounds::round_end(
            &self.lobby,
            tick,
            summary.round,
            title,
            duration,
            &text,
            &rows,
        ) {
            Ok(message) => {
                for connection in recipients {
                    self.send(connection, message.clone());
                    if let Some(state) = self.connections.get_mut(&connection) {
                        state.last_round_end = Some(summary.round);
                    }
                }
            }
            Err(error) => {
                tracing::error!(target: "crucible_robust", %error, "round result could not be serialized")
            }
        }
    }

    /// Round flow changes → lobby events for everyone in the stream.
    fn round_events(&mut self, world: &World, s: &RoundSnapshot, tick: Tick) {
        let users = self.streaming_users();
        let phase_changed = self.round_view.phase != Some(s.phase);
        if phase_changed && self.round_view.phase.is_some() {
            for (connection, user) in &users {
                self.send_lobby_status(world, s, *connection, user, tick);
                if s.phase == RoundPhase::InRound {
                    self.send_built(*connection, self.lobby.late_join_status(tick, false));
                }
                self.send_station_jobs(*connection, s, tick);
            }
        } else if !phase_changed
            && s.phase == RoundPhase::Lobby
            && self.round_view.countdown.is_some()
            && self.round_view.countdown != s.countdown
            && let Some(countdown) = s.countdown
        {
            // Pause, unpause or start delay (§15.1).
            let start = game_time(countdown.start_tick, tick_rate(world));
            for (connection, _) in &users {
                self.send_built(
                    *connection,
                    self.lobby.lobby_countdown(tick, start, countdown.paused),
                );
            }
        }
        if !phase_changed
            && (s.roles_configured || self.round_view.roles_configured)
            && (self.round_view.stations != s.stations
                || self.round_view.roles_configured != s.roles_configured)
        {
            for (connection, _) in &users {
                self.send_station_jobs(*connection, s, tick);
            }
        }
        self.round_view.roles_configured = s.roles_configured;
        self.round_view.stations.clone_from(&s.stations);
        let info = self.lobby_info_text(s);
        if info != self.round_view.info {
            if !self.round_view.info.is_empty() {
                for (connection, _) in &users {
                    self.send_built(*connection, self.lobby.lobby_info(tick, &info));
                }
            }
            self.round_view.info = info;
        }
        self.round_view.phase = Some(s.phase);
        self.round_view.countdown = s.countdown;
    }

    /// Session status change: a character appeared → `TickerJoinGameEvent`; return to the lobby →
    /// `TickerJoinLobbyEvent` (§13.7, §15.1).
    fn session_events(&mut self, world: &World, s: Option<&RoundSnapshot>, tick: Tick) {
        for (connection, user) in self.streaming_users() {
            let Some(session) = world.resource::<Players>().and_then(|p| p.session(&user)) else {
                continue;
            };
            let in_game = session.status() == SessionStatus::InGame && session.entity().is_some();
            let lobby = session.status() == SessionStatus::Connected;
            let shown = self
                .connections
                .get(&connection)
                .is_some_and(|c| c.in_game_view);
            if in_game && !shown {
                self.send_built(connection, self.lobby.join_game(tick));
                if let Some(conn) = self.connections.get_mut(&connection) {
                    conn.in_game_view = true;
                }
                tracing::info!(target: "crucible_robust", %user, "player entered the round: TickerJoinGameEvent");
            } else if lobby && shown {
                self.enter_lobby(world, s, connection, &user, tick);
                if let Some(conn) = self.connections.get_mut(&connection) {
                    conn.in_game_view = false;
                }
                tracing::info!(target: "crucible_robust", %user, "player returned to the lobby: TickerJoinLobbyEvent");
            }
        }
    }

    /// Console reply to the player (`MsgConCmdAck`, §14.3).
    fn reply(&self, connection: ConnectionId, text: &str) {
        match messages::con_cmd_ack(text) {
            Ok(message) => self.send(connection, message),
            Err(error) => {
                tracing::error!(target: "crucible_robust", %error, "console reply not built");
            }
        }
    }

    /// Server chat message to the player (channel `Server`, §15.3).
    fn server_message(&self, connection: ConnectionId, text: &str) {
        self.send_built(connection, self.lobby.chat(&ChatLine::server(text)));
    }

    /// Command from the registry (`args` are the arguments after the command name).
    fn run_command(
        &mut self,
        world: &mut World,
        rounds: Option<&mut RoundFlow>,
        pending: PendingCommand,
        tick: Tick,
    ) {
        let PendingCommand {
            connection,
            user,
            round,
            call,
        } = pending;
        let Some((_, name)) = self
            .user_of(connection)
            .filter(|(current, _)| current == &user)
        else {
            return;
        };
        if !world
            .resource::<Players>()
            .and_then(|players| players.session(&user))
            .is_some_and(|session| {
                session.connection() == connection
                    && matches!(
                        session.status(),
                        SessionStatus::Connected | SessionStatus::InGame
                    )
            })
        {
            return;
        }
        let command = call.command.name;
        let args = call.args;
        // As in the reference parser: the first element is the command name.
        let args: Vec<String> = std::iter::once(command.to_owned())
            .chain(args.iter().cloned())
            .collect();
        tracing::info!(target: "crucible_robust", %user, command, "client console command");
        match command {
            "roleconsent" => {
                let Some(rounds) = rounds else {
                    return self.reply(connection, "The lobby is not available on this server.");
                };
                if rounds.phase() != RoundPhase::Lobby
                    || !world
                        .resource::<Players>()
                        .and_then(|players| players.session(&user))
                        .is_some_and(|session| {
                            session.connection() == connection
                                && session.status() == SessionStatus::Connected
                        })
                {
                    return self.reply(
                        connection,
                        "You can only choose hidden role volunteering in the lobby.",
                    );
                }
                if world
                    .resource::<crucible_roles::LobbyRoleConsentAvailable>()
                    .is_none()
                {
                    return self.reply(connection, "Hidden role volunteering is unavailable.");
                }
                let enabled = match args.as_slice() {
                    [_, value] if value.eq_ignore_ascii_case("true") => true,
                    [_, value] if value.eq_ignore_ascii_case("false") => false,
                    _ => return self.reply(connection, "Usage: roleconsent <true|false>"),
                };
                let mut event = crucible_roles::LobbyRoleConsentChanged {
                    user,
                    connection,
                    enabled,
                    accepted: false,
                };
                world.raise_broadcast(&mut event);
                if !event.accepted {
                    return self.reply(connection, "Hidden role volunteering is unavailable.");
                }
                self.reply(
                    connection,
                    if enabled {
                        "You volunteered for a hidden role next round."
                    } else {
                        "You withdrew your hidden role volunteering."
                    },
                );
            }
            "toggleready" => {
                let Some(rounds) = rounds else {
                    return self.reply(connection, "The lobby is not available on this server.");
                };
                if args.len() != 2 {
                    return self.reply(connection, "Usage: toggleready <true|false>");
                }
                let ready = match args[1].to_ascii_lowercase().as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return self.reply(connection, "toggleready: expected true or false."),
                };
                if rounds.phase() != RoundPhase::Lobby {
                    return self.reply(connection, "You can only toggle ready in the lobby.");
                }
                rounds.set_manual_ready(user.clone(), ready);
                record_admission(world, &user, || Admission::Ready { ready });
                tracing::info!(target: "crucible_robust", %user, ready, "ready in the lobby");
                let s = self.round_snapshot(world, rounds);
                self.send_lobby_status(world, &s, connection, &user, tick);
            }
            "joingame" => {
                let Some(rounds) = rounds else {
                    return self.reply(connection, "The lobby is not available on this server.");
                };
                if args.len() != 3 {
                    return self.reply(connection, "Usage: joingame <job> <station>");
                }
                if rounds.phase() != RoundPhase::InRound || round != Some(rounds.round()) {
                    return self.reply(connection, "Round has not started.");
                }
                if !crate::roles::hubs(world).is_empty() {
                    return self.reply(connection, "The requested station is no longer available.");
                }
                match rounds.late_join(world, &user) {
                    Ok(entity) => {
                        tracing::info!(target: "crucible_robust", %user, ?entity, "late join");
                    }
                    Err(error) => {
                        self.reply(connection, &format!("Cannot join the round: {error}."))
                    }
                }
            }
            "ooc" => {
                let shown = world
                    .resource::<Players>()
                    .and_then(|players| players.session(&user))
                    .map(|session| session.presentation_name());
                self.ooc(
                    connection,
                    &user,
                    &name,
                    shown.as_deref().unwrap_or(&name),
                    &args[1..],
                );
            }
            "say" | "whisper" | "me" | "looc" => self.reply(
                connection,
                &format!("'{command}' is not supported on this server yet (only OOC chat)."),
            ),
            other => self.reply(connection, &format!("Unknown command: '{other}'")),
        }
    }

    /// OOC (§15.3): empty does nothing; longer than the limit is a server message to the sender; beyond the
    /// rate limit is silent; otherwise to all channels that completed the handshake.
    fn ooc(
        &mut self,
        connection: ConnectionId,
        user: &NetUserId,
        name: &str,
        shown: &str,
        args: &[String],
    ) {
        let text = args.join(" ");
        let text = match validate_ooc_text(&text) {
            Ok(text) => text,
            Err(OocTextError::Empty) => return,
            Err(OocTextError::TooLong) => {
                return self.server_message(
                    connection,
                    &format!("Your message exceeds the {MAX_CHAT_LENGTH} character limit."),
                );
            }
        };
        if let Some(conn) = self.connections.get_mut(&connection)
            && !record_chat_time(&mut conn.chat_times, Instant::now())
        {
            tracing::debug!(target: "crucible_robust", %user, "OOC beyond the rate limit");
            return;
        }
        tracing::info!(target: "crucible_robust", %user, name, text, "OOC");
        self.broadcast_ooc(user, shown, text);
    }

    fn send_agent_ooc(&mut self, world: &mut World) {
        let requests = world
            .resource_mut::<AgentOocQueue>()
            .map(AgentOocQueue::drain)
            .unwrap_or_default();
        if requests.is_empty() {
            return;
        }

        let now = Instant::now();
        self.stream.agent_chat_times.retain(|_, times| {
            expire_chat_times(times, now);
            !times.is_empty()
        });
        for request in requests {
            let Some(name) = current_agent_author(world, &request) else {
                continue;
            };
            let key = (request.user.clone(), request.connection);
            let times = self.stream.agent_chat_times.entry(key).or_default();
            if !record_chat_time(times, now) {
                continue;
            }
            tracing::debug!(target: "crucible_robust", user = %request.user, "agent OOC");
            self.broadcast_ooc(&request.user, &name, &request.text);
        }
    }

    fn broadcast_ooc(&mut self, user: &NetUserId, name: &str, text: &str) {
        let next = self.stream.chat_keys.len() as i32 + 1;
        let key = *self.stream.chat_keys.entry(user.clone()).or_insert(next);
        let line = ChatLine::ooc(&escape_markup(name), text, key);
        let message = match self.lobby.chat(&line) {
            Ok(m) => m,
            Err(error) => {
                tracing::error!(target: "crucible_robust", %error, "OOC not built");
                return;
            }
        };
        let mut targets: Vec<ConnectionId> = self
            .connections
            .iter()
            .filter(|(_, c)| matches!(c.phase, Phase::Connecting | Phase::Connected) && !c.dropping)
            .map(|(id, _)| *id)
            .collect();
        targets.sort();
        for target in targets {
            self.send(target, message.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ooc_rate_uses_the_existing_inclusive_window() {
        let now = Instant::now();
        let mut times = VecDeque::new();
        for _ in 0..CHAT_RATE_COUNT {
            assert!(record_chat_time(&mut times, now));
        }
        assert!(!record_chat_time(&mut times, now + CHAT_RATE_PERIOD));
        assert!(record_chat_time(
            &mut times,
            now + CHAT_RATE_PERIOD + Duration::from_nanos(1)
        ));
        assert_eq!(times.len(), 1);
    }
}
