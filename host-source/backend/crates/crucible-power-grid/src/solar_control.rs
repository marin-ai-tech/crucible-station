//! Original server-only tracker groups and bound console operation.
use crate::{Side, SolarIncident, SolarMount, SolarPanel, map_sun_state};
use crucible_access::check_access;
use crucible_ecs::{
    Component, ComponentAdd, ComponentRemove, EntityUid, System, SystemInit, World,
};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_interaction::{
    Hands, InteractHand, InteractionKind, InteractionRequest, active_hand_item, check_reach,
    interact_from_hand,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase, TickPhase};
use crucible_map::{Map, MapGrid, Transform};
use crucible_players::{ConnectionId, PlayerControlled, Players};
use crucible_proto::FieldType;
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_roles::{AdmissionContext, is_authoritative};
use std::collections::BTreeMap;

const MAX_PANELS: usize = 128;
const RANGE: f32 = 1.5;

struct SolarTracker {
    group: String,
    enabled: bool,
}
impl Component for SolarTracker {}
struct SolarConsole {
    group: String,
}
impl Component for SolarConsole {}
struct SolarPanelLink {
    group: String,
}
impl Component for SolarPanelLink {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Bound {
    actor: EntityUid,
    target: EntityUid,
    connection: ConnectionId,
    control: InputControl,
    sequence: u32,
}
#[derive(Clone, Copy)]
struct Scope {
    bound: Bound,
    claimed: bool,
}
#[derive(Default)]
struct Registry {
    next: u64,
    identities: BTreeMap<(EntityUid, u8), u64>,
    pending: Option<Scope>,
}
fn added(world: &mut World, uid: EntityUid, kind: u8) {
    let Some(registry) = world.resource_mut::<Registry>() else {
        return;
    };
    if let Some(next) = registry.next.checked_add(1) {
        registry.next = next;
        registry.identities.insert((uid, kind), next);
    } else {
        registry.identities.remove(&(uid, kind));
    }
}
fn removed(world: &mut World, uid: EntityUid, kind: u8) {
    if let Some(registry) = world.resource_mut::<Registry>() {
        registry.identities.remove(&(uid, kind));
    }
}
fn identity(world: &World, uid: EntityUid, kind: u8) -> Option<u64> {
    world
        .resource::<Registry>()?
        .identities
        .get(&(uid, kind))
        .copied()
}
fn current(world: &World, bound: Bound) -> bool {
    let Some(players) = world.resource::<Players>() else {
        return false;
    };
    let Some(user) = players.user_of(bound.actor) else {
        return false;
    };
    let Some(session) = players.session(user) else {
        return false;
    };
    if !world.has::<PlayerControlled>(bound.actor)
        || bound.control.entity != bound.actor
        || session.connection() != bound.connection
        || session.control_generation() != bound.control.generation
    {
        return false;
    }
    let Ok(context) = AdmissionContext::capture(world, user, bound.connection) else {
        return false;
    };
    context.round == bound.control.round && is_authoritative(world, &context, bound.actor)
}
fn installed(world: &World, uid: EntityUid) -> Option<(EntityUid, EntityUid)> {
    if world.terminating_or_deleted(uid) {
        return None;
    }
    let t = world.get::<Transform>(uid)?;
    let map = t.map_uid()?;
    let grid = t.grid_uid()?;
    if !t.anchored()
        || t.parent() != Some(grid)
        || world.terminating_or_deleted(map)
        || world.terminating_or_deleted(grid)
        || !world.has::<MapGrid>(grid)
        || world.get::<Map>(map).is_none_or(Map::paused)
    {
        return None;
    }
    Some((map, grid))
}

#[derive(PartialEq)]
struct Snapshot {
    console_generation: u64,
    tracker: EntityUid,
    tracker_generation: u64,
    enabled: bool,
    map: EntityUid,
    grid: EntityUid,
    panels: Vec<(EntityUid, u64, u64, Side, Transform)>,
}
fn snapshot(world: &World, console: EntityUid) -> Option<Snapshot> {
    let group = &world.get::<SolarConsole>(console)?.group;
    let (map, grid) = installed(world, console)?;
    map_sun_state(world, map, world.current_tick())?;
    if world
        .query::<(SolarConsole, Transform)>()
        .into_snapshot()
        .into_iter()
        .filter(|&other| {
            world
                .get::<SolarConsole>(other)
                .is_some_and(|c| c.group == *group)
                && installed(world, other) == Some((map, grid))
        })
        .count()
        != 1
    {
        return None;
    }
    let mut trackers = world
        .query::<(SolarTracker, Transform)>()
        .into_snapshot()
        .into_iter()
        .filter(|&uid| {
            world
                .get::<SolarTracker>(uid)
                .is_some_and(|t| t.group == *group)
                && installed(world, uid) == Some((map, grid))
        });
    let tracker = trackers.next()?;
    if trackers.next().is_some() {
        return None;
    }
    let state = world.get::<SolarTracker>(tracker)?;
    let mut panels = Vec::new();
    for uid in world.query::<(SolarPanelLink, Transform)>().into_snapshot() {
        let link = world.get::<SolarPanelLink>(uid)?;
        let t = world.get::<Transform>(uid)?;
        if link.group != *group || t.map_uid() != Some(map) || t.grid_uid() != Some(grid) {
            continue;
        }
        if installed(world, uid) != Some((map, grid))
            || !world.has::<SolarPanel>(uid)
            || world.has::<SolarIncident>(uid)
        {
            return None;
        }
        let mount = world.get::<SolarMount>(uid)?;
        panels.push((
            uid,
            identity(world, uid, 2)?,
            identity(world, uid, 3)?,
            mount.facing(),
            t.clone(),
        ));
        if panels.len() > MAX_PANELS {
            return None;
        }
    }
    if panels.is_empty() {
        return None;
    }
    panels.sort_by_key(|entry| entry.0);
    Some(Snapshot {
        console_generation: identity(world, console, 0)?,
        tracker,
        tracker_generation: identity(world, tracker, 1)?,
        enabled: state.enabled,
        map,
        grid,
        panels,
    })
}

fn choose_normal(direction: Side, angle: f64) -> Option<Side> {
    if !angle.is_finite() {
        return None;
    }
    let (x, y) = match direction {
        Side::North => (0.0, 1.0),
        Side::East => (1.0, 0.0),
        Side::South => (0.0, -1.0),
        Side::West => (-1.0, 0.0),
    };
    let (sin, cos) = angle.sin_cos();
    let (local_x, local_y) = (x * cos + y * sin, -x * sin + y * cos);
    Some(if local_x.abs() >= local_y.abs() {
        if local_x >= 0.0 {
            Side::East
        } else {
            Side::West
        }
    } else if local_y >= 0.0 {
        Side::North
    } else {
        Side::South
    })
}

fn update(world: &mut World) {
    if world
        .resource::<CurrentRoundPhase>()
        .is_none_or(|phase| phase.phase != RoundPhase::InRound)
    {
        return;
    }
    // An installed console is the authoritative group configuration; duplicates fail closed.
    for console in world.query::<(SolarConsole, Transform)>().into_snapshot() {
        let Some(snapshot) = snapshot(world, console) else {
            continue;
        };
        if !snapshot.enabled {
            continue;
        }
        let Some(Some(direction)) = map_sun_state(world, snapshot.map, world.current_tick()) else {
            continue;
        };
        let normals: Option<Vec<_>> = snapshot
            .panels
            .iter()
            .map(|(uid, _, _, _, t)| {
                choose_normal(direction, t.world_rotation()).map(|side| (*uid, side))
            })
            .collect();
        let Some(normals) = normals else {
            continue;
        };
        for (uid, side) in normals {
            if let Some(mount) = world.get_mut::<SolarMount>(uid)
                && mount.facing() != side
            {
                mount.set_facing(side);
                world.dirty::<SolarMount>(uid);
            }
        }
    }
}

fn group(data: &ComponentData<'_>) -> Result<String, FieldError> {
    data.string("group")?
        .filter(|s| !s.trim().is_empty() && s.len() <= 64)
        .ok_or_else(|| FieldError {
            component: data.component().to_owned(),
            field: "group".into(),
            pos: data.get("group").map(|n| n.pos),
            message: "expected a nonempty group of at most 64 bytes".into(),
        })
}
/// Prototype and tick-phase names chosen by the embedding extension.
#[derive(Clone, Copy)]
pub struct Names {
    pub tracker: &'static str,
    pub console: &'static str,
    pub panel_link: &'static str,
    pub tick_phase: &'static str,
}

type Feedback = fn(&mut World, EntityUid, &'static str);

struct SolarControlSystem(Feedback);
impl System for SolarControlSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<SolarConsole, ComponentAdd, _>(|w, u, _| added(w, u, 0));
        init.subscribe::<SolarTracker, ComponentAdd, _>(|w, u, _| added(w, u, 1));
        init.subscribe::<SolarPanelLink, ComponentAdd, _>(|w, u, _| added(w, u, 2));
        init.subscribe::<SolarMount, ComponentAdd, _>(|w, u, _| added(w, u, 3));
        init.subscribe::<SolarConsole, ComponentRemove, _>(|w, u, _| removed(w, u, 0));
        init.subscribe::<SolarTracker, ComponentRemove, _>(|w, u, _| removed(w, u, 1));
        init.subscribe::<SolarPanelLink, ComponentRemove, _>(|w, u, _| removed(w, u, 2));
        init.subscribe::<SolarMount, ComponentRemove, _>(|w, u, _| removed(w, u, 3));
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
                return;
            }
            let Some((connection, control)) = input.origin else {
                return;
            };
            let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
                return;
            };
            if !world.has::<SolarConsole>(target) || active_hand_item(world, actor) != Ok(None) {
                return;
            }
            let bound = Bound {
                actor,
                target,
                connection,
                control,
                sequence: input.sequence,
            };
            if !current(world, bound) {
                return;
            }
            let Some(registry) = world.resource_mut::<Registry>() else {
                return;
            };
            let previous = registry.pending.replace(Scope {
                bound,
                claimed: false,
            });
            let _ = interact_from_hand(
                world,
                InteractionRequest {
                    actor,
                    target,
                    kind: InteractionKind::Hand,
                    range: RANGE,
                },
            );
            if let Some(registry) = world.resource_mut::<Registry>() {
                registry.pending = previous;
            }
        });
        let feedback = self.0;
        init.subscribe::<SolarConsole, InteractHand, _>(move |world, uid, event| {
            if event.handled || event.request.target != uid {
                return;
            }
            event.handled = true;
            let Some(scope) = world
                .resource_mut::<Registry>()
                .and_then(|r| r.pending.as_mut())
            else {
                return;
            };
            if scope.claimed {
                return;
            }
            scope.claimed = true;
            let bound = scope.bound;
            if bound.actor != event.request.actor
                || bound.target != uid
                || !current(world, bound)
                || active_hand_item(world, bound.actor) != Ok(None)
            {
                return;
            }
            let Some(before) = snapshot(world, uid) else {
                return;
            };
            if !check_access(world, bound.actor, uid)
                || !current(world, bound)
                || active_hand_item(world, bound.actor) != Ok(None)
                || check_reach(world, event.request).is_err()
                || snapshot(world, uid).as_ref() != Some(&before)
            {
                return;
            }
            let Some(tracker) = world.get_mut::<SolarTracker>(before.tracker) else {
                return;
            };
            tracker.enabled = !before.enabled;
            world.dirty::<SolarTracker>(before.tracker);
            feedback(
                world,
                bound.actor,
                if before.enabled {
                    "Solar tracking disabled."
                } else {
                    "Solar tracking enabled."
                },
            );
        });
    }
}
/// Registers tracker groups and the authoritative hand interaction for their consoles.
pub fn register(ctx: &mut RegisterContext<'_>, names: Names, feedback: Feedback) {
    ctx.resource(Registry::default())
        .component(
            ComponentSpec::<SolarTracker>::new(names.tracker)
                .field("group", FieldType::String)
                .from_prototype(|d| {
                    Ok(SolarTracker {
                        group: group(d)?,
                        enabled: false,
                    })
                }),
        )
        .component(
            ComponentSpec::<SolarConsole>::new(names.console)
                .field("group", FieldType::String)
                .from_prototype(|d| Ok(SolarConsole { group: group(d)? })),
        )
        .component(
            ComponentSpec::<SolarPanelLink>::new(names.panel_link)
                .field("group", FieldType::String)
                .from_prototype(|d| Ok(SolarPanelLink { group: group(d)? })),
        )
        .system(SolarControlSystem(feedback))
        .tick_phase(TickPhase::Input, names.tick_phase, |world, _| update(world));
}
