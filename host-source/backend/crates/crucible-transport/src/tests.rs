use super::*;
use crucible_ecs::Systems;
use crucible_items::{
    Item, ItemLocation, ItemSize, Stack, StorageContainer, TransferDestination, item_location,
    transfer,
};
use crucible_map::{
    Tile, Vec2, Vector2i, create_grid, create_map, set_local_rotation, set_parent_with, set_tile,
    spawn_at,
};
use crucible_physics::ecs::{Fixtures, Physics};
use crucible_physics::{Fixture as CollisionFixture, Shape, Vec2 as PhysicsVec2};

struct Fixture {
    world: World,
    systems: Systems,
    map: EntityUid,
    map_id: MapId,
    grid: EntityUid,
    destination: EntityUid,
}

impl Fixture {
    fn new() -> Self {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        builder.add_system(TransportLifecycle);
        let (mut world, systems) = builder.build().unwrap();
        world.insert_resource(CurrentRoundPhase {
            phase: RoundPhase::PreRound,
            round: 7,
        });
        world.set_current_tick(Tick(30));
        let (map, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let destination = spawn_at(&mut world, map, Vec2::new(4.0, 6.0)).unwrap();
        Self {
            world,
            systems,
            map,
            map_id,
            grid,
            destination,
        }
    }

    fn bind(&mut self) -> TransportHandle {
        bind_transport(&mut self.world, 7, self.grid).unwrap()
    }

    fn enter(&mut self, phase: RoundPhase, round: u32) {
        let from = self.world.resource::<CurrentRoundPhase>().unwrap().phase;
        self.world
            .insert_resource(CurrentRoundPhase { phase, round });
        self.world.raise_broadcast(&mut RoundPhaseChanged {
            from,
            to: phase,
            round,
        });
    }

    fn set_tick(&mut self, tick: u32) {
        self.world.set_current_tick(Tick(tick));
    }

    fn depart(&mut self, command: TransportCommand, ticks: u32) -> Result<Flight, TransportError> {
        begin_flight(
            &mut self.world,
            command,
            self.destination,
            NonZeroU32::new(ticks).unwrap(),
        )
    }

    fn resolve(
        &mut self,
        flight: Flight,
        decision: ArrivalDecision,
    ) -> Result<FlightResult, TransportError> {
        resolve_flight(&mut self.world, flight.id, decision)
    }
}

fn command(transport: TransportHandle, sequence: u64) -> TransportCommand {
    TransportCommand {
        transport,
        sequence,
        expires_at: Tick(1_000),
    }
}

#[test]
fn checked_freight_carries_the_same_stored_stack_to_a_distinct_receiving_grid() {
    let mut fixture = Fixture::new();
    for cell in [Vector2i::new(0, 0), Vector2i::new(1, 0)] {
        set_tile(&mut fixture.world, fixture.grid, cell, Tile::new(1)).unwrap();
    }
    let dispatch = create_grid(&mut fixture.world, fixture.map_id, Vec2::new(-4.0, 0.0)).unwrap();
    let exchange = create_grid(&mut fixture.world, fixture.map_id, Vec2::new(9.0, 0.0)).unwrap();
    for grid in [dispatch, exchange] {
        set_tile(&mut fixture.world, grid, Vector2i::new(0, 0), Tile::new(1)).unwrap();
    }
    set_local_position(&mut fixture.world, fixture.destination, Vec2::new(6.0, 0.0)).unwrap();

    let port = |world: &mut World, grid| {
        let entity = spawn_at(world, grid, Vec2::new(0.5, 0.5)).unwrap();
        world
            .add_component(entity, StorageContainer::new(1, 1).unwrap())
            .unwrap();
        entity
    };
    let origin = port(&mut fixture.world, dispatch);
    let sealed_hold = port(&mut fixture.world, fixture.grid);
    let buyer = port(&mut fixture.world, exchange);
    let cargo = spawn_at(&mut fixture.world, origin, Vec2::ZERO).unwrap();
    fixture
        .world
        .add_component(
            cargo,
            Item::new(
                ItemSize {
                    width: 1,
                    height: 1,
                },
                vec![],
            )
            .unwrap(),
        )
        .unwrap();
    fixture
        .world
        .add_component(cargo, Stack::new("TestMaterial", 10, 30).unwrap())
        .unwrap();
    let identity = fixture.world.get::<Item>(cargo).unwrap().identity();
    let accept = |world: &mut World, owner| {
        let previous = item_location(world, cargo).cloned();
        transfer(
            world,
            cargo,
            previous.as_ref(),
            TransferDestination::Storage {
                owner,
                position: None,
            },
        )
        .unwrap();
        set_parent_with(world, cargo, owner, Vec2::ZERO, 0.0).unwrap();
    };
    accept(&mut fixture.world, origin);
    accept(&mut fixture.world, sealed_hold);
    let in_transit = item_location(&fixture.world, cargo).cloned().unwrap();
    let hold_revision = fixture
        .world
        .get::<Item>(cargo)
        .unwrap()
        .location_revision();

    let stale = bind_checked_transport(&mut fixture.world, 7, fixture.grid).unwrap();
    assert!(unbind_transport(&mut fixture.world, stale));
    let active = bind_checked_transport(&mut fixture.world, 7, fixture.grid).unwrap();
    fixture.enter(RoundPhase::InRound, 7);
    assert_eq!(
        fixture.depart(command(stale, 1), 10),
        Err(TransportError::StaleTransport)
    );
    assert!(
        transport_state(&fixture.world, active)
            .unwrap()
            .active_flight
            .is_none()
    );
    assert_eq!(item_location(&fixture.world, cargo), Some(&in_transit));
    let flight = fixture.depart(command(active, 1), 10).unwrap();
    for (tick, sequence, x) in [(31, 2, 2.0), (32, 3, 4.0), (33, 4, 6.0)] {
        fixture.set_tick(tick);
        assert_eq!(
            advance_flight(
                &mut fixture.world,
                command(active, sequence),
                flight.id,
                2.0,
                |_, _, _, _| true
            ),
            Ok(Vec2::new(x, 0.0))
        );
        assert_eq!(item_location(&fixture.world, cargo), Some(&in_transit));
        assert_eq!(
            fixture
                .world
                .get::<Item>(cargo)
                .unwrap()
                .location_revision(),
            hold_revision
        );
        let pose = fixture.world.get::<Transform>(cargo).unwrap();
        assert_eq!(pose.parent(), Some(sealed_hold));
        assert_eq!(pose.grid_uid(), Some(fixture.grid));
        assert_eq!(pose.world_position(), Vec2::new(x + 0.5, 0.5));
    }
    assert_eq!(
        fixture.resolve(flight, ArrivalDecision::Accepted),
        Err(TransportError::BeforeDeadline)
    );
    assert!(
        fixture
            .world
            .get::<StorageContainer>(buyer)
            .unwrap()
            .grid()
            .get(cargo)
            .is_none()
    );
    fixture.set_tick(40);
    let arrival = fixture.resolve(flight, ArrivalDecision::Accepted).unwrap();
    assert_eq!(arrival.flight.id, flight.id);
    assert_eq!(arrival.outcome, FlightOutcome::Arrived);
    accept(&mut fixture.world, buyer);
    assert!(
        matches!(item_location(&fixture.world, cargo), Some(ItemLocation::Storage(location)) if location.owner == buyer)
    );
    assert_eq!(
        fixture.world.get::<Transform>(cargo).unwrap().grid_uid(),
        Some(exchange)
    );
    assert_ne!(dispatch, exchange);
    assert_ne!(fixture.grid, exchange);
    assert_eq!(
        fixture.world.get::<Item>(cargo).unwrap().identity(),
        identity
    );
    assert_eq!(fixture.world.get::<Stack>(cargo).unwrap().count(), 10);
    assert_eq!(
        fixture.resolve(flight, ArrivalDecision::Accepted),
        Err(TransportError::StaleFlight)
    );
}

#[test]
fn checked_flight_tests_the_intermediate_tile_and_requires_physical_arrival() {
    let mut fixture = Fixture::new();
    let transport = bind_checked_transport(&mut fixture.world, 7, fixture.grid).unwrap();
    fixture.enter(RoundPhase::InRound, 7);
    set_tile(
        &mut fixture.world,
        fixture.grid,
        Vector2i::new(0, 0),
        Tile::new(1),
    );
    set_local_position(&mut fixture.world, fixture.destination, Vec2::new(4.0, 0.0)).unwrap();
    let obstacle = create_grid(&mut fixture.world, fixture.map_id, Vec2::new(2.0, 0.0)).unwrap();
    set_tile(
        &mut fixture.world,
        obstacle,
        Vector2i::new(0, 0),
        Tile::new(1),
    );

    let first = fixture.depart(command(transport, 1), 5).unwrap();
    let rejected = advance_flight(
        &mut fixture.world,
        command(transport, 2),
        first.id,
        4.0,
        |_, _, _, _| true,
    );
    assert_eq!(rejected, Err(TransportError::MotionBlocked));
    assert_eq!(
        fixture
            .world
            .get::<Transform>(fixture.grid)
            .unwrap()
            .world_position(),
        Vec2::ZERO
    );
    fixture.set_tick(35);
    assert_eq!(
        fixture
            .resolve(first, ArrivalDecision::Accepted)
            .unwrap()
            .outcome,
        FlightOutcome::DestinationBlocked
    );

    set_tile(
        &mut fixture.world,
        obstacle,
        Vector2i::new(0, 0),
        Tile::new(0),
    );
    let second = fixture.depart(command(transport, 3), 5).unwrap();
    let arrived = advance_flight(
        &mut fixture.world,
        command(transport, 4),
        second.id,
        4.0,
        |_, _, _, _| true,
    );
    assert_eq!(arrived, Ok(Vec2::new(4.0, 0.0)));
    fixture.set_tick(40);
    assert_eq!(
        fixture
            .resolve(second, ArrivalDecision::Accepted)
            .unwrap()
            .outcome,
        FlightOutcome::Arrived
    );
}

#[test]
fn checked_flight_carries_rotated_child_geometry_and_filters_other_maps() {
    let mut fixture = Fixture::new();
    let transport = bind_checked_transport(&mut fixture.world, 7, fixture.grid).unwrap();
    fixture.enter(RoundPhase::InRound, 7);
    set_tile(
        &mut fixture.world,
        fixture.grid,
        Vector2i::new(0, 0),
        Tile::new(1),
    );
    set_local_rotation(
        &mut fixture.world,
        fixture.grid,
        std::f64::consts::FRAC_PI_4,
    )
    .unwrap();
    set_local_position(&mut fixture.world, fixture.destination, Vec2::new(4.0, 0.0)).unwrap();

    let cargo = spawn_at(&mut fixture.world, fixture.grid, Vec2::new(3.0, 0.0)).unwrap();
    let bounds = CollisionFixture::new(Shape::circle(0.25, PhysicsVec2::ZERO));
    fixture
        .world
        .add_component(cargo, Physics::default())
        .unwrap();
    fixture
        .world
        .add_component(cargo, Fixtures::single("cargo", bounds))
        .unwrap();
    let y = fixture
        .world
        .get::<Transform>(cargo)
        .unwrap()
        .world_position()
        .y;
    let obstacle = spawn_at(&mut fixture.world, fixture.map, Vec2::new(4.0, y)).unwrap();
    fixture
        .world
        .add_component(obstacle, Physics::default())
        .unwrap();
    fixture
        .world
        .add_component(obstacle, Fixtures::single("wall", bounds))
        .unwrap();
    let (_, other_map) = create_map(&mut fixture.world);
    let other_grid = create_grid(&mut fixture.world, other_map, Vec2::new(2.0, 0.0)).unwrap();
    set_tile(
        &mut fixture.world,
        other_grid,
        Vector2i::new(0, 0),
        Tile::new(1),
    );

    let flight = fixture.depart(command(transport, 1), 5).unwrap();
    let rejected = advance_flight(
        &mut fixture.world,
        command(transport, 2),
        flight.id,
        4.0,
        |_, _, _, _| true,
    );
    assert_eq!(rejected, Err(TransportError::MotionBlocked));
    fixture
        .world
        .get_mut::<Physics>(obstacle)
        .unwrap()
        .can_collide = false;
    let moved = advance_flight(
        &mut fixture.world,
        command(transport, 3),
        flight.id,
        4.0,
        |_, _, _, _| true,
    );
    assert_eq!(moved, Ok(Vec2::new(4.0, 0.0)));
    let pose = fixture.world.get::<Transform>(cargo).unwrap();
    assert_eq!(pose.local_position(), Vec2::new(3.0, 0.0));
    assert_eq!(pose.parent(), Some(fixture.grid));
}

#[test]
fn departure_and_arrival_use_one_ticket_and_an_exact_deadline() {
    let mut fixture = Fixture::new();
    let transport = fixture.bind();
    let first = command(transport, 1);
    let busy = command(transport, 2);
    assert_eq!(transport.grid(), fixture.grid);
    assert_eq!(transport.round(), 7);
    assert_eq!(
        transport_state(&fixture.world, transport).unwrap().map,
        fixture.map_id
    );
    assert_eq!(fixture.depart(first, 5), Err(TransportError::WrongPhase));
    assert_eq!(
        bind_transport(&mut fixture.world, 7, fixture.grid),
        Err(TransportError::AlreadyBound)
    );

    fixture.enter(RoundPhase::InRound, 7);
    let flight = fixture.depart(first, 5).unwrap();
    assert_eq!(flight.started_at, Tick(30));
    assert_eq!(flight.due_at, Tick(35));
    assert_eq!(flight.id.transport(), transport);
    assert_eq!(
        fixture.depart(first, 5),
        Err(TransportError::ReplayedCommand)
    );
    assert_eq!(
        fixture.depart(busy, 5),
        Err(TransportError::FlightInProgress)
    );

    fixture.set_tick(34);
    assert!(due_flights(&fixture.world).is_empty());
    assert_eq!(
        fixture.resolve(flight, ArrivalDecision::Accepted),
        Err(TransportError::BeforeDeadline)
    );
    assert_eq!(
        transport_state(&fixture.world, transport)
            .unwrap()
            .active_flight,
        Some(flight)
    );

    fixture.set_tick(35);
    assert_eq!(due_flights(&fixture.world), vec![flight]);
    assert_eq!(
        cancel_flight(&mut fixture.world, command(transport, 3), flight.id),
        Err(TransportError::DeadlineReached)
    );
    let arrival = fixture.resolve(flight, ArrivalDecision::Accepted).unwrap();
    assert_eq!(arrival.outcome, FlightOutcome::Arrived);
    assert_eq!(arrival.resolved_at, flight.due_at);
    let state = transport_state(&fixture.world, transport).unwrap();
    assert_eq!(state.last_result, Some(arrival));
    assert!(state.active_flight.is_none());
    assert!(due_flights(&fixture.world).is_empty());
    assert_eq!(
        fixture.resolve(flight, ArrivalDecision::Accepted),
        Err(TransportError::StaleFlight)
    );
    assert_eq!(
        fixture.depart(busy, 5),
        Err(TransportError::ReplayedCommand)
    );
    assert!(fixture.depart(command(transport, 4), 5).is_ok());
}

#[test]
fn expiry_destination_and_overflow_leave_the_flight_idle() {
    let mut fixture = Fixture::new();
    let transport = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);

