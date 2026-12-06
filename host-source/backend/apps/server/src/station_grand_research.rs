//! Research policy for the opt-in Grand calibration workbench.

use crucible_access::{AccessReader, check_worn_access};
use crucible_crafting::{CraftingMachine, RecipeUnlockRequested};
use crucible_ecs::{EntityUid, SystemInit, World};
use crucible_interaction::{
    InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place,
};
use crucible_power_grid::{
    FixedPowerSource, PowerCable, Side, VoltageLayer, is_load_powered_with_fixed_feeder,
};
use crucible_replication::InputCommandReceived;

use crucible_roles::bound_input_owner as bound_owner;

use super::station_grand_chemistry::mount;

pub(crate) const RECIPE: &str = "CrucibleCalibrationTile";
pub(crate) const TECHNOLOGY: &str = "CrucibleSurfaceCalibration";
pub(crate) const RESEARCH_BUDGET: u32 = 2;
pub(crate) const COST: u32 = 2;
const CONSOLE_CELL: Vector2i = Vector2i::new(78, 41);
const PASSAGE_CELL: Vector2i = Vector2i::new(79, 41);
const FABRICATOR_CELL: Vector2i = Vector2i::new(80, 41);
pub(crate) const STEEL_CELL: Vector2i = Vector2i::new(79, 40);

pub(crate) struct Enabled;

