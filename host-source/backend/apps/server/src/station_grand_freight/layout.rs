use crucible_ecs::{Component, EntityUid, World};
use crucible_items::StorageContainer;
use crucible_map::{LoadedGrid, MapGrid, MapId, ParsedMap, Transform, get_tile, load_grid_into};
use crucible_replication::{AuthoritativeStaticPhysics, HidesContents};
use crucible_transport::{
    Flight, FlightOutcome, TransportHandle, bind_checked_transport, transport_state,
    transport_translation_is_clear, unbind_transport,
};

use super::present;
use crucible_map::remove_loaded_grid;

const STORAGE_UID: u32 = 20;
const ARRIVAL_UID: u32 = 12;

/// Live freight layout belonging to one Grand round. The carrier grid is the transport grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandFreightRoute {
    pub transport: TransportHandle,
    pub carrier_hold: EntityUid,
    pub trading_grid: EntityUid,
    pub receiving_store: EntityUid,
    pub arrival: EntityUid,
    pub source_digests: [Option<[u8; 32]>; 2],
}

impl Component for GrandFreightRoute {}

/// Returns the current opt-in freight route and the checked carrier binding for preparation or play.
pub fn grand_freight_route(world: &World, station_map: EntityUid) -> Option<GrandFreightRoute> {
    let route = *world.get::<GrandFreightRoute>(station_map)?;
    if [
        route.carrier_hold,
        route.trading_grid,
        route.receiving_store,
        route.arrival,
    ]
    .into_iter()
    .any(|uid| world.terminating_or_deleted(uid))
    {
        return None;
    }
    transport_state(world, route.transport).ok()?;
    Some(route)
}

/// Checks the settled core flight and both authoritative ends of the freight route.
pub(crate) fn arrived_at_receiver(
    world: &World,
    map: EntityUid,
    route: GrandFreightRoute,
    flight: Flight,
) -> bool {
    if grand_freight_route(world, map) != Some(route)
        || route.transport != flight.id.transport()
        || route.arrival != flight.destination
        || !anchored_store(world, route.carrier_hold, route.transport.grid(), map)
        || !anchored_store(world, route.receiving_store, route.trading_grid, map)
        || !transport_state(world, route.transport).is_ok_and(|state| {
            state.active_flight.is_none()
                && state.last_result.is_some_and(|result| {
                    result.flight == flight && result.outcome == FlightOutcome::Arrived
                })
        })
    {
        return false;
    }
    let (Some(destination), Some(carrier)) = (
        world.get::<Transform>(route.arrival),
        world.get::<Transform>(route.transport.grid()),
    ) else {
        return false;
    };
    destination.parent() == Some(route.trading_grid)
        && carrier
            .world_position()
            .approx_eq(destination.world_position(), 0.001)
        && transport_translation_is_clear(
            world,
            route.transport.grid(),
            destination.world_position(),
        )
}

fn anchored_store(world: &World, store: EntityUid, grid: EntityUid, map: EntityUid) -> bool {
    world.has::<StorageContainer>(store)
        && world.has::<HidesContents>(store)
        && world.get::<Transform>(store).is_some_and(|pose| {
            pose.anchored()
                && pose.parent() == Some(grid)
                && pose.map_uid() == Some(map)
                && get_tile(world, grid, MapGrid::tile_indices(pose.local_position()))
                    .is_some_and(|tile| !tile.is_empty())
        })
}

pub(crate) struct InstalledRoute {
    carrier: LoadedGrid,
    trading: LoadedGrid,
    transport: TransportHandle,
}

impl InstalledRoute {
    pub(crate) fn rollback(self, world: &mut World) {
        world.remove_component::<GrandFreightRoute>(self.carrier.map_uid);
        unbind_transport(world, self.transport);
        remove_loaded_grid(world, self.trading);
        remove_loaded_grid(world, self.carrier);
    }
}

