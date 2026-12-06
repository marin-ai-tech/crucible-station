use crucible_access::{check_worn_access, set_door_locked};
use crucible_crafting::{load_material, queue_recipe};
use crucible_environment::{
    CellKey, CellSeed, EnvironmentExposure, GasMixture, remove_cell, sample, set_cell,
};
use crucible_items::{Item, Stack, equipped_item, move_to_slot};
use crucible_map::{Tile, place, set_parent, set_tile, to_local};
use crucible_power_grid::{
    FixedPowerSource, PowerCable, Side, VoltageLayer, is_load_powered_with_fixed_feeder,
};
use crucible_roles::ParticipantAdmitted;
use crucible_transport::FlightOutcome;

use super::station_grand_chemistry::mount;
use super::*;
use crucible_environment::personal_protection::eva_crossing_protected;

const HATCH: &str = "CrucibleGrandSalvageEgress";
const PROCESSOR: &str = "CrucibleGrandSalvageOreProcessor";
const PICK: &str = "CrucibleGrandSalvagePick";
const ORE: &str = "CrucibleGrandSalvageOre";
const ORE_KIND: &str = "GrandSalvageOre";
const RECIPE: &str = "GrandSalvageIngot";
const EGRESS: Vector2i = Vector2i::new(40, 82);
const WALKWAY: Vector2i = Vector2i::new(40, 83);
const PROCESSOR_CELL: Vector2i = Vector2i::new(41, 80);
const FEEDER_CELL: Vector2i = Vector2i::new(42, 80);
const PROFILE: &str = "GrandSalvageEva";
const GEAR: [(&str, &str); 5] = [
    ("CrucibleStationPressureSuit", "outerClothing"),
    ("CrucibleStationPressureHelmet", "head"),
    ("CrucibleStationBreathingMask", "mask"),
    ("CrucibleGrandSalvageAir", "belt"),
    ("CrucibleStationMagboots", "shoes"),
];

pub(super) struct Enabled;

pub(super) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_SALVAGE_RECOVERY").as_deref() == Ok("1")
}

#[derive(Clone, Copy)]
struct SiteRecovery {
    site: Site,
    hatch: EntityUid,
    tool: EntityUid,
    processor: EntityUid,
    feeder: EntityUid,
    deck: Option<Tile>,
    ore: Option<(EntityUid, u64)>,
    loaded: bool,
}

impl Component for SiteRecovery {}

#[derive(Clone, Copy)]
struct Crew {
    map: EntityUid,
    round: u32,
}

impl Component for Crew {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Held {
    entity: EntityUid,
    identity: u64,
    revision: u64,
}

struct ProcessorUse {
    request: InteractionRequest,
    origin: Origin,
    scope: Crew,
    held: Option<Held>,
    tick: Tick,
}

#[derive(Default)]
struct PendingProcessorUses(Vec<ProcessorUse>);

fn held_item(world: &World, actor: EntityUid) -> Option<Option<Held>> {
    let Some(entity) = active_hand_item(world, actor).ok()? else {
        return Some(None);
    };
    let item = world.get::<Item>(entity)?;
    Some(Some(Held {
        entity,
        identity: item.identity(),
        revision: item.location_revision(),
    }))
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

fn at(world: &World, entity: EntityUid, grid: EntityUid, cell: Vector2i) -> bool {
    !world.terminating_or_deleted(entity)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.parent() == Some(grid) && pose.local_position() == center(cell) && pose.anchored()
        })
}