    let expired = TransportCommand {
        expires_at: Tick(30),
        ..command(transport, 1)
    };
    assert_eq!(
        fixture.depart(expired, 5),
        Err(TransportError::ExpiredCommand)
    );
    let aboard = spawn_at(&mut fixture.world, fixture.grid, Vec2::ZERO).unwrap();
    let duration = NonZeroU32::new(2).unwrap();
    assert_eq!(
        begin_flight(&mut fixture.world, command(transport, 2), aboard, duration),
        Err(TransportError::InvalidDestination)
    );
    let (foreign_map, _) = create_map(&mut fixture.world);
    let foreign = spawn_at(&mut fixture.world, foreign_map, Vec2::ZERO).unwrap();
    assert_eq!(
        begin_flight(&mut fixture.world, command(transport, 3), foreign, duration),
        Err(TransportError::CrossMap)
    );

    fixture.set_tick(u32::MAX - 1);
    let overflow = TransportCommand {
        expires_at: Tick(u32::MAX),
        ..command(transport, 4)
    };
    assert_eq!(
        fixture.depart(overflow, 2),
        Err(TransportError::DeadlineOverflow)
    );
    let state = transport_state(&fixture.world, transport).unwrap();
    assert!(state.active_flight.is_none());
    assert!(state.last_result.is_none());
}

