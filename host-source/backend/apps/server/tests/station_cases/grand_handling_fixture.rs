//! Optional crate and chair on the authored Grand medbay deck.

use crucible_ecs::{EntityUid, World};
use crucible_ext::SpawnExt;
use crucible_map::{Vec2, Vector2i, anchor, entities_on_tile, get_tile, place};

struct Enabled;

/// Enables the medbay handling fixture for ordinary StationGrand rounds in this world.
pub fn enable_grand_body_handling_fixture(world: &mut World) {
    world.insert_resource(Enabled);
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
}

pub(crate) fn install(world: &mut World, grid: EntityUid) -> Result<(), String> {
    let placements = [
        ("CrucibleStationTowCrate", Vector2i::new(13, 42), false),
        ("CrucibleStationHandlingChair", Vector2i::new(13, 44), true),
    ];
    for (prototype, cell, _) in placements {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand handling fixture needs a free tile for {prototype}"
            ));
        }
    }

    let mut created = Vec::new();
    let result = (|| {
        for (prototype, cell, anchored) in placements {
            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            created.push(entity);
            let center = Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5);
            place(world, entity, Some(grid), center, 0.0).map_err(|error| error.to_string())?;
            if anchored {
                anchor(world, entity).map_err(|error| error.to_string())?;
            }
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
