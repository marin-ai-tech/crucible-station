use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};
use std::sync::Arc;

use crucible_ecs::{EntityUid, World};
use crucible_interaction::InteractionBlocker;
use crucible_map::{MapGrid, MapId, Transform, Vec2, Vector2i, get_tile, to_world};
use crucible_physics::ecs::{Fixtures, Physics};
use crucible_physics::{Aabb, BodyType, Shape, Transform as PhysicsTransform, Vec2 as PhysicsVec};

use crate::planner::Budget;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Obstacle {
    owner: EntityUid,
    bounds: Aabb,
    layer: u32,
    mask: u32,
}

pub(crate) fn geometry(world: &World, map: MapId) -> Arc<[Obstacle]> {
    let mut result = Vec::new();
    let mut query = world.query::<(Physics, Fixtures, Transform)>();
    while let Some(owner) = query.next(world) {
        if world.terminating_or_deleted(owner) || world.has::<MapGrid>(owner) {
            continue;
        }
        let (Some(physics), Some(fixtures), Some(transform)) = (
            world.get::<Physics>(owner),
            world.get::<Fixtures>(owner),
            world.get::<Transform>(owner),
        ) else {
            continue;
        };
        if transform.map_id() != map
            || !physics.can_collide
            || !matches!(physics.body_type, BodyType::Static | BodyType::Kinematic)
        {
            continue;
        }
        let pose = PhysicsTransform::new(
            point(transform.world_position()),
            transform.world_rotation() as f32,
        );
        for (_, fixture) in &fixtures.fixtures {
            if fixture.hard {
                result.push(Obstacle {
                    owner,
                    bounds: fixture.shape.aabb(pose),
                    layer: fixture.collision_layer,
                    mask: fixture.collision_mask,
                });
            }
        }
    }
    result.sort_by_key(|body| body.owner);
    result.into()
}

fn point(value: Vec2) -> PhysicsVec {
    PhysicsVec::new(value.x, value.y)
}

/// Edge of a square sight bin in world units.
const SIGHT_CELL: f32 = 4.0;
/// A wall is listed in every bin within this distance of its bounds. The slab test in
/// [`intersects`] cannot report a box that lies farther than this from a segment's bounding box
/// (see [`SightBins`]), so the bins under a segment hold every wall that can hide its end.
const SIGHT_MARGIN: f32 = 1.0;
/// Bin grids with more cells keep the full list instead.
const MAX_SIGHT_CELLS: i64 = 1 << 20;
/// Walls wider than this many bins on an axis are tested by every segment.
const MAX_WALL_CELLS: i64 = 64;
/// Longer segments are tested against every wall: the margin argument needs
/// `SIGHT_MARGIN / length` well above the `f32` rounding of the slab test.
const MAX_BINNED_SEGMENT: f32 = 4096.0;

/// Walls of a [`SightGeometry`] binned by their bounds. It changes how many walls a segment
/// tests, never the answer: a wall left out of the bins under a segment is disjoint from the
/// segment's bounding box by more than [`SIGHT_MARGIN`] on some axis, and [`intersects`] returns
/// `false` for it. On that axis both slab quotients are negative, or both exceed
/// `1 + SIGHT_MARGIN / length`, which `f32` rounding cannot bring back to `[0, 1]` for segments
/// shorter than [`MAX_BINNED_SEGMENT`].
struct SightBins {
    min: (i64, i64),
    width: i64,
    height: i64,
    /// Wall indices per bin, row by row.
    cells: Vec<Vec<u32>>,
    /// Walls without finite bounds or wider than [`MAX_WALL_CELLS`]: every segment tests them.
    everywhere: Vec<u32>,
}

fn sight_cell(value: f32) -> i64 {
    (value / SIGHT_CELL).floor() as i64
}