#[test]
fn cancellation_cannot_consume_a_later_flight() {
    let mut fixture = Fixture::new();
    let transport = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let first = fixture.depart(command(transport, 1), 10).unwrap();
    let cancelled = cancel_flight(&mut fixture.world, command(transport, 2), first.id).unwrap();
    assert_eq!(cancelled.outcome, FlightOutcome::Cancelled);
    let second = fixture.depart(command(transport, 3), 11).unwrap();
    assert_eq!(
        cancel_flight(&mut fixture.world, command(transport, 4), first.id),
        Err(TransportError::StaleFlight)
    );
    assert_eq!(
        transport_state(&fixture.world, transport)
            .unwrap()
            .active_flight,
        Some(second)
    );

    fixture.set_tick(40);
    assert!(due_flights(&fixture.world).is_empty());
    fixture.set_tick(41);
    assert_eq!(due_flights(&fixture.world), vec![second]);
}

#[test]
fn lost_and_blocked_destinations_finish_safely() {
    let mut fixture = Fixture::new();
    let transport = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let lost = fixture.depart(command(transport, 1), 2).unwrap();
    assert!(fixture.world.queue_delete(fixture.destination));
    fixture.set_tick(32);
    assert_eq!(due_flights(&fixture.world), vec![lost]);
    assert_eq!(
        fixture
            .resolve(lost, ArrivalDecision::Accepted)
            .unwrap()
            .outcome,
        FlightOutcome::DestinationUnavailable
    );

    fixture.destination = spawn_at(&mut fixture.world, fixture.map, Vec2::ZERO).unwrap();
    let blocked = fixture.depart(command(transport, 2), 2).unwrap();
    fixture.set_tick(34);
    let result = fixture.resolve(blocked, ArrivalDecision::Blocked).unwrap();
    assert_eq!(result.outcome, FlightOutcome::DestinationBlocked);
    let state = transport_state(&fixture.world, transport).unwrap();
    assert_eq!(state.last_result, Some(result));
    assert!(state.active_flight.is_none());
    assert!(fixture.world.has::<MapGrid>(fixture.grid));
    assert_eq!(
        world_map(&fixture.world, fixture.grid),
        Some(fixture.map_id)
    );
}

