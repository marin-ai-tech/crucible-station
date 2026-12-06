// Confirmed arrival, physical delivery and one credit to the round's cargo book.

use crucible_ecs::{EntityUid, Tick, World};
use crucible_items::{
    GridPosition, Item, ItemLocation, StorageContainer, StorageLocation, TransferDestination,
    item_location, transfer,
};
use crucible_map::{Vec2, set_parent_with};

use crucible_transport::supply::{CargoOffice, current_office};

use super::super::steel_credit;
use super::super::{GrandFreightRoute, grand_freight_route, layout::arrived_at_receiver};
use super::{Custody, DispatchDesk, Phase, Shipment};

const RETRY_TICKS: u32 = 15;

pub(super) fn unload(world: &mut World, map: EntityUid, shipment: Shipment) {
    if !world.get::<DispatchDesk>(map).is_some_and(|desk| {
        matches!(desk.phase, Phase::AwaitingDelivery(_)) && matches_pending(desk, shipment)
    }) {
        return;
    }
    if !shipment.cargo.intact(world) {
        set_phase(world, map, shipment, Phase::Finished);
        return;
    }
    let Some(credit) = steel_credit(shipment.cargo.lot.units) else {
        set_phase(world, map, shipment, Phase::Finished);
        return;
    };
    let Some(route) = arrival_route(world, map, shipment) else {
        retry(world, map, shipment, shipment.cargo);
        return;
    };
    if current_office(world, map)
        .and_then(|office| office.balance.checked_add(credit))
        .is_none()
    {
        retry(world, map, shipment, shipment.cargo);
        return;
    }
    let Some(ItemLocation::Storage(source)) =
        item_location(world, shipment.cargo.lot.item).cloned()
    else {
        return;
    };

    set_phase(world, map, shipment, Phase::Unloading);
    let Some(received) = move_to(world, shipment.cargo, route.receiving_store, None) else {
        retry(world, map, shipment, shipment.cargo);
        return;
    };
    let positioned =
        set_parent_with(world, received.lot.item, received.owner, Vec2::ZERO, 0.0).is_ok();
    if positioned
        && received.intact(world)
        && arrival_route(world, map, shipment) == Some(route)
        && let Some(balance) =
            current_office(world, map).and_then(|office| office.balance.checked_add(credit))
        && set_phase(world, map, shipment, Phase::Delivered)
    {
        world.get_mut::<CargoOffice>(map).unwrap().balance = balance;
        world.dirty::<StorageContainer>(source.owner);
        world.dirty::<StorageContainer>(received.owner);
        tracing::info!(target: "ext_station", round = route.transport.round(), flight_id = ?shipment.flight.id,
            item = ?world.net_entity(received.lot.item), buyer = ?world.net_entity(received.owner),
            units = received.lot.units, credit, balance, "Grand freight delivered and credited");
        return;
    }

    if let Some(restored) = restore(world, received, source) {
        retry(world, map, shipment, restored);
    } else {
        set_phase(world, map, shipment, Phase::Finished);
        tracing::error!(target: "ext_station", flight_id = ?shipment.flight.id, "Grand freight delivery could not restore its reservation");
    }
}

fn arrival_route(world: &World, map: EntityUid, shipment: Shipment) -> Option<GrandFreightRoute> {
    let desk = world.get::<DispatchDesk>(map)?;
    if !matches!(desk.phase, Phase::AwaitingDelivery(_) | Phase::Unloading)
        || !matches_pending(desk, shipment)
    {
        return None;
    }
    let route = grand_freight_route(world, map)?;
    (route.carrier_hold == shipment.cargo.owner
        && current_office(world, map)?.round == route.transport.round()
        && arrived_at_receiver(world, map, route, shipment.flight))
    .then_some(route)
}

fn move_to(
    world: &mut World,
    cargo: Custody,
    owner: EntityUid,
    position: Option<GridPosition>,
) -> Option<Custody> {
    if !cargo.owns(world) {
        return None;
    }
    let source = item_location(world, cargo.lot.item).cloned()?;
    transfer(
        world,
        cargo.lot.item,
        Some(&source),
        TransferDestination::Storage { owner, position },
    )
    .ok()?;
    Some(Custody {
        owner,
        revision: world
            .get::<Item>(cargo.lot.item)
            .unwrap()
            .location_revision(),
        ..cargo
    })
}

fn restore(world: &mut World, cargo: Custody, source: StorageLocation) -> Option<Custody> {
    let restored = move_to(world, cargo, source.owner, Some(source.position))
        .or_else(|| move_to(world, cargo, source.owner, None))?;
    set_parent_with(world, restored.lot.item, restored.owner, Vec2::ZERO, 0.0).ok()?;
    world.dirty::<StorageContainer>(cargo.owner);
    world.dirty::<StorageContainer>(restored.owner);
    restored.intact(world).then_some(restored)
}

fn retry(world: &mut World, map: EntityUid, shipment: Shipment, cargo: Custody) {
    let next = Tick(world.current_tick().0.saturating_add(RETRY_TICKS));
    if let Some(desk) = world.get_mut::<DispatchDesk>(map)
        && matches!(desk.phase, Phase::AwaitingDelivery(_) | Phase::Unloading)
        && let Some(active) = desk.shipment.as_mut()
        && active.flight == shipment.flight
        && active.cargo == shipment.cargo
    {
        active.cargo = cargo;
        desk.phase = Phase::AwaitingDelivery(next);
    }
}

fn set_phase(world: &mut World, map: EntityUid, shipment: Shipment, phase: Phase) -> bool {
    if let Some(desk) = world.get_mut::<DispatchDesk>(map)
        && matches!(desk.phase, Phase::AwaitingDelivery(_) | Phase::Unloading)
        && matches_pending(desk, shipment)
    {
        desk.phase = phase;
        true
    } else {
        false
    }
}

fn matches_pending(desk: &DispatchDesk, shipment: Shipment) -> bool {
    desk.shipment
        .is_some_and(|active| active.flight == shipment.flight && active.cargo == shipment.cargo)
}
