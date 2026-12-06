use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::{Item, ItemLocation, StorageContainer, TransferDestination, item_location};
use crucible_loop::{CurrentRoundPhase, RoundPhase, TickPhase};
use crucible_map::{
    LoadedMap, ParsedMap, TileDefinitions, Transform, Vector2i, anchor, entities_on_tile, get_tile,
    set_parent_with,
};
use crucible_replication::{ButtonState, HidesContents, InputCommandReceived};
use crucible_roles::{AdmissionContext, character_info};

use crucible_roles::bound_input_owner as bound_owner;
use crucible_roles::worn_storage::relocate;
use crucible_transport::supply::{at_cell, center};
pub use shipment::{
    GrandBountyDispatch, GrandBountySettlement, grand_bounty_balance, grand_bounty_dispatch,
    grand_bounty_settlement,
};

pub(crate) const PRESET: &str = "StationGrand";
const RANGE: f32 = 1.75;
const INITIAL_BALANCE: u32 = 100;
const CONTRACT: &str = "grand-cargo-toolkit";
const PRINTER: &str = "CrucibleGrandBountyPrinter";
const MANIFEST: &str = "CrucibleGrandBountyManifest";
const CRATE: &str = "CrucibleGrandBountyPackingCrate";
const PRINT_CELL: Vector2i = Vector2i::new(12, 58);
const PAPER_CELL: Vector2i = Vector2i::new(13, 58);
const PACK_CELL: Vector2i = Vector2i::new(14, 59);
const MAX_INPUT_AGE: u32 = 90;

struct Enabled;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Manifest {
    entity: EntityUid,
    identity: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Issuance {
    Ready,
    Printing,
    Issued(Manifest),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Site {
    map: EntityUid,
    grid: EntityUid,
    round: u32,
    printer: EntityUid,
    packing_crate: EntityUid,
}

/// The original manifest packed by an authorized actor in the active contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandBountyCheckout {
    pub contract: &'static str,
    pub round: u32,
    pub map: EntityUid,
    pub actor: EntityUid,
    pub packing_crate: EntityUid,
    pub manifest: EntityUid,
    pub manifest_identity: u64,
    pub packed_revision: u64,
    pub tick: Tick,
}

struct Docket {
    site: Site,
    issuance: Issuance,
    checkout: Option<GrandBountyCheckout>,
}
impl Component for Docket {}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_BOUNTY_FIXTURE").as_deref() == Ok("1")
        || shipment::enabled(world)
}

fn free_floor(world: &World, grid: EntityUid, cell: Vector2i, except: Option<EntityUid>) -> bool {
    let Some(steel) = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
    else {
        return false;
    };
    get_tile(world, grid, cell).is_some_and(|tile| tile.type_id == steel)
        && entities_on_tile(world, grid, cell)
            .into_iter()
            .all(|entity| Some(entity) == except)
}

pub(crate) fn install_with_maps(
    world: &mut World,
    loaded: &LoadedMap,
    grid: EntityUid,
    round: u32,
    sources: Option<[&ParsedMap; 2]>,
) -> Result<(), String> {
    let map = loaded.map_uid;
    for cell in [PRINT_CELL, PAPER_CELL, PACK_CELL] {
        if !free_floor(world, grid, cell, None) {
            return Err(format!("Grand bounty needs a free floor at {cell:?}"));
        }
    }
    let mut created = Vec::with_capacity(2);
    let result = (|| {
        for (prototype, cell) in [(PRINTER, PRINT_CELL), (CRATE, PACK_CELL)] {
            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            created.push(entity);
            set_parent_with(world, entity, grid, center(cell), 0.0)
                .map_err(|error| error.to_string())?;
        }
        let [printer, packing_crate] = [created[0], created[1]];
        anchor(world, printer).map_err(|error| error.to_string())?;
        world
            .add_component(packing_crate, HidesContents)
            .map_err(|error| error.to_string())?;
        let site = Site {
            map,
            grid,
            round,
            printer,
            packing_crate,
        };
        world
            .add_component(
                map,
                Docket {
                    site,
                    issuance: Issuance::Ready,
                    checkout: None,
                },
            )
            .map_err(|error| error.to_string())?;
        if let Some(sources) = sources
            && let Err(error) = shipment::install(world, loaded, site, sources)
        {
            world.remove_component::<Docket>(map);
            return Err(error);
        }
        Ok(())
    })();
    if result.is_err() {
        for entity in created {
            world.delete(entity);
        }
    }
    result
}

