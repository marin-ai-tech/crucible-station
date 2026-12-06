use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, Tick, World};
use crucible_effects::{ApplyOutcome, EffectBlock};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, InteractionKind, InteractionRequest, check_actor_action,
    check_reach, interact,
};
use crucible_map::{
    MapGrid, MapId, TileChanged, TileDefinitions, Transform, Vec2, Vector2i, entities_in_radius,
    tile_at,
};
use crucible_physics::{InputMover, MoveButtons, ecs::set_move_input};
use crucible_players::PlayerControlled;
use crucible_status::ACTION_CONSCIOUSNESS;
use crucible_vitals::{VitalState, Vitals};

use crate::definitions::{Catalog, ControllerProfile, Operator};
use crate::navigation::{self, Footprint, Navigation, Obstacle, PathError};
use crate::planner::{self, Budget, Observation, PlanError};

pub const AI_COMPONENT: &str = "AiController";
const MOVE: &str = "move";
const WAYPOINT_TOLERANCE_SQUARED: f32 = 0.2 * 0.2;
/// How close to its cell's centre a body that cannot take the next route step from where it
/// stands returns before it steps on.
/// Below the 0.15 clearance between a 0.35 body and the walls of a one-cell corridor, and wider
/// than one tick of walking, so the body cannot step over it.
const RECENTER_TOLERANCE_SQUARED: f32 = 0.1 * 0.1;

#[derive(Clone, Debug, Default)]
pub struct AiFactions(BTreeSet<String>);

impl Component for AiFactions {}

impl AiFactions {
    pub fn new(factions: impl IntoIterator<Item = String>) -> Result<Self, &'static str> {
        let mut entries = BTreeSet::new();
        for id in factions {
            if id.trim().is_empty() || !entries.insert(id) {
                return Err("the faction identifier is empty or repeated");
            }
        }
        Ok(Self(entries))
    }

    pub fn memberships(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

/// Last observation on the grid. The age is refreshed only with a direct line of sight.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TargetMemory {
    pub entity: EntityUid,
    pub map: MapId,
    pub grid: EntityUid,
    pub cell: Vector2i,
    pub expires_at: Tick,
}

pub struct AiController {
    profile: Arc<ControllerProfile>,
    board: Blackboard,
}

impl Component for AiController {}

impl AiController {
    pub(crate) fn new(profile: ControllerProfile) -> Self {
        Self {
            profile: Arc::new(profile),
            board: Blackboard::default(),
        }
    }

    pub fn target(&self) -> Option<EntityUid> {
        self.board.target.map(|target| target.entity)
    }

    pub fn last_known_cell(&self) -> Option<Vector2i> {
        self.board.target.map(|target| target.cell)
    }

    pub fn memory(&self) -> Option<TargetMemory> {
        self.board.target
    }

    pub fn route(&self) -> Option<&VecDeque<Vector2i>> {
        self.board.route.as_ref().map(|route| &route.waypoints)
    }
}

#[derive(Clone, Default)]
struct Blackboard {
    target: Option<TargetMemory>,
    plan: VecDeque<Arc<Operator>>,
    route: Option<Route>,
    next_plan: Tick,
    wait_until: Option<Tick>,
    steering: MoveButtons,
}

#[derive(Clone)]
struct Route {
    destination: Vector2i,
    last_reached: Vector2i,
    grid: EntityUid,
    tiles_version: u64,
    obstacles: Arc<[Obstacle]>,
    footprint: Footprint,
    waypoints: VecDeque<Vector2i>,
}

impl Blackboard {
    fn clear_plan(&mut self) {
        self.route = None;
        self.plan.clear();
        self.wait_until = None;
    }
}

