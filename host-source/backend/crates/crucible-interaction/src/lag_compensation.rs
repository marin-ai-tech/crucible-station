//! Lag compensation of player actions on moving targets.
//!
//! A client shows other entities a little in the past (it interpolates between snapshots), so a
//! player acts on a target where it saw it, not where the target is now. The server keeps a short
//! [`PositionHistory`] of free bodies and, while a player's input is dispatched
//! ([`crucible_replication::active_input_view`]), the reach check may use the target at the moment
//! the player saw it:
//!
//! - the moment is the client tick of the command minus the player's render delay, never earlier
//!   than [`MAX_REWIND_MS`] before the newest recorded tick;
//! - only the target is rewound: the actor stays where it is now;
//! - walls, windows and doors are taken at the current tick, and a closed door always wins: the
//!   rewound target counts only if nothing that blocks interaction now stands between the actor and
//!   the seen point or between the seen point and the target's current position;
//! - a target within reach now is accepted as before; rewinding only adds the seen moment.
//!
//! Checks outside a dispatched player input (long actions that continue, towing, AI, queries) and
//! players without a reported render delay use the current tick.

use std::collections::{HashMap, VecDeque, hash_map::Entry};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_loop::SimTime;
use crucible_map::{MapGrid, MapId, Transform, Vec2, grids_on_map, to_local};
use crucible_physics::BodyType;
use crucible_physics::ecs::{Fixtures, Physics};
use crucible_replication::{InputView, active_input_view};

/// The farthest a target is rewound and how much history is kept: 300 ms, 9 ticks at 30 Hz.
pub const MAX_REWIND_MS: u32 = 300;
/// Collision layer of the bodies that block interaction (`InteractImpassable` of the content's
/// collision groups): walls (`WallLayer` 223), windows and airlocks (`AirlockLayer` 205).
pub const INTERACT_IMPASSABLE: u32 = 1 << 7;
/// Tick rate assumed when the world has no simulation clock.
const DEFAULT_TICK_RATE: u32 = 30;
/// Sampling step along a segment, in tiles.
const SEGMENT_STEP: f32 = 0.1;
/// Upper bound of samples along one segment.
const MAX_SEGMENT_SAMPLES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    tick: u32,
    map: MapId,
    point: Vec2,
}

#[derive(Debug)]
struct Track {
    teleports: u32,
    visited: u32,
    /// Positions by ascending tick, one per tick in which the body moved; the first sample is at
    /// or before the start of the window.
    samples: VecDeque<Sample>,
}

/// Recent world positions of free (non-static, unanchored, standing on a grid or a map) bodies.
/// A body that stands still keeps one sample; a moving body keeps one sample per tick of the last
/// [`MAX_REWIND_MS`], so memory is bounded by the number of free bodies and the window.
#[derive(Debug, Default)]
pub struct PositionHistory {
    latest: Option<u32>,
    tracks: HashMap<EntityUid, Track>,
    scratch: Vec<(EntityUid, MapId, Vec2, u32)>,
}

impl PositionHistory {
    /// The newest recorded tick.
    pub fn latest(&self) -> Option<Tick> {
        self.latest.map(Tick)
    }

    /// Number of bodies with a history.
    pub fn tracked(&self) -> usize {
        self.tracks.len()
    }

    /// Number of samples kept for `entity`.
    pub fn samples(&self, entity: EntityUid) -> usize {
        self.tracks
            .get(&entity)
            .map_or(0, |track| track.samples.len())
    }

    /// Records the bodies' positions after tick `tick`; `window` is the history length in ticks.
    /// A teleport restarts a body's history; bodies not listed lose theirs.
    fn record(&mut self, tick: u32, window: u32, bodies: &[(EntityUid, MapId, Vec2, u32)]) {
        self.latest = Some(tick);
        let horizon = tick.saturating_sub(window);
        for &(entity, map, point, teleports) in bodies {
            let sample = Sample { tick, map, point };
            match self.tracks.entry(entity) {
                Entry::Vacant(vacant) => {
                    vacant.insert(Track {
                        teleports,
                        visited: tick,
                        samples: VecDeque::from([sample]),
                    });
                }
                Entry::Occupied(occupied) => {
                    let track = occupied.into_mut();
                    track.visited = tick;
                    if track.teleports != teleports {
                        track.teleports = teleports;
                        track.samples.clear();
                        track.samples.push_back(sample);
                        continue;
                    }
                    if track
                        .samples
                        .back()
                        .is_none_or(|last| last.map != map || last.point != point)
                    {
                        track.samples.push_back(sample);
                    }
                    while track.samples.len() > 1 && track.samples[1].tick <= horizon {
                        track.samples.pop_front();
                    }
                }
            }
        }
        self.tracks.retain(|_, track| track.visited == tick);
    }