fn world_map(world: &World, entity: EntityUid) -> Option<MapId> {
    world.get::<Transform>(entity).map(Transform::map_id)
}

#[test]
fn deletion_and_rebinding_invalidate_old_generations() {
    let mut fixture = Fixture::new();
    let transport = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let first = fixture.depart(command(transport, 1), 5).unwrap();
    assert!(unbind_transport(&mut fixture.world, transport));
    assert!(!unbind_transport(&mut fixture.world, transport));
    assert!(fixture.world.has::<MapGrid>(fixture.grid));
    let rebound = fixture.bind();
    assert_ne!(transport, rebound);
    assert!(!unbind_transport(&mut fixture.world, transport));
    assert_eq!(
        fixture.resolve(first, ArrivalDecision::Accepted),
        Err(TransportError::StaleTransport)
    );

    let active = fixture.depart(command(rebound, 1), 2).unwrap();
    assert!(fixture.world.queue_delete(fixture.grid));
    fixture.set_tick(32);
    assert!(due_flights(&fixture.world).is_empty());
    assert_eq!(
        fixture.resolve(active, ArrivalDecision::Accepted),
        Err(TransportError::StaleTransport)
    );
    fixture.systems.update(&mut fixture.world, 0.0);
    assert!(
        fixture
            .world
            .resource::<Registry>()
            .unwrap()
            .bindings
            .is_empty()
    );
    assert!(fixture.world.has::<Map>(fixture.map));

    assert!(fixture.world.delete(fixture.grid));
    let new_grid = create_grid(&mut fixture.world, fixture.map_id, Vec2::ZERO).unwrap();
    assert_eq!(new_grid.index(), fixture.grid.index());
    assert_ne!(new_grid.generation(), fixture.grid.generation());
    let new_transport = bind_transport(&mut fixture.world, 7, new_grid).unwrap();
    assert_eq!(
        fixture.resolve(active, ArrivalDecision::Accepted),
        Err(TransportError::StaleTransport)
    );
    assert!(fixture.depart(command(new_transport, 1), 2).is_ok());
}