fn current_docket(world: &World, map: EntityUid) -> Option<&Docket> {
    let docket = world.get::<Docket>(map)?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.phase == RoundPhase::InRound
        && phase.round == docket.site.round
        && crucible_rounds::active_preset(world) == Some(PRESET)
        && !world.terminating_or_deleted(map)
        && !world.terminating_or_deleted(docket.site.grid)
        && world
            .get::<Transform>(docket.site.grid)
            .and_then(Transform::map_uid)
            == Some(map))
    .then_some(docket)
}

fn actor_authorized(
    world: &World,
    site: Site,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
) -> bool {
    matches!(
        actor_job(world, site, actor, target, origin).as_deref(),
        Some("CargoTechnician" | "Quartermaster")
    )
}

fn actor_job(
    world: &World,
    site: Site,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
) -> Option<String> {
    if world.get::<Transform>(actor).and_then(Transform::grid_uid) != Some(site.grid)
        || !check_worn_access(world, actor, target)
    {
        return None;
    }
    let user = bound_owner(world, actor, origin)?;
    let context = AdmissionContext {
        user: user.clone(),
        connection: origin.0,
        round: site.round,
    };
    character_info(world, &context, actor).ok()?.job
}

fn printer_is_current(world: &World, site: Site, issuance: Issuance) -> bool {
    current_docket(world, site.map)
        .is_some_and(|docket| docket.site == site && docket.issuance == issuance)
        && at_cell(world, site.printer, site.grid, PRINT_CELL)
        && world
            .get::<Transform>(site.printer)
            .is_some_and(Transform::anchored)
}

fn print_manifest(world: &mut World, site: Site, actor: EntityUid, origin: Origin) -> Option<()> {
    let printer = site.printer;
    if !printer_is_current(world, site, Issuance::Ready)
        || !actor_authorized(world, site, actor, printer, origin)
        || !free_floor(world, site.grid, PAPER_CELL, None)
    {
        return None;
    }
    world.get_mut::<Docket>(site.map)?.issuance = Issuance::Printing;
    let mut prepared = None;
    let request = InteractionRequest {
        actor,
        target: printer,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    let result = (|| {
        check_hand_interaction(world, request).ok()?;
        if !printer_is_current(world, site, Issuance::Printing)
            || !actor_authorized(world, site, actor, printer, origin)
            || !free_floor(world, site.grid, PAPER_CELL, None)
        {
            return None;
        }
        let entity = world.spawn_prototype(MANIFEST).ok()?;
        prepared = Some(entity);
        set_parent_with(world, entity, site.grid, center(PAPER_CELL), 0.0).ok()?;
        if !printer_is_current(world, site, Issuance::Printing)
            || !actor_authorized(world, site, actor, printer, origin)
            || active_hand_item(world, actor) != Ok(None)
            || check_reach(world, request).is_err()
            || !free_floor(world, site.grid, PAPER_CELL, Some(entity))
            || !at_cell(world, entity, site.grid, PAPER_CELL)
            || item_location(world, entity).is_some()
        {
            return None;
        }
        let identity = world.get::<Item>(entity)?.identity();
        world.get_mut::<Docket>(site.map)?.issuance =
            Issuance::Issued(Manifest { entity, identity });
        Some(())
    })();
    if result.is_none() {
        if let Some(entity) = prepared {
            world.delete(entity);
        }
        if let Some(docket) = world.get_mut::<Docket>(site.map)
            && docket.site == site
            && docket.issuance == Issuance::Printing
        {
            docket.issuance = Issuance::Ready;
        }
    }
    result
}

fn packing_is_current(world: &World, site: Site) -> bool {
    at_cell(world, site.packing_crate, site.grid, PACK_CELL)
        && get_tile(world, site.grid, PACK_CELL).is_some_and(|tile| !tile.is_empty())
        && world.has::<StorageContainer>(site.packing_crate)
        && world.has::<HidesContents>(site.packing_crate)
}

#[derive(PartialEq, Eq)]
struct HeldManifest {
    manifest: Manifest,
    location: ItemLocation,
    revision: u64,
}

fn checkout_input(
    world: &World,
    site: Site,
    actor: EntityUid,
    origin: Origin,
) -> Option<HeldManifest> {
    let docket = current_docket(world, site.map)?;
    let Issuance::Issued(manifest) = docket.issuance else {
        return None;
    };
    if docket.site != site
        || docket.checkout.is_some()
        || !packing_is_current(world, site)
        || !actor_authorized(world, site, actor, site.packing_crate, origin)
        || active_hand_item(world, actor) != Ok(Some(manifest.entity))
        || world.terminating_or_deleted(manifest.entity)
        || world.get::<Transform>(manifest.entity)?.parent() != Some(actor)
    {
        return None;
    }
    let item = world.get::<Item>(manifest.entity)?;
    let location = item_location(world, manifest.entity)?.clone();
    if item.identity() != manifest.identity
        || !matches!(&location, ItemLocation::Equipment(place) if place.owner == actor)
    {
        return None;
    }
    Some(HeldManifest {
        manifest,
        location,
        revision: item.location_revision(),
    })
}

fn checkout_manifest(
    world: &mut World,
    site: Site,
    actor: EntityUid,
    origin: Origin,
) -> Option<()> {
    let held = checkout_input(world, site, actor, origin)?;
    let manifest = held.manifest;
    let packing_crate = site.packing_crate;
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target: packing_crate,
            kind: InteractionKind::Using {
                used: manifest.entity,
            },
            range: RANGE,
        },
    )
    .ok()?;
    if checkout_input(world, site, actor, origin).as_ref() != Some(&held) {
        return None;
    }
    if !relocate(
        world,
        manifest.entity,
        &held.location,
        TransferDestination::Storage {
            owner: packing_crate,
            position: None,
        },
        packing_crate,
    ) {
        return None;
    }
    let packed_revision =
        stored_revision(world, manifest.entity, manifest.identity, packing_crate)?;
    let receipt = GrandBountyCheckout {
        contract: CONTRACT,
        round: site.round,
        map: site.map,
        actor,
        packing_crate,
        manifest: manifest.entity,
        manifest_identity: manifest.identity,
        packed_revision,
        tick: world.current_tick(),
    };
    world.get_mut::<Docket>(site.map)?.checkout = Some(receipt);
    world.dirty::<Hands>(actor);
    world.dirty::<StorageContainer>(packing_crate);
    Some(())
}

