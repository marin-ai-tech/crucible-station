//! Server-owned communications console windows, evacuation commands and alerts.

use std::collections::{BTreeMap, BTreeSet};

use crucible_access::{AccessCredential, AccessReader, check_access};
use crucible_ecs::{
    Component, ComponentRegistry, EntityUid, NetworkPolicy, System, SystemInit, Tick, World,
};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractHand, InteractUsing, InteractionKind,
    InteractionRequest, active_hand_item, check_actor_action, check_reach, interact_from_hand,
};
use crucible_items::equipped_item;
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimTime};
use crucible_map::{Vec2, place};
use crucible_players::{ConnectionId, PlayerControlled, PlayerDetached, Players};
use crucible_proto::FieldType;
use crucible_replication::{
    BoundClientEventPreparing, ButtonState, ClientEventReceived, FieldSelection,
    InputCommandReceived, NeutralValue as N, ReplicatedComponents, ReplicationError, StateContext,
};
use crucible_roles::{AdmissionContext, RoleError, character_info, is_authoritative};

use crate::{
    EvacuationCountdown, EvacuationError, evacuation_countdown, recall_evacuation,
    request_evacuation,
};

mod alert;
mod announcement;
pub use alert::{
    PANEL_EVENT as ALERT_CONFIRM_EVENT, level as alert_level, station_level as station_alert_level,
};
pub use announcement::EVENT as ANNOUNCEMENT_EVENT;
pub use announcement::{
    ConsoleAnnouncementLease, ConsoleAnnouncementReceipt, capture_console_announcement,
    submit_console_announcement,
};

pub const CONSOLE_COMPONENT: &str = "StationEmergencyConsole";
pub const CALL_EVENT: &str = "round-console-call";
const CLOSE_EVENT: &str = "round-console-close";
const RECALL_EVENT: &str = "round-console-recall";
const ACCESS_TAG_KIND: &str = "accessTag";
pub const RANGE: f32 = 2.0;
const WINDOW_SECONDS: u32 = 60;
const CAPTAIN: &str = "Captain";

/// Optional round-specific rules supplied by the extension registering the console.
pub struct ConsolePolicy {
    pub may_operate: fn(&World, EntityUid) -> bool,
    pub command_events: fn(&World) -> bool,
    pub on_evacuation_denied: fn(&mut World, EntityUid, EntityUid, EvacuationError),
    pub on_evacuation_called: fn(&mut World, EvacuationCountdown),
    pub reject_recall: fn(&mut World, EntityUid, EntityUid) -> bool,
}

impl Default for ConsolePolicy {
    fn default() -> Self {
        Self {
            may_operate: |_, _| true,
            command_events: |_| false,
            on_evacuation_denied: |_, _, _, _| {},
            on_evacuation_called: |_, _| {},
            reject_recall: |_, _, _| false,
        }
    }
}

fn command_events_enabled(world: &World) -> bool {
    world
        .resource::<ConsolePolicy>()
        .is_some_and(|policy| (policy.command_events)(world))
}

#[derive(Clone)]
struct Window {
    context: AdmissionContext,
    generation: u64,
    stamp: u64,
    opened_at: Tick,
    expires_at: Tick,
    /// Whether the recall reader lets the window viewer through: each viewer has their own recall right.
    may_recall: bool,
    may_announce: bool,
}

#[derive(Default)]
pub struct StationEmergencyConsole {
    hub: Option<EntityUid>,
    round: u32,
    viewers: BTreeMap<EntityUid, Window>,
    deadline: Option<Tick>,
    /// Access sets for recall (`recallAccess`). An empty list: the console does not recall.
    recall_access: Vec<BTreeSet<String>>,
    /// The server-side recall reader, a child of the console.
    recall_reader: Option<EntityUid>,
    announcement_cooldown_ticks: Option<u32>,
    next_announcement_at: Tick,
    last_window_stamp: u64,
}

impl Component for StationEmergencyConsole {}