#[test]
fn disappearing_map_clears_its_timers_without_touching_another_map() {
    let mut fixture = Fixture::new();
    let transport = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let flight = fixture.depart(command(transport, 1), 1).unwrap();
    let (neighbor_map, neighbor_id) = create_map(&mut fixture.world);
    let neighbor_grid = create_grid(&mut fixture.world, neighbor_id, Vec2::ZERO).unwrap();
    let neighbor = bind_transport(&mut fixture.world, 7, neighbor_grid).unwrap();

    assert!(fixture.world.queue_delete(fixture.map));
    fixture.set_tick(31);
    assert!(due_flights(&fixture.world).is_empty());
    assert_eq!(
        fixture.resolve(flight, ArrivalDecision::Accepted),
        Err(TransportError::StaleTransport)
    );
    fixture.systems.update(&mut fixture.world, 0.0);
    let registry = fixture.world.resource::<Registry>().unwrap();
    assert_eq!(registry.bindings.len(), 1);
    assert!(fixture.world.has::<Map>(neighbor_map));
    assert_eq!(
        transport_state(&fixture.world, neighbor).unwrap().map,
        neighbor_id
    );
}

#[test]
fn round_change_clears_due_work_and_leaves_the_map_live() {
    let mut fixture = Fixture::new();
    let previous = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let old = fixture.depart(command(previous, 0), 2).unwrap();
    fixture.enter(RoundPhase::PostRound, 7);
    assert!(
        fixture
            .world
            .resource::<Registry>()
            .unwrap()
            .bindings
            .is_empty()
    );
    assert!(fixture.world.has::<MapGrid>(fixture.grid));

    fixture.enter(RoundPhase::Lobby, 7);
    fixture.enter(RoundPhase::PreRound, 8);
    let current = bind_transport(&mut fixture.world, 8, fixture.grid).unwrap();
    fixture.enter(RoundPhase::InRound, 8);
    fixture.set_tick(32);
    assert!(due_flights(&fixture.world).is_empty());
    assert_eq!(
        fixture.depart(command(previous, 1), 1),
        Err(TransportError::StaleRound)
    );
    assert_eq!(
        fixture.resolve(old, ArrivalDecision::Accepted),
        Err(TransportError::StaleRound)
    );
    assert!(fixture.depart(command(current, 0), 1).is_ok());
}

