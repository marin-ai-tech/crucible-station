// Quartermaster dispatch of one physical freight load per round.

use std::num::NonZeroU32;

use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, check_actor_action,
    check_reach,
};
use crucible_items::{
    Item, ItemLocation, Stack, StorageContainer, TransferDestination, item_location, transfer,
};
use crucible_loop::TickPhase;
use crucible_map::{Transform, Vec2, Vector2i, entities_on_tile, get_tile, set_parent_with};
use crucible_players::ConnectionId;
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_transport::{
    ArrivalDecision, Flight, FlightOutcome, TransportCommand, TransportHandle, advance_flight,
    begin_flight, resolve_flight, transport_state, transport_translation_is_clear,
};

use crucible_transport::supply::{at_cell, bound_player, current_office};

use super::INTERACTION_RANGE as RANGE;
use super::{GrandFreightRoute, PALLET_CELL, PRESET, crew, grand_freight_route};

pub(super) const CONSOLE: &str = "CrucibleGrandCargoDispatchConsole";
pub(super) const CELL: Vector2i = Vector2i::new(10, 59);
const CONTROL_AGE: u32 = 90;
const TRAVEL_TICKS: NonZeroU32 = NonZeroU32::new(60).unwrap();
const STEP_TICKS: u32 = 3;
const STEP_DISTANCE: f32 = 2.0;

#[derive(Clone, Copy, PartialEq)]
struct Lot {
    item: EntityUid,
    identity: u64,
    revision: u64,
    units: u32,
    position: Vec2,
    rotation: f64,
}

#[derive(Clone, Copy, PartialEq)]
struct Custody {
    lot: Lot,
    owner: EntityUid,
    revision: u64,
}

impl Custody {
    fn owns(self, world: &World) -> bool {
        matches!(item_location(world, self.lot.item), Some(ItemLocation::Storage(place)) if place.owner == self.owner)
            && world.get::<Item>(self.lot.item).is_some_and(|item| {
                item.identity() == self.lot.identity && item.location_revision() == self.revision
            })
    }

    fn intact(self, world: &World) -> bool {
        self.owns(world)
            && world
                .get::<Transform>(self.lot.item)
                .and_then(Transform::parent)
                == Some(self.owner)
            && world.get::<Stack>(self.lot.item).is_some_and(|stack| {
                stack.kind() == "StationSteel" && stack.count() == self.lot.units
            })
    }

    fn restore(self, world: &mut World, grid: EntityUid) -> bool {
        if !self.owns(world) {
            return false;
        }
        let current = item_location(world, self.lot.item).cloned();
        transfer(
            world,
            self.lot.item,
            current.as_ref(),
            TransferDestination::Free,
        )
        .is_ok()
            && set_parent_with(
                world,
                self.lot.item,
                grid,
                self.lot.position,
                self.lot.rotation,
            )
            .is_ok()
    }
}

#[derive(Clone, Copy)]
struct Shipment {
    cargo: Custody,
    flight: Flight,
    next_step: Tick,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ready,
    Reserving,
    Sailing,
    AwaitingDelivery(Tick),
    Unloading,
    Delivered,
    Finished,
}

struct DispatchDesk {
    console: EntityUid,
    pallet: EntityUid,
    phase: Phase,
    last_sequence: u64,
    shipment: Option<Shipment>,
}

impl Component for DispatchDesk {}

pub(super) fn install(
    world: &mut World,
    map: EntityUid,
    console: EntityUid,
    pallet: EntityUid,
) -> Result<(), String> {
    world
        .add_component(
            map,
            DispatchDesk {
                console,
                pallet,
                phase: Phase::Ready,
                last_sequence: 0,
                shipment: None,
            },
        )
        .map_err(|error| error.to_string())
}

pub(super) fn remove(world: &mut World, map: EntityUid) {
    world.remove_component::<DispatchDesk>(map);
}

fn pallet_lot(world: &World, grid: EntityUid) -> Option<Lot> {
    let mut loose = entities_on_tile(world, grid, PALLET_CELL)
        .into_iter()
        .filter(|&uid| {
            !world.terminating_or_deleted(uid)
                && world.has::<Item>(uid)
                && item_location(world, uid).is_none()
                && world.get::<Transform>(uid).and_then(Transform::parent) == Some(grid)
        });
    let uid = loose.next()?;
    if loose.next().is_some()
        || !matches!(
            world.entity_meta(uid)?.prototype(),
            Some("SheetSteel1" | "SheetSteel10")
        )
    {
        return None;
    }
    let item = world.get::<Item>(uid)?;
    let stack = world.get::<Stack>(uid)?;
    let pose = world.get::<Transform>(uid)?;
    if !item.recorded_unlocated()
        || stack.kind() != "StationSteel"
        || stack.count() == 0
        || pose.anchored()
    {
        return None;
    }
    Some(Lot {
        item: uid,
        identity: item.identity(),
        revision: item.location_revision(),
        units: stack.count(),
        position: pose.local_position(),
        rotation: pose.local_rotation(),
    })
}