    /// Position of `entity` at time `at`, in ticks: the last sample at or before it, interpolated
    /// towards the next tick's sample for a fractional time. Before the first sample, the first
    /// sample. `None` for a body without a history.
    pub fn position_at(&self, entity: EntityUid, at: f64) -> Option<(MapId, Vec2)> {
        let samples = &self.tracks.get(&entity)?.samples;
        let floor = at.floor().max(0.0);
        let tick = floor as u32;
        let fraction = (at - floor).clamp(0.0, 1.0) as f32;
        let after = samples.partition_point(|sample| sample.tick <= tick);
        let Some(index) = after.checked_sub(1) else {
            let first = samples.front()?;
            return Some((first.map, first.point));
        };
        let a = samples[index];
        if fraction > 0.0
            && let Some(b) = samples.get(after)
            && b.tick == tick + 1
            && b.map == a.map
        {
            return Some((a.map, a.point + (b.point - a.point) * fraction));
        }
        Some((a.map, a.point))
    }
}

/// History length in ticks for a tick rate: [`MAX_REWIND_MS`] rounded up, at least one tick.
pub fn window_ticks(tick_rate: u32) -> u32 {
    (MAX_REWIND_MS * tick_rate).div_ceil(1000).max(1)
}

/// The moment, in ticks, the player of `view` saw: the command's client tick (at most the newest
/// recorded tick) minus the render delay, capped to the window before the newest recorded tick.
pub fn seen_time(view: InputView, latest: Tick, tick_rate: u32) -> f64 {
    let latest = f64::from(latest.0);
    let delay = f64::from(view.delay_ms) * f64::from(tick_rate) / 1000.0;
    let seen = f64::from(view.client_tick.0).min(latest) - delay;
    seen.clamp(latest - f64::from(window_ticks(tick_rate)), latest)
}

fn tick_rate(world: &World) -> u32 {
    world
        .resource::<SimTime>()
        .map_or(DEFAULT_TICK_RATE, SimTime::tick_rate)
        .max(1)
}

/// Where the player controlling `actor` saw `target`, while that player's input is dispatched or
/// checked. `None` outside a player's input, for another actor or for a target without a history.
pub fn seen_position(world: &World, actor: EntityUid, target: EntityUid) -> Option<(MapId, Vec2)> {
    let view = active_input_view(world).filter(|view| view.actor == actor)?;
    let history = world.resource::<PositionHistory>()?;
    let at = seen_time(view, history.latest()?, tick_rate(world));
    history.position_at(target, at)
}

/// Why a rewound target is not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeenReach {
    /// No rewind applies, or the seen point is on another map or out of range.
    NotSeen,
    /// Something that blocks interaction stands, now, on the way to the seen point or between the
    /// seen point and the target.
    Blocked,
}

/// The seen point of `target` when the actor's player saw it within `range` of the actor's
/// current point `from` and nothing blocks the way now (see the module rules).
pub fn seen_within(
    world: &World,
    actor: EntityUid,
    target: EntityUid,
    range: f32,
    ignore: &[EntityUid],
) -> Result<Vec2, SeenReach> {
    let (Some((map, seen)), Some(from), Some((target_map, now))) = (
        seen_position(world, actor, target),
        placed(world, actor),
        placed(world, target),
    ) else {
        return Err(SeenReach::NotSeen);
    };
    if map != from.0 || map != target_map || !within(from.1, seen, range) {
        return Err(SeenReach::NotSeen);
    }
    if !clear_now(world, map, from.1, seen, ignore) || !clear_now(world, map, seen, now, ignore) {
        return Err(SeenReach::Blocked);
    }
    Ok(seen)
}

/// Whether the actor's player saw `target` within `range` and nothing blocks the way now.
pub fn reaches_seen(world: &World, actor: EntityUid, target: EntityUid, range: f32) -> bool {
    seen_within(world, actor, target, range, &[actor, target]).is_ok()
}

