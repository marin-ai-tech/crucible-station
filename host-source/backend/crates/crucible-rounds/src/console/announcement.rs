//! Authoritative Grand command console publication after input has been authenticated.

use std::sync::Arc;

use super::{
    CAPTAIN, StationEmergencyConsole, Window, can_use, captain_with_command,
    command_events_enabled, live_context,
};
use crucible_comms::{
    AnnouncementProvider, AnnouncementScope, CommsReject, ConsoleAnnouncementAuthor,
    publish_console_announcement, register_announcement_provider,
};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::{ComponentData, FieldError};
use crucible_map::{Map, Transform};
use crucible_players::{ConnectionId, Players};
use crucible_replication::{
    BoundClientEventPreparing, ClientEventReceived, InputControl, NeutralValue as N,
};

pub(super) const COOLDOWN_FIELD: &str = "announcementCooldownTicks";
pub const EVENT: &str = "round-console-announce";
pub(super) const MAX_BYTES: usize = 512;
const SOURCE: &str = "grand.command-console.radio";
const LABEL: &str = "Communications Console";

/// A single admitted request bound to the exact currently open console window.
/// The trusted ingress captures it before deferring the action.
pub struct ConsoleAnnouncementLease {
    console: EntityUid,
    origin: (ConnectionId, InputControl),
    window: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleAnnouncementReceipt {
    pub round: u32,
    pub console: EntityUid,
    pub map: EntityUid,
    pub published_at: Tick,
}

/// Captures a checked connection and control assignment against an open window.
pub fn capture_console_announcement(
    world: &World,
    console: EntityUid,
    origin: (ConnectionId, InputControl),
) -> Result<ConsoleAnnouncementLease, CommsReject> {
    let (_, window, _) = current_window(world, console, origin)?;
    Ok(ConsoleAnnouncementLease {
        console,
        origin,
        window: window.stamp,
    })
}

/// Commits one bounded player-authored announcement to the console's station map.
pub fn submit_console_announcement(
    world: &mut World,
    request: ConsoleAnnouncementLease,
    text: &str,
) -> Result<ConsoleAnnouncementReceipt, CommsReject> {
    let ConsoleAnnouncementLease {
        console,
        origin,
        window: stamp,
    } = request;
    let actor = origin.1.entity;
    let (_, window, map) = current_window(world, console, origin)?;
    if stamp != window.stamp {
        return Err(CommsReject::Stale);
    }
    let context = window.context.clone();
    if !can_use(world, actor, console, &context) {
        return Err(CommsReject::Forbidden);
    }
    // Checks performed by can_use may raise server events. Revalidate the exact binding.
    let (state, window, current_map) = current_window(world, console, origin)?;
    if current_map != map || stamp != window.stamp {
        return Err(CommsReject::Stale);
    }
    let now = world.current_tick();
    if now < state.next_announcement_at {
        return Err(CommsReject::RateLimited);
    }
    let cooldown = state
        .announcement_cooldown_ticks
        .ok_or(CommsReject::Unavailable)?;
    check_text(text)?;
    let name = world
        .resource::<Players>()
        .and_then(|players| players.session(&context.user))
        .map(|session| Arc::from(session.presentation_name().as_ref()))
        .ok_or(CommsReject::Stale)?;
    let author = ConsoleAnnouncementAuthor {
        console: world.net_entity(console).ok_or(CommsReject::Stale)?,
        name,
        role: CAPTAIN.into(),
    };
    publish_console_announcement(world, context.round, SOURCE, author, text)?;
    let state = world
        .get_mut::<StationEmergencyConsole>(console)
        .expect("the publisher does not change the console");
    state.next_announcement_at = Tick(now.0.saturating_add(cooldown));
    for viewer in state.viewers.values_mut() {
        viewer.may_announce = false;
    }
    world.dirty::<StationEmergencyConsole>(console);
    tracing::info!(target: "ext_station", actor = ?world.net_entity(actor), console = ?world.net_entity(console),
        round = context.round, tick = now.0, "Grand command console announcement committed");
    Ok(ConsoleAnnouncementReceipt {
        round: context.round,
        console,
        map,
        published_at: now,
    })
}

fn check_text(text: &str) -> Result<(), CommsReject> {
    if text.len() > MAX_BYTES {
        return Err(CommsReject::TooLong);
    }
    if text.chars().any(char::is_control) {
        return Err(CommsReject::Forbidden);
    }
    if text.trim().is_empty() {
        return Err(CommsReject::Empty);
    }
    Ok(())
}

pub(super) fn prepare(world: &mut World, actor: EntityUid, input: &mut BoundClientEventPreparing) {
    if input.event.name.as_ref() != EVENT || input.origin.1.entity != actor {
        return;
    }
    let value = &input.event.value;
    let (Some(N::Entity(target)), Some(N::Str(text))) =
        (value.field("console"), value.field("text"))
    else {
        return;
    };
    let Some(console) = world.entity_by_net(*target) else {
        return;
    };
    let Ok((state, window, _)) = current_window(world, console, input.origin) else {
        return;
    };
    if input.source_tick < window.opened_at
        || world.current_tick() < state.next_announcement_at
        || check_text(text).is_err()
    {
        return;
    }
    input.event.value = N::Struct(vec![
        ("console".into(), N::Entity(*target)),
        ("text".into(), N::Str(Arc::clone(text))),
        ("window".into(), N::UInt(window.stamp)),
    ]);
    input.accepted = true;
}

pub(super) fn handle(world: &mut World, actor: EntityUid, input: &ClientEventReceived) {
    let Some(origin) = input.origin.filter(|(_, control)| control.entity == actor) else {
        return;
    };
    let value = &input.event.value;
    let (Some(N::Entity(target)), Some(N::Str(text)), Some(N::UInt(window))) = (
        value.field("console"),
        value.field("text"),
        value.field("window"),
    ) else {
        return;
    };
    if let Some(console) = world.entity_by_net(*target) {
        let lease = ConsoleAnnouncementLease {
            console,
            origin,
            window: *window,
        };
        let _ = submit_console_announcement(world, lease, text);
    }
}

pub(super) fn refresh_permission(world: &mut World, actor: EntityUid, console: EntityUid) {
    let Some(window) = world
        .get::<StationEmergencyConsole>(console)
        .and_then(|state| state.viewers.get(&actor))
    else {
        return;
    };
    let control = InputControl {
        entity: actor,
        generation: window.generation,
        round: window.context.round,
        track_held: false,
    };
    let permitted = current_window(world, console, (window.context.connection, control))
        .is_ok_and(|(state, _, _)| world.current_tick() >= state.next_announcement_at);
    if permitted != window.may_announce {
        world
            .get_mut::<StationEmergencyConsole>(console)
            .unwrap()
            .viewers
            .get_mut(&actor)
            .unwrap()
            .may_announce = permitted;
        world.dirty::<StationEmergencyConsole>(console);
    }
}

fn current_window(
    world: &World,
    console: EntityUid,
    (connection, control): (ConnectionId, InputControl),
) -> Result<(&StationEmergencyConsole, &Window, EntityUid), CommsReject> {
    if !command_events_enabled(world) || world.terminating_or_deleted(console) {
        return Err(CommsReject::Unavailable);
    }
    let state = world
        .get::<StationEmergencyConsole>(console)
        .ok_or(CommsReject::Unavailable)?;
    if state.announcement_cooldown_ticks.is_none() {
        return Err(CommsReject::Unavailable);
    }
    let actor = control.entity;
    let window = state.viewers.get(&actor).ok_or(CommsReject::Stale)?;
    if window.context.connection != connection
        || window.context.round != control.round
        || window.generation != control.generation
        || world.current_tick() >= window.expires_at
        || !live_context(world, actor, console, &window.context)
        || world
            .resource::<Players>()
            .and_then(|players| players.session(&window.context.user))
            .is_none_or(|session| session.control_generation() != control.generation)
    {
        return Err(CommsReject::Stale);
    }
    if !captain_with_command(world, actor, &window.context).map_err(|_| CommsReject::Stale)? {
        return Err(CommsReject::Forbidden);
    }
    let map = world
        .get::<Transform>(console)
        .and_then(Transform::map_uid)
        .filter(|&map| {
            state.hub == Some(map) && world.has::<Map>(map) && !world.terminating_or_deleted(map)
        })
        .ok_or(CommsReject::NoRoute)?;
    Ok((state, window, map))
}

pub(super) fn configured_cooldown(data: &ComponentData<'_>) -> Result<Option<u32>, FieldError> {
    data.int(COOLDOWN_FIELD)?
        .map(|value| {
            u32::try_from(value)
                .ok()
                .filter(|&ticks| ticks > 0)
                .ok_or_else(|| FieldError {
                    component: data.component().to_owned(),
                    field: COOLDOWN_FIELD.to_owned(),
                    pos: data.get(COOLDOWN_FIELD).map(|node| node.pos),
                    message: "a positive number of ticks is required".to_owned(),
                })
        })
        .transpose()
}

pub(super) fn install(world: &mut World, console: EntityUid) {
    if command_events_enabled(world)
        && world
            .get::<StationEmergencyConsole>(console)
            .is_some_and(|state| state.announcement_cooldown_ticks.is_some())
    {
        register_announcement_provider(world, SOURCE, CaptainRadio);
    }
}

struct CaptainRadio;

impl AnnouncementProvider for CaptainRadio {
    fn authorize(&self, world: &World, source: &str, scope: AnnouncementScope) -> Option<Arc<str>> {
        (source == SOURCE
            && command_events_enabled(world)
            && matches!(scope, AnnouncementScope::Map(_)))
        .then(|| Arc::from(LABEL))
    }

    fn contains_hub(&self, _: &World, _: EntityUid, _: EntityUid) -> bool {
        false
    }
}