impl StationEmergencyConsole {
    pub fn has_viewer(&self, actor: EntityUid) -> bool {
        self.viewers.contains_key(&actor)
    }

    pub fn viewer_count(&self) -> usize {
        self.viewers.len()
    }

    pub fn window_stamp(&self, actor: EntityUid) -> Option<u64> {
        self.viewers.get(&actor).map(|window| window.stamp)
    }

    pub fn next_announcement_at(&self) -> Tick {
        self.next_announcement_at
    }
}

/// What the open viewer window of one actor shows now: the same permissions and state the
/// replicated console state publishes for that viewer (`viewers`, `can_call`, `can_recall` with
/// `recall_viewers`, `announcement_viewers`, `countdown_end`, `alert_level`, `alert_viewers`).
/// Read-only; the console's own handlers still decide every action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleWindowView {
    pub opened_at: Tick,
    pub expires_at: Tick,
    /// The viewer may publish an announcement now (`announcement_viewers`).
    pub may_announce: bool,
    pub next_announcement_at: Tick,
    /// The console accepts an evacuation call now.
    pub can_call: bool,
    /// The console can recall the called evacuation and this viewer's ID passes its recall reader.
    pub can_recall: bool,
    /// The viewer's ID passes the recall reader (`recall_viewers`).
    pub may_recall: bool,
    pub countdown_end: Option<Tick>,
    /// The station alert level of the console's hub, when the station has one.
    pub alert_level: Option<&'static str>,
    /// The viewer may declare the alert from this window (`alert_viewers`).
    pub may_set_alert: bool,
}

/// The current viewer window of `actor` on `console`: `None` when the console has no window of
/// that actor, it expired or its admission context is no longer live.
pub fn console_window(
    world: &World,
    console: EntityUid,
    actor: EntityUid,
) -> Option<ConsoleWindowView> {
    let state = world.get::<StationEmergencyConsole>(console)?;
    let window = state.viewers.get(&actor)?;
    let now = world.current_tick();
    if now >= window.expires_at || !live_context(world, actor, console, &window.context) {
        return None;
    }
    let in_round = world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.round == state.round && phase.phase == RoundPhase::InRound);
    let can_call = state.hub.is_some() && state.deadline.is_none() && in_round;
    let console_recalls = state.hub.is_some()
        && state.recall_reader.is_some()
        && in_round
        && state.deadline.is_some_and(|deadline| now < deadline);
    Some(ConsoleWindowView {
        opened_at: window.opened_at,
        expires_at: window.expires_at,
        may_announce: window.may_announce,
        next_announcement_at: state.next_announcement_at,
        can_call,
        can_recall: console_recalls && window.may_recall,
        may_recall: window.may_recall,
        countdown_end: state.deadline,
        alert_level: state
            .hub
            .and_then(|map| alert::level(world, map, state.round)),
        may_set_alert: alert::panel_permitted(world, actor, console),
    })
}

/// The longest console announcement in UTF-8 bytes.
pub const ANNOUNCEMENT_MAX_BYTES: usize = announcement::MAX_BYTES;

struct ConsoleSystem;

