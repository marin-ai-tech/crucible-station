//! Places the authored Grand medbay resuscitation supplies.

use crucible_ecs::{EntityUid, World};
use crucible_ext::SpawnExt;
use crucible_map::{Vec2, Vector2i, get_tile, set_parent_with};
use crucible_replication::PrototypeOverride;

pub(crate) const EPINEPHRINE: &str = "CrucibleEpinephrineDose";
pub(crate) const DEFIBRILLATOR: &str = "CrucibleFieldDefibrillator";

pub(crate) fn install_grand_resuscitation(
    world: &mut World,
    grid: EntityUid,
) -> Result<(), String> {
    let cell = Vector2i::new(16, 44);
    if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty()) {
        return Err("Grand resuscitation supplies require a medbay floor".to_owned());
    }

    let mut created = Vec::new();
    let result = (|| {
        for (prototype, stock_prototype, position) in [
            (
                EPINEPHRINE,
                "ChemistryBottleEpinephrine",
                Vec2::new(16.25, 44.5),
            ),
            (DEFIBRILLATOR, "Defibrillator", Vec2::new(16.75, 44.5)),
        ] {
            let item = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            created.push(item);
            world
                .add_component(item, PrototypeOverride(Some(stock_prototype.into())))
                .map_err(|error| format!("Grand medical item projection failed: {error:?}"))?;
            set_parent_with(world, item, grid, position, 0.0).map_err(|error| error.to_string())?;
        }
        Ok(())
    })();
    if result.is_err() {
        for item in created {
            world.delete(item);
        }
    }
    result
}