impl SightBins {
    fn new(obstacles: &[Obstacle]) -> Option<Self> {
        let ranges: Vec<_> = obstacles
            .iter()
            .map(|wall| {
                let bounds = wall.bounds;
                let values = [
                    bounds.lower.x,
                    bounds.lower.y,
                    bounds.upper.x,
                    bounds.upper.y,
                ];
                if !values.iter().all(|value| value.is_finite()) {
                    return None;
                }
                // The slab test treats each axis as the interval between its two values.
                let (low_x, high_x) = (values[0].min(values[2]), values[0].max(values[2]));
                let (low_y, high_y) = (values[1].min(values[3]), values[1].max(values[3]));
                let range = (
                    sight_cell(low_x - SIGHT_MARGIN),
                    sight_cell(low_y - SIGHT_MARGIN),
                    sight_cell(high_x + SIGHT_MARGIN),
                    sight_cell(high_y + SIGHT_MARGIN),
                );
                (range.2.saturating_sub(range.0) < MAX_WALL_CELLS
                    && range.3.saturating_sub(range.1) < MAX_WALL_CELLS)
                    .then_some(range)
            })
            .collect();
        let finite = ranges.iter().flatten();
        let min_x = finite.clone().map(|range| range.0).min()?;
        let min_y = finite.clone().map(|range| range.1).min()?;
        let max_x = finite.clone().map(|range| range.2).max()?;
        let max_y = finite.map(|range| range.3).max()?;
        let width = max_x.saturating_sub(min_x).saturating_add(1);
        let height = max_y.saturating_sub(min_y).saturating_add(1);
        if width.saturating_mul(height) > MAX_SIGHT_CELLS {
            return None;
        }
        let mut bins = Self {
            min: (min_x, min_y),
            width,
            height,
            cells: vec![Vec::new(); usize::try_from(width * height).ok()?],
            everywhere: Vec::new(),
        };
        for (index, range) in ranges.into_iter().enumerate() {
            let index = u32::try_from(index).ok()?;
            let Some((low_x, low_y, high_x, high_y)) = range else {
                bins.everywhere.push(index);
                continue;
            };
            for y in low_y..=high_y {
                for x in low_x..=high_x {
                    let cell = bins.cell(x, y);
                    bins.cells[cell].push(index);
                }
            }
        }
        Some(bins)
    }

    fn cell(&self, x: i64, y: i64) -> usize {
        ((y - self.min.1) * self.width + (x - self.min.0)) as usize
    }

    /// Calls `test` for every wall that can block the segment, some of them more than once.
    fn all(&self, from: Vec2, to: Vec2, mut test: impl FnMut(u32) -> bool) -> Option<bool> {
        if (from.x - to.x).abs() > MAX_BINNED_SEGMENT || (from.y - to.y).abs() > MAX_BINNED_SEGMENT
        {
            return None;
        }
        if !self.everywhere.iter().all(|&index| test(index)) {
            return Some(false);
        }
        let low_x = sight_cell(from.x.min(to.x)).max(self.min.0);
        let low_y = sight_cell(from.y.min(to.y)).max(self.min.1);
        let high_x = sight_cell(from.x.max(to.x)).min(self.min.0 + self.width - 1);
        let high_y = sight_cell(from.y.max(to.y)).min(self.min.1 + self.height - 1);
        for y in low_y..=high_y {
            for x in low_x..=high_x {
                if !self.cells[self.cell(x, y)].iter().all(|&index| test(index)) {
                    return Some(false);
                }
            }
        }
        Some(true)
    }
}

/// Server-side sight geometry on one map. Includes the physical walls used by AI and
/// the explicit blockers used by player interactions.
pub struct SightGeometry {
    obstacles: Arc<[Obstacle]>,
    bins: Option<SightBins>,
    markers: Vec<(EntityUid, Vec2, InteractionBlocker)>,
}

impl SightGeometry {
    pub fn new(world: &World, map: MapId) -> Self {
        let mut markers = Vec::new();
        let mut query = world.query::<(InteractionBlocker, Transform)>();
        while let Some(uid) = query.next(world) {
            if world.terminating_or_deleted(uid) {
                continue;
            }
            let Some(transform) = world.get::<Transform>(uid) else {
                continue;
            };
            let position = transform.world_position();
            if transform.map_id() == map
                && position.x.is_finite()
                && position.y.is_finite()
                && let Some(blocker) = world.get::<InteractionBlocker>(uid)
            {
                markers.push((uid, position, *blocker));
            }
        }
        let obstacles = geometry(world, map);
        Self {
            bins: SightBins::new(&obstacles),
            obstacles,
            markers,
        }
    }