#[derive(Clone, Debug, Default)]
pub struct AiTickStats {
    pub tick: Tick,
    pub plan_expansions: u32,
    pub path_expansions: u32,
    pub plans: u32,
    pub deferred_plans: u32,
    pub exhausted_plans: u32,
    pub paths: u32,
    pub exhausted_paths: u32,
    pub unreachable_paths: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AiContactApplied {
    pub actor: EntityUid,
    pub target: EntityUid,
    pub tick: Tick,
}

#[derive(Default)]
pub(crate) struct TileRevisions(BTreeMap<EntityUid, u64>);

#[derive(Default)]
pub(crate) struct AiSystem {
    first: usize,
}

impl System for AiSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<TileChanged, _>(|world, event| {
            if let Some(revisions) = world.resource_mut::<TileRevisions>() {
                let value = revisions.0.entry(event.grid).or_default();
                *value = value.saturating_add(1);
            }
        });
        init.subscribe::<MapGrid, ComponentRemove, _>(|world, grid, _| {
            if let Some(revisions) = world.resource_mut::<TileRevisions>() {
                revisions.0.remove(&grid);
            }
        });
        init.subscribe::<AiController, ComponentRemove, _>(|world, actor, _| {
            if let Some(state) = world.get::<AiController>(actor) {
                write_steering(world, actor, state.board.steering, MoveButtons::NONE);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(catalog) = world.resource::<Arc<Catalog>>().cloned() else {
            return;
        };
        let mut actors = world.query::<AiController>().into_snapshot();
        actors.sort_unstable();
        if !actors.is_empty() {
            let start = self.first % actors.len();
            actors.rotate_left(start);
            self.first = (start + 1) % actors.len();
        }
        let tick = world.current_tick();
        let mut work = Work {
            plans: catalog.budget.plan,
            paths: catalog.budget.path,
            stats: AiTickStats {
                tick,
                ..Default::default()
            },
        };
        for actor in actors {
            let Some(state) = world.get::<AiController>(actor) else {
                continue;
            };
            let profile = Arc::clone(&state.profile);
            let mut board = state.board.clone();
            decide(world, &catalog, actor, &profile, &mut board, &mut work);
            if let Some(current) = world.get_mut::<AiController>(actor)
                && Arc::ptr_eq(&current.profile, &profile)
            {
                current.board = board;
            }
        }
        work.stats.plan_expansions = catalog.budget.plan - work.plans;
        work.stats.path_expansions = catalog.budget.path - work.paths;
        if let Some(stats) = world.resource_mut::<AiTickStats>() {
            *stats = work.stats;
        }
    }
}

struct Work {
    plans: u32,
    paths: u32,
    stats: AiTickStats,
}

#[derive(Clone, Copy)]
struct Position {
    map: MapId,
    grid: EntityUid,
    cell: Vector2i,
    point: Vec2,
}

fn decide(
    world: &mut World,
    catalog: &Catalog,
    actor: EntityUid,
    profile: &ControllerProfile,
    board: &mut Blackboard,
    work: &mut Work,
) {
    let tick = world.current_tick();
    if !actor_available(world, actor) || !conscious(world, actor) {
        board.target = None;
        board.clear_plan();
        steer(world, actor, board, MoveButtons::NONE);
        return;
    }
    let Some(origin) = position(world, actor) else {
        board.target = None;
        board.clear_plan();
        steer(world, actor, board, MoveButtons::NONE);
        return;
    };
    let seen = refresh(world, catalog, actor, origin, profile, board.target);
    let next_target = seen
        .memory
        .map(|target| (target.entity, target.map, target.grid));
    let previous_target = board
        .target
        .map(|target| (target.entity, target.map, target.grid));
    if next_target != previous_target {
        tracing::debug!(target: "crucible_ai", ?actor, ?previous_target, ?next_target, tick = tick.0, "AI target refreshed");
        board.clear_plan();
        board.next_plan = tick;
    }
    board.target = seen.memory;

    if board.plan.is_empty() && tick >= board.next_plan {
        if work.plans == 0 {
            work.stats.deferred_plans += 1;
        } else {
            let request = Observation {
                target: board.target.is_some(),
                visible: seen.visible,
            };
            let mut budget = Budget::new(&mut work.plans, profile.plan_nodes);
            match planner::plan(
                catalog,
                &profile.task,
                request,
                profile.plan_depth,
                &mut budget,
            ) {
                Ok(plan) => {
                    work.stats.plans += 1;
                    board.plan = plan.into();
                }
                Err(error) => {
                    if error == PlanError::Budget {
                        work.stats.exhausted_plans += 1;
                    }
                    board.next_plan = delayed(tick, profile.replan_ticks);
                    tracing::debug!(target: "crucible_ai", ?actor, ?error, tick = tick.0, "AI plan not completed");
                }
            }
        }
    }

    let Some(operator) = board.plan.front().cloned() else {
        steer(world, actor, board, MoveButtons::NONE);
        return;
    };
    let result = match &*operator {
        Operator::Approach { range } => {
            if let Some(target) = board.target {
                approach(world, actor, profile, board, target, *range, work)
            } else {
                StepResult::Interrupt
            }
        }
        Operator::Contact { range, effect } => {
            steer(world, actor, board, MoveButtons::NONE);
            if let Some(target) = board.target
                && contact(world, catalog, actor, target.entity, *range, effect)
            {
                StepResult::Complete
            } else {
                StepResult::Interrupt
            }
        }
        Operator::Wait { ticks } => {
            steer(world, actor, board, MoveButtons::NONE);
            let until = *board
                .wait_until
                .get_or_insert_with(|| delayed(tick, *ticks));
            if tick >= until {
                StepResult::Complete
            } else {
                StepResult::Running
            }
        }
    };

    match result {
        StepResult::Running => {}
        StepResult::Complete => {
            board.plan.pop_front();
            board.route = None;
            board.wait_until = None;
            if board.plan.is_empty() {
                board.next_plan = delayed(tick, profile.replan_ticks);
            }
        }
        StepResult::Interrupt => {
            steer(world, actor, board, MoveButtons::NONE);
            board.clear_plan();
            board.next_plan = delayed(tick, profile.replan_ticks);
        }
    }
}

struct Seen {
    memory: Option<TargetMemory>,
    visible: bool,
}

fn refresh(
    world: &mut World,
    catalog: &Catalog,
    actor: EntityUid,
    origin: Position,
    profile: &ControllerProfile,
    previous: Option<TargetMemory>,
) -> Seen {
    let tick = world.current_tick();
    let obstacles = navigation::geometry(world, origin.map);
    let mut candidates = Vec::new();
    for uid in entities_in_radius(world, origin.map, origin.point, profile.sight_range) {
        if uid == actor || !hostile(world, catalog, actor, uid) || !living(world, uid) {
            continue;
        }
        let Some(target) = position(world, uid) else {
            continue;
        };
        if target.grid == origin.grid
            && navigation::visible(&obstacles, actor, uid, origin.point, target.point)
            && check_reach(world, request(actor, uid, profile.sight_range)).is_ok()
        {
            candidates.push(((target.point - origin.point).length_squared(), uid));
        }
    }
    candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    for (_, candidate) in candidates {
        if !conscious(world, candidate) {
            continue;
        }
        let Some(target) = position(world, candidate) else {
            continue;
        };
        if target.map == origin.map
            && target.grid == origin.grid
            && hostile(world, catalog, actor, candidate)
        {
            return Seen {
                memory: Some(TargetMemory {
                    entity: candidate,
                    map: target.map,
                    grid: target.grid,
                    cell: target.cell,
                    expires_at: delayed(tick, profile.memory_ticks),
                }),
                visible: true,
            };
        }
    }
    let memory = previous.filter(|target| {
        target.expires_at > tick
            && target.map == origin.map
            && target.grid == origin.grid
            && hostile(world, catalog, actor, target.entity)
            && living(world, target.entity)
            && position(world, target.entity)
                .is_some_and(|last| last.map == target.map && last.grid == target.grid)
            && conscious(world, target.entity)
    });
    Seen {
        memory,
        visible: false,
    }
}

fn hostile(world: &World, catalog: &Catalog, actor: EntityUid, target: EntityUid) -> bool {
    let (Some(actor), Some(target)) = (
        world.get::<AiFactions>(actor),
        world.get::<AiFactions>(target),
    ) else {
        return false;
    };
    actor
        .memberships()
        .filter_map(|id| catalog.factions.get(id))
        .any(|hostile| target.memberships().any(|id| hostile.contains(id)))
}

fn position(world: &World, entity: EntityUid) -> Option<Position> {
    if world.terminating_or_deleted(entity) {
        return None;
    }
    let transform = world.get::<Transform>(entity)?;
    let map = transform.map_id();
    let point = transform.world_position();
    if map == MapId::NULLSPACE || !(point.x.is_finite() && point.y.is_finite()) {
        return None;
    }
    let (grid, cell, _) = tile_at(world, map, point)?;
    Some(Position {
        map,
        grid,
        cell,
        point,
    })
}

fn living(world: &World, entity: EntityUid) -> bool {
    !world.terminating_or_deleted(entity)
        && world
            .get::<Vitals>(entity)
            .is_none_or(|vitals| vitals.state() == VitalState::Alive)
}

fn conscious(world: &mut World, entity: EntityUid) -> bool {
    living(world, entity)
        && check_actor_action(world, entity, ACTION_CONSCIOUSNESS, ActionStage::Start).is_ok()
}

fn actor_available(world: &World, actor: EntityUid) -> bool {
    world.has::<AiController>(actor)
        && !world.has::<PlayerControlled>(actor)
        && living(world, actor)
}

fn delayed(tick: Tick, delta: u32) -> Tick {
    Tick(tick.0.saturating_add(delta))
}

enum StepResult {
    Running,
    Complete,
    Interrupt,
}

fn approach(
    world: &mut World,
    actor: EntityUid,
    profile: &ControllerProfile,
    board: &mut Blackboard,
    target: TargetMemory,
    range: f32,
    work: &mut Work,
) -> StepResult {
    if check_actor_action(world, actor, MOVE, ActionStage::Start).is_err()
        || !actor_available(world, actor)
        || !world
            .get::<InputMover>(actor)
            .is_some_and(|movement| movement.can_move)
    {
        return StepResult::Interrupt;
    }
    let Some(origin) = position(world, actor) else {
        return StepResult::Interrupt;
    };
    if origin.map != target.map || origin.grid != target.grid {
        return StepResult::Interrupt;
    }
    let obstacles = navigation::geometry(world, origin.map);
    if reachable(world, &obstacles, actor, target.entity, range) {
        steer(world, actor, board, MoveButtons::NONE);
        return StepResult::Complete;
    }
    let blocked_tiles = blocked_tiles(world, profile);
    let footprint = navigation::footprint(world, actor);
    let tiles_version = world
        .resource::<TileRevisions>()
        .and_then(|revisions| revisions.0.get(&origin.grid))
        .copied()
        .unwrap_or_default();
    let navigation = Navigation {
        world,
        grid: origin.grid,
        actor,
        target: target.entity,
        obstacles: &obstacles,
        footprint,
        blocked_tiles: &blocked_tiles,
    };
    let stale = board.route.as_ref().is_none_or(|route| {
        route.grid != origin.grid
            || route.destination != target.cell
            || route.tiles_version != tiles_version
            || route.obstacles != obstacles
            || route.footprint != footprint
            || (origin.cell != route.last_reached && route.waypoints.front() != Some(&origin.cell))
    });
    if stale {
        board.route = None;
        if work.paths == 0 {
            steer(world, actor, board, MoveButtons::NONE);
            return StepResult::Running;
        }
        let mut budget = Budget::new(&mut work.paths, profile.path_nodes);
        let waypoints = match navigation::path(&navigation, origin.cell, target.cell, &mut budget) {
            Ok(waypoints) => waypoints,
            Err(PathError::Budget) => {
                work.stats.exhausted_paths += 1;
                return StepResult::Interrupt;
            }
            Err(PathError::Unreachable) => {
                work.stats.unreachable_paths += 1;
                return StepResult::Interrupt;
            }
        };
        work.stats.paths += 1;
        tracing::debug!(target: "crucible_ai", ?actor, grid = ?origin.grid, goal = ?target.cell,
            steps = waypoints.len(), tick = work.stats.tick.0, "AI route replaced");
        board.route = Some(Route {
            destination: target.cell,
            last_reached: origin.cell,
            grid: origin.grid,
            tiles_version,
            obstacles: Arc::clone(&obstacles),
            footprint,
            waypoints,
        });
    }
    let route = board.route.as_mut().expect("route is verified");
    let mut goal = route.waypoints.front().copied().unwrap_or(target.cell);
    if route.waypoints.front().is_some()
        && navigation.center(goal).is_some_and(|point| {
            (point - origin.point).length_squared() <= WAYPOINT_TOLERANCE_SQUARED
        })
    {
        route.last_reached = goal;
        route.waypoints.pop_front();
        goal = route.waypoints.front().copied().unwrap_or(target.cell);
    }
    if !navigation.can_step(origin.point, goal) {
        // The route steps between cell centres, but the body may stand off its cell's centre:
        // it entered the cell at the edge and the route was re-planned there, or it reached the
        // waypoint within the tolerance before a turn. From such a point the next step can graze
        // a wall corner even though the step from the centre is clear. Return to the centre
        // first; only a step blocked from the centre as well ends the approach.
        let Some(home) = navigation.center(origin.cell) else {
            return StepResult::Interrupt;
        };
        if !navigation.can_step(home, goal) {
            return StepResult::Interrupt;
        }
        let offset = home - origin.point;
        if offset.length_squared() > RECENTER_TOLERANCE_SQUARED {
            steer(world, actor, board, heading(offset));
            return StepResult::Running;
        }
    }
    let Some(center) = navigation.center(goal) else {
        return StepResult::Interrupt;
    };
    let offset = center - origin.point;
    let desired = if offset.length_squared() <= WAYPOINT_TOLERANCE_SQUARED {
        MoveButtons::NONE
    } else {
        heading(offset)
    };
    steer(world, actor, board, desired);
    StepResult::Running
}

/// Walking along the dominant axis of `offset`.
fn heading(offset: Vec2) -> MoveButtons {
    let direction = if offset.x.abs() > offset.y.abs() {
        if offset.x > 0.0 {
            MoveButtons::RIGHT
        } else {
            MoveButtons::LEFT
        }
    } else if offset.y > 0.0 {
        MoveButtons::UP
    } else {
        MoveButtons::DOWN
    };
    direction | MoveButtons::WALK
}

fn blocked_tiles(world: &World, profile: &ControllerProfile) -> BTreeSet<i32> {
    world
        .resource::<TileDefinitions>()
        .into_iter()
        .flat_map(|tiles| profile.blocked_tiles.iter().filter_map(|id| tiles.id(id)))
        .collect()
}

fn request(actor: EntityUid, target: EntityUid, range: f32) -> InteractionRequest {
    InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range,
    }
}

fn reachable(
    world: &World,
    obstacles: &[Obstacle],
    actor: EntityUid,
    target: EntityUid,
    range: f32,
) -> bool {
    let (Some(from), Some(to)) = (position(world, actor), position(world, target)) else {
        return false;
    };
    from.map == to.map
        && from.grid == to.grid
        && navigation::visible(obstacles, actor, target, from.point, to.point)
        && check_reach(world, request(actor, target, range)).is_ok()
}

fn contact(
    world: &mut World,
    catalog: &Catalog,
    actor: EntityUid,
    target: EntityUid,
    range: f32,
    effect: &EffectBlock,
) -> bool {
    if !contact_allowed(world, catalog, actor, target, range)
        || interact(world, request(actor, target, range)).is_err()
        || check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Finish).is_err()
        || !contact_allowed(world, catalog, actor, target, range)
    {
        return false;
    }
    if effect.apply(world, target) != ApplyOutcome::Applied {
        return false;
    }
    let tick = world.current_tick();
    tracing::debug!(target: "crucible_ai", ?actor, ?target, tick = tick.0, "AI contact applied");
    world.raise(
        actor,
        &mut AiContactApplied {
            actor,
            target,
            tick,
        },
    );
    true
}

