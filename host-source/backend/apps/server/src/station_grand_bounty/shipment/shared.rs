use std::num::NonZeroU32;

use crucible_ecs::{Component, EntityUid, Tick, World};
use crucible_ext::SpawnExt;
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::{
    Item, ItemLocation, Stack, StorageContainer, TransferDestination, item_location, transfer,
};
use crucible_map::{LoadedMap, ParsedMap, Transform, Vec2, Vector2i, anchor, set_parent_with};
use crucible_transport::{
    ArrivalDecision, Flight, FlightOutcome, TransportCommand, advance_flight, begin_flight,
    cancel_flight, resolve_flight, transport_state, transport_translation_is_clear,
};

use crucible_roles::worn_storage::relocate;

use super::freight::{GrandFreightRoute, grand_freight_route, layout};
use super::{
    CONTRACT, GrandBountyCheckout, Origin, PACK_CELL, RANGE, Site, actor_authorized, actor_job,
    at_cell, center, current_docket, free_floor, grand_bounty_checkout, stored_revision,
};

pub use settlement::{GrandBountySettlement, grand_bounty_balance, grand_bounty_settlement};

pub(super) const CONSOLE: &str = "CrucibleGrandBountyDispatchConsole";
const DISPATCH_CELL: Vector2i = Vector2i::new(13, 59);
const TRAVEL: NonZeroU32 = NonZeroU32::new(60).unwrap();
const STEP_TICKS: u32 = 3;
const STEP_DISTANCE: f32 = 2.0;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Requirement {
    file_uid: u32,
    prototype: &'static str,
    stack_kind: Option<&'static str>,
    quantity: u32,
}

const GOODS: [Requirement; 2] = [
    Requirement {
        file_uid: 1535,
        prototype: "SheetSteel10",
        stack_kind: Some("StationSteel"),
        quantity: 10,
    },
    Requirement {
        file_uid: 1569,
        prototype: "Wrench",
        stack_kind: None,
        quantity: 1,
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    requirement: Requirement,
    entity: EntityUid,
    identity: u64,
}

impl Source {
    fn exact(self, world: &World) -> bool {
        !world.terminating_or_deleted(self.entity)
            && world
                .get::<Item>(self.entity)
                .is_some_and(|item| item.identity() == self.identity)
            && world
                .entity_meta(self.entity)
                .and_then(|meta| meta.prototype())
                == Some(self.requirement.prototype)
            && match (self.requirement.stack_kind, world.get::<Stack>(self.entity)) {
                (Some(kind), Some(stack)) => {
                    stack.kind() == kind && stack.count() == self.requirement.quantity
                }
                (None, None) => self.requirement.quantity == 1,
                _ => false,
            }
    }
}

/// One mapped input at its committed position inside the contract crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandBountyPayload {
    pub entity: EntityUid,
    pub identity: u64,
    pub packed_revision: u64,
    pub quantity: u32,
}

/// The original checked crate and its exact authoritative freight flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandBountyDispatch {
    pub contract: &'static str,
    pub map: EntityUid,
    pub round: u32,
    pub quartermaster: EntityUid,
    pub checkout: GrandBountyCheckout,
    pub crate_identity: u64,
    pub cargo_revision: u64,
    pub payload: [GrandBountyPayload; 2],
    pub flight: Flight,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Packing,
    Reserving,
    Departed,
    AwaitingUnload(Tick),
    Unloading,
    Delivered,
    Failed,
}

pub(super) struct Desk {
    site: Site,
    console: EntityUid,
    route: GrandFreightRoute,
    crate_identity: u64,
    goods: [Source; 2],
    packed: [Option<GrandBountyPayload>; 2],
    phase: Phase,
    sequence: u64,
    flight: Option<GrandBountyDispatch>,
    next_step: Tick,
    account: settlement::Account,
    settlement: Option<GrandBountySettlement>,
}
impl Component for Desk {}

pub(super) struct Enabled;

pub(super) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_BOUNTY_DISPATCH").as_deref() == Ok("1")
}

