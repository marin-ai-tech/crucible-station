//! Station alert authority and the ComputerComms context action.

use std::collections::BTreeSet;
use std::sync::Arc;

use crucible_comms::{
    AnnouncementProvider, AnnouncementScope, publish_announcement, register_announcement_provider,
};
use crucible_ecs::{Component, ComponentRegistry, EntityUid, NetworkPolicy, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    ACTION_CONTEXT, ActionStage, ContextAction, ContextActionsRequested, ContextRequest, Hands,
    LocalizedMessage, SELECT_CONTEXT_ACTION, check_actor_action, check_reach, context_actions,
};
use crucible_map::{Map, Transform};
use crucible_players::{ConnectionId, Players};
use crucible_replication::{
    BoundClientEventPreparing, ClientEventReceived, FieldSelection, InputControl,
    NeutralValue as N, ReplicatedComponents, ReplicationError, StateContext,
};
use crucible_roles::AdmissionContext;

use super::{
    RANGE, StationEmergencyConsole, Window, actor_context, can_use, captain_with_command,
    command_events_enabled, interaction, live_context,
};

const ACTION: &str = "grand-declare-red-alert";
const LABEL: &str = "Declare Red alert";
const SOURCE: &str = "grand.command-console.alert";
const ANNOUNCEMENT: &str = "Red alert declared for the station.";
pub const PANEL_EVENT: &str = "round-console-confirm-alert";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum AlertLevel {
    #[default]
    Green,
    Red,
}

#[derive(Default)]
struct StationAlert {
    round: u32,
    level: AlertLevel,
    grids: BTreeSet<EntityUid>,
}

impl Component for StationAlert {}

#[derive(Default)]
struct StationAlertGrid {
    station: Option<EntityUid>,
}

impl Component for StationAlertGrid {}

struct AlertAuthority {
    context: AdmissionContext,
    origin: (ConnectionId, InputControl),
    map: EntityUid,
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<StationAlert>::new("StationAlert").network(NetworkPolicy::AllViewers),
    )
    .component(
        ComponentSpec::<StationAlertGrid>::new("StationAlertGrid")
            .network(NetworkPolicy::AllViewers),
    );
}

pub(super) fn register_replicated(
    states: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) -> Result<(), ReplicationError> {
    states.register::<StationAlert>(registry, station_snapshot)?;
    states.register::<StationAlertGrid>(registry, |ctx, grid, _| {
        N::Struct(vec![(
            "station".into(),
            grid.station
                .and_then(|station| ctx.net(station))
                .map_or(N::Null, N::Entity),
        )])
    })
}

fn station_snapshot(ctx: &StateContext<'_>, state: &StationAlert, _: FieldSelection) -> N {
    let world = ctx.world();
    let station = ctx.uid();
    let level = match state.level {
        AlertLevel::Green => "green",
        AlertLevel::Red => "red",
    };
    let mut captains = BTreeSet::new();
    let mut consoles = world.query::<StationEmergencyConsole>();
    while let Some(console) = consoles.next(world) {
        let Some(bound) = world.get::<StationEmergencyConsole>(console) else {
            continue;
        };
        if bound.hub != Some(station) || bound.round != state.round {
            continue;
        }
        captains.extend(
            bound
                .viewers
                .keys()
                .filter(|&&actor| panel_permitted(world, actor, console))
                .filter_map(|&actor| ctx.net(actor)),
        );
    }
    N::Struct(vec![
        ("level".into(), N::str(level)),
        (
            "grids".into(),
            N::List(
                state
                    .grids
                    .iter()
                    .filter_map(|&grid| ctx.net(grid).map(N::Entity))
                    .collect(),
            ),
        ),
        (
            "alert_viewers".into(),
            N::List(captains.into_iter().map(N::Entity).collect()),
        ),
    ])
}

pub(super) fn install(
    world: &mut World,
    console: EntityUid,
    map: EntityUid,
    round: u32,
) -> Result<(), String> {
    if !command_events_enabled(world) {
        return Ok(());
    }
    let grid = world
        .get::<Transform>(console)
        .filter(|transform| transform.map_uid() == Some(map))
        .and_then(Transform::grid_uid)
        .ok_or("Grand alert console has no station grid")?;
    if let Some(alert) = world.get_mut::<StationAlert>(map) {
        if alert.round != round {
            *alert = StationAlert {
                round,
                level: AlertLevel::Green,
                grids: BTreeSet::new(),
            };
        }
        alert.grids.insert(grid);
    } else {
        world
            .add_component(
                map,
                StationAlert {
                    round,
                    level: AlertLevel::Green,
                    grids: BTreeSet::from([grid]),
                },
            )
            .map_err(|error| error.to_string())?;
        register_announcement_provider(world, SOURCE, AlertAnnouncements);
    }
    if let Some(member) = world.get_mut::<StationAlertGrid>(grid) {
        member.station = Some(map);
    } else {
        world
            .add_component(grid, StationAlertGrid { station: Some(map) })
            .map_err(|error| error.to_string())?;
    }
    world.dirty::<StationAlertGrid>(grid);
    world.dirty::<StationAlert>(map);
    Ok(())
}

