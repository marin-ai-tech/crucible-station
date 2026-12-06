//! Starts the CWP adapter on top of the regular simulation and player sessions.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use crucible_comms::CommsEvent;
use crucible_cwp::endpoint::{EndpointConfig, EndpointEvent, PeerId, SendError, ServerEndpoint};
use crucible_cwp::negotiation::{Negotiator, Version};
use crucible_cwp::record::Value;
use crucible_cwp::snapshot::SnapshotLimits;
use crucible_cwp::transport::QueueError;
use crucible_cwp_state::map_grid::stream::GridStreamSender;
use crucible_cwp_state::map_grid::{TileCatalogue, catalogue_feature};
use crucible_cwp_state::station_crew::{CREW_TASK, check_crew_task_layout};
use crucible_cwp_state::station_device::{
    STATION_DEVICE_EXTENSION, WINDOW_REFUSED, WindowRefusedRecord, WindowRequest,
    reason as device_reason, short_name,
};
use crucible_cwp_state::station_hud::{
    BRIEFING, Briefing, CHAT_LINE, CHAT_SEND, ChatSend, endpoint_schema,
};
use crucible_cwp_state::station_interact::{
    ACTIONS, ActionsReply, EXAMINE_LINES, ExamineReply, FEEDBACK, FeedbackRecord, Intent, Query,
    STATION_INTERACT_EXTENSION, reason as refusal,
};
use crucible_cwp_state::station_lobby::{
    JOB_LIST, JOB_REQUEST, JOB_RESULT, JobOutcome, JobRequest, JobResult, check_lobby_layout,
    reason,
};
use crucible_cwp_state::station_round::{ROUND_STATE, check_round_layout};
use crucible_cwp_state::{
    ClientMessage, FrameDisposition, QueueUpdateError, SessionCodec, SessionError, SnapshotHistory,
    StateSession,
};
use crucible_ecs::{Tick, World};
use crucible_ext::ServerRuntime;
use crucible_loop::{RoundFlow, RoundPhase, SimTime};
use crucible_map::TileDefinitions;
use crucible_physics::ecs::{
    MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP, Physics, WALK, physics_state,
};
use crucible_players::{ConnectionId, DisconnectReason, NetUserId, PlayerManager, Players};
use crucible_replication::{
    ButtonState, InputCommand, InputPayload, OutgoingUpdates, PlayerInput, Replication,
    ReplicationState, enable_map_grid_epochs,
};

use crate::{Args, Console, run_loop};

const INPUT_PER_TICK: u8 = 16;
/// `station.interact` queries (actions, examine) a peer may ask per tick.
const QUERIES_PER_TICK: u8 = 4;
const COMMAND: &str = "core.Command";
const SNAPSHOT_LIMITS: SnapshotLimits = SnapshotLimits {
    bytes: 128 * 1024,
    entities: 4096,
    components_per_entity: 64,
    field_bytes: 16 * 1024,
};