fn placed(world: &World, entity: EntityUid) -> Option<(MapId, Vec2)> {
    if world.terminating_or_deleted(entity) {
        return None;
    }
    let transform = world.get::<Transform>(entity)?;
    let point = transform.world_position();
    (transform.map_id() != MapId::NULLSPACE && point.x.is_finite() && point.y.is_finite())
        .then_some((transform.map_id(), point))
}

fn within(a: Vec2, b: Vec2, range: f32) -> bool {
    let x = f64::from(a.x) - f64::from(b.x);
    let y = f64::from(a.y) - f64::from(b.y);
    x * x + y * y <= f64::from(range).powi(2)
}

/// No body that blocks interaction ([`blocks_interaction`]) is anchored, at the current tick, on a
/// grid tile the segment from `from` to `to` (world points of `map`) crosses. `ignore` lists
/// entities that never block.
pub fn clear_now(world: &World, map: MapId, from: Vec2, to: Vec2, ignore: &[EntityUid]) -> bool {
    for grid in grids_on_map(world, map) {
        let (Some(cells), Some(a), Some(b)) = (
            world.get::<MapGrid>(grid),
            to_local(world, grid, from),
            to_local(world, grid, to),
        ) else {
            continue;
        };
        let steps = ((b - a).length() / SEGMENT_STEP)
            .ceil()
            .clamp(1.0, MAX_SEGMENT_SAMPLES as f32) as usize;
        let mut last = None;
        for step in 0..=steps {
            let cell = MapGrid::tile_indices(a + (b - a) * (step as f32 / steps as f32));
            if last == Some(cell) {
                continue;
            }
            last = Some(cell);
            if cells
                .anchored(cell)
                .iter()
                .any(|&entity| !ignore.contains(&entity) && blocks_interaction(world, entity))
            {
                return false;
            }
        }
    }
    true
}

/// A body that collides now with a hard fixture on the [`INTERACT_IMPASSABLE`] layer: a wall, a
/// window or a closed door (an open door does not collide).
pub fn blocks_interaction(world: &World, entity: EntityUid) -> bool {
    world
        .get::<Physics>(entity)
        .is_some_and(|physics| physics.can_collide)
        && world.get::<Fixtures>(entity).is_some_and(|fixtures| {
            fixtures.fixtures.iter().any(|(_, fixture)| {
                fixture.hard && fixture.collision_layer & INTERACT_IMPASSABLE != 0
            })
        })
}

/// Records free bodies after the physics of the current tick (`PostPhysics`).
pub(crate) fn record(world: &mut World) {
    let tick = world.current_tick().0;
    let window = window_ticks(tick_rate(world));
    let Some(mut bodies) = world
        .resource_mut::<PositionHistory>()
        .map(|history| std::mem::take(&mut history.scratch))
    else {
        return;
    };
    bodies.clear();
    {
        let world: &World = world;
        let mut query = world.query::<(Physics, Transform)>();
        while let Some(entity) = query.next(world) {
            let (Some(physics), Some(transform)) =
                (world.get::<Physics>(entity), world.get::<Transform>(entity))
            else {
                continue;
            };
            let parent = transform.parent();
            if physics.body_type == BodyType::Static
                || transform.anchored()
                || parent.is_none()
                || (parent != transform.grid_uid() && parent != transform.map_uid())
            {
                continue;
            }
            let point = transform.world_position();
            if transform.map_id() == MapId::NULLSPACE
                || !point.x.is_finite()
                || !point.y.is_finite()
            {
                continue;
            }
            bodies.push((
                entity,
                transform.map_id(),
                point,
                transform.teleport_count(),
            ));
        }
    }
    if let Some(history) = world.resource_mut::<PositionHistory>() {
        history.record(tick, window, &bodies);
        history.scratch = bodies;
    }
}

#[cfg(test)]
mod tests {
    use crucible_ecs::ComponentRegistration;
    use crucible_map::{anchor, create_grid, create_map, set_local_position, spawn_at};
    use crucible_physics::{Fixture, Shape};
    use crucible_replication::with_input_view;

    use super::*;
    use crate::{InteractionKind, InteractionReject, InteractionRequest, check_reach};

    fn two_entities() -> (EntityUid, EntityUid) {
        let (mut world, _) = World::builder().build().unwrap();
        (world.spawn(), world.spawn())
    }

    fn at(x: f32, y: f32) -> (MapId, Vec2) {
        (MapId(1), Vec2::new(x, y))
    }