    /// Endpoints are on the map declared at construction. Their own colliders do not occlude them.
    pub fn visible(
        &self,
        observer: EntityUid,
        target: Option<EntityUid>,
        from: Vec2,
        to: Vec2,
    ) -> bool {
        from.x.is_finite()
            && from.y.is_finite()
            && to.x.is_finite()
            && to.y.is_finite()
            && self.walls_clear(observer, target.unwrap_or(observer), from, to)
            && self.markers.iter().all(|&(uid, center, blocker)| {
                uid == observer || Some(uid) == target || !blocker.blocks_segment(center, from, to)
            })
    }

    /// Checks the same interaction sight geometry for two entities on a live map.
    pub fn entities_visible(world: &World, observer: EntityUid, target: EntityUid) -> bool {
        let (Some(from), Some(to)) = (
            world.get::<Transform>(observer),
            world.get::<Transform>(target),
        ) else {
            return false;
        };
        from.map_uid().is_some()
            && from.map_uid() == to.map_uid()
            && Self::new(world, from.map_id()).visible(
                observer,
                Some(target),
                from.world_position(),
                to.world_position(),
            )
    }

    /// The same answer as [`visible`] over all walls; the bins only skip walls that cannot
    /// intersect the segment.
    fn walls_clear(&self, actor: EntityUid, target: EntityUid, from: Vec2, to: Vec2) -> bool {
        self.bins
            .as_ref()
            .and_then(|bins| {
                bins.all(from, to, |index| {
                    visible(
                        std::slice::from_ref(&self.obstacles[index as usize]),
                        actor,
                        target,
                        from,
                        to,
                    )
                })
            })
            .unwrap_or_else(|| visible(&self.obstacles, actor, target, from, to))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Footprint {
    radius: f32,
    layer: u32,
    mask: u32,
}

pub(crate) fn footprint(world: &World, owner: EntityUid) -> Footprint {
    let mut result = Footprint::default();
    if let Some(fixtures) = world.get::<Fixtures>(owner) {
        for (_, fixture) in &fixtures.fixtures {
            if fixture.hard {
                // Movement stays allowed at any rotation of the creature's own fixture.
                let radius = match fixture.shape {
                    Shape::Circle(circle) => circle.position.length() + circle.radius,
                    Shape::Polygon(polygon) => {
                        polygon
                            .vertices()
                            .iter()
                            .map(|vertex| vertex.length())
                            .fold(0.0, f32::max)
                            + fixture.shape.radius()
                    }
                };
                result.radius = result.radius.max(radius);
                result.layer |= fixture.collision_layer;
                result.mask |= fixture.collision_mask;
            }
        }
    }
    result
}

pub(crate) fn visible(
    obstacles: &[Obstacle],
    actor: EntityUid,
    target: EntityUid,
    from: Vec2,
    to: Vec2,
) -> bool {
    obstacles.iter().all(|wall| {
        wall.owner == actor
            || wall.owner == target
            || wall.layer == 0 && wall.mask == 0
            || !intersects(from, to, wall.bounds)
    })
}

pub(crate) struct Navigation<'a> {
    pub(crate) world: &'a World,
    pub(crate) grid: EntityUid,
    pub(crate) actor: EntityUid,
    pub(crate) target: EntityUid,
    pub(crate) obstacles: &'a [Obstacle],
    pub(crate) footprint: Footprint,
    pub(crate) blocked_tiles: &'a BTreeSet<i32>,
}

impl Navigation<'_> {
    pub(crate) fn center(&self, tile: Vector2i) -> Option<Vec2> {
        to_world(
            self.world,
            self.grid,
            Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5),
        )
    }

    pub(crate) fn can_step(&self, from: Vec2, next: Vector2i) -> bool {
        get_tile(self.world, self.grid, next)
            .is_some_and(|tile| !tile.is_empty() && !self.blocked_tiles.contains(&tile.type_id))
            && self.center(next).is_some_and(|to| self.clear(from, to))
    }

    fn clear(&self, from: Vec2, to: Vec2) -> bool {
        self.obstacles.iter().all(|wall| {
            wall.owner == self.actor
                || wall.owner == self.target
                || (wall.layer & self.footprint.mask == 0 && self.footprint.layer & wall.mask == 0)
                || !intersects(from, to, wall.bounds.enlarged(self.footprint.radius))
        })
    }
}