pub(super) fn run(
    args: &Args,
    runtime: &mut ServerRuntime,
    console: &mut Console,
) -> Result<(), String> {
    let mut grid = args
        .cwp_map_grid
        .then(|| GridCatalogue::capture(runtime.world()))
        .transpose()?;
    // `station.hud`, `station.crew` and `station.lobby` are always offered as optional extensions;
    // core and grid IDs are unchanged.
    let (schema, assignments) =
        endpoint_schema(grid.is_some()).map_err(|error| error.to_string())?;
    check_crew_task_layout(&schema, &assignments).map_err(|error| error.to_string())?;
    check_lobby_layout(&schema, &assignments).map_err(|error| error.to_string())?;
    check_round_layout(&schema, &assignments).map_err(|error| error.to_string())?;
    let jobs = crate::cwp_lobby::JobChoice::new(&args.extension);
    // Duties are checked before the listener opens: a job without a duty stops the start.
    let mut crew = crate::cwp_crew::CrewTasks::load(runtime.world(), &args.extension)?;
    let mut features = BTreeSet::from([
        "core.bitpack".to_owned(),
        "core.delta".to_owned(),
        "core.small-delta".to_owned(),
    ]);
    if let Some(grid) = &grid {
        features.insert(catalogue_feature(&grid.wire).map_err(|error| error.to_string())?);
    }
    let required = BTreeSet::from(["core.bitpack".to_owned()]);
    let tick_rate = runtime
        .world()
        .resource::<SimTime>()
        .ok_or("no simulation time")?
        .tick_rate();
    let tick_rate =
        u16::try_from(tick_rate).map_err(|_| "the tick rate is out of the CWP range")?;
    let negotiator = Negotiator {
        version: Version { major: 1, minor: 2 },
        features: &features,
        required_features: &required,
        schema: &schema,
        assignments: &assignments,
    };
    let config = EndpointConfig {
        max_peers: args.config.max_connections,
        handshake_timeout_ms: millis(args.config.handshake_timeout),
        idle_timeout_ms: millis(args.config.connection_timeout),
        tick_rate,
        ..EndpointConfig::default()
    };
    let mut endpoint = ServerEndpoint::bind(args.config.bind, negotiator, config)
        .map_err(|error| format!("starting CWP: {error}"))?;
    let address = endpoint.local_addr().map_err(|error| error.to_string())?;
    let model = runtime
        .world()
        .resource::<ReplicationState>()
        .cloned()
        .ok_or("the extension has no neutral replication")?;
    let registry = runtime.world().registry();
    if grid.is_some() && !enable_map_grid_epochs(model.lock().components_mut()) {
        return Err("the extension has no neutral MapGrid serializer".into());
    }
    if registry.by_type::<Physics>().is_some() {
        let mut replication = model.lock();
        if !replication
            .components()
            .names()
            .any(|name| name == "Physics")
        {
            replication
                .components_mut()
                .register_networked::<Physics>(registry, physics_state)
                .map_err(|error| format!("registering physics for CWP: {error}"))?;
        }
    }
    // Neutral HUD serializers are protocol-independent; Robust registers them in its own order.
    crucible_core_states::register_hud_states(model.lock().components_mut(), registry);
    let mut hud_tick = None;
    let mut peers: HashMap<PeerId, PeerSession<'_>> = HashMap::new();
    let clock = Instant::now();
    let mut stats = crate::cwp_grid::CwpStats::from_env(runtime);
    tracing::info!(extension = %args.extension, %address, "CWP server ready");

    let result = run_loop(runtime, console, |world, rounds| {
        let pass_started = Instant::now();
        let mut ticked = false;
        if grid
            .as_mut()
            .is_some_and(|grid| grid.invalidate_if_changed(world))
        {
            tracing::warn!(
                "CWP MapGrid tile catalogue changed, restart required for new grid sessions"
            );
            peers.retain(|&peer, session| {
                if session.codec.uses_map_grid() || session.grid_stream.is_some() {
                    leave(world, rounds, peer, session);
                    disconnect(&mut endpoint, peer);
                    false
                } else {
                    true
                }
            });
        }
        let mut events = Vec::new();
        endpoint
            .poll(millis(clock.elapsed()), |event| events.push(event))
            .map_err(|error| format!("CWP socket: {error}"))?;
        for event in events {
            match event {
                EndpointEvent::Ready { peer, client_name } => {
                    let Some(capabilities) = endpoint.capabilities(peer) else {
                        continue;
                    };
                    // Only a peer that accepted the exact `station.crew` layout gets crew tasks.
                    let crew_task = capabilities
                        .optional_extensions()
                        .permits_type(&schema, CREW_TASK);
                    // Only a peer that accepted the exact `station.lobby` layout chooses its job.
                    let lobby = capabilities
                        .optional_extensions()
                        .permits_type(&schema, JOB_REQUEST);
                    let codec = match SessionCodec::new_for_peer(
                        &schema,
                        &assignments,
                        SNAPSHOT_LIMITS,
                        capabilities,
                        grid.as_ref().map(|grid| &grid.wire),
                    ) {
                        Ok(codec)
                            if grid.as_ref().is_none_or(|grid| grid.valid)
                                || !(codec.uses_map_grid() || codec.grid_stream().is_some()) =>
                        {
                            codec
                        }
                        Ok(_) => {
                            tracing::warn!(
                                ?peer,
                                "CWP MapGrid peer refused after tile catalogue change"
                            );
                            disconnect(&mut endpoint, peer);
                            continue;
                        }
                        Err(error) => {
                            tracing::warn!(?peer, %error, "CWP peer codec configuration rejected");
                            disconnect(&mut endpoint, peer);
                            continue;
                        }
                    };
                    if let Some(session) =
                        join(world, rounds, peer, &client_name, codec, crew_task, lobby)
                    {
                        peers.insert(peer, session);
                    } else {
                        disconnect(&mut endpoint, peer);
                    }
                }
                EndpointEvent::Message { peer, message } => {
                    if let Some(session) = peers.get_mut(&peer) {
                        let mut model = model.lock();
                        match session.state.receive(
                            message.channel,
                            &message.bytes,
                            &session.codec,
                            &mut model,
                        ) {
                            Ok(ClientMessage::Other(message))
                                if message.descriptor.full_name == COMMAND =>
                            {
                                session.move_player(
                                    &message.values,
                                    world.current_tick(),
                                    &mut model,
                                );
                            }
                            Ok(ClientMessage::Other(message))
                                if message.descriptor.full_name == CHAT_SEND =>
                            {
                                drop(model);
                                if session.codec.station_hud().is_some() {
                                    receive_chat(
                                        world,
                                        session.state.user(),
                                        connection_id(peer),
                                        &message.values,
                                    );
                                }
                            }
                            Ok(ClientMessage::Other(message))
                                if message
                                    .descriptor
                                    .full_name
                                    .strip_prefix(STATION_INTERACT_EXTENSION)
                                    .is_some_and(|name| name.starts_with('.')) =>
                            {
                                drop(model);
                                if session.codec.station_interact().is_some() {
                                    receive_interact(
                                        world,
                                        &mut endpoint,
                                        peer,
                                        session,
                                        &message.descriptor.full_name,
                                        &message.values,
                                    );
                                }
                            }
                            Ok(ClientMessage::Other(message))
                                if message
                                    .descriptor
                                    .full_name
                                    .strip_prefix(STATION_DEVICE_EXTENSION)
                                    .is_some_and(|name| name.starts_with('.')) =>
                            {
                                drop(model);
                                if session.codec.station_device().is_some() {
                                    receive_device(
                                        world,
                                        &mut endpoint,
                                        peer,
                                        session,
                                        &message.descriptor.full_name,
                                        &message.values,
                                    );
                                }
                            }
                            Ok(ClientMessage::Other(message))
                                if message.descriptor.full_name == JOB_REQUEST =>
                            {
                                drop(model);
                                if let Some(lobby) = session.lobby.as_mut() {
                                    let user = session.state.user().clone();
                                    let answer = match JobRequest::decode(&message.values) {
                                        Ok(request) => {
                                            jobs.request(world, rounds, &user, &request.role, lobby)
                                        }
                                        Err(error) => {
                                            tracing::debug!(%user, %error, "CWP job request rejected");
                                            JobResult {
                                                outcome: JobOutcome::Refused,
                                                reason: reason::INVALID.to_owned(),
                                                ..JobResult::default()
                                            }
                                        }
                                    };
                                    tracing::info!(%user, requested = %answer.requested,
                                        role = %answer.role, outcome = ?answer.outcome,
                                        reason = %answer.reason, "CWP job request");
                                    send_message(
                                        &mut endpoint,
                                        peer,
                                        &session.codec,
                                        JOB_RESULT,
                                        &answer.values(),
                                    );
                                }
                            }
                            // A full-state request also restarts the grid stream: every visible
                            // grid is reset on the next sync.
                            Ok(ClientMessage::FullStateRequested { .. }) => {
                                if let Some(stream) = session.grid_stream.as_mut() {
                                    stream.reset();
                                }
                            }
                            Err(error) => tracing::debug!(%error, "CWP message rejected"),
                            _ => {}
                        }
                    }
                }
                EndpointEvent::Closed { peer, .. } => {
                    if let Some(session) = peers.remove(&peer) {
                        leave(world, rounds, peer, &session);
                    }
                }
            }
        }

        // Comms deliveries and character info are drained once per tick for every peer, so the
        // queues cannot fill. Only peers with `station.hud` receive chat lines and briefings;
        // only peers with `station.crew` receive crew tasks.
        if hud_tick != Some(world.current_tick()) {
            hud_tick = Some(world.current_tick());
            if let Some(crew) = crew.as_mut() {
                crew.refresh(world);
            }
            send_hud_messages(world, &mut endpoint, &mut peers, crew.as_ref());
            send_lobby_messages(world, rounds, &mut endpoint, &mut peers, &jobs);
            send_round_messages(world, rounds, &mut endpoint, &mut peers);
        }

        let updates = world
            .resource_mut::<OutgoingUpdates>()
            .map(OutgoingUpdates::drain)
            .unwrap_or_default();
        ticked |= !updates.is_empty();
        for update in updates {
            if !update.matches_live_assignment(world) {
                continue;
            }
            let Some((&peer, session)) = peers
                .iter_mut()
                .find(|(_, session)| session.state.user() == &update.user)
            else {
                continue;
            };
            let codec = &session.codec;
            let body = world
                .resource::<Players>()
                .and_then(|players| players.session(&update.user))
                .and_then(|session| session.entity());
            let controlled = body
                .and_then(|entity| world.net_entity(entity))
                .map_or(0, |entity| entity.raw());
            if controlled != session.controlled {
                let message = codec
                    .messages()
                    .encode(
                        "core.Controlled",
                        &[
                            Value::Unsigned(update.frame.to_tick.0.into()),
                            Value::Unsigned(controlled.into()),
                        ],
                    )
                    .map_err(|error| format!("assigning a CWP character: {error:?}"))?;
                if endpoint
                    .send(peer, message.channel, &message.payload)
                    .is_ok()
                {
                    session.controlled = controlled;
                }
            }
            let hud = codec.station_hud();
            let interact = codec.station_interact();
            let devices = codec.station_world();
            let windows = codec.station_device();
            // The window lease is checked once per frame; its record goes only to the owner.
            let window = if windows.is_some() {
                if let Some(record) = session.window.refresh(world, &update.user) {
                    tracing::info!(user = %update.user, reason = %record.reason,
                        text = %record.text, "CWP device window refused");
                    send_message(&mut endpoint, peer, codec, WINDOW_REFUSED, &record.values());
                }
                session.window.window(world)
            } else {
                None
            };
            // Addressed action results of this frame, once per event sequence.
            if interact.is_some() {
                let (records, last) =
                    crate::cwp_interact::feedback(&update.events, session.last_event);
                session.last_event = last;
                for record in records {
                    tracing::info!(user = %update.user, key = %record.key, text = %record.text,
                        "CWP interaction feedback");
                    send_message(&mut endpoint, peer, codec, FEEDBACK, &record.values());
                }
            }
            // Owner-only records: only the entity this session controls, only in its snapshot.
            let owner = hud
                .and(body)
                .and_then(|body| crate::cwp_hud::owner_hud(world, body));
            let owner_interact = interact
                .and(body)
                .and_then(|body| crate::cwp_interact::owner_interact(world, body));
            let credential = devices.and(body).and_then(|body| {
                Some((
                    world.net_entity(body)?.raw(),
                    crate::cwp_world::credential(world, body),
                ))
            });
            let stream = codec.grid_stream().zip(session.grid_stream.as_ref());
            let mut visible = crate::cwp_grid::Visible::new();
            let mut snapshot_bytes = 0;
            let queued = session.state.queue_update_with(
                &update,
                codec,
                &mut model.lock(),
                |snapshot| {
                    if let Some(hud) = hud {
                        hud.overlay(
                            snapshot,
                            |entity| crate::cwp_hud::appearance(world, entity),
                            owner.as_ref(),
                        );
                    }
                    if let Some(interact) = interact {
                        interact.overlay(snapshot, owner_interact.as_ref());
                    }
                    if let Some(devices) = devices {
                        devices.overlay(
                            snapshot,
                            |entity| crate::cwp_world::door(world, body, entity),
                            |entity| crate::cwp_world::panel(world, entity),
                            credential.as_ref().map(|(entity, card)| (*entity, card)),
                        );
                    }
                    if let Some(windows) = windows {
                        windows.overlay(
                            snapshot,
                            window.as_ref().map(|(entity, window)| (*entity, window)),
                        );
                    }
                    // grid.chunks 2.0: manifests of the grids already streamed, and the
                    // entities whose grids the following sync streams.
                    if let Some((grid_codec, sender)) = stream {
                        grid_codec.overlay(snapshot, sender);
                        visible.extend(snapshot.entities.keys().copied());
                    }
                },
                |message| {
                    snapshot_bytes = message.payload.len();
                    endpoint.send(peer, message.channel, &message.payload)
                },
            );
            if let Some(stats) = stats.as_mut()
                && matches!(queued, Ok(FrameDisposition::Queued))
            {
                stats.bytes(crate::cwp_grid::Traffic::Snapshot, snapshot_bytes);
            }
            if matches!(queued, Ok(FrameDisposition::Queued))
                && let (Some(catalogue), Some(sender)) =
                    (grid.as_ref(), session.grid_stream.as_mut())
            {
                let visible: Vec<u32> = visible.into_iter().collect();
                let sources = crate::cwp_grid::grid_sources(world, &visible, sender);
                let mut grid_bytes = 0;
                let synced = sender.sync(
                    world.current_tick().0,
                    &sources,
                    &catalogue.wire,
                    |name, values| match codec.messages().encode(name, values) {
                        Ok(message) => {
                            let sent = endpoint
                                .send(peer, message.channel, &message.payload)
                                .is_ok();
                            if sent {
                                grid_bytes += message.payload.len();
                            }
                            sent
                        }
                        Err(error) => {
                            tracing::warn!(?peer, name, ?error, "CWP grid message not encoded");
                            false
                        }
                    },
                );
                if let Some(stats) = stats.as_mut() {
                    stats.bytes(crate::cwp_grid::Traffic::Grid, grid_bytes);
                }
                match synced {
                    Ok(report) => {
                        if let Some(join) = session.grid_join.as_mut() {
                            join.batches += report.batches;
                            join.bytes += grid_bytes;
                            if report.complete && !join.reported && !sources.is_empty() {
                                join.reported = true;
                                tracing::info!(
                                    ?peer,
                                    grids = sources.len(),
                                    chunks = sources.iter().map(|s| s.keys.len()).sum::<usize>(),
                                    batches = join.batches,
                                    bytes = join.bytes,
                                    after_ms = join.ready.elapsed().as_millis() as u64,
                                    "CWP grid stream complete"
                                );
                            }
                        }
                    }
                    Err(error) => {
                        // Fail closed: a grid the stream cannot describe ends the session.
                        tracing::warn!(?peer, %error, "CWP grid stream peer disconnected");
                        if let Some(session) = peers.remove(&peer) {
                            leave(world, rounds, peer, &session);
                        }
                        disconnect(&mut endpoint, peer);
                        continue;
                    }
                }
            }
            if let Err(error) = queued {
                if codec.uses_map_grid() && terminal_snapshot_error(&error) {
                    tracing::warn!(?peer, tick = update.frame.to_tick.0, %error,
                        "CWP MapGrid peer disconnected after invalid snapshot");
                    if let Some(session) = peers.remove(&peer) {
                        leave(world, rounds, peer, &session);
                    }
                    disconnect(&mut endpoint, peer);
                } else {
                    tracing::debug!(%error, "CWP snapshot rejected");
                }
            }
        }
        if let Some(stats) = stats.as_mut() {
            stats.pass(pass_started.elapsed(), ticked, peers.len());
        }
        Ok(())
    });

    let (world, rounds) = runtime.world_and_rounds();
    for (peer, session) in peers {
        leave(world, rounds, peer, &session);
        disconnect(&mut endpoint, peer);
    }
    result
}

