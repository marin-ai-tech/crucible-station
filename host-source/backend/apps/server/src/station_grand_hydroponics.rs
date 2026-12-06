//! A fictional, author-owned hydroponics loop for the ordinary Grand preset.

use std::num::NonZeroU32;

use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_actor_action, check_reach,
};
use crucible_items::{Item, Stack, StackWithdrawal, consume_stacks, item_location};
use crucible_loop::{CurrentRoundPhase, RoundRestartCleanup};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place,
};
use crucible_replication::{ButtonState, InputCommandReceived};

use super::station_device_input::Origin;
use crucible_roles::bound_input_owner as bound_owner;

pub(crate) const TRAY: &str = "CrucibleHydroponicTray";
const EXTRACTOR: &str = "CrucibleSeedExtractor";
pub(crate) const SEED: &str = "CrucibleLumenPodSeeds";
pub(crate) const WATER: &str = "CrucibleHydroponicWater";
pub(crate) const FEED: &str = "CrucibleHydroponicFeed";
pub(crate) const FRUIT: &str = "CrucibleLumenPod";
pub(crate) const PRISM_CHARGE: &str = "CrucibleHydroponicPrismCharge";
const PRISM_SEED: &str = "CruciblePrismLumenPodSeeds";
const PRISM_FRUIT: &str = "CruciblePrismLumenPod";
pub(crate) const STARTER_SEED_CELL: Vector2i = Vector2i::new(93, 54);
pub(crate) const PRISM_CHARGE_CELL: Vector2i = Vector2i::new(95, 55);
pub(crate) const OUTPUT: Vector2i = Vector2i::new(94, 56);
pub(crate) const GROWTH_TICKS: u32 = 30;
const RANGE: f32 = 2.0;
const INSTALLATION: [(&str, Vector2i); 5] = [
    (TRAY, Vector2i::new(93, 55)),
    (EXTRACTOR, Vector2i::new(94, 55)),
    (SEED, STARTER_SEED_CELL),
    (WATER, Vector2i::new(94, 54)),
    (FEED, Vector2i::new(95, 54)),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Garden {
    pub(crate) round: u32,
    pub(crate) grid: EntityUid,
    pub(crate) tray: EntityUid,
    pub(crate) extractor: EntityUid,
    pub(crate) crop_variants: bool,
    preparing_output: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CropVariant {
    Lumen,
    Prism,
}

impl CropVariant {
    pub(crate) fn seed_prototype(self) -> &'static str {
        match self {
            Self::Lumen => SEED,
            Self::Prism => PRISM_SEED,
        }
    }

    pub(crate) fn fruit_prototype(self) -> &'static str {
        match self {
            Self::Lumen => FRUIT,
            Self::Prism => PRISM_FRUIT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plot {
    pub(crate) seed: u64,
    pub(crate) variant: CropVariant,
    pub(crate) watered: bool,
    pub(crate) fed: bool,
    pub(crate) ready_at: Option<Tick>,
}

#[derive(Default)]
pub(crate) struct Tray {
    pub(crate) plot: Option<Plot>,
}

impl Component for Tray {}

/// Supplies belong to a specific installation round. Harvests and extracted
/// seeds carry the source plot's variant and physical seed identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GardenItem {
    pub(crate) round: u32,
    pub(crate) lineage: Option<u64>,
    pub(crate) variant: CropVariant,
}

impl Component for GardenItem {}

pub(crate) fn is_current_harvest(world: &World, entity: EntityUid, round: u32) -> bool {
    harvest_seed_identity(world, entity, round).is_some()
}

pub(crate) fn harvest_seed_identity(world: &World, item: EntityUid, round: u32) -> Option<u64> {
    let origin = world.get::<GardenItem>(item)?;
    if world.terminating_or_deleted(item)
        || origin.round != round
        || world.entity_meta(item).and_then(|meta| meta.prototype())
            != Some(origin.variant.fruit_prototype())
    {
        return None;
    }
    origin.lineage
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Held {
    entity: EntityUid,
    identity: u64,
    revision: u64,
    origin: GardenItem,
}

#[derive(Clone, Copy)]
enum Output {
    Harvest(Plot),
    Extract(Held),
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn install(
    world: &mut World,
    grid: EntityUid,
    round: u32,
    crop_variants: bool,
) -> Result<(), String> {
    let floor = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand hydroponics needs FloorSteel")?;
    let installation = INSTALLATION
        .into_iter()
        .chain(crop_variants.then_some((PRISM_CHARGE, PRISM_CHARGE_CELL)));
    for cell in installation.clone().map(|(_, cell)| cell).chain([OUTPUT]) {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != floor)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand hydroponics needs a free floor cell at {cell:?}"
            ));
        }
    }
    let mut spawned = Vec::with_capacity(INSTALLATION.len() + usize::from(crop_variants));
    let result = (|| {
        for (prototype, cell) in installation {
            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            spawned.push(entity);
            place(world, entity, Some(grid), center(cell), 0.0)
                .map_err(|error| error.to_string())?;
            if matches!(prototype, TRAY | EXTRACTOR) {
                anchor(world, entity).map_err(|error| error.to_string())?;
            } else {
                world
                    .add_component(
                        entity,
                        GardenItem {
                            round,
                            lineage: None,
                            variant: CropVariant::Lumen,
                        },
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        world.insert_resource(Garden {
            round,
            grid,
            tray: spawned[0],
            extractor: spawned[1],
            crop_variants,
            preparing_output: false,
        });
        Ok(())
    })();
    if result.is_err() {
        for entity in spawned {
            world.delete(entity);
        }
    }
    result
}

fn authorized(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
    used: Option<EntityUid>,
) -> Option<Garden> {
    bound_owner(world, actor, origin)?;
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    bound_owner(world, actor, origin)?;
    let garden = *world.resource::<Garden>()?;
    let pose = world.get::<Transform>(target)?;
    if garden.round != world.resource::<CurrentRoundPhase>()?.round
        || (target != garden.tray && target != garden.extractor)
        || !pose.anchored()
        || pose.parent() != Some(garden.grid)
        || world.get::<Transform>(actor)?.grid_uid() != Some(garden.grid)
        || active_hand_item(world, actor) != Ok(used)
        || !check_worn_access(world, actor, target)
    {
        return None;
    }
    check_reach(
        world,
        InteractionRequest {
            actor,
            target,
            kind: used.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
                used,
            }),
            range: RANGE,
        },
    )
    .ok()?;
    Some(garden)
}

fn held(world: &World, actor: EntityUid, entity: EntityUid, round: u32) -> Option<Held> {
    let pose = world.get::<Transform>(entity)?;
    if active_hand_item(world, actor) != Ok(Some(entity))
        || world.terminating_or_deleted(entity)
        || pose.parent() != Some(actor)
        || pose.anchored()
        || pose.grid_uid() != world.get::<Transform>(actor)?.grid_uid()
    {
        return None;
    }
    let origin = *world.get::<GardenItem>(entity)?;
    let item = world.get::<Item>(entity)?;
    (origin.round == round).then_some(Held {
        entity,
        identity: item.identity(),
        revision: item.location_revision(),
        origin,
    })
}

fn consume(world: &mut World, actor: EntityUid, input: Held, kind: &'static str) -> Option<()> {
    if held(world, actor, input.entity, input.origin.round) != Some(input) {
        return None;
    }
    let location = item_location(world, input.entity)?.clone();
    consume_stacks(
        world,
        &[StackWithdrawal {
            source: input.entity,
            location: &location,
            location_revision: input.revision,
            kind,
            amount: NonZeroU32::MIN,
        }],
    )
    .ok()?;
    if world.get::<Stack>(input.entity)?.count() == 0 {
        world.queue_delete(input.entity);
        world.dirty::<Hands>(actor);
    }
    Some(())
}

fn treat_tray(world: &mut World, actor: EntityUid, garden: Garden, input: Held) -> Option<()> {
    let tray = world.get::<Tray>(garden.tray)?.plot;
    let prototype = world.entity_meta(input.entity)?.prototype()?;
    let (mut plot, kind) = match (tray, prototype) {
        (None, seed_prototype)
            if seed_prototype == input.origin.variant.seed_prototype()
                && (garden.crop_variants || input.origin.variant == CropVariant::Lumen) =>
        {
            (
                Plot {
                    seed: input.identity,
                    variant: input.origin.variant,
                    watered: false,
                    fed: false,
                    ready_at: None,
                },
                "LumenPodSeed",
            )
        }
        (Some(plot), WATER) if !plot.watered => (
            Plot {
                watered: true,
                ..plot
            },
            "LumenWater",
        ),
        (Some(plot), FEED) if !plot.fed => (Plot { fed: true, ..plot }, "LumenFeed"),
        (Some(plot), PRISM_CHARGE)
            if garden.crop_variants
                && plot.variant == CropVariant::Lumen
                && plot
                    .ready_at
                    .is_none_or(|ready| world.current_tick() < ready) =>
        {
            (
                Plot {
                    variant: CropVariant::Prism,
                    ..plot
                },
                "LumenPrismCharge",
            )
        }
        _ => return None,
    };
    if plot.watered && plot.fed && plot.ready_at.is_none() {
        plot.ready_at = Some(Tick(world.current_tick().0.checked_add(GROWTH_TICKS)?));
    }
    consume(world, actor, input, kind)?;
    world.get_mut::<Tray>(garden.tray)?.plot = Some(plot);
    tracing::info!(target: "ext_station", round = garden.round, tick = world.current_tick().0,
        seed = plot.seed, item = input.identity, kind, variant = ?plot.variant, "Grand hydroponics input committed");
    Some(())
}

pub(crate) fn is_loose_grid_item(world: &World, grid: EntityUid, uid: EntityUid) -> bool {
    !world.terminating_or_deleted(uid)
        && world.has::<Item>(uid)
        && item_location(world, uid).is_none()
        && world
            .get::<Transform>(uid)
            .is_some_and(|transform| transform.parent() == Some(grid))
}

pub(crate) fn output_position(world: &World, garden: Garden, staged: Option<EntityUid>) -> bool {
    get_tile(world, garden.grid, OUTPUT).is_some_and(|tile| !tile.is_empty())
        && !entities_on_tile(world, garden.grid, OUTPUT)
            .into_iter()
            .any(|uid| Some(uid) != staged && is_loose_grid_item(world, garden.grid, uid))
}

fn prepare_item(
    world: &mut World,
    garden: Garden,
    prototype: &str,
    seed: u64,
    variant: CropVariant,
) -> Option<EntityUid> {
    let entity = world.spawn_prototype(prototype).ok()?;
    if place(world, entity, Some(garden.grid), center(OUTPUT), 0.0).is_err()
        || world
            .add_component(
                entity,
                GardenItem {
                    round: garden.round,
                    lineage: Some(seed),
                    variant,
                },
            )
            .is_err()
    {
        world.queue_delete(entity);
        return None;
    }
    Some(entity)
}

fn produce(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
    mut garden: Garden,
    output: Output,
) {
    if !output_position(world, garden, None) {
        return;
    }
    let (prototype, seed, variant, used) = match output {
        Output::Harvest(plot) => (
            plot.variant.fruit_prototype(),
            plot.seed,
            plot.variant,
            None,
        ),
        Output::Extract(input) => {
            let Some(seed) = input.origin.lineage else {
                return;
            };
            let variant = input.origin.variant;
            (variant.seed_prototype(), seed, variant, Some(input.entity))
        }
    };
    garden.preparing_output = true;
    *world.resource_mut::<Garden>().unwrap() = garden;
    if let Some(entity) = prepare_item(world, garden, prototype, seed, variant) {
        let still_authorized = authorized(world, actor, target, origin, used) == Some(garden);
        let placed = output_position(world, garden, Some(entity))
            && !world.terminating_or_deleted(entity)
            && world.get::<Transform>(entity).is_some_and(|pose| {
                pose.parent() == Some(garden.grid) && pose.local_position() == center(OUTPUT)
            });
        let committed = still_authorized
            && placed
            && match output {
                Output::Harvest(expected) => {
                    world.get_mut::<Tray>(garden.tray).is_some_and(|tray| {
                        if tray.plot == Some(expected) {
                            tray.plot = None;
                            true
                        } else {
                            false
                        }
                    })
                }
                Output::Extract(input) => consume(world, actor, input, "LumenPodFruit").is_some(),
            };
        if committed {
            tracing::info!(target: "ext_station", round = garden.round, tick = world.current_tick().0,
                seed, prototype, variant = ?variant, item = ?world.net_entity(entity), "Grand hydroponics output committed");
        } else {
            world.queue_delete(entity);
        }
    }
    if world.resource::<Garden>() == Some(&garden) {
        world.resource_mut::<Garden>().unwrap().preparing_output = false;
    }
}

fn use_device(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let target = world.entity_by_net(input.target?)?;
    if world.resource::<Garden>().is_none_or(|garden| {
        garden.preparing_output || (target != garden.tray && target != garden.extractor)
    }) {
        return None;
    }
    let used = active_hand_item(world, actor).ok()?;
    let garden = authorized(world, actor, target, origin, used)?;
    if garden.preparing_output {
        return None;
    }
    let output = match (target == garden.tray, used) {
        (true, Some(entity)) => {
            let input = held(world, actor, entity, garden.round)?;
            return treat_tray(world, actor, garden, input);
        }
        (true, None) => {
            let plot = world.get::<Tray>(target)?.plot?;
            (world.current_tick() >= plot.ready_at?).then_some(Output::Harvest(plot))?
        }
        (false, Some(entity)) => {
            let input = held(world, actor, entity, garden.round)?;
            let variant = input.origin.variant;
            if !is_current_harvest(world, entity, garden.round)
                || (!garden.crop_variants && variant != CropVariant::Lumen)
            {
                return None;
            }
            Output::Extract(input)
        }
        _ => return None,
    };
    produce(world, actor, target, origin, garden, output);
    Some(())
}

struct HydroponicsSystem;

impl System for HydroponicsSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_device(world, actor, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Garden>()
                .is_some_and(|garden| garden.round == event.round)
            {
                world.remove_resource::<Garden>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Tray>::new("StationHydroponicTray").from_default())
        .component(ComponentSpec::<GardenItem>::new("StationHydroponicItem"))
        .system(HydroponicsSystem);
}