pub(crate) fn install_with_maps(
    world: &mut World,
    map: MapId,
    station: EntityUid,
    round: u32,
    [carrier_source, trading_source]: [&ParsedMap; 2],
) -> Result<InstalledRoute, String> {
    if world.has::<GrandFreightRoute>(station) {
        return Err("Grand freight route is already installed".to_owned());
    }
    let carrier = load_grid_into(world, carrier_source, map).map_err(|error| error.to_string())?;
    let trading = match load_grid_into(world, trading_source, map) {
        Ok(trading) => trading,
        Err(error) => {
            remove_loaded_grid(world, carrier);
            return Err(error.to_string());
        }
    };
    let source_digests = [
        carrier_source.source_sha256(),
        trading_source.source_sha256(),
    ];
    match bind_route(world, station, round, &carrier, &trading, source_digests) {
        Ok(transport) => Ok(InstalledRoute {
            carrier,
            trading,
            transport,
        }),
        Err(error) => {
            remove_loaded_grid(world, trading);
            remove_loaded_grid(world, carrier);
            Err(error)
        }
    }
}

fn bind_route(
    world: &mut World,
    station: EntityUid,
    round: u32,
    carrier: &LoadedGrid,
    trading: &LoadedGrid,
    source_digests: [Option<[u8; 32]>; 2],
) -> Result<TransportHandle, String> {
    if carrier.map_uid != station || trading.map_uid != station || carrier.grid == trading.grid {
        return Err("Grand freight grids must be distinct, on the station map".to_owned());
    }
    let carrier_hold = storage_on_grid(world, carrier).ok_or("Grand freight hold is missing")?;
    world
        .add_component(carrier_hold, HidesContents)
        .map_err(|error| error.to_string())?;
    let receiving_store =
        storage_on_grid(world, trading).ok_or("Grand freight receiving store is missing")?;
    present(world, carrier_hold, None, "freight carrier hold")?;
    let receiver_chassis = (crucible_rounds::active_preset(world) == Some(super::PRESET))
        .then_some("CrateGenericSteel");
    if receiver_chassis.is_some() {
        world
            .add_component(receiving_store, AuthoritativeStaticPhysics)
            .map_err(|error| error.to_string())?;
    }
    present(
        world,
        receiving_store,
        receiver_chassis,
        "trading station receiving store",
    )?;
    let trading_pose = world
        .get::<Transform>(trading.grid)
        .ok_or("trading grid has no pose")?;
    if !transport_translation_is_clear(world, trading.grid, trading_pose.world_position()) {
        return Err("Grand freight trading station placement is obstructed".to_owned());
    }
    let arrival = trading
        .entities
        .get(ARRIVAL_UID)
        .ok_or("Grand freight arrival is missing")?;
    let arrival_pose = world
        .get::<Transform>(arrival)
        .filter(|pose| pose.parent() == Some(trading.grid))
        .ok_or("Grand freight arrival must belong to the trading station")?;
    if !transport_translation_is_clear(world, carrier.grid, arrival_pose.world_position()) {
        return Err("Grand freight carrier berth or corridor is obstructed".to_owned());
    }
    let transport =
        bind_checked_transport(world, round, carrier.grid).map_err(|error| error.to_string())?;
    let route = GrandFreightRoute {
        transport,
        carrier_hold,
        trading_grid: trading.grid,
        receiving_store,
        arrival,
        source_digests,
    };
    if let Err(error) = world.add_component(station, route) {
        unbind_transport(world, transport);
        return Err(error.to_string());
    }
    Ok(transport)
}

fn storage_on_grid(world: &World, loaded: &LoadedGrid) -> Option<EntityUid> {
    let store = loaded.entities.get(STORAGE_UID)?;
    let pose = world.get::<Transform>(store)?;
    (pose.parent() == Some(loaded.grid) && pose.anchored() && world.has::<StorageContainer>(store))
        .then_some(store)
}