    #[test]
    fn the_ring_keeps_one_sample_still_and_the_window_moving() {
        let (still, moving) = two_entities();
        let mut history = PositionHistory::default();
        for tick in 1..=30u32 {
            let x = tick as f32 * 0.1;
            history.record(
                tick,
                9,
                &[
                    (still, MapId(1), Vec2::new(5.0, 5.0), 0),
                    (moving, MapId(1), Vec2::new(x, 0.0), 0),
                ],
            );
            assert!(history.samples(moving) <= 10, "bounded at tick {tick}");
        }
        assert_eq!(history.latest(), Some(Tick(30)));
        assert_eq!(history.samples(still), 1);
        assert_eq!(history.samples(moving), 10);
        assert_eq!(history.position_at(still, 3.0), Some(at(5.0, 5.0)));
        assert_eq!(history.position_at(moving, 25.0), Some(at(2.5, 0.0)));
        // Between two consecutive ticks the position is interpolated.
        let (_, half) = history.position_at(moving, 25.5).unwrap();
        assert!((half.x - 2.55).abs() < 1e-4, "{half:?}");
        // Before the window the oldest kept sample answers.
        let (_, oldest) = history.position_at(moving, 2.0).unwrap();
        assert!((oldest.x - 2.1).abs() < 1e-4, "{oldest:?}");

        // A body that is no longer recorded loses its history; a teleport restarts it.
        history.record(31, 9, &[(moving, MapId(1), Vec2::new(40.0, 0.0), 1)]);
        assert_eq!(history.tracked(), 1);
        assert_eq!(history.samples(moving), 1);
        assert_eq!(history.position_at(moving, 25.0), Some(at(40.0, 0.0)));
    }

    #[test]
    fn a_pause_is_not_interpolated_across() {
        let (target, _) = two_entities();
        let mut history = PositionHistory::default();
        history.record(1, 9, &[(target, MapId(1), Vec2::new(0.0, 0.0), 0)]);
        for tick in 2..=4 {
            history.record(tick, 9, &[(target, MapId(1), Vec2::new(0.0, 0.0), 0)]);
        }
        history.record(5, 9, &[(target, MapId(1), Vec2::new(1.0, 0.0), 0)]);
        // Still until tick 4, then one step during tick 5.
        assert_eq!(history.position_at(target, 2.5), Some(at(0.0, 0.0)));
        let (_, between) = history.position_at(target, 4.5).unwrap();
        assert!((between.x - 0.5).abs() < 1e-6, "{between:?}");
    }

    #[test]
    fn the_rewind_is_capped_to_the_window() {
        let (actor, _) = two_entities();
        let view = |client_tick: u32, delay_ms: u16| InputView {
            actor,
            client_tick: Tick(client_tick),
            delay_ms,
        };
        assert_eq!(window_ticks(30), 9);
        assert_eq!(window_ticks(64), 20);
        // 67 ms at 30 Hz is two ticks.
        assert!((seen_time(view(100, 67), Tick(100), 30) - 97.99).abs() < 1e-9);
        // A command tick ahead of the newest state counts from the newest state.
        assert!((seen_time(view(105, 0), Tick(100), 30) - 100.0).abs() < 1e-9);
        // An old tick or a long delay never rewinds more than 300 ms.
        assert!((seen_time(view(10, 0), Tick(100), 30) - 91.0).abs() < 1e-9);
        assert!((seen_time(view(100, 2000), Tick(100), 30) - 91.0).abs() < 1e-9);
        assert!((seen_time(view(100, 2000), Tick(3), 30) - -6.0).abs() < 1e-9);
    }

    struct Corridor {
        world: World,
        actor: EntityUid,
        target: EntityUid,
        door: EntityUid,
    }

    fn set_door(world: &mut World, door: EntityUid, closed: bool) {
        world.get_mut::<Physics>(door).unwrap().can_collide = closed;
    }

