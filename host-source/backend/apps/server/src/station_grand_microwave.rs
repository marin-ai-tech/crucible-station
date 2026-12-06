//! One timed recipe joining the authored Grand greenhouse and Cargo ingredients.

use crucible_access::check_worn_access;
use crucible_crafting::{load_material, queue_recipe};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_interaction::{Hands, active_hand_item};
use crucible_items::Item;
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place,
};
use crucible_replication::{ButtonState, InputCommandReceived};

use crucible_roles::bound_input_owner;
use crucible_transport::supply::{self, current_office};

use super::grand_kitchen_fixture::Kitchen;
use super::station_grand_hydroponics::is_current_harvest;

pub(crate) const MICROWAVE: &str = "CrucibleGrandMicrowave";
pub(crate) const PANTRY: &str = "CrucibleCargoPantryPacket";
pub(crate) const RECIPE: &str = "GrandLumenPantryMeal";
const MICROWAVE_CELL: Vector2i = Vector2i::new(69, 56);
const CARGO_CELL: Vector2i = Vector2i::new(17, 57);
const RANGE: f32 = 2.0;

#[derive(Clone, Copy)]
pub(crate) struct Site {
    pub(crate) round: u32,
    grid: EntityUid,
    pub(crate) microwave: EntityUid,
    pub(crate) starter_packet: Option<EntityUid>,
}

pub(crate) fn install(
    world: &mut World,
    grid: EntityUid,
    round: u32,
    cargo_order: bool,
) -> Result<(), String> {
    let floor = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand microwave needs FloorSteel")?;
    let placements = [(MICROWAVE, MICROWAVE_CELL)]
        .into_iter()
        .chain((!cargo_order).then_some((PANTRY, CARGO_CELL)));
    for (_, cell) in placements.clone() {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != floor)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand microwave profile needs a free floor cell at {cell:?}"
            ));
        }
    }

    let mut placed = Vec::with_capacity(2);
    let result = (|| {
        for (prototype, cell) in placements {
            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            placed.push(entity);
            let center = Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5);
            place(world, entity, Some(grid), center, 0.0).map_err(|error| error.to_string())?;
        }
        anchor(world, placed[0]).map_err(|error| error.to_string())?;
        world.insert_resource(Kitchen { grid, round });
        world.insert_resource(Site {
            round,
            grid,
            microwave: placed[0],
            starter_packet: placed.get(1).copied(),
        });
        Ok(())
    })();
    if result.is_err() {
        for entity in placed {
            world.delete(entity);
        }
    }
    result
}

pub(crate) fn is_delivered_pantry(world: &World, item: EntityUid, round: u32) -> bool {
    world
        .get::<crucible_map::Transform>(item)
        .and_then(crucible_map::Transform::map_uid)
        .and_then(|map| current_office(world, map))
        .is_some_and(|office| {
            office.item_prototype() == PANTRY
                && office.round == round
                && office.order == supply::Order::Delivered
                && office.delivered_item == Some(item)
        })
}

fn use_microwave(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.state != ButtonState::Down || input.function.as_ref() != "Use" {
        return None;
    }
    let site = *world.resource::<Site>()?;
    let target = world.entity_by_net(input.target?)?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    if target != site.microwave
        || phase.phase != RoundPhase::InRound
        || phase.round != site.round
        || !world
            .get::<Transform>(target)
            .is_some_and(|pose| pose.anchored() && pose.parent() == Some(site.grid))
        || world.get::<Transform>(actor)?.grid_uid() != Some(site.grid)
        || bound_input_owner(world, actor, input.origin?).is_none()
        || !check_worn_access(world, actor, target)
    {
        return None;
    }

    if let Some(item) = active_hand_item(world, actor).ok()? {
        let pantry = site.starter_packet.map_or_else(
            || is_delivered_pantry(world, item, site.round),
            |packet| item == packet,
        );
        if !pantry && !is_current_harvest(world, item, site.round) {
            return None;
        }
        let identity = world.get::<Item>(item)?.identity();
        let units = load_material(world, actor, target, item, RANGE).ok()?;
        world.dirty::<Hands>(actor);
        tracing::info!(target: "ext_station", round = site.round, tick = world.current_tick().0,
            identity, units, "Grand microwave ingredient loaded");
    } else {
        let order = queue_recipe(world, actor, target, RECIPE, 1, RANGE).ok()?;
        tracing::info!(target: "ext_station", round = site.round, tick = world.current_tick().0,
            order = order.raw(), "Grand microwave recipe queued");
    }
    Some(())
}

struct MicrowaveSystem;

impl System for MicrowaveSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_microwave(world, actor, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Site>()
                .is_some_and(|site| site.round == event.round)
            {
                world.remove_resource::<Site>();
                world.remove_resource::<Kitchen>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(MicrowaveSystem);
}