type Origin = (ConnectionId, InputControl);

fn authority(
    world: &World,
    map: EntityUid,
    request: InteractionRequest,
    origin: Origin,
    phase: Phase,
) -> Option<(EntityUid, GrandFreightRoute)> {
    if crucible_rounds::active_preset(world) != Some(PRESET) {
        return None;
    }
    let office = current_office(world, map)?;
    let desk = world.get::<DispatchDesk>(map)?;
    let route = grand_freight_route(world, map)?;
    ((desk.console == request.target
        || crew::is_onboard_dispatch(world, map, route, request.actor, request.target))
        && desk.phase == phase
        && route.transport.round() == office.round
        && at_cell(world, desk.console, office.grid, CELL)
        && world
            .get::<Transform>(desk.console)
            .is_some_and(Transform::anchored)
        && at_cell(world, desk.pallet, office.grid, PALLET_CELL)
        && world
            .get::<Transform>(desk.pallet)
            .is_some_and(Transform::anchored)
        && get_tile(world, office.grid, PALLET_CELL).is_some_and(|tile| !tile.is_empty())
        && world
            .get::<Transform>(route.carrier_hold)
            .is_some_and(|pose| pose.parent() == Some(route.transport.grid()) && pose.anchored())
        && bound_player(world, request.actor, origin, office.round)
        && crucible_roles::round_role(world, request.actor).as_deref() == Some("Quartermaster")
        && check_worn_access(world, request.actor, request.target)
        && check_reach(world, request).is_ok())
    .then_some((office.grid, route))
}