fn contact_allowed(
    world: &mut World,
    catalog: &Catalog,
    actor: EntityUid,
    target: EntityUid,
    range: f32,
) -> bool {
    if !conscious(world, actor)
        || !conscious(world, target)
        || !actor_available(world, actor)
        || !hostile(world, catalog, actor, target)
    {
        return false;
    }
    let Some(origin) = position(world, actor) else {
        return false;
    };
    let obstacles = navigation::geometry(world, origin.map);
    reachable(world, &obstacles, actor, target, range)
}

fn steer(world: &mut World, actor: EntityUid, board: &mut Blackboard, desired: MoveButtons) {
    write_steering(world, actor, board.steering, desired);
    board.steering = desired;
}

fn write_steering(
    world: &mut World,
    actor: EntityUid,
    previous: MoveButtons,
    desired: MoveButtons,
) {
    let held = world
        .get::<InputMover>(actor)
        .map_or(MoveButtons::NONE, InputMover::held_move_buttons);
    for key in [
        MoveButtons::UP,
        MoveButtons::DOWN,
        MoveButtons::LEFT,
        MoveButtons::RIGHT,
        MoveButtons::WALK,
    ] {
        if (previous.contains(key) || desired.contains(key))
            && held.contains(key) != desired.contains(key)
        {
            set_move_input(world, actor, 0, key, desired.contains(key));
        }
    }
}
