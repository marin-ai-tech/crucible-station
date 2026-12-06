//! Opt-in Grand kitchen placement and admission of the test Chef.

use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile, place};
use crucible_roles::ParticipantAdmitted;
use crucible_substances::Quantity;
use crucible_vitals::body_needs::install_body_needs;

const ENROLLMENT_PROFILE: &str = "StationSurvivalBodyNeeds";

const BREAD: &str = "CrucibleStationBreadSlice";
const CHEF: &str = "Chef";
const FOOD_TILE: Vector2i = Vector2i::new(69, 55);
const BITE: Quantity = Quantity::from_raw(200);

struct Enabled;
pub(crate) struct Kitchen {
    pub(crate) grid: EntityUid,
    pub(crate) round: u32,
}

/// Enables the authored kitchen meal and Chef body needs on ordinary Grand rounds.
pub fn enable_grand_kitchen_fixture(world: &mut World) {
    world.insert_resource(Enabled);
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    let floor = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand kitchen fixture needs FloorSteel")?;
    if get_tile(world, grid, FOOD_TILE).is_none_or(|tile| tile.type_id != floor)
        || !entities_on_tile(world, grid, FOOD_TILE).is_empty()
    {
        return Err("Grand kitchen fixture needs its free deck tile".into());
    }
    let bread = world
        .spawn_prototype(BREAD)
        .map_err(|error| error.to_string())?;
    let center = Vec2::new(FOOD_TILE.x as f32 + 0.5, FOOD_TILE.y as f32 + 0.5);
    if let Err(error) = place(world, bread, Some(grid), center, 0.0) {
        world.delete(bread);
        return Err(error.to_string());
    }
    world.insert_resource(Kitchen { grid, round });
    Ok(())
}

struct GrandKitchenSystem;

impl System for GrandKitchenSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            let body = event.admission.body;
            if event.admission.public_role.as_deref() != Some(CHEF)
                || !world.resource::<Kitchen>().is_some_and(|site| {
                    site.round == event.context.round
                        && world.get::<Transform>(body).and_then(Transform::grid_uid) == Some(site.grid)
                })
            {
                return;
            }
            if !install_body_needs(world, body, ENROLLMENT_PROFILE) {
                tracing::warn!(target: "grand_kitchen", ?body, "Grand Chef body needs were not installed");
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandKitchenSystem);
    crucible_roles::held_portion::register(ctx, "StationFoodPortion", BITE);
}