impl System for ConsoleSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
                return;
            }
            let Some(console) = input.target.and_then(|net| world.entity_by_net(net)) else {
                return;
            };
            if !world.has::<StationEmergencyConsole>(console) {
                return;
            }
            let Ok(held) = active_hand_item(world, actor) else {
                return;
            };
            let mut request = interaction(actor, console);
            if let Some(used) = held {
                request.kind = InteractionKind::Using { used };
            }
            let _ = interact_from_hand(world, request);
        });
        init.subscribe::<StationEmergencyConsole, InteractHand, _>(|world, console, event| {
            if !event.handled {
                event.handled = open_window(world, event.request.actor, console);
            }
        });
        init.subscribe::<StationEmergencyConsole, InteractUsing, _>(|world, console, event| {
            if !event.handled {
                event.handled = open_window(world, event.request.actor, console);
            }
        });
        init.subscribe::<Hands, BoundClientEventPreparing, _>(announcement::prepare);
        init.subscribe::<Hands, ClientEventReceived, _>(handle_input);
        alert::subscribe(init);
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, actor, _| {
            let mut consoles = world.query::<StationEmergencyConsole>();
            while let Some(console) = consoles.next(world) {
                close_window(world, actor, console);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let countdown = evacuation_countdown(world);
        let now = world.current_tick();
        let mut consoles = world.query::<StationEmergencyConsole>();
        while let Some(console) = consoles.next(world) {
            let state = world.get::<StationEmergencyConsole>(console).unwrap();
            let deadline = countdown
                .filter(|value| Some(value.hub) == state.hub && value.round == state.round)
                .map(|value| value.deadline);
            let candidates: Vec<_> = state
                .viewers
                .iter()
                .map(|(&actor, window)| (actor, window.clone()))
                .collect();
            for (actor, window) in candidates {
                if now >= window.expires_at || !can_use(world, actor, console, &window.context) {
                    close_window(world, actor, console);
                    continue;
                }
                let may_recall = recall_permitted(world, actor, console);
                if may_recall != window.may_recall
                    && let Some(state) = world.get_mut::<StationEmergencyConsole>(console)
                    && let Some(open) = state.viewers.get_mut(&actor)
                {
                    open.may_recall = may_recall;
                    world.dirty::<StationEmergencyConsole>(console);
                }
                announcement::refresh_permission(world, actor, console);
            }
            if let Some(state) = world.get_mut::<StationEmergencyConsole>(console)
                && state.deadline != deadline
            {
                state.deadline = deadline;
                world.dirty::<StationEmergencyConsole>(console);
            }
        }
    }
}

fn interaction(actor: EntityUid, console: EntityUid) -> InteractionRequest {
    InteractionRequest {
        actor,
        target: console,
        kind: InteractionKind::Hand,
        range: RANGE,
    }
}

fn actor_context(world: &World, actor: EntityUid) -> Option<AdmissionContext> {
    let user = &world.get::<PlayerControlled>(actor)?.user;
    let connection = world.resource::<Players>()?.session(user)?.connection();
    AdmissionContext::capture(world, user, connection).ok()
}

fn live_context(
    world: &World,
    actor: EntityUid,
    console: EntityUid,
    context: &AdmissionContext,
) -> bool {
    world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.phase == RoundPhase::InRound && phase.round == context.round)
        && world
            .get::<StationEmergencyConsole>(console)
            .is_some_and(|state| state.round == context.round && state.hub.is_some())
        && world
            .resource::<ConsolePolicy>()
            .is_some_and(|policy| (policy.may_operate)(world, actor))
        && is_authoritative(world, context, actor)
}

fn can_use(
    world: &mut World,
    actor: EntityUid,
    console: EntityUid,
    context: &AdmissionContext,
) -> bool {
    live_context(world, actor, console, context)
        && check_reach(world, interaction(actor, console)).is_ok()
        && check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_ok()
        && check_access(world, actor, console)
        && live_context(world, actor, console, context)
}

fn captain_with_command(
    world: &World,
    actor: EntityUid,
    context: &AdmissionContext,
) -> Result<bool, RoleError> {
    let role = character_info(world, context, actor)?;
    Ok(role.job.as_deref() == Some(CAPTAIN)
        && equipped_item(world, actor, "id")
            .and_then(|id| world.get::<AccessCredential>(id))
            .is_some_and(|id| id.tags().contains("Command")))
}

/// Whether `Use` will open the console window and whether the reader will allow a recall (`llm_crew`, agent actions).
pub fn console_permitted(
    world: &mut World,
    actor: EntityUid,
    console: EntityUid,
    recall: bool,
) -> bool {
    let Some(context) = actor_context(world, actor) else {
        return false;
    };
    if !world.has::<StationEmergencyConsole>(console) || !can_use(world, actor, console, &context) {
        return false;
    }
    !recall || recall_permitted(world, actor, console)
}