/// Returns custody only while the same manifest remains in the active site's crate.
pub fn grand_bounty_checkout(world: &World, map: EntityUid) -> Option<GrandBountyCheckout> {
    let docket = current_docket(world, map)?;
    let receipt = docket.checkout?;
    (packing_is_current(world, docket.site)
        && stored_revision(
            world,
            receipt.manifest,
            receipt.manifest_identity,
            receipt.packing_crate,
        ) == Some(receipt.packed_revision))
    .then_some(receipt)
}

fn stored_revision(
    world: &World,
    entity: EntityUid,
    identity: u64,
    crate_entity: EntityUid,
) -> Option<u64> {
    let item = world.get::<Item>(entity)?;
    (!world.terminating_or_deleted(entity)
        && item.identity() == identity
        && world.get::<Transform>(entity)?.parent() == Some(crate_entity)
        && matches!(item_location(world, entity), Some(ItemLocation::Storage(place)) if place.owner == crate_entity))
        .then_some(item.location_revision())
}

fn operate(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || world.current_tick().0.saturating_sub(input.client_tick.0) > MAX_INPUT_AGE
    {
        return None;
    }
    let origin = input.origin?;
    let target = world.entity_by_net(input.target?)?;
    let map = world.get::<Transform>(target)?.map_uid()?;
    let site = current_docket(world, map)?.site;
    if target == site.printer {
        print_manifest(world, site, actor, origin)
    } else if target == site.packing_crate {
        if current_docket(world, map)?.checkout.is_some() {
            shipment::pack(world, site, actor, origin)
        } else {
            checkout_manifest(world, site, actor, origin)
        }
    } else {
        shipment::dispatch(world, site, actor, target, origin)
    }
}

struct BountySystem;

impl System for BountySystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = operate(world, actor, input);
        });
    }
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Docket>::new("CrucibleGrandBountyDocket"))
        .component(ComponentSpec::<shipment::Desk>::new(
            "CrucibleGrandBountyDispatchDesk",
        ))
        .system(BountySystem)
        .tick_phase(
            TickPhase::PostPhysics,
            "station.grand_bounty_dispatch",
            shipment::advance,
        );
}