pub(super) fn install(
    world: &mut World,
    loaded: &LoadedMap,
    site: Site,
    sources: [&ParsedMap; 2],
) -> Result<(), String> {
    if !free_floor(world, site.grid, DISPATCH_CELL, None) {
        return Err("Grand bounty dispatch console needs its free deck cell".into());
    }
    let bound = GOODS.map(|requirement| {
        let entity = loaded.entities.get(requirement.file_uid)?;
        let identity = world.get::<Item>(entity)?.identity();
        let source = Source {
            requirement,
            entity,
            identity,
        };
        (source.exact(world)
            && world.get::<Transform>(entity)?.parent() == Some(site.grid)
            && item_location(world, entity).is_none())
        .then_some(source)
    });
    let [Some(steel), Some(wrench)] = bound else {
        return Err("Grand bounty mapped goods differ from the contract".into());
    };
    let crate_identity = world
        .get::<Item>(site.packing_crate)
        .ok_or("Grand bounty crate has no item identity")?
        .identity();
    let console = world
        .spawn_prototype(CONSOLE)
        .map_err(|error| error.to_string())?;
    let result = (|| {
        set_parent_with(world, console, site.grid, center(DISPATCH_CELL), 0.0)
            .map_err(|error| error.to_string())?;
        anchor(world, console).map_err(|error| error.to_string())?;
        let installed =
            layout::install_with_maps(world, loaded.map_id, site.map, site.round, sources)?;
        let result = (|| {
            let route = grand_freight_route(world, site.map)
                .ok_or("Grand bounty has no checked freight route")?;
            let account = settlement::Account::for_site(world, site);
            world
                .add_component(
                    site.map,
                    Desk {
                        site,
                        console,
                        route,
                        crate_identity,
                        goods: [steel, wrench],
                        packed: [None; 2],
                        phase: Phase::Packing,
                        sequence: 0,
                        flight: None,
                        next_step: Tick(0),
                        account,
                        settlement: None,
                    },
                )
                .map_err(|error| error.to_string())
        })();
        if result.is_err() {
            installed.rollback(world);
        }
        result
    })();
    if result.is_err() {
        world.delete(console);
    }
    result
}

fn desk(world: &World, site: Site, phase: Phase) -> Option<&Desk> {
    live_desk(world, site).filter(|desk| desk.phase == phase)
}

fn live_desk(world: &World, site: Site) -> Option<&Desk> {
    let desk = world.get::<Desk>(site.map)?;
    (current_docket(world, site.map).is_some()
        && desk.site == site
        && grand_freight_route(world, site.map) == Some(desk.route))
    .then_some(desk)
}

#[derive(PartialEq, Eq)]
struct Held {
    index: usize,
    item: EntityUid,
    slot: ItemLocation,
    revision: u64,
}

fn held_good(world: &World, site: Site, actor: EntityUid, origin: Origin) -> Option<Held> {
    let desk = desk(world, site, Phase::Packing)?;
    grand_bounty_checkout(world, site.map)?;
    if !actor_authorized(world, site, actor, site.packing_crate, origin) {
        return None;
    }
    let item = active_hand_item(world, actor).ok()??;
    let index = desk
        .goods
        .iter()
        .position(|good| good.entity == item && good.exact(world))?;
    let slot = item_location(world, item)?.clone();
    (desk.packed[index].is_none()
        && matches!(&slot, ItemLocation::Equipment(place) if place.owner == actor)
        && world.get::<Transform>(item)?.parent() == Some(actor))
    .then_some(Held {
        index,
        item,
        slot,
        revision: world.get::<Item>(item)?.location_revision(),
    })
}

pub(super) fn pack(world: &mut World, site: Site, actor: EntityUid, origin: Origin) -> Option<()> {
    let held = held_good(world, site, actor, origin)?;
    let target = site.packing_crate;
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target,
            kind: InteractionKind::Using { used: held.item },
            range: RANGE,
        },
    )
    .ok()?;
    if held_good(world, site, actor, origin).as_ref() != Some(&held) {
        return None;
    }
    let source = desk(world, site, Phase::Packing)?.goods[held.index];
    if !relocate(
        world,
        held.item,
        &held.slot,
        TransferDestination::Storage {
            owner: target,
            position: None,
        },
        target,
    ) {
        return None;
    }
    let packed_revision = stored_revision(world, held.item, source.identity, target)?;
    world.get_mut::<Desk>(site.map)?.packed[held.index] = Some(GrandBountyPayload {
        entity: held.item,
        identity: source.identity,
        packed_revision,
        quantity: source.requirement.quantity,
    });
    world.dirty::<Hands>(actor);
    world.dirty::<StorageContainer>(target);
    Some(())
}

#[derive(Clone, Copy, PartialEq)]
struct Load {
    checkout: GrandBountyCheckout,
    goods: [GrandBountyPayload; 2],
    crate_revision: u64,
    rotation: f64,
}