/// Whether the console's recall reader lets `actor` through. Without a reader the console does not recall.
fn recall_permitted(world: &mut World, actor: EntityUid, console: EntityUid) -> bool {
    world
        .get::<StationEmergencyConsole>(console)
        .and_then(|state| state.recall_reader)
        .is_some_and(|reader| check_access(world, actor, reader))
}

fn open_window(world: &mut World, actor: EntityUid, console: EntityUid) -> bool {
    let Some(context) = actor_context(world, actor) else {
        return false;
    };
    if !can_use(world, actor, console, &context) {
        return false;
    }
    let Some(generation) = world
        .resource::<Players>()
        .and_then(|players| players.session(&context.user))
        .map(|session| session.control_generation())
    else {
        return false;
    };
    let now = world.current_tick();
    let duration = world
        .resource::<SimTime>()
        .map_or(30, SimTime::tick_rate)
        .saturating_mul(WINDOW_SECONDS);
    let may_recall = recall_permitted(world, actor, console);
    let Some(state) = world.get_mut::<StationEmergencyConsole>(console) else {
        return false;
    };
    if state.viewers.get(&actor).is_some_and(|window| {
        window.context == context && window.generation == generation && now < window.expires_at
    }) {
        return true;
    }
    let Some(stamp) = state.last_window_stamp.checked_add(1) else {
        return false;
    };
    state.last_window_stamp = stamp;
    state.viewers.insert(
        actor,
        Window {
            context,
            generation,
            stamp,
            opened_at: now,
            expires_at: Tick(now.0.saturating_add(duration)),
            may_recall,
            may_announce: false,
        },
    );
    announcement::refresh_permission(world, actor, console);
    world.dirty::<StationEmergencyConsole>(console);
    alert::dirty_viewers(world, console);
    true
}

pub fn close_window(world: &mut World, actor: EntityUid, console: EntityUid) {
    if let Some(state) = world.get_mut::<StationEmergencyConsole>(console)
        && state.viewers.remove(&actor).is_some()
    {
        world.dirty::<StationEmergencyConsole>(console);
        alert::dirty_viewers(world, console);
    }
}

fn handle_input(world: &mut World, actor: EntityUid, input: &mut ClientEventReceived) {
    let name = input.event.name.as_ref();
    if name == announcement::EVENT {
        announcement::handle(world, actor, input);
        return;
    }
    if !matches!(name, CALL_EVENT | CLOSE_EVENT | RECALL_EVENT) {
        return;
    }
    let value = &input.event.value;
    let (
        Some(N::Entity(actor_net)),
        Some(N::Entity(console_net)),
        Some(N::UInt(connection)),
        Some(N::UInt(round)),
        Some(N::UInt(source_tick)),
    ) = (
        value.field("actor"),
        value.field("console"),
        value.field("connection"),
        value.field("round"),
        value.field("source_tick"),
    )
    else {
        return;
    };
    if world.net_entity(actor) != Some(*actor_net) {
        return;
    }
    let Some(console) = world.entity_by_net(*console_net) else {
        return;
    };
    let Some(state) = world.get::<StationEmergencyConsole>(console) else {
        return;
    };
    let (Some(hub), Some(window)) = (state.hub, state.viewers.get(&actor).cloned()) else {
        return;
    };
    let now = world.current_tick();
    if window.context.connection != ConnectionId(*connection)
        || u64::from(window.context.round) != *round
        || *source_tick < u64::from(window.opened_at.0)
        || now >= window.expires_at
        || !live_context(world, actor, console, &window.context)
    {
        return;
    }
    if name == CLOSE_EVENT {
        close_window(world, actor, console);
        return;
    }
    if !can_use(world, actor, console, &window.context) {
        close_window(world, actor, console);
        return;
    }
    if name == RECALL_EVENT {
        recall(world, actor, console, hub, window.context.round);
        return;
    }
    let pending = evacuation_countdown(world).is_none();
    let countdown = match request_evacuation(world, window.context.round, hub) {
        Ok(countdown) => countdown,
        Err(error) => {
            if let Some(policy) = world.resource::<ConsolePolicy>() {
                (policy.on_evacuation_denied)(world, actor, hub, error);
            }
            return;
        }
    };
    if let Some(state) = world.get_mut::<StationEmergencyConsole>(console)
        && state.deadline != Some(countdown.deadline)
    {
        state.deadline = Some(countdown.deadline);
        world.dirty::<StationEmergencyConsole>(console);
    }
    tracing::info!(target: "ext_station", actor = actor_net.raw(), console = console_net.raw(),
        round, deadline = countdown.deadline.0, "Station evacuation request accepted");
    if pending && let Some(policy) = world.resource::<ConsolePolicy>() {
        (policy.on_evacuation_called)(world, countdown);
    }
}