#[derive(Clone, Copy)]
pub(crate) struct Lab {
    pub(crate) round: u32,
    preset: &'static str,
    pub(crate) grid: EntityUid,
    pub(crate) console: EntityUid,
    pub(crate) fabricator: EntityUid,
    pub(crate) feeder: EntityUid,
    pub(crate) points: u32,
    pub(crate) learned: bool,
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_RESEARCH_FIXTURE").as_deref() == Ok("1")
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

fn fixed_entity(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
    cell: Vector2i,
) -> Result<EntityUid, String> {
    let entity = world.spawn();
    created.push(entity);
    place(world, entity, Some(grid), center(cell), 0.0).map_err(|err| err.to_string())?;
    anchor(world, entity).map_err(|err| err.to_string())?;
    Ok(entity)
}

pub(crate) fn install(
    world: &mut World,
    grid: EntityUid,
    round: u32,
    preset: &'static str,
) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand research fixture needs FloorSteel")?;
    for cell in [CONSOLE_CELL, FABRICATOR_CELL, STEEL_CELL] {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand research fixture needs a free deck tile at {cell:?}"
            ));
        }
    }
    let mut created = Vec::new();
    let result = (|| {
        let console = mount(
            world,
            &mut created,
            grid,
            "CrucibleGrandResearchTerminal",
            center(CONSOLE_CELL),
            true,
        )?;
        let fabricator = mount(
            world,
            &mut created,
            grid,
            "CrucibleGrandResearchFabricator",
            center(FABRICATOR_CELL),
            true,
        )?;
        mount(
            world,
            &mut created,
            grid,
            "SheetSteel1",
            center(STEEL_CELL),
            false,
        )?;
        let feeder = fixed_entity(world, &mut created, grid, CONSOLE_CELL)?;
        world
            .add_component(
                feeder,
                FixedPowerSource {
                    layer: VoltageLayer::Low,
                    available: 8,
                },
            )
            .map_err(|err| err.to_string())?;
        for (cell, sides) in [
            (CONSOLE_CELL, &[Side::East][..]),
            (PASSAGE_CELL, &[Side::West, Side::East][..]),
            (FABRICATOR_CELL, &[Side::West][..]),
        ] {
            let cable = fixed_entity(world, &mut created, grid, cell)?;
            world
                .add_component(
                    cable,
                    PowerCable {
                        layer: VoltageLayer::Low,
                        intact: true,
                        connections: sides.iter().copied().collect(),
                    },
                )
                .map_err(|err| err.to_string())?;
        }
        Ok(Lab {
            round,
            preset,
            grid,
            console,
            fabricator,
            feeder,
            points: RESEARCH_BUDGET,
            learned: false,
        })
    })();
    match result {
        Ok(lab) => {
            world.insert_resource(lab);
            Ok(())
        }
        Err(error) => {
            for entity in created {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

fn mounted(world: &World, entity: EntityUid, grid: EntityUid) -> bool {
    !world.terminating_or_deleted(entity)
        && world
            .get::<Transform>(entity)
            .is_some_and(|pose| pose.anchored() && pose.grid_uid() == Some(grid))
}

pub(crate) fn current(world: &World) -> Option<Lab> {
    let lab = *world.resource::<Lab>()?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.round == lab.round
        && phase.phase == RoundPhase::InRound
        && crucible_rounds::active_preset(world) == Some(lab.preset)
        && mounted(world, lab.console, lab.grid)
        && mounted(world, lab.fabricator, lab.grid)
        && mounted(world, lab.feeder, lab.grid))
    .then_some(lab)
}

pub(crate) fn stealable(world: &World, console: EntityUid, amount: u32) -> bool {
    amount > 0
        && current(world).is_some_and(|lab| {
            lab.console == console
                && lab.points >= amount
                && is_load_powered_with_fixed_feeder(world, console, lab.feeder)
        })
}

pub(crate) fn charger_powered(world: &World, charger: EntityUid) -> bool {
    current(world).is_some_and(|lab| {
        mounted(world, charger, lab.grid)
            && is_load_powered_with_fixed_feeder(world, charger, lab.feeder)
    })
}

pub(crate) fn points(world: &World, console: EntityUid) -> Option<u32> {
    current(world)
        .filter(|lab| lab.console == console)
        .map(|lab| lab.points)
}

/// Debit the live lab's balance after the caller has authorized the operation.
/// A stale terminal or round, an empty amount, and an insufficient balance fail
/// without changing the resource.
pub(crate) fn debit(world: &mut World, console: EntityUid, amount: u32) -> bool {
    if amount == 0 || current(world).is_none_or(|lab| lab.console != console || lab.points < amount)
    {
        return false;
    }
    let Some(lab) = world.resource_mut::<Lab>() else {
        return false;
    };
    lab.points -= amount;
    true
}

pub(crate) fn unlocked(world: &World, machine: EntityUid) -> bool {
    current(world).is_some_and(|lab| lab.fabricator == machine && lab.learned)
}

// Used by the plugin tick lab; the ext-station build of this file does not call it.
#[allow(dead_code)]
pub(crate) fn is_fabricator(world: &World, target: EntityUid) -> bool {
    current(world).is_some_and(|lab| lab.fabricator == target)
}

pub(crate) fn use_console(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    input: &InputCommandReceived,
    range: f32,
) -> bool {
    let Some(lab) = current(world).filter(|lab| lab.console == target) else {
        return false;
    };
    if lab.learned
        || check_hand_interaction(
            world,
            InteractionRequest {
                actor,
                target,
                kind: InteractionKind::Hand,
                range,
            },
        )
        .is_err()
    {
        return true;
    }
    let valid = current(world).is_some_and(|now| {
        now.round == lab.round
            && now.console == target
            && now.fabricator == lab.fabricator
            && !now.learned
            && now.points >= COST
    }) && input
        .origin
        .and_then(|origin| bound_owner(world, actor, origin))
        .is_some()
        && active_hand_item(world, actor) == Ok(None)
        && world
            .get::<Transform>(actor)
            .is_some_and(|pose| pose.grid_uid() == Some(lab.grid))
        && world.has::<AccessReader>(target)
        && check_worn_access(world, actor, target)
        && is_load_powered_with_fixed_feeder(world, target, lab.feeder);
    if !valid {
        return true;
    }
    if !debit(world, target, COST) {
        return true;
    }
    let state = world.resource_mut::<Lab>().expect("debited research lab");
    state.learned = true;
    world.dirty::<CraftingMachine>(lab.fabricator);
    tracing::info!(target: "ext_station", round = lab.round, technology = TECHNOLOGY,
        actor = ?world.net_entity(actor), terminal = ?world.net_entity(target),
        fabricator = ?world.net_entity(lab.fabricator), cost = COST,
        tick = world.current_tick().0, "Grand research completed");
    true
}

pub(crate) fn subscribe(init: &mut SystemInit<'_>) {
    init.subscribe_broadcast::<RecipeUnlockRequested, _>(|world, request| {
        if request.recipe() == RECIPE
            && request.policy() == Some(TECHNOLOGY)
            && unlocked(world, request.machine)
        {
            request.allow();
        }
    });
    init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, cleanup| {
        if world
            .resource::<Lab>()
            .is_some_and(|lab| lab.round == cleanup.round)
        {
            world.remove_resource::<Lab>();
        }
    });
}
