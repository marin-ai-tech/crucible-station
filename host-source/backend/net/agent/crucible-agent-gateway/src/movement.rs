//! Route over reachable cells with a repeated check of the nearest transition.
//!
//! Path cells come from one of two sources: the seat's observed cells (`core.move_to`:
//! the path is searched over visible tiles and closed doors of the observation) or cells given by the
//! extension rules for executing a target ([`Motion::along`]: an authoritative route over the map and doors,
//! which the character ID opens). The movement is the same in both cases: direction keys, like a
//! human; a closed door on the path is opened when the body pushes against it, and a body that
//! makes no progress for [`MAX_STALLED_TICKS`] ticks stops.

use std::collections::VecDeque;

use crucible_ai::{SightGeometry, bounded_grid_path};
use crucible_ecs::{EntityUid, World};
use crucible_map::{MapGrid, Transform, Vec2, Vector2i, to_world};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};

use crate::observation::Observation;
use crate::registry::MoveTarget;

const ARRIVAL: f32 = 0.27;
const APPROACH: f32 = 1.05;
const MAX_VISITED_TILES: u32 = 1024;
const MAX_STALLED_TICKS: u32 = 20;

pub(super) enum MotionStep {
    Press(&'static str),
    Arrived,
    Blocked,
}

/// Where the movement takes the path cells from.
enum Source {
    /// A point or an observation entity: a path over the observed cells.
    Observed(MoveTarget),
    /// Cells of the grid `grid` given by the extension rules; `end` is the arrival cell.
    Given { grid: EntityUid, end: Vector2i },
}

pub(super) struct Motion {
    source: Source,
    destination: Option<Vector2i>,
    route: VecDeque<Vector2i>,
    last_position: Option<[f32; 2]>,
    stalled_ticks: u32,
}

impl Motion {
    pub(super) fn new(target: MoveTarget) -> Self {
        Self {
            source: Source::Observed(target),
            destination: None,
            route: VecDeque::new(),
            last_position: None,
            stalled_ticks: 0,
        }
    }

    /// Movement over the cells `route` of the grid `grid` in order to the center of the last one. Cells with
    /// an observation are not checked: the extension rules gave them from the authoritative map. An empty route
    /// leads to the center of the cell `at`.
    pub(super) fn along(grid: EntityUid, route: Vec<Vector2i>, at: Vector2i) -> Self {
        let end = route.last().copied().unwrap_or(at);
        Self {
            source: Source::Given { grid, end },
            destination: Some(end),
            route: route.into(),
            last_position: None,
            stalled_ticks: 0,
        }
    }

    pub(super) fn step(
        &mut self,
        world: &World,
        actor: EntityUid,
        observation: &Observation,
    ) -> MotionStep {
        let target = match self.source {
            Source::Observed(target) => target,
            Source::Given { grid, end } => {
                return self.step_along(world, observation, grid, end);
            }
        };
        let Some(grid_net) = observation.grid else {
            return MotionStep::Blocked;
        };
        let (Some(grid), Some(origin), Some(transform)) = (
            world.entity_by_net(grid_net),
            observation.self_position(),
            world.get::<Transform>(actor),
        ) else {
            return MotionStep::Blocked;
        };
        let (goal, target, arrival) = match target {
            MoveTarget::Position(point) => (point, None, ARRIVAL),
            MoveTarget::Entity(net) => {
                let Some(entity) = observation
                    .entities
                    .get(&net)
                    .filter(|entity| entity.grid == observation.grid)
                else {
                    return MotionStep::Blocked;
                };
                let Some(point) = entity.position else {
                    return MotionStep::Blocked;
                };
                (point, world.entity_by_net(net), APPROACH)
            }
        };
        let cell = MapGrid::tile_indices(Vec2::new(goal[0], goal[1]));
        let start = MapGrid::tile_indices(Vec2::new(origin[0], origin[1]));
        // A closed door on the route is entered like a player bumps it (`Observation::closed_doors`).
        let doors = observation.closed_doors();
        let known = |tile: Vector2i| {
            observation.tiles.contains_key(&(tile.x, tile.y))
                || doors.contains_key(&(tile.x, tile.y))
        };
        let door_at = |point: [f32; 2]| {
            let tile = MapGrid::tile_indices(Vec2::new(point[0], point[1]));
            doors
                .get(&(tile.x, tile.y))
                .and_then(|&net| world.entity_by_net(net))
        };
        if !known(cell) || !known(start) {
            return MotionStep::Blocked;
        }
        if distance_squared(origin, goal) <= arrival * arrival {
            return MotionStep::Arrived;
        }
        if self.stalled(origin) {
            return MotionStep::Blocked;
        }

        let sight = SightGeometry::new(world, transform.map_id());
        let absolute = |local: [f32; 2]| to_world(world, grid, Vec2::new(local[0], local[1]));
        // A step into or out of a closed door's cell is not hidden by that door.
        let clear = |from, to| {
            let passing = door_at(from).or_else(|| door_at(to)).or(target);
            absolute(from)
                .zip(absolute(to))
                .is_some_and(|(from, to)| sight.visible(actor, passing, from, to))
        };
        if self.destination != Some(cell) {
            let Some(route) = bounded_grid_path(start, cell, MAX_VISITED_TILES, |from, to| {
                known(to) && clear(center(from), center(to))
            }) else {
                return MotionStep::Blocked;
            };
            self.destination = Some(cell);
            self.route = route;
        }
        self.pass_reached(origin);
        let waypoint = if let Some(&next) = self.route.front() {
            if !known(next) {
                return MotionStep::Blocked;
            }
            center(next)
        } else {
            goal
        };
        if !clear(origin, waypoint) {
            return MotionStep::Blocked;
        }
        press_towards(world, grid, origin, waypoint)
    }