    /// A corridor along x on one grid: the actor at x = 0.5, a door anchored on tile x = 2, the
    /// target recorded walking from x = 1.5 to x = 3.9 over ticks 1–7.
    fn corridor() -> Corridor {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        builder
            .register_component(ComponentRegistration::new::<Physics>("Physics", "test"))
            .unwrap()
            .register_component(ComponentRegistration::new::<Fixtures>("Fixtures", "test"))
            .unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PositionHistory::default());
        let (_, map) = create_map(&mut world);
        let grid = create_grid(&mut world, map, Vec2::ZERO).unwrap();
        let actor = spawn_at(&mut world, grid, Vec2::new(0.5, 0.5)).unwrap();
        let target = spawn_at(&mut world, grid, Vec2::new(1.5, 0.5)).unwrap();
        let door = spawn_at(&mut world, grid, Vec2::new(2.5, 0.5)).unwrap();
        anchor(&mut world, door).unwrap();
        let shape = Shape::circle(0.5, crucible_physics::Vec2::ZERO);
        world
            .add_component(
                door,
                Fixtures::single("fix1", Fixture::new(shape).with_collision(205, 0)),
            )
            .unwrap();
        world
            .add_component(door, Physics::new(BodyType::Static))
            .unwrap();
        set_door(&mut world, door, false);
        for body in [actor, target] {
            world
                .add_component(body, Physics::new(BodyType::KinematicController))
                .unwrap();
        }
        for (tick, x) in [1.5, 1.9, 2.3, 2.7, 3.1, 3.5, 3.9].into_iter().enumerate() {
            set_local_position(&mut world, target, Vec2::new(x, 0.5)).unwrap();
            world.set_current_tick(Tick(tick as u32 + 1));
            record(&mut world);
        }
        Corridor {
            world,
            actor,
            target,
            door,
        }
    }

    impl Corridor {
        /// The reach check of the actor's player whose command of `client_tick` saw the target
        /// with a 67 ms render delay (two ticks).
        fn reach(&mut self, client_tick: u32, range: f32) -> Result<(), InteractionReject> {
            let request = InteractionRequest {
                actor: self.actor,
                target: self.target,
                kind: InteractionKind::Hand,
                range,
            };
            let view = InputView {
                actor: self.actor,
                client_tick: Tick(client_tick),
                delay_ms: 67,
            };
            with_input_view(&mut self.world, Some(view), |world| {
                check_reach(world, request)
            })
        }
    }

    #[test]
    fn a_target_seen_within_reach_counts_through_an_open_door() {
        let mut corridor = corridor();
        // Now the target is 3.4 tiles away.
        let now = InteractionRequest {
            actor: corridor.actor,
            target: corridor.target,
            kind: InteractionKind::Hand,
            range: 1.5,
        };
        assert_eq!(
            check_reach(&corridor.world, now),
            Err(InteractionReject::OutOfRange)
        );
        // Tick 3 minus two ticks of delay: tick 1, x = 1.5, one tile away.
        assert_eq!(corridor.reach(3, 1.5), Ok(()));
        // Tick 5 minus two: x = 2.3, 1.8 tiles away, out of range at the seen moment too.
        assert_eq!(corridor.reach(5, 1.5), Err(InteractionReject::OutOfRange));
        // Another actor's check while this player's input is dispatched is not rewound.
        let other = InteractionRequest {
            actor: corridor.target,
            target: corridor.actor,
            ..now
        };
        let view = InputView {
            actor: corridor.actor,
            client_tick: Tick(3),
            delay_ms: 67,
        };
        assert_eq!(
            with_input_view(&mut corridor.world, Some(view), |world| check_reach(
                world, other
            )),
            Err(InteractionReject::OutOfRange)
        );
        assert!(!reaches_seen(
            &corridor.world,
            corridor.actor,
            corridor.target,
            1.5
        ));
    }

    #[test]
    fn a_door_closed_in_between_always_wins() {
        let mut corridor = corridor();
        assert_eq!(corridor.reach(3, 1.5), Ok(()));
        set_door(&mut corridor.world, corridor.door, true);
        assert!(blocks_interaction(&corridor.world, corridor.door));
        assert_eq!(corridor.reach(3, 1.5), Err(InteractionReject::Blocked));
        set_door(&mut corridor.world, corridor.door, false);
        assert_eq!(corridor.reach(3, 1.5), Ok(()));
    }

    #[test]
    fn the_cap_bounds_the_rewind() {
        let mut corridor = corridor();
        // Ten more still ticks at x = 3.9: tick 3 is now older than the window.
        for tick in 8..=17 {
            corridor.world.set_current_tick(Tick(tick));
            record(&mut corridor.world);
        }
        assert_eq!(corridor.reach(3, 1.5), Err(InteractionReject::OutOfRange));
    }
}