pub(super) fn dirty_viewers(world: &mut World, console: EntityUid) {
    if let Some(map) = world
        .get::<StationEmergencyConsole>(console)
        .and_then(|state| state.hub)
        && world.has::<StationAlert>(map)
    {
        world.dirty::<StationAlert>(map);
    }
}

pub fn level(world: &World, map: EntityUid, round: u32) -> Option<&'static str> {
    let alert = world
        .get::<StationAlert>(map)
        .filter(|alert| alert.round == round)?;
    Some(match alert.level {
        AlertLevel::Green => "green",
        AlertLevel::Red => "red",
    })
}

/// The alert level of the station of round `round`, when that station has an alert. Read-only:
/// the round chronicle and the round state of clients observe it.
pub fn station_level(world: &World, round: u32) -> Option<&'static str> {
    let mut stations = world.query::<StationAlert>();
    while let Some(map) = stations.next(world) {
        if let Some(level) = level(world, map, round) {
            return Some(level);
        }
    }
    None
}

pub(super) fn subscribe(init: &mut SystemInit<'_>) {
    init.subscribe::<StationEmergencyConsole, ContextActionsRequested, _>(|_, _, query| {
        query.offer(
            ContextAction {
                id: ACTION.into(),
                label: LocalizedMessage::new(LABEL),
            },
            |world, request| alert_authority(world, request).is_some(),
            |world, request| {
                if let Some(authority) = alert_authority(world, request) {
                    declare_red(world, request, authority.origin, None);
                }
            },
        );
    });
    init.subscribe::<Hands, BoundClientEventPreparing, _>(prepare_confirmation);
    init.subscribe::<Hands, ClientEventReceived, _>(handle_confirmation);
    init.subscribe::<Hands, ClientEventReceived, _>(handle_selection);
}

fn prepare_confirmation(
    world: &mut World,
    actor: EntityUid,
    input: &mut BoundClientEventPreparing,
) {
    if input.event.name.as_ref() != PANEL_EVENT || input.origin.1.entity != actor {
        return;
    }
    let value = &input.event.value;
    let (Some(N::Entity(target)), Some(N::Str(level))) =
        (value.field("console"), value.field("level"))
    else {
        return;
    };
    if level.as_ref() != "red" {
        return;
    }
    let Some(console) = world.entity_by_net(*target) else {
        return;
    };
    let request = ContextRequest {
        actor,
        target: console,
        range: RANGE,
    };
    let Some(authority) =
        alert_authority(world, request).filter(|authority| authority.origin == input.origin)
    else {
        return;
    };
    let Some(window) = panel_window(world, request, &authority) else {
        return;
    };
    if input.source_tick < window.opened_at {
        return;
    }
    input.event.value = N::Struct(vec![
        ("console".into(), N::Entity(*target)),
        ("window".into(), N::UInt(window.stamp)),
    ]);
    input.accepted = true;
}

fn handle_confirmation(world: &mut World, actor: EntityUid, input: &mut ClientEventReceived) {
    if input.event.name.as_ref() != PANEL_EVENT {
        return;
    }
    let Some(origin) = input.origin.filter(|(_, control)| control.entity == actor) else {
        return;
    };
    let value = &input.event.value;
    let (Some(N::Entity(target)), Some(N::UInt(stamp))) =
        (value.field("console"), value.field("window"))
    else {
        return;
    };
    if let Some(target) = world.entity_by_net(*target) {
        declare_red(
            world,
            ContextRequest {
                actor,
                target,
                range: RANGE,
            },
            origin,
            Some(*stamp),
        );
    }
}

pub(super) fn panel_permitted(world: &World, actor: EntityUid, console: EntityUid) -> bool {
    let request = ContextRequest {
        actor,
        target: console,
        range: RANGE,
    };
    alert_authority(world, request)
        .is_some_and(|authority| panel_window(world, request, &authority).is_some())
}

fn panel_window<'world>(
    world: &'world World,
    request: ContextRequest,
    authority: &AlertAuthority,
) -> Option<&'world Window> {
    let window = world
        .get::<StationEmergencyConsole>(request.target)?
        .viewers
        .get(&request.actor)?;
    (window.context == authority.context
        && window.generation == authority.origin.1.generation
        && world.current_tick() < window.expires_at)
        .then_some(window)
}