/// A recall from an open window: the console's separate reader, then cancelling the countdown by the rounds module.
fn recall(world: &mut World, actor: EntityUid, console: EntityUid, hub: EntityUid, round: u32) {
    let Some(reader) = world
        .get::<StationEmergencyConsole>(console)
        .and_then(|state| state.recall_reader)
    else {
        return;
    };
    if !check_access(world, actor, reader) {
        tracing::info!(target: "ext_station", ?actor, ?console, round,
            "Station evacuation recall denied by access");
        return;
    }
    if let Some(reject) = world
        .resource::<ConsolePolicy>()
        .map(|policy| policy.reject_recall)
        && reject(world, actor, hub)
    {
        return;
    }
    match recall_evacuation(world, round, hub) {
        Ok(recalled) => {
            if let Some(state) = world.get_mut::<StationEmergencyConsole>(console) {
                state.deadline = None;
                world.dirty::<StationEmergencyConsole>(console);
            }
            tracing::info!(target: "ext_station", ?actor, ?console, round,
                deadline = recalled.deadline.0, "Station evacuation recalled");
        }
        Err(error) => {
            tracing::info!(target: "ext_station", ?actor, ?console, round, %error,
                "Station evacuation recall rejected");
        }
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, policy: ConsolePolicy) {
    let tags = FieldType::List(Box::new(FieldType::Prototype(ACCESS_TAG_KIND.to_owned())));
    ctx.component(
        ComponentSpec::<StationEmergencyConsole>::new(CONSOLE_COMPONENT)
            .field("recallAccess", FieldType::List(Box::new(tags)))
            .field(announcement::COOLDOWN_FIELD, FieldType::Int)
            .network(NetworkPolicy::AllViewers)
            .from_prototype(|data| {
                Ok(StationEmergencyConsole {
                    recall_access: recall_access(data)?,
                    announcement_cooldown_ticks: announcement::configured_cooldown(data)?,
                    ..StationEmergencyConsole::default()
                })
            }),
    )
    .resource(policy)
    .system(ConsoleSystem);
    alert::register(ctx);
}

fn recall_access(data: &ComponentData<'_>) -> Result<Vec<BTreeSet<String>>, FieldError> {
    let error = |message: &str| FieldError {
        component: data.component().to_owned(),
        field: "recallAccess".to_owned(),
        pos: data.get("recallAccess").map(|node| node.pos),
        message: message.to_owned(),
    };
    let Some(rules) = data.get("recallAccess") else {
        return Ok(Vec::new());
    };
    let rules = rules
        .as_seq()
        .ok_or_else(|| error("specify a list of access sets"))?;
    rules
        .iter()
        .map(|rule| {
            rule.as_seq()
                .ok_or_else(|| error("an access set must be a list"))?
                .iter()
                .map(|tag| {
                    tag.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| error("an access identifier is expected"))
                })
                .collect()
        })
        .collect()
}

pub fn register_replicated(
    states: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) -> Result<(), ReplicationError> {
    states.register::<StationEmergencyConsole>(registry, snapshot)?;
    alert::register_replicated(states, registry)
}