fn disconnect(endpoint: &mut ServerEndpoint<'_>, peer: PeerId) {
    if let Err(error) = endpoint.disconnect(peer) {
        tracing::debug!(%error, "failed to send CWP Disconnect");
    }
}

fn terminal_snapshot_error(error: &QueueUpdateError<SendError>) -> bool {
    matches!(
        error,
        QueueUpdateError::Session(
            SessionError::Projection(_) | SessionError::Snapshot(_) | SessionError::Message(_)
        ) | QueueUpdateError::Enqueue(SendError::Queue(QueueError::MessageTooLarge))
    )
}

struct GridCatalogue {
    definitions: TileDefinitions,
    wire: TileCatalogue,
    valid: bool,
}

impl GridCatalogue {
    fn capture(world: &World) -> Result<Self, String> {
        let definitions = world
            .resource::<TileDefinitions>()
            .ok_or("the extension has no tile catalog for CWP")?;
        let wire = definitions
            .iter()
            .map(|(id, name)| {
                let id =
                    u32::try_from(id).map_err(|_| format!("tile number {name} is negative"))?;
                Ok((id, name.to_owned()))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            definitions: definitions.clone(),
            wire,
            valid: true,
        })
    }

    fn invalidate_if_changed(&mut self, world: &World) -> bool {
        if self.valid && world.resource::<TileDefinitions>() != Some(&self.definitions) {
            // A restored table cannot prove that grids were untouched during disagreement.
            self.valid = false;
            return true;
        }
        false
    }
}

