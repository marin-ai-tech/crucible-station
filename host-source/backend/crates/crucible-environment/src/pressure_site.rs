//! Mounts the sealed cell pair, pressure frame and repair supply on one grid.

use crucible_ecs::{EntityUid, World};
use crucible_ext::SpawnExt;
use crucible_map::{TileDefinitions, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place};

use crate::pressure_window::{bind_frame, prepare_pressure_window, set_fixture_grace};
use crate::{CellKey, CellSeed, GasMixture, install_sealed_cell_pair};

pub struct SitePrototypes<'a> {
    pub frame: &'a str,
    pub pane: &'a str,
    pub glass: &'a str,
    pub floor: &'a str,
}

pub fn install_site(
    world: &mut World,
    grid: EntityUid,
    [left_tile, right_tile, glass_tile]: [Vector2i; 3],
    [left_seed, right_seed]: [CellSeed; 2],
    grace_ticks: u32,
    prototypes: SitePrototypes<'_>,
) -> Result<[EntityUid; 3], String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id(prototypes.floor))
        .ok_or("pressure-window site needs its floor prototype")?;
    for cell in [left_tile, right_tile, glass_tile] {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "pressure-window site needs a free deck tile at {cell:?}"
            ));
        }
    }
    let [left, right] = [left_tile, right_tile].map(|cell| CellKey::new(grid, cell));
    let seeds = [(left, left_seed), (right, right_seed)];
    let frame = world
        .spawn_prototype(prototypes.frame)
        .map_err(|error| error.to_string())?;
    let mut prepared = vec![frame];
    let result = (|| {
        let center = Vec2::new(left_tile.x as f32 + 0.5, left_tile.y as f32 + 0.5);
        place(world, frame, Some(grid), center, 0.0).map_err(|error| error.to_string())?;
        anchor(world, frame).map_err(|error| error.to_string())?;
        bind_frame(world, frame, [left, right])?;
        let window = prepare_pressure_window(world, prototypes.pane, left, right)?;
        prepared.push(window);
        if grace_ticks != 0 {
            set_fixture_grace(world, window, grace_ticks)?;
        }
        let glass = world
            .spawn_prototype(prototypes.glass)
            .map_err(|error| error.to_string())?;
        prepared.push(glass);
        let glass_center = Vec2::new(glass_tile.x as f32 + 0.5, glass_tile.y as f32 + 0.5);
        place(world, glass, Some(grid), glass_center, 0.0).map_err(|error| error.to_string())?;
        install_sealed_cell_pair(world, window, seeds, 0.4).map_err(|error| error.to_string())?;
        Ok([frame, window, glass])
    })();
    if result.is_err() {
        for entity in prepared {
            world.delete(entity);
        }
    }
    result
}

pub fn air(oxygen: f64, nitrogen: f64) -> Result<CellSeed, String> {
    let mixture = GasMixture::try_from_moles([("Oxygen", oxygen), ("Nitrogen", nitrogen)])
        .map_err(|error| error.to_string())?;
    Ok(CellSeed::new(2500.0, 293.15, mixture))
}