    /// Step over extension-rule cells: a body on the route grid goes to the next cell until it
    /// is at the center of the last one. A different grid or a body without a position stops.
    fn step_along(
        &mut self,
        world: &World,
        observation: &Observation,
        grid: EntityUid,
        end: Vector2i,
    ) -> MotionStep {
        let (Some(origin), Some(current)) = (
            observation.self_position(),
            observation.grid.and_then(|net| world.entity_by_net(net)),
        ) else {
            return MotionStep::Blocked;
        };
        if current != grid {
            return MotionStep::Blocked;
        }
        let goal = center(end);
        if distance_squared(origin, goal) <= ARRIVAL * ARRIVAL {
            return MotionStep::Arrived;
        }
        if self.stalled(origin) {
            return MotionStep::Blocked;
        }
        self.pass_reached(origin);
        let waypoint = self.route.front().map_or(goal, |&next| center(next));
        press_towards(world, grid, origin, waypoint)
    }

    /// Accounts for a tick without body progress: `true` if the body has stood for [`MAX_STALLED_TICKS`] ticks
    /// in a row.
    fn stalled(&mut self, origin: [f32; 2]) -> bool {
        if self
            .last_position
            .is_some_and(|last| distance_squared(last, origin) < 0.000_001)
        {
            self.stalled_ticks += 1;
            if self.stalled_ticks >= MAX_STALLED_TICKS {
                return true;
            }
        } else {
            self.stalled_ticks = 0;
        }
        self.last_position = Some(origin);
        false
    }

    /// Removes from the start of the path the cells at whose center the body already stands.
    fn pass_reached(&mut self, origin: [f32; 2]) {
        while self
            .route
            .front()
            .is_some_and(|&next| distance_squared(origin, center(next)) <= ARRIVAL * ARRIVAL)
        {
            self.route.pop_front();
        }
    }
}

/// Direction key from `origin` to `waypoint` (local coordinates of the grid `grid`): by the larger
/// component of the displacement in world coordinates.
fn press_towards(
    world: &World,
    grid: EntityUid,
    origin: [f32; 2],
    waypoint: [f32; 2],
) -> MotionStep {
    let absolute = |local: [f32; 2]| to_world(world, grid, Vec2::new(local[0], local[1]));
    let Some(delta) = absolute(waypoint)
        .zip(absolute(origin))
        .map(|(end, start)| end - start)
    else {
        return MotionStep::Blocked;
    };
    let direction = if delta.x.abs() >= delta.y.abs() {
        if delta.x > 0.0 { MOVE_RIGHT } else { MOVE_LEFT }
    } else if delta.y > 0.0 {
        MOVE_UP
    } else {
        MOVE_DOWN
    };
    MotionStep::Press(direction)
}

fn center(cell: Vector2i) -> [f32; 2] {
    [cell.x as f32 + 0.5, cell.y as f32 + 0.5]
}

fn distance_squared(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}