struct PeerSession<'schema> {
    state: StateSession,
    codec: SessionCodec<'schema>,
    /// Last `station.hud.Briefing` queued for this session.
    briefing: Option<Briefing>,
    /// The peer accepted `station.crew` 1.0.
    crew: bool,
    /// Key and args of the last `station.crew.CrewTask` queued for this session.
    crew_task: Option<crate::cwp_crew::CrewTaskChoice>,
    /// The peer accepted `station.lobby` 1.0: it chooses its job.
    lobby: Option<crate::cwp_lobby::LobbyPeer>,
    /// The peer accepted `station.round` 1.0: round state and results.
    round: Option<crate::cwp_round_results::RoundPeer>,
    /// The peer accepted `grid.chunks` 2.0: what its reliable grid stream already carries.
    grid_stream: Option<GridStreamSender>,
    /// Time from Ready until the grid stream first held every visible grid.
    grid_join: Option<crate::cwp_grid::GridJoin>,
    controlled: u32,
    /// Last accepted sequence of `core.Command` and `station.interact` intents (one counter).
    last_command: u32,
    receive_tick: Tick,
    commands_this_tick: u8,
    queries_this_tick: u8,
    /// Sequence of the last outgoing event scanned for `station.interact.Feedback`.
    last_event: u64,
    /// The `station.device` window lease of the controlled entity.
    window: crate::cwp_device::OwnerWindow,
}