pub(super) fn install(world: &mut World, loaded: &LoadedMap, site: Site) -> Result<(), String> {
    let station = site.station;
    let derelict = site.transport.grid();
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand salvage steel tile is unavailable")?;
    let wall = loaded
        .entities
        .get(425)
        .filter(|&wall| {
            at(world, wall, station, EGRESS)
                && world.entity_meta(wall).and_then(|meta| meta.prototype()) == Some("WallSolid")
        })
        .ok_or("Grand salvage original hull is unavailable")?;
    let corridor: Vec<_> = (55..=82)
        .map(|y| CellKey::new(station, Vector2i::new(40, y)))
        .collect();
    let outside = [
        CellKey::new(station, WALKWAY),
        CellKey::new(derelict, Vector2i::new(0, 0)),
        CellKey::new(derelict, Vector2i::new(0, 1)),
        CellKey::new(derelict, Vector2i::new(1, 0)),
        CellKey::new(derelict, Vector2i::new(1, 1)),
    ];
    if world.has::<SiteRecovery>(site.map)
        || corridor.iter().any(|cell| {
            get_tile(world, station, cell.indices).is_none_or(|tile| tile.type_id != steel)
        })
        || corridor
            .iter()
            .chain(&outside)
            .any(|cell| sample(world, *cell).cell.is_some())
        || entities_on_tile(world, station, EGRESS) != [wall]
        || [PROCESSOR_CELL, FEEDER_CELL, Vector2i::new(39, 80), WALKWAY]
            .into_iter()
            .any(|cell| !entities_on_tile(world, station, cell).is_empty())
    {
        return Err("Grand salvage recovery site is occupied".into());
    }
    let air = GasMixture::try_from_moles([("Oxygen", 22.0), ("Nitrogen", 82.0)])
        .map_err(|error| error.to_string())?;
    let mut created = Vec::new();
    let mut cells = Vec::new();
    let result = (|| {
        let hatch = mount(world, &mut created, station, HATCH, center(EGRESS), true)?;
        if !set_door_locked(world, hatch, true) {
            return Err("Grand salvage hatch has no door authority".into());
        }
        let processor = mount(
            world,
            &mut created,
            station,
            PROCESSOR,
            center(PROCESSOR_CELL),
            true,
        )?;
        let tool = mount(
            world,
            &mut created,
            station,
            PICK,
            Vec2::new(39.5, 80.5),
            false,
        )?;
        let feeder = install_power(world, &mut created, station)?;
        for cell in corridor {
            set_cell(world, cell, CellSeed::new(2500.0, 293.15, air.clone()))
                .map_err(|error| error.to_string())?;
            cells.push(cell);
        }
        for cell in outside {
            set_cell(
                world,
                cell,
                CellSeed::new(2500.0, 293.15, GasMixture::default()),
            )
            .map_err(|error| error.to_string())?;
            cells.push(cell);
            mount(
                world,
                &mut created,
                cell.grid,
                "CrucibleGrandSalvageEvaMarker",
                center(cell.indices),
                false,
            )?;
        }
        world
            .add_component(
                site.map,
                SiteRecovery {
                    site,
                    hatch,
                    tool,
                    processor,
                    feeder,
                    deck: None,
                    ore: None,
                    loaded: false,
                },
            )
            .map_err(|error| error.to_string())?;
        world.delete(wall);
        Ok(())
    })();
    if result.is_err() {
        for cell in cells {
            let _ = remove_cell(world, cell);
        }
        for entity in created {
            world.delete(entity);
        }
    }
    result
}

fn install_power(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    station: EntityUid,
) -> Result<EntityUid, String> {
    for (cell, side) in [(PROCESSOR_CELL, Side::East), (FEEDER_CELL, Side::West)] {
        let cable = world.spawn();
        created.push(cable);
        place(world, cable, Some(station), center(cell), 0.0).map_err(|error| error.to_string())?;
        anchor(world, cable).map_err(|error| error.to_string())?;
        world
            .add_component(
                cable,
                PowerCable {
                    layer: VoltageLayer::High,
                    connections: [side].into_iter().collect(),
                    intact: true,
                },
            )
            .map_err(|error| error.to_string())?;
    }
    let feeder = world.spawn();
    created.push(feeder);
    place(world, feeder, Some(station), center(FEEDER_CELL), 0.0)
        .map_err(|error| error.to_string())?;
    anchor(world, feeder).map_err(|error| error.to_string())?;
    world
        .add_component(
            feeder,
            FixedPowerSource {
                layer: VoltageLayer::High,
                available: 2,
            },
        )
        .map_err(|error| error.to_string())?;
    Ok(feeder)
}

fn issue_gear(world: &mut World, event: &ParticipantAdmitted) {
    let actor = event.admission.body;
    if event.admission.public_role.as_deref() != Some("SalvageSpecialist") {
        return;
    }
    let Some(recovery) = world
        .get::<Transform>(actor)
        .and_then(Transform::map_uid)
        .and_then(|map| world.get::<SiteRecovery>(map))
        .filter(|recovery| recovery.site.round == event.context.round)
        .copied()
    else {
        return;
    };
    if world.has::<Crew>(actor)
        || world.has::<EnvironmentExposure>(actor)
        || GEAR
            .iter()
            .any(|(_, slot)| equipped_item(world, actor, slot).is_some())
    {
        return;
    }
    let Ok(exposure) = EnvironmentExposure::from_profile(world, PROFILE) else {
        return;
    };
    let mut created = Vec::new();
    let result = (|| {
        for (prototype, slot) in GEAR {
            let item = world.spawn_prototype(prototype).ok()?;
            created.push(item);
            move_to_slot(world, item, None, actor, slot).ok()?;
            if world.has::<Transform>(item) {
                set_parent_with(world, item, actor, Vec2::ZERO, 0.0).ok()?;
            }
        }
        world.add_component(actor, exposure).ok()?;
        let crew = Crew {
            map: recovery.site.map,
            round: recovery.site.round,
        };
        if world.add_component(actor, crew).is_err() {
            world.remove_component::<EnvironmentExposure>(actor);
            return None;
        }
        Some(())
    })();
    if result.is_none() {
        for item in created {
            world.delete(item);
        }
    }
}

