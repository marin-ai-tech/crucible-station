use crucible_ecs::{EntityUid, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_map::{
    LoadedMap, ParsedMap, Tile, TileDefinitions, Vector2i, anchor, entities_on_tile, get_tile,
    set_parent_with, set_tile,
};

use crucible_transport::supply::{self, Appearance, at_cell, center, present};

pub use layout::{GrandFreightRoute, grand_freight_route};

const CARGO_ROUTE: &str = "StationGrandCargo";
pub(super) const INTERACTION_RANGE: f32 = 1.75;
pub(super) const STEEL_PRICE: u32 = 7;

pub(crate) fn steel_credit(units: u32) -> Option<u32> {
    units.checked_mul(STEEL_PRICE)
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    crew::register(ctx);
    dispatch::register(ctx);
}

pub(crate) const PRESET: &str = "StationGrandCargoFreight";
const HATCH: &str = "CrucibleGrandCargoFreightHatch";
const PALLET: &str = "CrucibleGrandCargoDispatchPallet";
const WALL: &str = "WallSolid";
const HULL_WALL_UID: u32 = 93;
const HATCH_CELL: Vector2i = Vector2i::new(8, 58);
const VESTIBULE_MIN: Vector2i = Vector2i::new(5, 57);
const VESTIBULE_MAX: Vector2i = Vector2i::new(7, 59);
const PALLET_CELL: Vector2i = Vector2i::new(6, 58);

fn install_dispatch(
    world: &mut World,
    loaded: &LoadedMap,
    grid: EntityUid,
    round: u32,
    sources: [&ParsedMap; 2],
) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|defs| defs.id("FloorSteel"))
        .ok_or("Grand cargo dispatch requires FloorSteel")?;
    let wall = loaded
        .entities
        .get(HULL_WALL_UID)
        .filter(|&uid| {
            at_cell(world, uid, grid, HATCH_CELL)
                && world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(WALL)
        })
        .ok_or("Grand cargo dispatch requires the original west hull wall")?;
    if get_tile(world, grid, HATCH_CELL).is_none_or(|tile| tile.type_id != steel)
        || entities_on_tile(world, grid, HATCH_CELL) != [wall]
    {
        return Err("Grand cargo dispatch hatch cell is obstructed".to_owned());
    }
    if get_tile(world, grid, dispatch::CELL).is_none_or(|tile| tile.type_id != steel)
        || !entities_on_tile(world, grid, dispatch::CELL).is_empty()
    {
        return Err("Grand cargo dispatch console cell is obstructed".to_owned());
    }

    let mut deck = Vec::new();
    let mut placements = vec![
        (dispatch::CONSOLE, dispatch::CELL),
        (HATCH, HATCH_CELL),
        (PALLET, PALLET_CELL),
    ];
    for y in VESTIBULE_MIN.y..=VESTIBULE_MAX.y {
        for x in VESTIBULE_MIN.x..=VESTIBULE_MAX.x {
            let cell = Vector2i::new(x, y);
            let old = get_tile(world, grid, cell).ok_or("Grand cargo grid disappeared")?;
            if !old.is_empty() || !entities_on_tile(world, grid, cell).is_empty() {
                return Err(format!(
                    "Grand cargo dispatch clearance is blocked at {cell:?}"
                ));
            }
            deck.push((cell, old));
            if x == VESTIBULE_MIN.x || y != HATCH_CELL.y {
                placements.push((WALL, cell));
            }
        }
    }

    let mut created = Vec::with_capacity(placements.len());
    let result = (|| {
        for &(cell, _) in &deck {
            set_tile(world, grid, cell, Tile::new(steel)).ok_or("Grand cargo grid disappeared")?;
        }
        for (prototype, cell) in placements {
            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            created.push(entity);
            set_parent_with(world, entity, grid, center(cell), 0.0)
                .map_err(|error| error.to_string())?;
            anchor(world, entity).map_err(|error| error.to_string())?;
            match prototype {
                // The installed C-20 terminal is a known clickable stock chassis.
                dispatch::CONSOLE => present(
                    world,
                    entity,
                    Some("ComputerPowerMonitoring"),
                    "freight dispatch console",
                )?,
                HATCH => present(
                    world,
                    entity,
                    Some("AirlockExternal"),
                    "freight dispatch hatch",
                )?,
                PALLET => present(world, entity, None, "freight dispatch pallet")?,
                _ => {}
            }
        }
        let route =
            layout::install_with_maps(world, loaded.map_id, loaded.map_uid, round, sources)?;
        if let Err(error) =
            crew::install(world, loaded.map_uid, grid, Tile::new(steel), &mut created)
                .and_then(|()| dispatch::install(world, loaded.map_uid, created[0], created[2]))
        {
            crew::remove(world, loaded.map_uid);
            route.rollback(world);
            return Err(error);
        }
        if !world.delete(wall) {
            crew::remove(world, loaded.map_uid);
            dispatch::remove(world, loaded.map_uid);
            route.rollback(world);
            return Err("Grand cargo dispatch could not replace the original hull wall".to_owned());
        }
        Ok(())
    })();
    if result.is_err() {
        for entity in created.into_iter().rev() {
            world.delete(entity);
        }
        for (cell, old) in deck {
            set_tile(world, grid, cell, old);
        }
    }
    result
}

pub(super) fn install_supply(
    world: &mut World,
    loaded: &LoadedMap,
    grid: EntityUid,
    round: u32,
    sources: [&ParsedMap; 2],
) -> Result<(), String> {
    let mut route = supply::read_route(world, CARGO_ROUTE)?;
    route
        .presets
        .extend(["StationGrandCargoTrade".to_owned(), PRESET.to_owned()]);
    let view = |chassis: Option<&str>, label: &str| {
        Some(Appearance {
            chassis: chassis.map(str::to_owned),
            label: label.to_owned(),
        })
    };
    route.request.appearance = view(
        Some("ComputerPowerMonitoring"),
        "engineering supply order console",
    );
    route.approval.appearance = view(Some("ComputerPowerMonitoring"), "cargo approval console");
    route.load.appearance = view(None, "cargo telepad");
    route.receive.appearance = view(None, "cargo telepad");
    supply::install(world, loaded.map_uid, grid, round, route)?;
    let result = install_dispatch(world, loaded, grid, round, sources);
    if result.is_err() {
        supply::remove(world, loaded.map_uid);
    }
    result
}