/// Whether a command or intent with `sequence` is taken on `tick`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Admission {
    Accepted,
    /// A repeated or older sequence: ignored without an answer.
    Stale,
    /// Over [`INPUT_PER_TICK`] on this tick.
    RateLimited,
}

impl PeerSession<'_> {
    fn move_player(&mut self, values: &[Value], tick: Tick, replication: &mut Replication) {
        let Some(input) = decode_command(values, tick) else {
            return;
        };
        if self.admit(input.sequence, tick) == Admission::Accepted {
            replication.receive_input(self.state.user(), input);
        }
    }

    /// Movement and intents share the sequence counter and the per-tick input rate.
    fn admit(&mut self, sequence: u32, tick: Tick) -> Admission {
        if sequence <= self.last_command {
            return Admission::Stale;
        }
        self.roll(tick);
        if self.commands_this_tick >= INPUT_PER_TICK {
            return Admission::RateLimited;
        }
        self.commands_this_tick += 1;
        self.last_command = sequence;
        Admission::Accepted
    }

    fn admit_query(&mut self, tick: Tick) -> bool {
        self.roll(tick);
        if self.queries_this_tick >= QUERIES_PER_TICK {
            return false;
        }
        self.queries_this_tick += 1;
        true
    }

    fn roll(&mut self, tick: Tick) {
        if self.receive_tick != tick {
            self.receive_tick = tick;
            self.commands_this_tick = 0;
            self.queries_this_tick = 0;
        }
    }
}

/// A `station.interact` message of a peer that negotiated the extension: an intent becomes the
/// controlled entity's input ([`crate::cwp_interact::receive_intent`]), a query is answered at
/// once; refusals are answered with `Feedback`, stale sequences are ignored.
fn receive_interact(
    world: &mut World,
    endpoint: &mut ServerEndpoint<'_>,
    peer: PeerId,
    session: &mut PeerSession<'_>,
    name: &str,
    values: &[Value],
) {
    let user = session.state.user().clone();
    let tick = world.current_tick();
    let refuse =
        |endpoint: &mut ServerEndpoint<'_>, session: &PeerSession<'_>, record: FeedbackRecord| {
            tracing::info!(%user, message = name, key = %record.key, "CWP intent refused");
            send_message(endpoint, peer, &session.codec, FEEDBACK, &record.values());
        };
    match (Intent::decode(name, values), Query::decode(name, values)) {
        (Ok(Some(intent)), _) => {
            let target = intent.kind.references().first().copied().unwrap_or(0);
            match session.admit(intent.sequence, tick) {
                Admission::Stale => return,
                Admission::RateLimited => {
                    let record = FeedbackRecord::refused(target, refusal::TOO_FAST);
                    refuse(endpoint, session, record);
                    return;
                }
                Admission::Accepted => {}
            }
            let summary = format!("{:?}", intent.kind);
            match crate::cwp_interact::receive_intent(world, &user, connection_id(peer), intent) {
                Ok(()) => tracing::info!(%user, intent = %summary, "CWP intent queued"),
                Err(refusal) => refuse(endpoint, session, refusal.feedback(target)),
            }
        }
        (_, Ok(Some(query))) => {
            let connection = connection_id(peer);
            let refused = !session.admit_query(tick);
            match query {
                Query::Actions { target } => {
                    let reply = if refused {
                        ActionsReply::refused(target, refusal::TOO_FAST)
                    } else {
                        crate::cwp_interact::actions(world, &user, connection, target)
                    };
                    tracing::info!(%user, target, reason = %reply.reason,
                        actions = reply.actions.len(), "CWP actions query");
                    send_message(endpoint, peer, &session.codec, ACTIONS, &reply.values());
                }
                Query::Examine { target } => {
                    let reply = if refused {
                        ExamineReply::refused(target, refusal::TOO_FAST)
                    } else {
                        crate::cwp_interact::examine_lines(world, &user, connection, target)
                    };
                    tracing::info!(%user, target, reason = %reply.reason, "CWP examine query");
                    send_message(
                        endpoint,
                        peer,
                        &session.codec,
                        EXAMINE_LINES,
                        &reply.values(),
                    );
                }
            }
        }
        (Err(error), _) | (_, Err(error)) => {
            tracing::debug!(%user, %error, "CWP intent rejected");
            refuse(
                endpoint,
                session,
                FeedbackRecord::refused(0, refusal::INVALID),
            );
        }
        // Server-to-client messages sent by a client are ignored.
        (Ok(None), Ok(None)) => {}
    }
}

