//! Physical inbound parcel and one addressed extraction on ordinary Grand.

use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
};
use crucible_items::{
    Item, ItemLocation, StorageContainer, TransferDestination, equipped_item, item_location,
    transfer,
};
use crucible_loop::{RoundStarted, TickPhase};
use crucible_map::{Transform, Vec2, set_parent_with};
use crucible_replication::{EventTarget, NeutralValue, SealedContents, send_network_event};

use super::{
    Address, Fixture, OUTPUT_CELL, Origin, RANGE, Site, TELEPORTER_CELL, at_cell, bound_owner,
    center, free_floor, live_mailbox, on_grid, recipient, worn_card,
};
use crucible_roles::worn_storage::{relocate, relocate_at};

#[path = "parcel/native.rs"]
mod native;
pub(super) use native::{enabled as native_enabled, observe_input as observe_native_input};

pub(super) const TELEPORTER: &str = "CrucibleGrandInboundMailTeleporter";
const PARCEL: &str = "CrucibleGrandSealedParcel";
const PAYLOAD: &str = "CrucibleGrandDispatchPacket";
const TRANSIT_TICKS: u32 = 30;
pub const GRAND_PARCEL_OPENED: &str = "station-grand-parcel-opened";

struct ProtectedStorage;

impl Component for ProtectedStorage {}