#[test]
fn due_flights_order_by_deadline_then_grid() {
    let mut fixture = Fixture::new();
    let low = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let middle_grid = create_grid(&mut fixture.world, fixture.map_id, Vec2::ZERO).unwrap();
    let middle = bind_transport(&mut fixture.world, 7, middle_grid).unwrap();
    let high_grid = create_grid(&mut fixture.world, fixture.map_id, Vec2::ZERO).unwrap();
    let high = bind_transport(&mut fixture.world, 7, high_grid).unwrap();
    assert!(low.grid() < middle.grid() && middle.grid() < high.grid());
    let high = fixture.depart(command(high, 1), 3).unwrap();
    let middle = fixture.depart(command(middle, 1), 2).unwrap();
    let low = fixture.depart(command(low, 1), 3).unwrap();

    fixture.set_tick(33);
    assert_eq!(due_flights(&fixture.world), vec![middle, low, high]);
}

#[test]
fn bounded_flight_moves_grid_and_keeps_passenger_local_position() {
    let mut fixture = Fixture::new();
    let passenger = spawn_at(&mut fixture.world, fixture.grid, Vec2::new(2.5, 3.5)).unwrap();
    let transport = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let flight = fixture.depart(command(transport, 1), 5).unwrap();
    let passenger_local = fixture
        .world
        .get::<Transform>(passenger)
        .unwrap()
        .local_position();
    let moved = advance_flight(
        &mut fixture.world,
        command(transport, 2),
        flight.id,
        1.0,
        |world, grid, from, to| {
            assert_eq!(grid, transport.grid());
            assert_eq!(from, Vec2::ZERO);
            assert!((to - from).length() <= 1.00001);
            assert_eq!(world.get::<Transform>(grid).unwrap().world_position(), from);
            true
        },
    )
    .unwrap();
    let grid = fixture.world.get::<Transform>(fixture.grid).unwrap();
    let aboard = fixture.world.get::<Transform>(passenger).unwrap();
    assert_eq!(grid.world_position(), moved);
    assert_eq!(aboard.parent(), Some(fixture.grid));
    assert_eq!(aboard.grid_uid(), Some(fixture.grid));
    assert_eq!(aboard.local_position(), passenger_local);
    assert!(
        aboard
            .world_position()
            .approx_eq(passenger_local + moved, 0.00001)
    );
    assert_eq!(
        transport_state(&fixture.world, transport)
            .unwrap()
            .active_flight,
        Some(flight)
    );
}