/// A `station.device` request of a peer that negotiated the extension. It shares the sequence
/// counter and the per-tick rate of `core.Command` and the `station.interact` intents: a repeated
/// or older sequence is ignored, so a retried request never runs twice. A refused request is
/// answered with `WindowRefused`.
fn receive_device(
    world: &mut World,
    endpoint: &mut ServerEndpoint<'_>,
    peer: PeerId,
    session: &mut PeerSession<'_>,
    name: &str,
    values: &[Value],
) {
    let user = session.state.user().clone();
    let refuse = |endpoint: &mut ServerEndpoint<'_>,
                  session: &PeerSession<'_>,
                  record: WindowRefusedRecord| {
        tracing::info!(%user, request = %record.request, reason = %record.reason,
                text = %record.text, "CWP device request refused");
        send_message(
            endpoint,
            peer,
            &session.codec,
            WINDOW_REFUSED,
            &record.values(),
        );
    };
    let request = match WindowRequest::decode(name, values) {
        Ok(Some(request)) => request,
        // `WindowRefused` sent by a client is ignored.
        Ok(None) => return,
        Err(error) => {
            tracing::debug!(%user, %error, "CWP device request rejected");
            let target = match values.get(2) {
                Some(Value::Unsigned(target)) => u32::try_from(*target).unwrap_or(0),
                _ => 0,
            };
            let record = WindowRefusedRecord::new(target, short_name(name), device_reason::INVALID);
            refuse(endpoint, session, record);
            return;
        }
    };
    let request_name = request.kind.request_name();
    match session.admit(request.sequence, world.current_tick()) {
        Admission::Stale => return,
        Admission::RateLimited => {
            let record =
                WindowRefusedRecord::new(request.target, request_name, device_reason::TOO_FAST);
            refuse(endpoint, session, record);
            return;
        }
        Admission::Accepted => {}
    }
    let connection = connection_id(peer);
    match session.window.receive(world, &user, connection, &request) {
        Ok(()) => tracing::info!(%user, request = request_name, target = request.target,
            "CWP device request accepted"),
        Err(refusal) => refuse(
            endpoint,
            session,
            refusal.record(request.target, request_name),
        ),
    }
}

fn join<'schema>(
    world: &mut World,
    rounds: &mut RoundFlow,
    peer: PeerId,
    name: &str,
    codec: SessionCodec<'schema>,
    crew: bool,
    lobby: bool,
) -> Option<PeerSession<'schema>> {
    let now = simulation_time(world);
    let user = NetUserId::new(format!("cwp:{}:{}", peer.address, peer.connection));
    let connection = connection_id(peer);
    let outcome = PlayerManager::begin_connect(world, &user, name, connection, now);
    debug_assert!(outcome.replaced.is_none());
    let admitted = PlayerManager::finish_connect(world, &user).is_ok()
        && match rounds.phase() {
            // A peer with `station.lobby` waits for its job request; it stays ready, so it also
            // takes part in the next round if it never joins this one.
            RoundPhase::InRound if lobby => {
                rounds.set_ready(user.clone(), true);
                true
            }
            RoundPhase::InRound => rounds.late_join(world, &user).is_ok(),
            _ => {
                rounds.set_ready(user.clone(), true);
                true
            }
        };
    if !admitted {
        PlayerManager::disconnect(
            world,
            &user,
            connection,
            DisconnectReason::ConnectionLost,
            now,
        );
        return None;
    }
    let streams_grid = codec.grid_stream().is_some();
    let round = codec.station_round();
    tracing::info!(%user, grid = if streams_grid { "2.0" } else if codec.uses_map_grid() { "1.0" } else { "none" },
        "CWP client joined");
    Some(PeerSession {
        state: StateSession::new(user, SnapshotHistory::default()),
        codec,
        briefing: None,
        crew,
        crew_task: None,
        lobby: lobby.then(crate::cwp_lobby::LobbyPeer::default),
        round: round.then(crate::cwp_round_results::RoundPeer::default),
        grid_stream: streams_grid.then(GridStreamSender::default),
        grid_join: streams_grid.then(crate::cwp_grid::GridJoin::new),
        controlled: 0,
        last_command: 0,
        receive_tick: Tick::ZERO,
        commands_this_tick: 0,
        queries_this_tick: 0,
        last_event: 0,
        window: crate::cwp_device::OwnerWindow::default(),
    })
}