fn manifest_and_goods_intact(
    world: &World,
    desk: &Desk,
    checkout: GrandBountyCheckout,
    goods: [GrandBountyPayload; 2],
) -> bool {
    let container = desk.site.packing_crate;
    world
        .get::<StorageContainer>(container)
        .is_some_and(|storage| storage.grid().items().count() == goods.len() + 1)
        && stored_revision(
            world,
            checkout.manifest,
            checkout.manifest_identity,
            container,
        ) == Some(checkout.packed_revision)
        && desk.goods.into_iter().zip(goods).all(|(source, packed)| {
            source.exact(world)
                && stored_revision(world, packed.entity, packed.identity, container)
                    == Some(packed.packed_revision)
        })
}

fn source_load(world: &World, desk: &Desk) -> Option<Load> {
    let site = desk.site;
    let checkout = grand_bounty_checkout(world, site.map)?;
    let [Some(steel), Some(wrench)] = desk.packed else {
        return None;
    };
    let goods = [steel, wrench];
    let item = world.get::<Item>(site.packing_crate)?;
    (item.identity() == desk.crate_identity
        && item_location(world, site.packing_crate).is_none()
        && manifest_and_goods_intact(world, desk, checkout, goods))
    .then_some(Load {
        checkout,
        goods,
        crate_revision: item.location_revision(),
        rotation: world.get::<Transform>(site.packing_crate)?.local_rotation(),
    })
}

fn dispatch_authority(
    world: &World,
    desk: &Desk,
    request: InteractionRequest,
    origin: Origin,
) -> bool {
    let site = desk.site;
    request.target == desk.console
        && at_cell(world, desk.console, site.grid, DISPATCH_CELL)
        && world
            .get::<Transform>(desk.console)
            .is_some_and(Transform::anchored)
        && actor_job(world, site, request.actor, desk.console, origin).as_deref()
            == Some("Quartermaster")
        && active_hand_item(world, request.actor) == Ok(None)
        && check_reach(world, request).is_ok()
}

pub(super) fn dispatch(
    world: &mut World,
    site: Site,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
) -> Option<()> {
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    let ready = desk(world, site, Phase::Packing)?;
    if !dispatch_authority(world, ready, request, origin) {
        return None;
    }
    let load = source_load(world, ready)?;
    world.get_mut::<Desk>(site.map)?.phase = Phase::Reserving;
    let result = (|| {
        check_hand_interaction(world, request).ok()?;
        let current = desk(world, site, Phase::Reserving)?;
        if !dispatch_authority(world, current, request, origin)
            || source_load(world, current) != Some(load)
        {
            return None;
        }
        let route = current.route;
        let crate_identity = current.crate_identity;
        launch(world, site, route, crate_identity, load, request, origin)
    })();
    if let Some(desk) = world.get_mut::<Desk>(site.map)
        && desk.phase == Phase::Reserving
    {
        desk.phase = Phase::Packing;
    }
    result
}

fn launch(
    world: &mut World,
    site: Site,
    route: GrandFreightRoute,
    crate_identity: u64,
    load: Load,
    request: InteractionRequest,
    origin: Origin,
) -> Option<()> {
    let target = world.get::<Transform>(route.arrival)?.world_position();
    if !transport_state(world, route.transport)
        .is_ok_and(|state| state.active_flight.is_none() && state.last_result.is_none())
        || !transport_translation_is_clear(world, route.transport.grid(), target)
    {
        return None;
    }
    let command = next_command(world, site, route)?;
    let item = site.packing_crate;
    let hold = route.carrier_hold;
    transfer(
        world,
        item,
        None,
        TransferDestination::Storage {
            owner: hold,
            position: None,
        },
    )
    .ok()?;
    let cargo_revision = world
        .get::<Item>(item)
        .expect("successful transfer has an item")
        .location_revision();
    let flight = (|| {
        set_parent_with(world, item, hold, Vec2::ZERO, 0.0).ok()?;
        let desk = desk(world, site, Phase::Reserving)?;
        if !dispatch_authority(world, desk, request, origin)
            || stored_revision(world, item, crate_identity, hold) != Some(cargo_revision)
            || !manifest_and_goods_intact(world, desk, load.checkout, load.goods)
        {
            return None;
        }
        begin_flight(world, command, route.arrival, TRAVEL).ok()
    })();
    let Some(flight) = flight else {
        restore_crate(
            world,
            site,
            hold,
            crate_identity,
            cargo_revision,
            load.rotation,
        );
        return None;
    };
    let desk = world
        .get_mut::<Desk>(site.map)
        .expect("the reserved desk survived dispatch validation");
    desk.phase = Phase::Departed;
    desk.next_step = Tick(flight.started_at.0.saturating_add(1));
    desk.flight = Some(GrandBountyDispatch {
        contract: CONTRACT,
        map: site.map,
        round: site.round,
        quartermaster: request.actor,
        checkout: load.checkout,
        crate_identity,
        cargo_revision,
        payload: load.goods,
        flight,
    });
    world.dirty::<StorageContainer>(hold);
    Some(())
}

