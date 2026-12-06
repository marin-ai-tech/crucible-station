//! Powered, round-bound Grand mothership transport and gangways.

use std::num::NonZeroU32;

use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::SpawnExt;
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, InteractionRequest, check_actor_action, check_reach,
};
use crucible_map::{
    LoadedGrid, Map, MapGrid, ParsedMap, Transform, Vec2, anchor, entities_on_tile, get_tile,
    load_grid_into, set_parent_with, spawn_at,
};
use crucible_roles::{AdmissionContext, is_authoritative};
use crucible_transport::{
    ArrivalDecision, FlightOutcome, TransportCommand, TransportHandle, advance_flight,
    begin_flight, bind_checked_transport, resolve_flight, transport_state,
    transport_translation_is_clear, unbind_transport,
};
use crucible_vitals::{VitalState, Vitals};

use super::{Origin, bound_owner, grand_dock, mount};

use super::{collector, powered_core};

pub(super) const MAP: &str = "grand-xenoborg-mothership.yml";
const PARKED: Vec2 = Vec2::new(-20.25, 26.0);
const BERTH: Vec2 = Vec2::new(0.75, 26.0);
const STATION_CONTROL: Vec2 = Vec2::new(9.5, 28.5);
const STATION_LANDING: Vec2 = Vec2::new(10.5, 28.5);
const SHIP_CONTROL: Vec2 = Vec2::new(5.5, 2.5);
const SHIP_LANDING: Vec2 = Vec2::new(5.5, 3.5);
pub(super) const HELM_AT: Vec2 = Vec2::new(1.5, 2.5);
const MAINTENANCE_TOOL_AT: Vec2 = Vec2::new(5.5, 3.5);
const TRAVEL_TICKS: NonZeroU32 = NonZeroU32::new(90).unwrap();

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Endpoint {
    pub(super) control: EntityUid,
    pub(super) grid: EntityUid,
    at: Vec2,
    pub(super) landing: Vec2,
}

#[derive(Clone, Copy)]
pub(super) struct Ship {
    hub: EntityUid,
    pub(super) transport: TransportHandle,
    pub(super) station: Endpoint,
    pub(super) deck: Endpoint,
    pub(super) helm: Endpoint,
    pub(super) berth: EntityUid,
    pub(super) parking: EntityUid,
    sequence: u64,
}

fn on_floor(world: &World, grid: EntityUid, point: Vec2) -> bool {
    get_tile(world, grid, MapGrid::tile_indices(point)).is_some_and(|tile| !tile.is_empty())
}

fn available(world: &World, endpoint: Endpoint) -> bool {
    on_floor(world, endpoint.grid, endpoint.at)
        && on_floor(world, endpoint.grid, endpoint.landing)
        && !world.terminating_or_deleted(endpoint.control)
        && world
            .get::<Transform>(endpoint.control)
            .is_some_and(|pose| {
                pose.parent() == Some(endpoint.grid)
                    && pose.local_position() == endpoint.at
                    && pose.anchored()
            })
}

fn endpoint(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
    prototype: &str,
    at: Vec2,
    landing: Vec2,
) -> Result<Endpoint, String> {
    if !on_floor(world, grid, at)
        || !on_floor(world, grid, landing)
        || !entities_on_tile(world, grid, MapGrid::tile_indices(at)).is_empty()
    {
        return Err(format!("mothership control floor is obstructed at {at:?}"));
    }
    let control = world
        .spawn_prototype(prototype)
        .map_err(|error| error.to_string())?;
    created.push(control);
    set_parent_with(world, control, grid, at, 0.0).map_err(|error| error.to_string())?;
    anchor(world, control).map_err(|error| error.to_string())?;
    Ok(Endpoint {
        control,
        grid,
        at,
        landing,
    })
}

pub(super) fn install(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    station: EntityUid,
    round: u32,
    mothership: &str,
) -> Result<(Ship, LoadedGrid), String> {
    let hub = world
        .get::<Transform>(station)
        .and_then(Transform::map_uid)
        .ok_or("mothership station deck has no map")?;
    let map = world
        .get::<Map>(hub)
        .ok_or("mothership hub has no map")?
        .map_id();
    let source = ParsedMap::parse(MAP, mothership).map_err(|error| error.to_string())?;
    let loaded = load_grid_into(world, &source, map).map_err(|error| error.to_string())?;
    let result = (|| {
        let grid = loaded.grid;
        if grid == station
            || loaded.map_uid != hub
            || !world
                .get::<Transform>(grid)
                .is_some_and(|pose| pose.world_position() == PARKED)
            || !transport_translation_is_clear(world, grid, BERTH)
        {
            return Err("mothership has an obstructed or misplaced western approach".into());
        }
        let station = endpoint(
            world,
            created,
            station,
            "CrucibleXenoborgDock",
            STATION_CONTROL,
            STATION_LANDING,
        )?;
        let deck = endpoint(
            world,
            created,
            grid,
            "CrucibleXenoborgGangway",
            SHIP_CONTROL,
            SHIP_LANDING,
        )?;
        let helm = endpoint(
            world,
            created,
            grid,
            "CrucibleXenoborgHelm",
            HELM_AT,
            HELM_AT,
        )?;
        let berth = spawn_at(world, hub, BERTH).map_err(|error| error.to_string())?;
        created.push(berth);
        let parking = spawn_at(world, hub, PARKED).map_err(|error| error.to_string())?;
        created.push(parking);
        mount(world, created, grid, "Wrench", MAINTENANCE_TOOL_AT, false)?;
        let transport =
            bind_checked_transport(world, round, grid).map_err(|error| error.to_string())?;
        Ok(Ship {
            hub,
            transport,
            station,
            deck,
            helm,
            berth,
            parking,
            sequence: 0,
        })
    })();
    match result {
        Ok(ship) => Ok((ship, loaded)),
        Err(error) => {
            for entity in created.drain(..).rev() {
                world.delete(entity);
            }
            crucible_map::remove_loaded_grid(world, loaded);
            Err(error)
        }
    }
}