pub(crate) fn protected_storage(world: &World, target: EntityUid) -> bool {
    world.has::<ProtectedStorage>(target)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandParcelReceipt {
    pub parcel: EntityUid,
    pub parcel_identity: u64,
    pub payload: EntityUid,
    pub payload_identity: u64,
    pub queued: Tick,
    pub expected_arrival: Option<Tick>,
    pub arrived: Option<Tick>,
    pub recipient: Option<EntityUid>,
    pub id_card: Option<EntityUid>,
    pub opened: Option<Tick>,
    pub round: u32,
}

#[derive(Clone, PartialEq, Eq)]
struct StoredItem {
    entity: EntityUid,
    identity: u64,
    location_revision: u64,
    location: ItemLocation,
}

enum Phase {
    Queued,
    Delivered(Address),
    Opened,
    Faulted,
}

struct Dispatch {
    phase: Phase,
    parcel: StoredItem,
    payload: StoredItem,
    receipt: GrandParcelReceipt,
}

impl Component for Dispatch {}

pub fn grand_mail_parcel_receipt(world: &World, map: EntityUid) -> Option<GrandParcelReceipt> {
    let site = live_mailbox(world, map)?.site;
    (site.fixture == Fixture::Parcel).then_some(())?;
    Some(world.get::<Dispatch>(map)?.receipt)
}

fn only_stored_item(world: &World, entity: EntityUid, owner: EntityUid) -> Option<StoredItem> {
    if world.terminating_or_deleted(entity)
        || world.terminating_or_deleted(owner)
        || world.get::<Transform>(entity)?.parent() != Some(owner)
        || !protected_storage(world, owner)
        || !world.has::<SealedContents>(owner)
    {
        return None;
    }
    let location = item_location(world, entity)?;
    if !matches!(location, ItemLocation::Storage(place) if place.owner == owner) {
        return None;
    }
    let storage = world.get::<StorageContainer>(owner)?;
    let mut contents = storage.grid().items();
    if storage.replicates_contents()
        || contents.next().map(|(item, _)| item) != Some(entity)
        || contents.next().is_some()
    {
        return None;
    }
    let item = world.get::<Item>(entity)?;
    Some(StoredItem {
        entity,
        identity: item.identity(),
        location_revision: item.location_revision(),
        location: location.clone(),
    })
}

fn protect(world: &mut World, owner: EntityUid) -> Result<(), String> {
    if world
        .get::<StorageContainer>(owner)
        .is_none_or(StorageContainer::replicates_contents)
    {
        return Err("Grand inbound mail requires private storage".into());
    }
    world
        .add_component(owner, ProtectedStorage)
        .map_err(|error| error.to_string())?;
    world
        .add_component(owner, SealedContents)
        .map_err(|error| error.to_string())
}

fn pack(world: &mut World, entity: EntityUid, owner: EntityUid) -> Result<StoredItem, String> {
    transfer(
        world,
        entity,
        None,
        TransferDestination::Storage {
            owner,
            position: None,
        },
    )
    .map_err(|error| error.to_string())?;
    set_parent_with(world, entity, owner, Vec2::ZERO, 0.0).map_err(|error| error.to_string())?;
    only_stored_item(world, entity, owner).ok_or_else(|| "Grand parcel packing lost custody".into())
}

pub(super) fn install(world: &mut World, site: Site) -> Result<(), String> {
    protect(world, site.teleporter)?;
    let parcel = world
        .spawn_prototype(PARCEL)
        .map_err(|error| error.to_string())?;
    let mut payload = None;
    let result = (|| {
        protect(world, parcel)?;
        let packet = world
            .spawn_prototype(PAYLOAD)
            .map_err(|error| error.to_string())?;
        payload = Some(packet);
        if site.native_witness {
            native::present(world, site.teleporter, parcel, packet)?;
        }
        let payload = pack(world, packet, parcel)?;
        let parcel = pack(world, parcel, site.teleporter)?;
        let receipt = GrandParcelReceipt {
            parcel: parcel.entity,
            parcel_identity: parcel.identity,
            payload: payload.entity,
            payload_identity: payload.identity,
            queued: world.current_tick(),
            expected_arrival: None,
            arrived: None,
            recipient: None,
            id_card: None,
            opened: None,
            round: site.round,
        };
        world
            .add_component(
                site.map,
                Dispatch {
                    phase: Phase::Queued,
                    parcel,
                    payload,
                    receipt,
                },
            )
            .map_err(|error| error.to_string())?;
        native::observe_receipt(world, site, receipt, "queued");
        Ok(())
    })();
    if result.is_err() {
        if let Some(payload) = payload {
            world.delete(payload);
        }
        world.delete(parcel);
    }
    result
}

fn schedule(world: &mut World, round: u32) {
    let Some(due) = world.current_tick().0.checked_add(TRANSIT_TICKS).map(Tick) else {
        return;
    };
    for map in world.query::<Dispatch>().into_snapshot() {
        if let Some(dispatch) = world.get_mut::<Dispatch>(map)
            && dispatch.receipt.round == round
            && dispatch.receipt.expected_arrival.is_none()
            && matches!(dispatch.phase, Phase::Queued)
        {
            dispatch.receipt.expected_arrival = Some(due);
        }
    }
}

fn waiting_at_inlet(world: &World, site: Site, dispatch: &Dispatch) -> bool {
    matches!(dispatch.phase, Phase::Queued)
        && dispatch
            .receipt
            .expected_arrival
            .is_some_and(|due| due.0 <= world.current_tick().0)
        && at_cell(world, site.teleporter, site.grid, TELEPORTER_CELL)
        && world
            .get::<Transform>(site.teleporter)
            .is_some_and(Transform::anchored)
        && free_floor(world, site.grid, OUTPUT_CELL, None)
}

fn deliver(world: &mut World, site: Site) -> Option<()> {
    let dispatch = world.get::<Dispatch>(site.map)?;
    if !waiting_at_inlet(world, site, dispatch)
        || only_stored_item(world, dispatch.parcel.entity, site.teleporter).as_ref()
            != Some(&dispatch.parcel)
        || only_stored_item(world, dispatch.payload.entity, dispatch.parcel.entity).as_ref()
            != Some(&dispatch.payload)
    {
        return None;
    }
    let address = recipient(world, site)?;
    let parcel = dispatch.parcel.clone();
    if !relocate_at(
        world,
        parcel.entity,
        &parcel.location,
        TransferDestination::Free,
        site.grid,
        center(OUTPUT_CELL),
    ) {
        let restored = only_stored_item(world, parcel.entity, site.teleporter);
        let dispatch = world.get_mut::<Dispatch>(site.map)?;
        if let Some(restored) = restored.filter(|item| item.identity == parcel.identity) {
            dispatch.parcel = restored;
        } else {
            dispatch.phase = Phase::Faulted;
        }
        return None;
    }
    let now = world.current_tick();
    let dispatch = world.get_mut::<Dispatch>(site.map)?;
    dispatch.receipt.arrived = Some(now);
    dispatch.receipt.recipient = Some(address.body);
    dispatch.receipt.id_card = Some(address.card);
    dispatch.phase = Phase::Delivered(address);
    let receipt = dispatch.receipt;
    world.dirty::<StorageContainer>(site.teleporter);
    native::observe_receipt(world, site, receipt, "arrival");
    Some(())
}

fn advance(world: &mut World, _: f32) {
    for map in world.query::<Dispatch>().into_snapshot() {
        if let Some(site) = live_mailbox(world, map).map(|mailbox| mailbox.site) {
            let _ = deliver(world, site);
            if site.native_witness
                && let Some(dispatch) = world.get::<Dispatch>(site.map)
            {
                native::observe_actors(world, site, dispatch.receipt);
            }
        }
    }
}

#[derive(PartialEq, Eq)]
struct Extraction {
    parcel_revision: u64,
    payload: StoredItem,
    slot: String,
}

fn extraction(
    world: &World,
    site: Site,
    actor: EntityUid,
    parcel: EntityUid,
    origin: Origin,
) -> Option<Extraction> {
    live_mailbox(world, site.map)?;
    let dispatch = world.get::<Dispatch>(site.map)?;
    let Phase::Delivered(address) = &dispatch.phase else {
        return None;
    };
    if parcel != dispatch.parcel.entity
        || !on_grid(world, actor, site)
        || actor != address.body
        || bound_owner(world, actor, origin) != Some(&address.user)
        || worn_card(world, actor) != Some((address.card, address.card_identity))
        || active_hand_item(world, actor) != Ok(Some(parcel))
        || world.get::<Transform>(parcel)?.parent() != Some(actor)
    {
        return None;
    }
    let item = world.get::<Item>(parcel)?;
    let hands = world.get::<Hands>(actor)?;
    let slot = hands.slots().iter().find(|slot| {
        slot.as_str() != hands.active_slot() && equipped_item(world, actor, slot).is_none()
    })?;
    let payload = only_stored_item(world, dispatch.payload.entity, parcel)?;
    if item.identity() != dispatch.parcel.identity || payload != dispatch.payload {
        return None;
    }
    Some(Extraction {
        parcel_revision: item.location_revision(),
        payload,
        slot: slot.clone(),
    })
}

pub(super) fn open(world: &mut World, site: Site, actor: EntityUid, origin: Origin) -> Option<()> {
    let parcel = active_hand_item(world, actor).ok()??;
    let prepared = extraction(world, site, actor, parcel, origin)?;
    let request = InteractionRequest {
        actor,
        target: parcel,
        kind: InteractionKind::Using { used: parcel },
        range: RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if extraction(world, site, actor, parcel, origin).as_ref() != Some(&prepared) {
        return None;
    }
    let payload = prepared.payload.entity;
    let target = world.net_entity(parcel)?;
    let payload_net = world.net_entity(payload)?;
    let user = bound_owner(world, actor, origin)?.clone();
    if !relocate(
        world,
        payload,
        &prepared.payload.location,
        TransferDestination::Equipment {
            owner: actor,
            slot: &prepared.slot,
        },
        actor,
    ) {
        let restored = only_stored_item(world, payload, parcel);
        let dispatch = world.get_mut::<Dispatch>(site.map)?;
        if let Some(restored) = restored.filter(|item| item.identity == prepared.payload.identity) {
            dispatch.payload = restored;
        } else {
            dispatch.phase = Phase::Faulted;
        }
        return None;
    }
    let now = world.current_tick();
    let dispatch = world.get_mut::<Dispatch>(site.map)?;
    dispatch.receipt.opened = Some(now);
    dispatch.phase = Phase::Opened;
    let receipt = dispatch.receipt;
    world.dirty::<Hands>(actor);
    world.dirty::<StorageContainer>(parcel);
    native::observe_receipt(world, site, receipt, "opened");
    send_network_event(
        world,
        EventTarget::Player(user),
        GRAND_PARCEL_OPENED,
        NeutralValue::Struct(vec![
            ("parcel".into(), NeutralValue::Entity(target)),
            ("payload".into(), NeutralValue::Entity(payload_net)),
        ]),
    );
    Some(())
}

struct ParcelSystem;

impl System for ParcelSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| schedule(world, event.round));
    }
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<ProtectedStorage>::new(
        "CrucibleGrandMailProtectedStorage",
    ))
    .component(ComponentSpec::<Dispatch>::new(
        "CrucibleGrandParcelDispatch",
    ))
    .system(ParcelSystem)
    .tick_phase(TickPhase::PostPhysics, "station.grand_parcel", advance);
}
