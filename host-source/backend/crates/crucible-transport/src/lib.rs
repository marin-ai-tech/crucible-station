//! Authoritative transport lifecycle on top of existing grids and the round.

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;

use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{CoreModule, RegisterContext};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundPhaseChanged};
use crucible_map::{
    Map, MapGrid, MapId, Transform, Vec2, map_entity, set_local_position, to_local,
};

mod clearance;
pub mod supply;

pub const MODULE_ID: &str = "transport";
const BOUND_PHASES: &[RoundPhase] = &[RoundPhase::PreRound, RoundPhase::InRound];

/// The module is installed by an extension that needs a transport lifecycle.
pub struct TransportModule;

impl CoreModule for TransportModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &[crucible_map::MODULE_ID]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.system(TransportLifecycle);
    }
}

/// Binding of one live grid in a round. Registering again changes the generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportHandle {
    grid: EntityUid,
    round: u32,
    generation: u64,
}

impl TransportHandle {
    pub fn grid(self) -> EntityUid {
        self.grid
    }

    pub fn round(self) -> u32 {
        self.round
    }
}

/// A trusted command stamp. The sequence is shared by the commands of one binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportCommand {
    pub transport: TransportHandle,
    pub sequence: u64,
    /// The command's deadline has already passed on this tick.
    pub expires_at: Tick,
}

/// Identifier of a specific flight within one binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightId {
    transport: TransportHandle,
    sequence: u64,
}