pub(super) fn discard(world: &mut World, ship: Ship, loaded: LoadedGrid) {
    unbind_transport(world, ship.transport);
    crucible_map::remove_loaded_grid(world, loaded);
}

fn at(world: &World, ship: Ship, marker: EntityUid) -> bool {
    !world.terminating_or_deleted(marker)
        && world
            .get::<Transform>(ship.transport.grid())
            .zip(world.get::<Transform>(marker))
            .is_some_and(|(grid, mark)| {
                grid.parent() == Some(ship.hub)
                    && mark.parent() == Some(ship.hub)
                    && grid
                        .world_position()
                        .approx_eq(mark.world_position(), 0.001)
            })
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Fly(EntityUid),
    Cross(Endpoint),
}

fn operation(world: &World, request: InteractionRequest, origin: Origin) -> Option<Operation> {
    let ship = *world.resource::<Ship>()?;
    let round = ship.transport.round();
    let user = bound_owner(world, request.actor, origin)?;
    let context = AdmissionContext::capture(world, user, origin.0).ok()?;
    let actor = world.get::<Transform>(request.actor)?;
    let state = transport_state(world, ship.transport).ok()?;
    let target = [ship.station, ship.deck, ship.helm]
        .into_iter()
        .find(|endpoint| endpoint.control == request.target)?;
    if context.round != round
        || !is_authoritative(world, &context, request.actor)
        || world.get::<Vitals>(request.actor)?.state() != VitalState::Alive
        || state.active_flight.is_some()
        || !powered_core(world, round)
        || actor.parent() != Some(target.grid)
        || actor.anchored()
        || !available(world, target)
        || check_reach(world, request).is_err()
    {
        return None;
    }

    let docked = at(world, ship, ship.berth)
        && state.last_result.is_some_and(|last| {
            last.flight.destination == ship.berth && last.outcome == FlightOutcome::Arrived
        });
    if target == ship.helm || (target == ship.station && !docked) {
        if collector(world, request.actor, origin) != Some(round) {
            return None;
        }
        let destination = if docked { ship.parking } else { ship.berth };
        let point = world.get::<Transform>(destination)?.world_position();
        return transport_translation_is_clear(world, ship.transport.grid(), point)
            .then_some(Operation::Fly(destination));
    }

    let destination = if target == ship.station {
        ship.deck
    } else {
        ship.station
    };
    (docked
        && available(world, destination)
        && grand_dock::landing_is_free(world, request.actor, destination.grid, destination.landing))
    .then_some(Operation::Cross(destination))
}

fn command(world: &mut World) -> Option<TransportCommand> {
    let expires_at = Tick(world.current_tick().0.checked_add(1)?);
    let ship = world.resource_mut::<Ship>()?;
    ship.sequence = ship.sequence.checked_add(1)?;
    Some(TransportCommand {
        transport: ship.transport,
        sequence: ship.sequence,
        expires_at,
    })
}

pub(super) fn use_control(world: &mut World, request: InteractionRequest, origin: Origin) {
    if let Some(action) = operation(world, request, origin)
        && check_actor_action(world, request.actor, ACTION_INTERACT, ActionStage::Start).is_ok()
        && operation(world, request, origin) == Some(action)
    {
        match action {
            Operation::Fly(destination) => {
                if let Some(command) = command(world) {
                    let _ = begin_flight(world, command, destination, TRAVEL_TICKS);
                }
            }
            Operation::Cross(endpoint) => {
                grand_dock::cross(world, request.actor, endpoint.grid, endpoint.landing);
            }
        }
    }
}

pub(super) fn progress(world: &mut World, _: f32) {
    let Some(ship) = world.resource::<Ship>().copied() else {
        return;
    };
    let Ok(state) = transport_state(world, ship.transport) else {
        return;
    };
    let Some(flight) = state.active_flight else {
        return;
    };
    let powered = powered_core(world, ship.transport.round());
    if world.current_tick() >= flight.due_at {
        let decision = if powered {
            ArrivalDecision::Accepted
        } else {
            ArrivalDecision::Blocked
        };
        let _ = resolve_flight(world, flight.id, decision);
    } else if powered
        && !at(world, ship, flight.destination)
        && let Some(command) = command(world)
    {
        let _ = advance_flight(world, command, flight.id, 0.5, |_, _, _, _| true);
    }
}