fn capture_arrived(world: &World, site: Site) -> bool {
    current(world, site)
        && world
            .get::<Transform>(site.transport.grid())
            .is_some_and(|pose| pose.world_position() == CAPTURE)
        && transport_state(world, site.transport).is_ok_and(|state| {
            state.last_result.is_some_and(|result| {
                result.outcome == FlightOutcome::Arrived && result.flight.destination == site.berth
            })
        })
}

fn prepare_walkway(world: &mut World, recovery: SiteRecovery) {
    let site = recovery.site;
    if recovery.deck.is_some()
        || !capture_arrived(world, site)
        || !at(world, recovery.hatch, site.station, EGRESS)
    {
        return;
    }
    let Some(steel) = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
    else {
        return;
    };
    if get_tile(world, site.station, WALKWAY).is_some_and(|tile| !tile.is_empty()) {
        return;
    }
    let deck = Tile::new(steel);
    if set_tile(world, site.station, WALKWAY, deck).is_none() {
        return;
    }
    if !set_door_locked(world, recovery.hatch, false) {
        set_tile(world, site.station, WALKWAY, Tile::EMPTY);
        return;
    }
    world.get_mut::<SiteRecovery>(site.map).unwrap().deck = Some(deck);
}

fn walk_between_grids(world: &mut World, actor: EntityUid, scope: Crew, recovery: SiteRecovery) {
    let site = recovery.site;
    if scope.round != site.round
        || recovery.deck.is_none()
        || get_tile(world, site.station, WALKWAY) != recovery.deck
        || !capture_arrived(world, site)
    {
        return;
    }
    let Some(pose) = world
        .get::<Transform>(actor)
        .filter(|pose| pose.map_uid() == Some(site.map))
    else {
        return;
    };
    let position = pose.world_position();
    let derelict = site.transport.grid();
    let leaving = pose.parent() == Some(site.station);
    let destination = if leaving {
        derelict
    } else if pose.parent() == Some(derelict) {
        site.station
    } else {
        return;
    };
    let expected = if leaving {
        Vector2i::new(0, 0)
    } else {
        WALKWAY
    };
    let Some(local) = to_local(world, destination, position) else {
        return;
    };
    if crucible_map::MapGrid::tile_indices(local) == expected
        && get_tile(world, destination, expected).is_some_and(|tile| !tile.is_empty())
        && eva_crossing_protected(world, actor, leaving)
    {
        let _ = set_parent(world, actor, destination);
    }
}

fn movement(world: &mut World, _: f32) {
    for map in world.query::<SiteRecovery>().into_snapshot() {
        let recovery = *world.get::<SiteRecovery>(map).unwrap();
        prepare_walkway(world, recovery);
    }
    for actor in world.query::<Crew>().into_snapshot() {
        let scope = *world.get::<Crew>(actor).unwrap();
        if let Some(recovery) = world.get::<SiteRecovery>(scope.map).copied() {
            walk_between_grids(world, actor, scope, recovery);
        }
    }
}

fn authorized(
    world: &World,
    actor: EntityUid,
    origin: Origin,
    scope: Crew,
) -> Option<SiteRecovery> {
    bound_owner(world, actor, origin)?;
    let recovery = *world.get::<SiteRecovery>(scope.map)?;
    (scope.round == recovery.site.round && capture_arrived(world, recovery.site))
        .then_some(recovery)
}

fn tool_in_hand(world: &World, actor: EntityUid, recovery: SiteRecovery) -> bool {
    active_hand_item(world, actor) == Ok(Some(recovery.tool))
        && world.get::<Transform>(actor).and_then(Transform::grid_uid)
            == Some(recovery.site.transport.grid())
}