fn leave(world: &mut World, rounds: &mut RoundFlow, peer: PeerId, session: &PeerSession<'_>) {
    let now = simulation_time(world);
    let user = session.state.user();
    session.window.clone().close(world);
    rounds.remove_player(user.clone());
    if session.lobby.is_some() {
        crucible_roles::set_preferences(world, user, Default::default());
    }
    PlayerManager::disconnect(
        world,
        user,
        connection_id(peer),
        DisconnectReason::ConnectionLost,
        now,
    );
}

/// `station.hud.ChatSend` as ordinary comms input of the controlled entity. Before the session
/// controls an entity nothing is enqueued.
fn receive_chat(world: &mut World, user: &NetUserId, connection: ConnectionId, values: &[Value]) {
    let send = match ChatSend::decode(values) {
        Ok(send) => send,
        Err(error) => {
            tracing::debug!(%user, %error, "CWP chat rejected");
            return;
        }
    };
    match crate::cwp_hud::chat_request(world, user, connection, send) {
        Ok(request) => {
            if let Err(reason) = crucible_comms::enqueue(world, request) {
                tracing::debug!(%user, ?reason, "CWP chat not enqueued");
            }
        }
        Err(refusal) => tracing::info!(%user, ?refusal, "CWP chat refused"),
    }
}

/// Drains comms events of every peer and character info replies; peers with `station.hud`
/// receive their chat lines and a briefing whenever it changes, peers with `station.crew` the
/// crew task of the briefing's job whenever its key or args change.
fn send_hud_messages(
    world: &mut World,
    endpoint: &mut ServerEndpoint<'_>,
    peers: &mut HashMap<PeerId, PeerSession<'_>>,
    crew: Option<&crate::cwp_crew::CrewTasks>,
) {
    let replies = crucible_roles::drain_character_info(world);
    for (&peer, session) in peers.iter_mut() {
        let user = session.state.user().clone();
        let events = crucible_comms::drain_events_for(world, &user);
        let hud = session.codec.station_hud().is_some();
        let crew = crew.filter(|_| session.crew);
        if !hud && crew.is_none() {
            continue;
        }
        for event in events.into_iter().filter(|_| hud) {
            match event {
                CommsEvent::Delivery(delivery) => {
                    let line = crate::cwp_hud::chat_line(world, &delivery);
                    send_message(endpoint, peer, &session.codec, CHAT_LINE, &line.values());
                }
                CommsEvent::Rejected { reason, .. } => {
                    tracing::debug!(%user, ?reason, "CWP chat rejected by comms");
                }
            }
        }
        let connection = connection_id(peer);
        let replied = replies
            .iter()
            .rfind(|reply| {
                reply.context.user == user
                    && reply.context.connection == connection
                    && crucible_roles::is_authoritative(world, &reply.context, reply.info.body)
            })
            .map(|reply| {
                crate::cwp_hud::briefing_from(world, reply.context.round, reply.info.clone())
            });
        let Some(briefing) = replied.or_else(|| crate::cwp_hud::briefing(world, &user, connection))
        else {
            continue;
        };
        // Hidden roles do not change the job: an antagonist gets the task of its cover job.
        let crew_task =
            crew.and_then(|crew| crew.update(&briefing.job, session.crew_task.as_ref()));
        if hud
            && session.briefing.as_ref() != Some(&briefing)
            && send_message(endpoint, peer, &session.codec, BRIEFING, &briefing.values())
        {
            session.briefing = Some(briefing);
        }
        if let Some((choice, task)) = crew_task
            && send_message(endpoint, peer, &session.codec, CREW_TASK, &task.values())
        {
            session.crew_task = Some(choice);
        }
    }
}

/// Queues the job board for every `station.lobby` peer whose board changed, and the round-start
/// assignment of jobs requested in the lobby once the round runs.
fn send_lobby_messages(
    world: &World,
    rounds: &RoundFlow,
    endpoint: &mut ServerEndpoint<'_>,
    peers: &mut HashMap<PeerId, PeerSession<'_>>,
    jobs: &crate::cwp_lobby::JobChoice,
) {
    if peers.values().all(|session| session.lobby.is_none()) {
        return;
    }
    let board = jobs.board(world, rounds);
    for (&peer, session) in peers.iter_mut() {
        let Some(lobby) = session.lobby.as_mut() else {
            continue;
        };
        if let Some(list) = jobs.changed_list(world, &board, lobby)
            && send_message(endpoint, peer, &session.codec, JOB_LIST, &list.values())
        {
            jobs.mark_sent(&board, lobby);
        }
        if let Some(answer) =
            jobs.round_start_result(world, &board, rounds, session.state.user(), lobby)
        {
            if send_message(endpoint, peer, &session.codec, JOB_RESULT, &answer.values()) {
                tracing::info!(user = %session.state.user(), requested = %answer.requested,
                    role = %answer.role, outcome = ?answer.outcome, reason = %answer.reason,
                    "CWP round-start job");
            } else {
                lobby.retry_report(answer.requested);
            }
        }
    }
}