#[test]
fn denied_stale_and_invalid_motion_never_moves_the_grid() {
    let mut fixture = Fixture::new();
    let transport = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let flight = fixture.depart(command(transport, 1), 5).unwrap();
    assert_eq!(
        advance_flight(
            &mut fixture.world,
            command(transport, 2),
            flight.id,
            1.0,
            |_, _, _, _| false
        ),
        Err(TransportError::MotionBlocked)
    );
    assert_eq!(
        advance_flight(
            &mut fixture.world,
            command(transport, 2),
            flight.id,
            1.0,
            |_, _, _, _| true
        ),
        Err(TransportError::ReplayedCommand)
    );
    assert_eq!(
        advance_flight(
            &mut fixture.world,
            command(transport, 3),
            flight.id,
            f32::NAN,
            |_, _, _, _| true
        ),
        Err(TransportError::InvalidMotion)
    );
    assert_eq!(
        fixture
            .world
            .get::<Transform>(fixture.grid)
            .unwrap()
            .world_position(),
        Vec2::ZERO
    );
    assert!(fixture.world.queue_delete(fixture.destination));
    assert_eq!(
        advance_flight(
            &mut fixture.world,
            command(transport, 4),
            flight.id,
            1.0,
            |_, _, _, _| true
        ),
        Err(TransportError::InvalidDestination)
    );
    assert!(unbind_transport(&mut fixture.world, transport));
    let _replacement = fixture.bind();
    assert_eq!(
        advance_flight(
            &mut fixture.world,
            command(transport, 5),
            flight.id,
            1.0,
            |_, _, _, _| true
        ),
        Err(TransportError::StaleTransport)
    );
    fixture.enter(RoundPhase::PostRound, 7);
    fixture.enter(RoundPhase::PreRound, 8);
    fixture.enter(RoundPhase::InRound, 8);
    assert_eq!(
        advance_flight(
            &mut fixture.world,
            command(transport, 6),
            flight.id,
            1.0,
            |_, _, _, _| true
        ),
        Err(TransportError::StaleRound)
    );
    assert_eq!(
        fixture
            .world
            .get::<Transform>(fixture.grid)
            .unwrap()
            .world_position(),
        Vec2::ZERO
    );
}

#[test]
fn movement_rechecks_deadline_and_current_map() {
    let mut fixture = Fixture::new();
    let transport = fixture.bind();
    fixture.enter(RoundPhase::InRound, 7);
    let flight = fixture.depart(command(transport, 1), 5).unwrap();
    fixture.set_tick(35);
    assert_eq!(
        advance_flight(
            &mut fixture.world,
            command(transport, 2),
            flight.id,
            1.0,
            |_, _, _, _| true
        ),
        Err(TransportError::DeadlineReached)
    );
    fixture.set_tick(34);
    let (other_map, _) = create_map(&mut fixture.world);
    crucible_map::set_parent_with(&mut fixture.world, fixture.grid, other_map, Vec2::ZERO, 0.0)
        .unwrap();
    assert_eq!(
        advance_flight(
            &mut fixture.world,
            command(transport, 3),
            flight.id,
            1.0,
            |_, _, _, _| true
        ),
        Err(TransportError::StaleTransport)
    );
    assert_eq!(
        fixture
            .world
            .get::<Transform>(fixture.grid)
            .unwrap()
            .world_position(),
        Vec2::ZERO
    );
}