fn mine(world: &mut World, request: InteractionRequest, origin: Origin, scope: Crew) -> Option<()> {
    let recovery = authorized(world, request.actor, origin, scope)?;
    if recovery.ore.is_some()
        || !tool_in_hand(world, request.actor, recovery)
        || !eva_crossing_protected(world, request.actor, true)
    {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    let recovery = authorized(world, request.actor, origin, scope)?;
    if recovery.ore.is_some()
        || !tool_in_hand(world, request.actor, recovery)
        || !eva_crossing_protected(world, request.actor, true)
    {
        return None;
    }
    let ore = world.spawn_prototype(ORE).ok()?;
    let result = (|| {
        let identity = world.get::<Item>(ore)?.identity();
        let stack = world.get::<Stack>(ore)?;
        if stack.kind() != ORE_KIND || stack.count() != 2 {
            return None;
        }
        set_parent_with(
            world,
            ore,
            recovery.site.transport.grid(),
            Vec2::new(0.7, 0.5),
            0.0,
        )
        .ok()?;
        world.get_mut::<SiteRecovery>(scope.map)?.ore = Some((ore, identity));
        Some(())
    })();
    if result.is_none() {
        world.delete(ore);
    }
    result
}

fn processor_live(world: &World, actor: EntityUid, recovery: SiteRecovery) -> bool {
    let station = recovery.site.station;
    at(world, recovery.processor, station, PROCESSOR_CELL)
        && at(world, recovery.feeder, station, FEEDER_CELL)
        && world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(station)
        && check_worn_access(world, actor, recovery.processor)
        && is_load_powered_with_fixed_feeder(world, recovery.processor, recovery.feeder)
}

fn process(world: &mut World, usage: ProcessorUse) -> Option<()> {
    let ProcessorUse {
        request,
        origin,
        scope,
        held,
        tick,
    } = usage;
    let actor = request.actor;
    let recovery = authorized(world, actor, origin, scope)?;
    if tick != world.current_tick()
        || recovery.processor != request.target
        || held_item(world, actor)? != held
        || !processor_live(world, actor, recovery)
    {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    let recovery = authorized(world, actor, origin, scope)?;
    if held_item(world, actor)? != held || !processor_live(world, actor, recovery) {
        return None;
    }
    let Some(held) = held else {
        if !recovery.loaded {
            return None;
        }
        return queue_recipe(world, actor, recovery.processor, RECIPE, 1, RANGE)
            .ok()
            .map(|_| ());
    };
    if recovery.loaded
        || recovery.ore != Some((held.entity, held.identity))
        || world.get::<Stack>(held.entity)?.count() != 2
    {
        return None;
    }
    load_material(world, actor, recovery.processor, held.entity, RANGE).ok()?;
    world.get_mut::<SiteRecovery>(scope.map)?.loaded = true;
    world.dirty::<Hands>(actor);
    Some(())
}

fn operate_recovery(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || world.current_tick().0.saturating_sub(input.client_tick.0) > MAX_INPUT_AGE
    {
        return None;
    }
    let scope = *world.get::<Crew>(actor)?;
    let origin = input.origin?;
    let recovery = authorized(world, actor, origin, scope)?;
    let target = world.entity_by_net(input.target?)?;
    let held = held_item(world, actor)?;
    let kind = held.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
        used: used.entity,
    });
    let request = InteractionRequest {
        actor,
        target,
        kind,
        range: RANGE,
    };
    if target == recovery.site.vein {
        mine(world, request, origin, scope)
    } else if target == recovery.processor {
        let tick = world.current_tick();
        world
            .resource_mut::<PendingProcessorUses>()?
            .0
            .push(ProcessorUse {
                request,
                origin,
                scope,
                held,
                tick,
            });
        Some(())
    } else {
        None
    }
}

struct RecoverySystem;

impl System for RecoverySystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Crew, InputCommandReceived, _>(|world, actor, input| {
            let _ = operate_recovery(world, actor, input);
        });
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| issue_gear(world, event));
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let pending = std::mem::take(&mut world.resource_mut::<PendingProcessorUses>().unwrap().0);
        for usage in pending {
            let _ = process(world, usage);
        }
    }
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<SiteRecovery>::new(
        "CrucibleGrandSalvageRecovery",
    ))
    .component(ComponentSpec::<Crew>::new("CrucibleGrandSalvageCrew"))
    .resource(PendingProcessorUses::default())
    .system(RecoverySystem)
    .tick_phase(
        TickPhase::PostPhysics,
        "station.grand_salvage_recovery",
        movement,
    );
}