/// Queues the round state for every `station.round` peer whose state changed, and the results of
/// the ended round once per peer and round: a set that could not be queued completely is queued
/// again on the next tick (a newer `RoundResult` replaces an incomplete one), a complete one never
/// again.
fn send_round_messages(
    world: &World,
    rounds: &RoundFlow,
    endpoint: &mut ServerEndpoint<'_>,
    peers: &mut HashMap<PeerId, PeerSession<'_>>,
) {
    if peers.values().all(|session| session.round.is_none()) {
        return;
    }
    let board = crate::cwp_round_results::board(world, rounds);
    for (&peer, session) in peers.iter_mut() {
        let PeerSession {
            round,
            state,
            codec,
            ..
        } = session;
        let Some(round) = round.as_mut() else {
            continue;
        };
        let user = state.user();
        round.note_control(world, rounds, user);
        if let Some(update) = board.changed(world, round)
            && send_message(endpoint, peer, codec, ROUND_STATE, &update.values())
        {
            round.state_sent(&board);
        }
        if let Some(results) = crate::cwp_round_results::pending_results(world, rounds, user, round)
        {
            let complete = results
                .messages()
                .iter()
                .all(|(name, values)| send_message(endpoint, peer, codec, name, values));
            if complete {
                round.results_sent(results.header.round);
                tracing::info!(%user, round = results.header.round,
                    players = results.players.len(), events = results.events.len(),
                    personal = results.personal.is_some(), "CWP round results");
            }
        }
    }
}

fn send_message(
    endpoint: &mut ServerEndpoint<'_>,
    peer: PeerId,
    codec: &SessionCodec<'_>,
    name: &str,
    values: &[Value],
) -> bool {
    let message = match codec.messages().encode(name, values) {
        Ok(message) => message,
        Err(error) => {
            tracing::warn!(?peer, name, ?error, "CWP HUD message not encoded");
            return false;
        }
    };
    match endpoint.send(peer, message.channel, &message.payload) {
        Ok(()) => true,
        Err(error) => {
            tracing::debug!(?peer, name, %error, "CWP HUD message not queued");
            false
        }
    }
}

fn connection_id(peer: PeerId) -> ConnectionId {
    ConnectionId(u64::from(peer.connection))
}

fn simulation_time(world: &World) -> Duration {
    world
        .resource::<SimTime>()
        .map_or(Duration::ZERO, SimTime::elapsed)
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn decode_command(values: &[Value], now: Tick) -> Option<PlayerInput> {
    let [
        Value::Unsigned(tick),
        Value::Unsigned(sub_tick),
        Value::Unsigned(sequence),
        Value::Unsigned(function),
        Value::Bool(down),
    ] = values
    else {
        return None;
    };
    let sequence = u32::try_from(*sequence).ok().filter(|seq| *seq != 0)?;
    let function =
        [MOVE_UP, MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, WALK].get(usize::try_from(*function).ok()?)?;
    let tick = u32::try_from(*tick).ok()?.min(now.0.saturating_add(1));
    Some(PlayerInput {
        client_tick: Tick(tick),
        sub_tick: u16::try_from(*sub_tick).ok()?,
        sequence,
        payload: InputPayload::Command(InputCommand {
            function: (*function).into(),
            state: if *down {
                ButtonState::Down
            } else {
                ButtonState::Up
            },
            coordinates: None,
            target: None,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_change_stays_disabled_even_if_the_original_table_returns() {
        let (mut world, _) = World::builder().build().unwrap();
        assert!(GridCatalogue::capture(&world).is_err());
        let initial = TileDefinitions::new(Some("Space"), ["Steel"]);
        world.insert_resource(initial.clone());
        let mut grid = GridCatalogue::capture(&world).unwrap();
        assert!(grid.valid);
        assert_eq!(grid.wire[&1], "Steel");
        assert!(!grid.invalidate_if_changed(&world));

        world.insert_resource(TileDefinitions::new(Some("Space"), ["Glass"]));
        assert!(grid.invalidate_if_changed(&world));
        assert!(!grid.valid);
        assert!(!grid.invalidate_if_changed(&world));
        world.insert_resource(initial);
        assert!(!grid.invalidate_if_changed(&world));
        assert!(!grid.valid);
    }

    #[test]
    fn incomplete_snapshots_are_terminal_but_transport_backpressure_is_not() {
        let full = QueueUpdateError::Session(SessionError::Projection(
            crucible_cwp_state::ProjectionError::MissingMapGridEpoch(42),
        ));
        assert!(terminal_snapshot_error(&full));
        let full_queue = QueueUpdateError::Enqueue(SendError::Queue(QueueError::QueueFull));
        assert!(!terminal_snapshot_error(&full_queue));
    }

    #[test]
    fn accepts_only_whitelisted_movement_and_bounds_its_tick() {
        let mut values = [
            Value::Unsigned(10_000),
            Value::Unsigned(30),
            Value::Unsigned(2),
            Value::Unsigned(3),
            Value::Bool(false),
        ];
        let input = decode_command(&values, Tick(20)).unwrap();
        assert_eq!(
            (input.client_tick, input.sub_tick, input.sequence),
            (Tick(21), 30, 2)
        );
        let InputPayload::Command(command) = input.payload else {
            unreachable!()
        };
        assert_eq!(
            (&*command.function, command.state),
            (MOVE_RIGHT, ButtonState::Up)
        );
        values[3] = Value::Unsigned(7);
        assert_eq!(decode_command(&values, Tick(20)), None);
    }
}