impl FlightId {
    pub fn transport(self) -> TransportHandle {
        self.transport
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flight {
    pub id: FlightId,
    pub destination: EntityUid,
    pub started_at: Tick,
    pub due_at: Tick,
}

/// The decision of an authoritative placement check. The movement owner supplies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrivalDecision {
    Accepted,
    Blocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightOutcome {
    Arrived,
    Cancelled,
    DestinationUnavailable,
    DestinationBlocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightResult {
    pub flight: Flight,
    pub resolved_at: Tick,
    pub outcome: FlightOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportState {
    pub map: MapId,
    pub active_flight: Option<Flight>,
    pub last_result: Option<FlightResult>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    Unavailable,
    WrongPhase,
    StaleRound,
    InvalidGrid,
    AlreadyBound,
    StaleTransport,
    GenerationExhausted,
    ExpiredCommand,
    ReplayedCommand,
    FlightInProgress,
    InvalidDestination,
    CrossMap,
    DeadlineOverflow,
    StaleFlight,
    BeforeDeadline,
    DeadlineReached,
    InvalidMotion,
    MotionBlocked,
    MotionUnavailable,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "the transport module is not installed",
            Self::WrongPhase => "the transport action is unavailable in the current phase",
            Self::StaleRound => "the request belongs to another round",
            Self::InvalidGrid => "a live grid on a registered map is required",
            Self::AlreadyBound => "the grid is already registered in this round",
            Self::StaleTransport => "the transport binding is no longer valid",
            Self::GenerationExhausted => "the transport generation range is exhausted",
            Self::ExpiredCommand => "the transport command has expired",
            Self::ReplayedCommand => "the transport command is a replay or arrived out of order",
            Self::FlightInProgress => "the transport already has an active flight",
            Self::InvalidDestination => "the destination is unavailable",
            Self::CrossMap => "a flight between maps is unavailable",
            Self::DeadlineOverflow => "the flight deadline exceeds the tick range",
            Self::StaleFlight => "the request belongs to another or a completed flight",
            Self::BeforeDeadline => "the arrival deadline has not yet come",
            Self::DeadlineReached => {
                "the arrival deadline has come, the flight cannot be cancelled"
            }
            Self::InvalidMotion => "an invalid transport movement step",
            Self::MotionBlocked => "the transport path is blocked",
            Self::MotionUnavailable => "the transport position is unavailable for movement",
        })
    }
}

impl std::error::Error for TransportError {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BoundMap {
    id: MapId,
    entity: EntityUid,
}

struct Binding {
    handle: TransportHandle,
    map: BoundMap,
    checked_motion: bool,
    last_sequence: Option<u64>,
    active_flight: Option<Flight>,
    last_result: Option<FlightResult>,
}

#[derive(Default)]
struct Registry {
    last_generation: u64,
    bindings: BTreeMap<EntityUid, Binding>,
}

/// Binds a verified grid during preparation or during the current round.
pub fn bind_transport(
    world: &mut World,
    expected_round: u32,
    grid: EntityUid,
) -> Result<TransportHandle, TransportError> {
    bind_transport_with_motion(world, expected_round, grid, false)
}

/// Binds a grid, checking the whole translational step and the actual arrival point.
pub fn bind_checked_transport(
    world: &mut World,
    expected_round: u32,
    grid: EntityUid,
) -> Result<TransportHandle, TransportError> {
    bind_transport_with_motion(world, expected_round, grid, true)
}

/// Checks a placement or full translation from a grid's current world position without moving it.
/// Runtime commands still recheck live geometry for each step and on arrival.
pub fn transport_translation_is_clear(world: &World, grid: EntityUid, destination: Vec2) -> bool {
    world.get::<Transform>(grid).is_some_and(|pose| {
        clearance::translation_is_clear(world, grid, pose.world_position(), destination)
    })
}

fn bind_transport_with_motion(
    world: &mut World,
    expected_round: u32,
    grid: EntityUid,
    checked_motion: bool,
) -> Result<TransportHandle, TransportError> {
    require_round(world, expected_round, BOUND_PHASES)?;
    let map = grid_map(world, grid).ok_or(TransportError::InvalidGrid)?;
    let registry = world
        .resource_mut::<Registry>()
        .ok_or(TransportError::Unavailable)?;
    if registry
        .bindings
        .get(&grid)
        .is_some_and(|bound| bound.handle.round == expected_round && bound.map == map)
    {
        return Err(TransportError::AlreadyBound);
    }
    let generation = registry
        .last_generation
        .checked_add(1)
        .ok_or(TransportError::GenerationExhausted)?;
    let handle = TransportHandle {
        grid,
        round: expected_round,
        generation,
    };
    registry.last_generation = generation;
    registry.bindings.insert(
        grid,
        Binding {
            handle,
            map,
            checked_motion,
            last_sequence: None,
            active_flight: None,
            last_result: None,
        },
    );
    Ok(handle)
}

/// Removes only the specified binding and its flight. The grid stays with the map owner.
pub fn unbind_transport(world: &mut World, handle: TransportHandle) -> bool {
    let Some(registry) = world.resource_mut::<Registry>() else {
        return false;
    };
    if registry
        .bindings
        .get(&handle.grid)
        .is_some_and(|bound| bound.handle == handle)
    {
        registry.bindings.remove(&handle.grid);
        true
    } else {
        false
    }
}

pub fn transport_state(
    world: &World,
    handle: TransportHandle,
) -> Result<TransportState, TransportError> {
    require_round(world, handle.round, BOUND_PHASES)?;
    let bound = binding(world, handle)?;
    Ok(TransportState {
        map: bound.map.id,
        active_flight: bound.active_flight,
        last_result: bound.last_result,
    })
}

/// Starts a flight. The caller checks the authority and reachability of the control.
pub fn begin_flight(
    world: &mut World,
    command: TransportCommand,
    destination: EntityUid,
    travel_ticks: NonZeroU32,
) -> Result<Flight, TransportError> {
    let now = world.current_tick();
    let bound = consume_command(world, command)?;
    if bound.active_flight.is_some() {
        return Err(TransportError::FlightInProgress);
    }
    let origin = bound.map;
    let grid = command.transport.grid;
    let target =
        destination_map(world, grid, destination).ok_or(TransportError::InvalidDestination)?;
    if origin != target {
        return Err(TransportError::CrossMap);
    }
    let due = now
        .0
        .checked_add(travel_ticks.get())
        .ok_or(TransportError::DeadlineOverflow)?;
    let flight = Flight {
        id: FlightId {
            transport: command.transport,
            sequence: command.sequence,
        },
        destination,
        started_at: now,
        due_at: Tick(due),
    };
    binding_mut(world, grid).active_flight = Some(flight);
    Ok(flight)
}

/// Cancels a specific flight before the arrival tick.
pub fn cancel_flight(
    world: &mut World,
    command: TransportCommand,
    id: FlightId,
) -> Result<FlightResult, TransportError> {
    let now = world.current_tick();
    let bound = consume_command(world, command)?;
    let flight = active_flight(bound, id)?;
    if now >= flight.due_at {
        return Err(TransportError::DeadlineReached);
    }
    Ok(finish(bound, flight, now, FlightOutcome::Cancelled))
}

/// Performs a bounded step toward the current destination of an active flight.
///
/// `clear_path` applies the movement owner's constraints and has read-only access.
/// For `bind_checked_transport` the server additionally checks the whole grid and path.
/// Movement is available to a direct child of a live map until the flight deadline and keeps
/// the local positions of the children.
pub fn advance_flight(
    world: &mut World,
    command: TransportCommand,
    id: FlightId,
    max_distance: f32,
    clear_path: impl FnOnce(&World, EntityUid, Vec2, Vec2) -> bool,
) -> Result<Vec2, TransportError> {
    let now = world.current_tick();
    let bound = consume_command(world, command)?;
    let flight = active_flight(bound, id)?;
    let map = bound.map;
    let checked_motion = bound.checked_motion;
    if now >= flight.due_at {
        return Err(TransportError::DeadlineReached);
    }
    let grid = command.transport.grid;
    if destination_map(world, grid, flight.destination) != Some(map) {
        return Err(TransportError::InvalidDestination);
    }
    let transform = world
        .get::<Transform>(grid)
        .ok_or(TransportError::MotionUnavailable)?;
    if transform.parent() != Some(map.entity)
        || world.get::<Map>(map.entity).is_none_or(Map::paused)
    {
        return Err(TransportError::MotionUnavailable);
    }
    let from = transform.world_position();
    let destination = world
        .get::<Transform>(flight.destination)
        .ok_or(TransportError::InvalidDestination)?
        .world_position();
    if !max_distance.is_finite()
        || max_distance <= 0.0
        || !from.x.is_finite()
        || !from.y.is_finite()
        || !destination.x.is_finite()
        || !destination.y.is_finite()
    {
        return Err(TransportError::InvalidMotion);
    }
    let delta = destination - from;
    let distance = delta.length();
    if !distance.is_finite() {
        return Err(TransportError::InvalidMotion);
    }
    let to = if distance <= max_distance {
        destination
    } else {
        from + delta * (max_distance / distance)
    };
    if (checked_motion && !clearance::translation_is_clear(world, grid, from, to))
        || !clear_path(world, grid, from, to)
    {
        return Err(TransportError::MotionBlocked);
    }
    let local = to_local(world, map.entity, to).ok_or(TransportError::MotionUnavailable)?;
    if !local.x.is_finite() || !local.y.is_finite() {
        return Err(TransportError::InvalidMotion);
    }
    set_local_position(world, grid, local).map_err(|_| TransportError::MotionUnavailable)?;
    Ok(to)
}

/// Returns flights for processing in order of arrival tick and grid UID.
/// Until the caller decides, a ready flight stays in the list.
pub fn due_flights(world: &World) -> Vec<Flight> {
    let Some(phase) = world.resource::<CurrentRoundPhase>() else {
        return Vec::new();
    };
    if phase.phase != RoundPhase::InRound {
        return Vec::new();
    }
    let Some(registry) = world.resource::<Registry>() else {
        return Vec::new();
    };
    let now = world.current_tick();
    let mut due: Vec<_> = registry
        .bindings
        .values()
        .filter_map(|bound| {
            let flight = bound.active_flight?;
            (flight.due_at <= now && binding_is_live(world, bound, phase.round)).then_some(flight)
        })
        .collect();
    due.sort_unstable_by_key(|flight| (flight.due_at, flight.id.transport.grid));
    due
}

/// Records the arrival decision for a specific flight and completes the timer.
/// The grid being checked must be at a valid destination in a free spot.
pub fn resolve_flight(
    world: &mut World,
    id: FlightId,
    decision: ArrivalDecision,
) -> Result<FlightResult, TransportError> {
    require_round(world, id.transport.round, &[RoundPhase::InRound])?;
    let now = world.current_tick();
    let bound = binding(world, id.transport)?;
    let flight = active_flight(bound, id)?;
    if now < flight.due_at {
        return Err(TransportError::BeforeDeadline);
    }
    let grid = id.transport.grid;
    let outcome = if destination_map(world, grid, flight.destination) != Some(bound.map) {
        FlightOutcome::DestinationUnavailable
    } else {
        match decision {
            ArrivalDecision::Accepted
                if bound.checked_motion && !checked_arrival(world, grid, flight.destination) =>
            {
                FlightOutcome::DestinationBlocked
            }
            ArrivalDecision::Accepted => FlightOutcome::Arrived,
            ArrivalDecision::Blocked => FlightOutcome::DestinationBlocked,
        }
    };
    Ok(finish(binding_mut(world, grid), flight, now, outcome))
}

fn checked_arrival(world: &World, grid: EntityUid, destination: EntityUid) -> bool {
    let Some(grid_transform) = world.get::<Transform>(grid) else {
        return false;
    };
    let Some(destination_transform) = world.get::<Transform>(destination) else {
        return false;
    };
    let from = grid_transform.world_position();
    let target = destination_transform.world_position();
    from.approx_eq(target, 0.001) && clearance::translation_is_clear(world, grid, from, target)
}

fn active_flight(bound: &Binding, id: FlightId) -> Result<Flight, TransportError> {
    bound
        .active_flight
        .filter(|flight| flight.id == id)
        .ok_or(TransportError::StaleFlight)
}

fn finish(bound: &mut Binding, flight: Flight, now: Tick, outcome: FlightOutcome) -> FlightResult {
    let result = FlightResult {
        flight,
        resolved_at: now,
        outcome,
    };
    bound.active_flight = None;
    bound.last_result = Some(result);
    result
}

fn consume_command(
    world: &mut World,
    command: TransportCommand,
) -> Result<&mut Binding, TransportError> {
    let transport = command.transport;
    require_round(world, transport.round, &[RoundPhase::InRound])?;
    if world.current_tick() >= command.expires_at {
        return Err(TransportError::ExpiredCommand);
    }
    binding(world, transport)?;
    let bound = binding_mut(world, transport.grid);
    if bound
        .last_sequence
        .is_some_and(|sequence| command.sequence <= sequence)
    {
        return Err(TransportError::ReplayedCommand);
    }
    // Even a state-based refusal must not turn into an action after a retry.
    bound.last_sequence = Some(command.sequence);
    Ok(bound)
}

fn require_round(
    world: &World,
    expected: u32,
    allowed_phases: &[RoundPhase],
) -> Result<(), TransportError> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .ok_or(TransportError::WrongPhase)?;
    if phase.round != expected {
        return Err(TransportError::StaleRound);
    }
    if allowed_phases.contains(&phase.phase) {
        Ok(())
    } else {
        Err(TransportError::WrongPhase)
    }
}

fn binding(world: &World, handle: TransportHandle) -> Result<&Binding, TransportError> {
    let registry = world
        .resource::<Registry>()
        .ok_or(TransportError::Unavailable)?;
    registry
        .bindings
        .get(&handle.grid)
        .filter(|bound| bound.handle == handle && binding_is_live(world, bound, handle.round))
        .ok_or(TransportError::StaleTransport)
}

fn binding_mut(world: &mut World, grid: EntityUid) -> &mut Binding {
    world
        .resource_mut::<Registry>()
        .and_then(|registry| registry.bindings.get_mut(&grid))
        .expect("the binding is already confirmed for the current action")
}

fn binding_is_live(world: &World, bound: &Binding, round: u32) -> bool {
    bound.handle.round == round && grid_map(world, bound.handle.grid) == Some(bound.map)
}

fn grid_map(world: &World, grid: EntityUid) -> Option<BoundMap> {
    if !world.has::<MapGrid>(grid) {
        return None;
    }
    live_map(world, grid)
}

fn destination_map(world: &World, grid: EntityUid, destination: EntityUid) -> Option<BoundMap> {
    let transform = world.get::<Transform>(destination)?;
    if destination == grid || transform.grid_uid() == Some(grid) {
        return None;
    }
    live_map(world, destination)
}

fn live_map(world: &World, entity: EntityUid) -> Option<BoundMap> {
    if world.terminating_or_deleted(entity) {
        return None;
    }
    let transform = world.get::<Transform>(entity)?;
    let id = transform.map_id();
    let entity = transform.map_uid()?;
    let map = world.get::<Map>(entity)?;
    (id != MapId::NULLSPACE
        && map.map_id() == id
        && map_entity(world, id) == Some(entity)
        && !world.terminating_or_deleted(entity))
    .then_some(BoundMap { id, entity })
}

struct TransportLifecycle;

impl System for TransportLifecycle {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(Registry::default());
        init.subscribe_broadcast::<RoundPhaseChanged, _>(|world, event| {
            if let Some(registry) = world.resource_mut::<Registry>() {
                registry.bindings.retain(|_, bound| {
                    BOUND_PHASES.contains(&event.to) && bound.handle.round == event.round
                });
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(registry) = world.resource::<Registry>() else {
            return;
        };
        let round = world
            .resource::<CurrentRoundPhase>()
            .filter(|phase| BOUND_PHASES.contains(&phase.phase))
            .map(|phase| phase.round);
        let stale: Vec<_> = registry
            .bindings
            .values()
            .filter(|bound| !round.is_some_and(|round| binding_is_live(world, bound, round)))
            .map(|bound| bound.handle.grid)
            .collect();
        let registry = world
            .resource_mut::<Registry>()
            .expect("the registry does not change during the lifecycle check");
        for grid in stale {
            registry.bindings.remove(&grid);
        }
    }
}

#[cfg(test)]
mod tests;