/// The state of the console window. `viewers` are the open windows; `can_call` and `can_recall` are what the console
/// currently allows; `recall_viewers` are the viewers whose ID the recall reader lets through: the
/// recall button is available to a viewer only with `can_recall` and a place in this list.
fn snapshot(ctx: &StateContext<'_>, state: &StationEmergencyConsole, _: FieldSelection) -> N {
    let open: Vec<_> = state
        .viewers
        .iter()
        .filter(|(actor, window)| {
            ctx.world().current_tick() < window.expires_at
                && live_context(ctx.world(), **actor, ctx.uid(), &window.context)
        })
        .filter_map(|(&actor, window)| Some((ctx.net(actor)?, window)))
        .collect();
    let viewers = open.iter().map(|&(net, _)| N::Entity(net)).collect();
    let recall_viewers = open
        .iter()
        .filter(|(_, window)| window.may_recall)
        .map(|&(net, _)| N::Entity(net))
        .collect();
    let announcement_viewers = open
        .iter()
        .filter(|(_, window)| window.may_announce)
        .map(|&(net, _)| N::Entity(net))
        .collect();
    let in_round = ctx
        .world()
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.round == state.round && phase.phase == RoundPhase::InRound);
    let can_call = state.hub.is_some() && state.deadline.is_none() && in_round;
    let can_recall = state.hub.is_some()
        && state.recall_reader.is_some()
        && in_round
        && state
            .deadline
            .is_some_and(|deadline| ctx.world().current_tick() < deadline);
    let mut fields = vec![
        ("viewers".into(), N::List(viewers)),
        ("can_call".into(), N::Bool(can_call)),
        ("can_recall".into(), N::Bool(can_recall)),
        ("recall_viewers".into(), N::List(recall_viewers)),
        ("announcement_viewers".into(), N::List(announcement_viewers)),
        (
            "countdown_end".into(),
            state
                .deadline
                .map_or(N::Null, |tick| N::UInt(tick.0.into())),
        ),
    ];
    if let Some(level) = state
        .hub
        .and_then(|map| alert::level(ctx.world(), map, state.round))
    {
        fields.push(("alert_level".into(), N::str(level)));
        let alert_viewers = state
            .viewers
            .keys()
            .filter(|&&actor| alert::panel_permitted(ctx.world(), actor, ctx.uid()))
            .filter_map(|&actor| ctx.net(actor).map(N::Entity))
            .collect();
        fields.push(("alert_viewers".into(), N::List(alert_viewers)));
    }
    N::Struct(fields)
}

/// Binds the evacuation console to the hub of the round currently being prepared.
pub fn bind_console(world: &mut World, console: EntityUid, hub: EntityUid) -> Result<(), String> {
    let round = world
        .resource::<CurrentRoundPhase>()
        .ok_or("the round is not being prepared")?
        .round;
    let state = world
        .get_mut::<StationEmergencyConsole>(console)
        .ok_or("the console has no interface")?;
    if state.round != round {
        state.next_announcement_at = Tick::ZERO;
    }
    if state.round != round || state.hub != Some(hub) {
        state.viewers.clear();
    }
    state.round = round;
    state.hub = Some(hub);
    let recall = (state.recall_reader.is_none() && !state.recall_access.is_empty())
        .then(|| state.recall_access.clone());
    world.dirty::<StationEmergencyConsole>(console);
    if let Some(rules) = recall {
        let reader = world.spawn();
        let installed = world
            .add_component(reader, AccessReader::new(rules, vec!["id".to_owned()]))
            .map_err(|error| error.to_string())
            .and_then(|()| {
                place(world, reader, Some(console), Vec2::ZERO, 0.0)
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = installed {
            world.delete(reader);
            return Err(format!("the recall reader was not created: {error}"));
        }
        if let Some(state) = world.get_mut::<StationEmergencyConsole>(console) {
            state.recall_reader = Some(reader);
        }
    }
    announcement::install(world, console);
    alert::install(world, console, hub, round)?;
    Ok(())
}