fn handle_selection(world: &mut World, actor: EntityUid, input: &mut ClientEventReceived) {
    if input.context_handled || input.event.name.as_ref() != SELECT_CONTEXT_ACTION {
        return;
    }
    let Some(origin) = input.origin else {
        return;
    };
    let value = &input.event.value;
    let (Some(N::Entity(target)), Some(N::Str(label))) =
        (value.field("target"), value.field("text"))
    else {
        return;
    };
    if label.as_ref() != LABEL {
        return;
    }
    let Some(target) = world
        .entity_by_net(*target)
        .filter(|&target| world.has::<StationEmergencyConsole>(target))
    else {
        return;
    };
    input.context_handled = true;
    let request = ContextRequest {
        actor,
        target,
        range: RANGE,
    };
    if !alert_authority(world, request).is_some_and(|current| current.origin == origin) {
        return;
    }
    let Ok(actions) = context_actions(world, request) else {
        return;
    };
    let mut matches = actions.iter().filter(|action| action.label.key == LABEL);
    if matches.next().is_some_and(|action| action.id == ACTION) && matches.next().is_none() {
        declare_red(world, request, origin, None);
    }
}

fn alert_authority(world: &World, request: ContextRequest) -> Option<AlertAuthority> {
    let ContextRequest { actor, target, .. } = request;
    let context = actor_context(world, actor)?;
    let map = world.get::<StationEmergencyConsole>(target)?.hub?;
    if !live_context(world, actor, target, &context)
        || world.terminating_or_deleted(target)
        || world.terminating_or_deleted(map)
        || world.get::<Transform>(target).and_then(Transform::map_uid) != Some(map)
        || level(world, map, context.round) != Some("green")
        || !captain_with_command(world, actor, &context).ok()?
    {
        return None;
    }
    let session = world.resource::<Players>()?.session(&context.user)?;
    let control = InputControl {
        entity: actor,
        generation: session.control_generation(),
        round: context.round,
        track_held: false,
    };
    Some(AlertAuthority {
        context,
        origin: (session.connection(), control),
        map,
    })
}

fn declare_red(
    world: &mut World,
    request: ContextRequest,
    origin: (ConnectionId, InputControl),
    panel_stamp: Option<u64>,
) {
    let Some(authority) = alert_authority(world, request) else {
        return;
    };
    let ContextRequest { actor, target, .. } = request;
    let panel_is_current = |world: &World| {
        panel_stamp.is_none_or(|stamp| {
            panel_window(world, request, &authority).is_some_and(|window| window.stamp == stamp)
        })
    };
    if authority.origin != origin
        || !panel_is_current(world)
        || (panel_stamp.is_none()
            && check_actor_action(world, actor, ACTION_CONTEXT, ActionStage::Start).is_err())
        || !can_use(world, actor, target, &authority.context)
        || check_reach(world, interaction(actor, target)).is_err()
        || !alert_authority(world, request).is_some_and(|current| {
            current.origin == origin
                && current.map == authority.map
                && current.context == authority.context
        })
        || !panel_is_current(world)
    {
        return;
    }
    let round = authority.context.round;
    let map = authority.map;
    if publish_announcement(
        world,
        round,
        SOURCE,
        AnnouncementScope::Map(map),
        ANNOUNCEMENT,
    )
    .is_err()
    {
        return;
    }
    world
        .get_mut::<StationAlert>(map)
        .expect("publication preserves the station alert")
        .level = AlertLevel::Red;
    world.dirty::<StationAlert>(map);
    let mut consoles = world.query::<StationEmergencyConsole>();
    while let Some(console) = consoles.next(world) {
        if world
            .get::<StationEmergencyConsole>(console)
            .is_some_and(|state| state.hub == Some(map) && state.round == round)
        {
            world.dirty::<StationEmergencyConsole>(console);
        }
    }
    tracing::info!(target: "ext_station", actor = ?world.net_entity(actor), console = ?world.net_entity(target),
        round, tick = world.current_tick().0, "Grand Red alert declared");
}

struct AlertAnnouncements;

impl AnnouncementProvider for AlertAnnouncements {
    fn authorize(&self, world: &World, source: &str, scope: AnnouncementScope) -> Option<Arc<str>> {
        let AnnouncementScope::Map(map) = scope else {
            return None;
        };
        (source == SOURCE && world.has::<Map>(map) && world.has::<StationAlert>(map))
            .then(|| Arc::from("Station Alert"))
    }

    fn contains_hub(&self, _: &World, _: EntityUid, _: EntityUid) -> bool {
        false
    }
}
