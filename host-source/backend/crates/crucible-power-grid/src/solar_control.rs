//! Original server-only tracker groups and bound console operation.
use crate::{
    MAX_TILT_TENTHS, Side, SolarIncident, SolarMount, SolarPanel, angle_between, map_sun,
    map_sun_state, panel_tenths,
};
use crucible_access::{check_access, check_worn_access};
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
/// How fast a tracker tilts its panels, in tenths of a degree a tick: twice as fast as the sun
/// of a 3600-tick day moves, so a tracking group catches up and holds.
pub const TRACKER_TENTHS_PER_TICK: i32 = 2;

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

/// One tick of a tracker on one panel: the bracket latches to the sun's sector at once. A panel the
/// tracker takes over turns straight to the sun's exact angle; a tracked panel keeps the angle it
/// had and tilts towards the sun at [`TRACKER_TENTHS_PER_TICK`], at most [`MAX_TILT_TENTHS`] from
/// the bracket. Sectors meet at the tilt limit, so a tracked panel follows the sun across them
/// without a jump and only catches up after the night.
pub fn track(
    mount: &SolarMount,
    side: Side,
    rotation: f64,
    sun_tenths: Option<u32>,
) -> (Side, i16) {
    let now = panel_tenths(mount, rotation);
    let latched = SolarMount::new(side);
    let bracket = panel_tenths(&latched, rotation);
    let kept = angle_between(bracket, now);
    let wanted = sun_tenths.map_or(kept, |sun| angle_between(bracket, sun as i32));
    let limit = i32::from(MAX_TILT_TENTHS);
    let wanted = wanted.clamp(-limit, limit);
    if mount.tilt_tenths().is_none() {
        return (side, wanted as i16);
    }
    let kept = kept.clamp(-limit, limit);
    let step = (wanted - kept).clamp(-TRACKER_TENTHS_PER_TICK, TRACKER_TENTHS_PER_TICK);
    (side, (kept + step) as i16)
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
        let sun =
            map_sun(world, snapshot.map).and_then(|sun| sun.angle_tenths(world.current_tick()));
        for (uid, side) in normals {
            let Some(rotation) = world.get::<Transform>(uid).map(Transform::world_rotation) else {
                continue;
            };
            let Some(mount) = world.get::<SolarMount>(uid).copied() else {
                continue;
            };
            let (facing, tilt) = track(&mount, side, rotation, sun);
            if mount.facing() != facing || mount.tilt_tenths() != Some(tilt) {
                if let Some(mount) = world.get_mut::<SolarMount>(uid) {
                    mount.set_tracked(facing, tilt);
                }
                world.dirty::<SolarMount>(uid);
            }
        }
    }
}

/// A solar group as its console sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SolarReadout {
    pub grid: EntityUid,
    /// The tracker turns the panels to the sun.
    pub enabled: bool,
    /// Where the sun shines from now; `None` in the dark.
    pub sun: Option<Side>,
    pub panels: Vec<EntityUid>,
    /// Panels turned to the sun.
    pub facing: usize,
    /// Panels that are not broken.
    pub intact: usize,
    /// Where the sun stands in tenths of a degree, counterclockwise from east; `None` at night.
    pub sun_tenths: Option<u32>,
    /// The mean angle the panels face, in tenths of a degree.
    pub panel_tenths: u32,
    /// How fast the tracker tilts the panels, in tenths of a degree a tick.
    pub tracker_tenths_per_tick: u32,
}

/// The installed solar consoles of the world.
pub fn solar_consoles(world: &World) -> Vec<EntityUid> {
    world.query::<(SolarConsole, Transform)>().into_snapshot()
}

pub fn is_solar_console(world: &World, entity: EntityUid) -> bool {
    world.has::<SolarConsole>(entity) && !world.terminating_or_deleted(entity)
}

/// Reads the group of a console; `None` when the group is not complete or the map has no sun.
pub fn solar_readout(world: &World, console: EntityUid) -> Option<SolarReadout> {
    let snapshot = snapshot(world, console)?;
    let sun = map_sun_state(world, snapshot.map, world.current_tick()).flatten();
    let sun_tenths =
        map_sun(world, snapshot.map).and_then(|sun| sun.angle_tenths(world.current_tick()));
    let angles: Vec<(i32, bool)> = snapshot
        .panels
        .iter()
        .filter_map(|(uid, _, _, _, t)| {
            let mount = world.get::<SolarMount>(*uid)?;
            Some((
                panel_tenths(mount, t.world_rotation()),
                mount.tilt_tenths().is_some(),
            ))
        })
        .collect();
    let facing = snapshot
        .panels
        .iter()
        .zip(&angles)
        .filter(|((_, _, _, side, t), (angle, tracked))| {
            let (angle, tracked) = (*angle, *tracked);
            if tracked {
                sun_tenths
                    .is_some_and(|sun| angle_between(angle, sun as i32).abs() <= FACING_TENTHS)
            } else {
                sun.and_then(|sun| choose_normal(sun, t.world_rotation())) == Some(*side)
            }
        })
        .count();
    let panel_mean = mean_angle(angles.iter().map(|&(angle, _)| angle));
    let intact = snapshot
        .panels
        .iter()
        .filter(|(uid, ..)| {
            world
                .get::<SolarPanel>(*uid)
                .is_some_and(|panel| panel.intact())
        })
        .count();
    Some(SolarReadout {
        grid: snapshot.grid,
        enabled: snapshot.enabled,
        sun,
        panels: snapshot.panels.iter().map(|entry| entry.0).collect(),
        facing,
        intact,
        sun_tenths,
        panel_tenths: panel_mean,
        tracker_tenths_per_tick: TRACKER_TENTHS_PER_TICK as u32,
    })
}