fn operate(world: &mut World, actor: EntityUid, input: &mut InputCommandReceived) {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || world.current_tick().0.saturating_sub(input.client_tick.0) > CONTROL_AGE
    {
        return;
    }
    let (Some(origin), Some(console)) = (
        input.origin,
        input.target.and_then(|net| world.entity_by_net(net)),
    ) else {
        return;
    };
    if world.entity_meta(console).and_then(|meta| meta.prototype()) != Some(CONSOLE) {
        return;
    }
    let Some(map) = world.get::<Transform>(console).and_then(Transform::map_uid) else {
        return;
    };
    let request = InteractionRequest {
        actor,
        target: console,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    let Some((grid, route)) = authority(world, map, request, origin, Phase::Ready) else {
        return;
    };
    let Some(lot) = pallet_lot(world, grid) else {
        return;
    };

    world.get_mut::<DispatchDesk>(map).unwrap().phase = Phase::Reserving;
    let reserved = check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_ok()
        && authority(world, map, request, origin, Phase::Reserving) == Some((grid, route))
        && pallet_lot(world, grid) == Some(lot);
    if reserved {
        launch(world, map, request, origin, grid, route, lot);
    }
    if let Some(desk) = world.get_mut::<DispatchDesk>(map)
        && desk.phase == Phase::Reserving
    {
        desk.phase = Phase::Ready;
    }
}

fn launch(
    world: &mut World,
    map: EntityUid,
    request: InteractionRequest,
    origin: Origin,
    grid: EntityUid,
    route: GrandFreightRoute,
    lot: Lot,
) {
    let Some(destination) = world
        .get::<Transform>(route.arrival)
        .map(Transform::world_position)
    else {
        return;
    };
    if !transport_state(world, route.transport)
        .is_ok_and(|state| state.active_flight.is_none() && state.last_result.is_none())
        || !transport_translation_is_clear(world, route.transport.grid(), destination)
        || transfer(
            world,
            lot.item,
            None,
            TransferDestination::Storage {
                owner: route.carrier_hold,
                position: None,
            },
        )
        .is_err()
    {
        return;
    }
    // Inventory transfer is synchronous and raises no callbacks before this snapshot.
    let cargo = Custody {
        lot,
        owner: route.carrier_hold,
        revision: world.get::<Item>(lot.item).unwrap().location_revision(),
    };
    let positioned = set_parent_with(world, lot.item, cargo.owner, Vec2::ZERO, 0.0).is_ok();
    if positioned
        && cargo.intact(world)
        && authority(world, map, request, origin, Phase::Reserving) == Some((grid, route))
        && let Some(command) = next_command(world, map, route.transport)
        && let Ok(flight) = begin_flight(world, command, route.arrival, TRAVEL_TICKS)
    {
        let desk = world.get_mut::<DispatchDesk>(map).unwrap();
        desk.phase = Phase::Sailing;
        desk.shipment = Some(Shipment {
            cargo,
            flight,
            next_step: Tick(flight.started_at.0.saturating_add(1)),
        });
        world.dirty::<StorageContainer>(cargo.owner);
        tracing::info!(target: "ext_station", round = route.transport.round(), flight_id = ?flight.id, units = lot.units, item = ?world.net_entity(lot.item), "Grand freight departed");
    } else if !cargo.restore(world, grid) {
        tracing::error!(target: "ext_station", round = route.transport.round(), item = ?lot.item, "Grand freight could not restore failed custody");
    }
}

fn next_command(
    world: &mut World,
    map: EntityUid,
    transport: TransportHandle,
) -> Option<TransportCommand> {
    let expires_at = Tick(world.current_tick().0.checked_add(1)?);
    let desk = world.get_mut::<DispatchDesk>(map)?;
    desk.last_sequence = desk.last_sequence.checked_add(1)?;
    Some(TransportCommand {
        transport,
        sequence: desk.last_sequence,
        expires_at,
    })
}

fn progress(world: &mut World, _: f32) {
    if crucible_rounds::active_preset(world) != Some(PRESET) {
        return;
    }
    let now = world.current_tick();
    for map in world.query::<DispatchDesk>().into_snapshot() {
        let Some((phase, shipment)) = world
            .get::<DispatchDesk>(map)
            .and_then(|desk| desk.shipment.map(|shipment| (desk.phase, shipment)))
        else {
            continue;
        };
        if !current_office(world, map)
            .is_some_and(|office| office.round == shipment.flight.id.transport().round())
        {
            continue;
        }
        match phase {
            Phase::Sailing => {
                let intact = shipment.cargo.intact(world);
                if now >= shipment.flight.due_at {
                    finish(world, map, shipment, intact);
                } else if intact && now >= shipment.next_step {
                    advance(world, map, shipment, now);
                }
            }
            Phase::AwaitingDelivery(retry_at) if now >= retry_at => {
                delivery::unload(world, map, shipment);
            }
            _ => {}
        }
    }
}

fn advance(world: &mut World, map: EntityUid, shipment: Shipment, now: Tick) {
    let transport = shipment.flight.id.transport();
    let pose = |entity| {
        world
            .get::<Transform>(entity)
            .map(Transform::world_position)
    };
    let (Some(carrier), Some(destination)) =
        (pose(transport.grid()), pose(shipment.flight.destination))
    else {
        return;
    };
    if carrier.approx_eq(destination, 0.001) {
        return;
    }
    if let Some(active) = world
        .get_mut::<DispatchDesk>(map)
        .and_then(|desk| desk.shipment.as_mut())
    {
        active.next_step = Tick(now.0.saturating_add(STEP_TICKS));
    }
    if let Some(command) = next_command(world, map, transport) {
        // The checked binding applies the core tile/fixture clearance on each step.
        let _ = advance_flight(
            world,
            command,
            shipment.flight.id,
            STEP_DISTANCE,
            |_, _, _, _| true,
        );
    }
}

fn finish(world: &mut World, map: EntityUid, shipment: Shipment, intact: bool) {
    let decision = if intact {
        ArrivalDecision::Accepted
    } else {
        ArrivalDecision::Blocked
    };
    let transport = shipment.flight.id.transport();
    let settled = transport_state(world, transport)
        .ok()
        .and_then(|state| state.last_result)
        .filter(|result| result.flight == shipment.flight);
    let Some(result) = settled.or_else(|| resolve_flight(world, shipment.flight.id, decision).ok())
    else {
        return;
    };
    let retry_at = Tick(world.current_tick().0.saturating_add(1));
    if let Some(desk) = world.get_mut::<DispatchDesk>(map) {
        desk.phase = if result.outcome == FlightOutcome::Arrived {
            Phase::AwaitingDelivery(retry_at)
        } else {
            Phase::Finished
        };
    }
    tracing::info!(target: "ext_station", round = shipment.flight.id.transport().round(), flight_id = ?shipment.flight.id, outcome = ?result.outcome, item = ?world.net_entity(shipment.cargo.lot.item), "Grand freight finished");
}

struct DispatchInput;

impl System for DispatchInput {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(operate);
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(DispatchInput)
        .tick_phase(TickPhase::PostPhysics, "station.grand_freight", progress);
}