fn intersects(start: Vec2, end: Vec2, box_: Aabb) -> bool {
    let mut enter = 0.0_f32;
    let mut leave = 1.0_f32;
    for (start, end, min, max) in [
        (start.x, end.x, box_.lower.x, box_.upper.x),
        (start.y, end.y, box_.lower.y, box_.upper.y),
    ] {
        let delta = end - start;
        if delta == 0.0 {
            if start < min || start > max {
                return false;
            }
            continue;
        }
        let first = (min - start) / delta;
        let last = (max - start) / delta;
        enter = enter.max(first.min(last));
        leave = leave.min(first.max(last));
        if enter > leave {
            return false;
        }
    }
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PathError {
    Unreachable,
    Budget,
}

pub(crate) fn path(
    navigation: &Navigation<'_>,
    start: Vector2i,
    goal: Vector2i,
    budget: &mut Budget<'_>,
) -> Result<VecDeque<Vector2i>, PathError> {
    search(start, goal, budget, |from, to| {
        navigation
            .center(from)
            .is_some_and(|center| navigation.can_step(center, to))
    })
}

/// Searches the cells the observer is allowed to use. The caller checks the transition geometry.
pub fn bounded_grid_path(
    start: Vector2i,
    goal: Vector2i,
    max_visits: u32,
    can_step: impl FnMut(Vector2i, Vector2i) -> bool,
) -> Option<VecDeque<Vector2i>> {
    let mut visits = max_visits;
    search(
        start,
        goal,
        &mut Budget::new(&mut visits, max_visits),
        can_step,
    )
    .ok()
}

fn search(
    start: Vector2i,
    goal: Vector2i,
    budget: &mut Budget<'_>,
    mut can_step: impl FnMut(Vector2i, Vector2i) -> bool,
) -> Result<VecDeque<Vector2i>, PathError> {
    let mut frontier = BinaryHeap::from([Reverse((distance(start, goal), 0_u64, start))]);
    let mut distance_so_far = BTreeMap::from([(start, 0_u64)]);
    let mut previous = BTreeMap::new();
    while let Some(Reverse((_, cost, cell))) = frontier.pop() {
        if distance_so_far.get(&cell) != Some(&cost) {
            continue;
        }
        if !budget.spend() {
            return Err(PathError::Budget);
        }
        if goal == cell {
            let mut path = VecDeque::new();
            let mut at = goal;
            while at != start {
                path.push_front(at);
                at = previous[&at];
            }
            return Ok(path);
        }
        // Examine adjacent traversable cells.
        for next in neighbors(cell) {
            let next_cost = cost + 1;
            if distance_so_far
                .get(&next)
                .is_some_and(|&known| known <= next_cost)
                || !can_step(cell, next)
            {
                continue;
            }
            distance_so_far.insert(next, next_cost);
            previous.insert(next, cell);
            frontier.push(Reverse((next_cost + distance(next, goal), next_cost, next)));
        }
    }
    Err(PathError::Unreachable)
}

fn distance(a: Vector2i, b: Vector2i) -> u64 {
    u64::from(a.x.abs_diff(b.x)) + u64::from(a.y.abs_diff(b.y))
}

fn neighbors(cell: Vector2i) -> impl Iterator<Item = Vector2i> {
    [(-1, 0), (0, -1), (0, 1), (1, 0)]
        .into_iter()
        .filter_map(move |(x, y)| {
            Some(Vector2i::new(
                cell.x.checked_add(x)?,
                cell.y.checked_add(y)?,
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, limit: u64) -> u64 {
            self.next() % limit
        }

        /// Whole and half cells give exact contacts between segments and wall edges.
        fn coordinate(&mut self, span: f32) -> f32 {
            match self.below(3) {
                0 => self.below(span as u64) as f32,
                1 => self.below(span as u64 * 2) as f32 * 0.5,
                _ => (self.next() % 1_000_000) as f32 / 1_000_000.0 * span,
            }
        }
    }

    fn wall(owner: EntityUid, lower: (f32, f32), upper: (f32, f32), layer: u32) -> Obstacle {
        Obstacle {
            owner,
            bounds: Aabb::new(
                PhysicsVec::new(lower.0, lower.1),
                PhysicsVec::new(upper.0, upper.1),
            ),
            layer,
            mask: layer,
        }
    }

    fn walls(random: &mut Random, uids: &[EntityUid], span: f32) -> Vec<Obstacle> {
        let count = uids.len() - 4;
        let mut result: Vec<_> = uids[..count]
            .iter()
            .map(|&owner| {
                let x = random.coordinate(span) - 8.0;
                let y = random.coordinate(span) - 8.0;
                let (width, height) = match random.below(4) {
                    0 => (1.0, 1.0),
                    1 => (0.0, random.coordinate(3.0)),
                    2 => (random.coordinate(6.0), 0.25),
                    _ => (random.coordinate(2.0), random.coordinate(2.0)),
                };
                let layer = if random.below(10) == 0 { 0 } else { 1 };
                wall(owner, (x, y), (x + width, y + height), layer)
            })
            .collect();
        // Inverted, unbounded and huge boxes keep their slab-test behaviour.
        result.push(wall(uids[count], (12.0, 9.0), (10.0, 7.0), 1));
        result.push(wall(uids[count + 1], (f32::NAN, 3.0), (4.0, 4.0), 1));
        result.push(wall(
            uids[count + 2],
            (f32::NEG_INFINITY, 20.0),
            (f32::INFINITY, 20.5),
            1,
        ));
        result.push(wall(uids[count + 3], (-1.0e6, 30.0), (1.0e6, 30.25), 1));
        result
    }

    fn geometry_of(obstacles: Vec<Obstacle>) -> SightGeometry {
        let obstacles: Arc<[Obstacle]> = obstacles.into();
        SightGeometry {
            bins: SightBins::new(&obstacles),
            obstacles,
            markers: Vec::new(),
        }
    }

    #[test]
    fn bins_answer_like_every_wall() {
        let mut world = World::new();
        // Observers and targets include entities that own no wall.
        let uids: Vec<_> = (0..450).map(|_| world.spawn()).collect();
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for round in 0..20 {
            let span = if round % 2 == 0 { 64.0 } else { 160.0 };
            let obstacles = walls(&mut random, &uids[..404], span);
            let sight = geometry_of(obstacles.clone());
            assert!(sight.bins.is_some());
            let mut hidden = 0;
            for check in 0..4000 {
                let from = Vec2::new(
                    random.coordinate(span) - 12.0,
                    random.coordinate(span) - 12.0,
                );
                let to = match check % 5 {
                    0 => Vec2::new(from.x, random.coordinate(span) - 12.0),
                    1 => Vec2::new(random.coordinate(span) - 12.0, from.y),
                    2 => from,
                    3 => Vec2::new(from.x + random.coordinate(5000.0), from.y - 3.0),
                    _ => Vec2::new(
                        random.coordinate(span) - 12.0,
                        random.coordinate(span) - 12.0,
                    ),
                };
                let actor = uids[random.below(450) as usize];
                let target = uids[random.below(450) as usize];
                let expected = visible(&obstacles, actor, target, from, to);
                hidden += u32::from(!expected);
                assert_eq!(
                    sight.walls_clear(actor, target, from, to),
                    expected,
                    "{from:?} -> {to:?}"
                );
            }
            assert!(hidden > 100, "the walls hide some segments");
        }
    }

    #[test]
    fn spread_out_walls_keep_the_full_list() {
        let mut world = World::new();
        let [first, second, observer] = [world.spawn(), world.spawn(), world.spawn()];
        let sight = geometry_of(vec![
            wall(first, (0.0, 0.0), (1.0, 1.0), 1),
            wall(second, (1.0e7, 1.0e7), (1.0e7 + 1.0, 1.0e7 + 1.0), 1),
        ]);
        assert!(sight.bins.is_none());
        let hidden = !sight.walls_clear(
            observer,
            observer,
            Vec2::new(-1.0, 0.5),
            Vec2::new(2.0, 0.5),
        );
        assert!(hidden);

        let far = geometry_of(vec![
            wall(first, (-3.0e38, 0.0), (-3.0e38, 1.0), 1),
            wall(second, (3.0e38, 0.0), (3.0e38, 1.0), 1),
        ]);
        assert!(far.bins.is_none());
        assert!(far.walls_clear(observer, observer, Vec2::new(0.0, 0.5), Vec2::new(5.0, 0.5)));
    }
}