/// A panel within this many tenths of a degree of the sun counts as facing it.
const FACING_TENTHS: i32 = 150;

/// The mean of angles in tenths of a degree, taken around the circle.
fn mean_angle(angles: impl Iterator<Item = i32>) -> u32 {
    let (mut x, mut y) = (0.0f64, 0.0f64);
    for angle in angles {
        let (sin, cos) = (f64::from(angle) / 10.0).to_radians().sin_cos();
        x += cos;
        y += sin;
    }
    if x == 0.0 && y == 0.0 {
        return 0;
    }
    ((y.atan2(x).to_degrees() * 10.0).round() as i32).rem_euclid(3600) as u32
}

fn console_request(actor: EntityUid, console: EntityUid) -> InteractionRequest {
    InteractionRequest {
        actor,
        target: console,
        kind: InteractionKind::Hand,
        range: RANGE,
    }
}

/// Whether the actor could switch the tracker of a console now, without doing it.
pub fn may_switch_tracker(world: &World, actor: EntityUid, console: EntityUid) -> bool {
    is_solar_console(world, console)
        && active_hand_item(world, actor) == Ok(None)
        && snapshot(world, console).is_some()
        && check_worn_access(world, actor, console)
        && check_reach(world, console_request(actor, console)).is_ok()
}

/// Switches the tracker of a console the way `Use` with an empty hand does, for a controller that
/// bound the user itself, such as the engine console window. Returns whether it now tracks.
pub fn switch_tracker(
    world: &mut World,
    actor: EntityUid,
    console: EntityUid,
) -> Result<bool, &'static str> {
    if !is_solar_console(world, console) || active_hand_item(world, actor) != Ok(None) {
        return Err("refused");
    }
    let before = snapshot(world, console).ok_or("refused")?;
    if !check_access(world, actor, console) {
        return Err("no-access");
    }
    if check_reach(world, console_request(actor, console)).is_err() {
        return Err("too-far");
    }
    let tracker = world
        .get_mut::<SolarTracker>(before.tracker)
        .ok_or("refused")?;
    tracker.enabled = !before.enabled;
    world.dirty::<SolarTracker>(before.tracker);
    Ok(!before.enabled)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tracker_latches_the_bracket_and_tilts_towards_the_exact_sun() {
        let north = SolarMount::new(Side::North);
        assert_eq!(
            track(&north, Side::East, 0.0, Some(100)),
            (Side::East, 100),
            "a panel the tracker takes over turns straight to the sun"
        );
        let mut morning = SolarMount::new(Side::West);
        morning.set_tracked(Side::West, -450);
        let (side, tilt) = track(&morning, Side::East, 0.0, Some(3150));
        assert_eq!(side, Side::East);
        assert_eq!(
            tilt,
            450 - TRACKER_TENTHS_PER_TICK as i16,
            "after the night it keeps its angle, then turns"
        );
        let mut dusk = SolarMount::new(Side::East);
        dusk.set_tracked(Side::East, 450);
        assert_eq!(
            track(&dusk, Side::North, 0.0, Some(452)),
            (Side::North, -448),
            "it follows the sun across a sector without a jump"
        );
        let mut mount = SolarMount::new(Side::East);
        mount.set_tracked(Side::East, 0);
        for _ in 0..1000 {
            let (side, tilt) = track(&mount, Side::East, 0.0, Some(100));
            mount.set_tracked(side, tilt);
        }
        assert_eq!(mount.tilt_tenths(), Some(100));
        assert_eq!(panel_tenths(&mount, 0.0), 100);
        let (_, tilt) = track(&mount, Side::East, 0.0, None);
        assert_eq!(tilt, 100, "it holds at night");
    }

    #[test]
    fn mean_angles_wrap_around_east() {
        assert_eq!(mean_angle([3500, 100].into_iter()), 0);
        assert_eq!(mean_angle([900, 900].into_iter()), 900);
    }
}