fn restore_crate(
    world: &mut World,
    site: Site,
    hold: EntityUid,
    identity: u64,
    revision: u64,
    rotation: f64,
) {
    let item = site.packing_crate;
    let source = item_location(world, item).cloned();
    if !matches!(&source, Some(ItemLocation::Storage(place)) if place.owner == hold)
        || !world
            .get::<Item>(item)
            .is_some_and(|item| item.identity() == identity && item.location_revision() == revision)
    {
        return;
    }
    let restored = transfer(world, item, source.as_ref(), TransferDestination::Free).is_ok()
        && set_parent_with(world, item, site.grid, center(PACK_CELL), rotation).is_ok();
    world.dirty::<StorageContainer>(hold);
    if !restored {
        tracing::error!(target: "ext_station", ?item, "Grand bounty could not restore its crate after failed dispatch");
    }
}

fn next_command(
    world: &mut World,
    site: Site,
    route: GrandFreightRoute,
) -> Option<TransportCommand> {
    let expires_at = Tick(world.current_tick().0.checked_add(1)?);
    let desk = world.get_mut::<Desk>(site.map)?;
    desk.sequence = desk.sequence.checked_add(1)?;
    Some(TransportCommand {
        transport: route.transport,
        sequence: desk.sequence,
        expires_at,
    })
}

/// Returns the round's dispatch only while the original crate and contents remain intact.
pub fn grand_bounty_dispatch(world: &World, map: EntityUid) -> Option<GrandBountyDispatch> {
    let site = current_docket(world, map)?.site;
    let desk = live_desk(world, site)?;
    if !matches!(desk.phase, Phase::Departed | Phase::AwaitingUnload(_)) {
        return None;
    }
    let receipt = desk.flight?;
    let state = transport_state(world, desk.route.transport).ok()?;
    let active_or_arrived = state.active_flight == Some(receipt.flight)
        || state.last_result.is_some_and(|result| {
            result.flight == receipt.flight && result.outcome == FlightOutcome::Arrived
        });
    (active_or_arrived && flight_custody(world, desk, receipt)).then_some(receipt)
}

fn flight_custody(world: &World, desk: &Desk, receipt: GrandBountyDispatch) -> bool {
    stored_revision(
        world,
        desk.site.packing_crate,
        receipt.crate_identity,
        desk.route.carrier_hold,
    ) == Some(receipt.cargo_revision)
        && manifest_and_goods_intact(world, desk, receipt.checkout, receipt.payload)
}

pub(super) fn advance(world: &mut World, _: f32) {
    let now = world.current_tick();
    for map in world.query::<Desk>().into_snapshot() {
        let Some(site) = current_docket(world, map).map(|docket| docket.site) else {
            continue;
        };
        let Some(desk) = world.get::<Desk>(map).filter(|desk| desk.site == site) else {
            continue;
        };
        let Some(receipt) = desk.flight else {
            continue;
        };
        match desk.phase {
            Phase::AwaitingUnload(retry_at) if now >= retry_at => {
                settlement::unload(world, site, receipt);
                continue;
            }
            Phase::Departed => (),
            _ => continue,
        }
        let route = desk.route;
        let flight = receipt.flight;
        let state = transport_state(world, route.transport);
        if !state.is_ok_and(|state| state.active_flight == Some(flight)) {
            let phase = if layout::arrived_at_receiver(world, map, route, flight)
                && flight_custody(world, desk, receipt)
            {
                Phase::AwaitingUnload(Tick(now.0.saturating_add(1)))
            } else {
                Phase::Failed
            };
            world.get_mut::<Desk>(map).unwrap().phase = phase;
            continue;
        }
        let intact =
            grand_freight_route(world, map) == Some(route) && flight_custody(world, desk, receipt);
        if now >= flight.due_at {
            let decision = if intact {
                ArrivalDecision::Accepted
            } else {
                ArrivalDecision::Blocked
            };
            let _ = resolve_flight(world, flight.id, decision);
        } else if !intact {
            if let Some(command) = next_command(world, site, route) {
                let _ = cancel_flight(world, command, flight.id);
            }
        } else if now >= desk.next_step {
            world.get_mut::<Desk>(map).unwrap().next_step = Tick(now.0.saturating_add(STEP_TICKS));
            if let Some(command) = next_command(world, site, route) {
                let _ = advance_flight(world, command, flight.id, STEP_DISTANCE, |_, _, _, _| true);
            }
        }
    }
}
