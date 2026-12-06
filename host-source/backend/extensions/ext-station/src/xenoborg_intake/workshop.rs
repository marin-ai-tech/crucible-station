//! The reserved shipboard LV circuit feeds fabrication from finite material and fuel.

use std::num::NonZeroU32;

use crucible_crafting::{load_material, queue_recipe, set_machine_external_power};
use crucible_ecs::{EntityUid, World};
use crucible_interaction::{InteractionKind, active_hand_item, check_hand_interaction};
use crucible_items::{Item, ItemLocation, Stack, StackWithdrawal, consume_stacks, item_location};
use crucible_map::{Transform, Vector2i, anchor, get_tile, spawn_at};
use crucible_power_grid::{MeteredPowerSource, PowerCable, Side, VoltageLayer, is_load_powered};

use super::{Origin, mount};

use super::{RANGE, center, collector, request};

const EXTRACTOR: &str = "CrucibleXenoborgEnergyExtractor";
const LATHE: &str = "CrucibleXenoborgLathe";
pub(super) const FUEL: &str = "CrucibleXenoborgFuel";
const FUEL_KIND: &str = "XenoborgReactorFuel";
const RECIPE: &str = "XenoborgServiceWrench";
const CREDIT: u64 = 240;
const TERMINALS: [(Vector2i, &[Side]); 3] = [
    (Vector2i::new(2, 1), &[Side::East]),
    (Vector2i::new(3, 1), &[Side::West, Side::East]),
    (Vector2i::new(4, 1), &[Side::West]),
];

#[derive(Clone, Copy)]
pub(super) struct Workshop {
    pub(super) extractor: EntityUid,
    pub(super) lathe: EntityUid,
    pub(super) grid: EntityUid,
    round: u32,
}

pub(super) fn install(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
    round: u32,
) -> Result<Workshop, String> {
    let extractor = mount(
        world,
        created,
        grid,
        EXTRACTOR,
        center(TERMINALS[0].0),
        true,
    )?;
    let lathe = mount(world, created, grid, LATHE, center(TERMINALS[2].0), true)?;
    for (cell, sides) in TERMINALS {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty()) {
            return Err("ship workshop cable needs a deck".into());
        }
        let cable = spawn_at(world, grid, center(cell)).map_err(|error| error.to_string())?;
        created.push(cable);
        anchor(world, cable).map_err(|error| error.to_string())?;
        world
            .add_component(
                cable,
                PowerCable {
                    layer: VoltageLayer::Low,
                    connections: sides.iter().copied().collect(),
                    intact: true,
                },
            )
            .map_err(|error| error.to_string())?;
    }
    let fuel = MeteredPowerSource::new(VoltageLayer::Low, 2 * CREDIT, 0, 1, true)
        .ok_or("invalid ship extractor capacity")?;
    world
        .add_component(extractor, fuel)
        .map_err(|error| error.to_string())?;
    set_machine_external_power(world, lathe, false).map_err(|error| error.to_string())?;
    mount(
        world,
        created,
        grid,
        FUEL,
        center(Vector2i::new(2, 2)),
        false,
    )?;
    mount(
        world,
        created,
        grid,
        "SheetSteel10",
        center(Vector2i::new(4, 2)),
        false,
    )?;
    Ok(Workshop {
        extractor,
        lathe,
        grid,
        round,
    })
}

pub(super) fn is_control(world: &World, target: EntityUid) -> bool {
    world
        .resource::<Workshop>()
        .is_some_and(|bay| target == bay.extractor || target == bay.lathe)
}

fn authorized(
    world: &World,
    bay: Workshop,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
) -> bool {
    collector(world, actor, origin) == Some(bay.round)
        && world
            .get::<Transform>(actor)
            .is_some_and(|pose| pose.parent() == Some(bay.grid))
        && !world.terminating_or_deleted(target)
        && world
            .get::<Transform>(target)
            .is_some_and(|pose| pose.parent() == Some(bay.grid) && pose.anchored())
}

pub(super) fn use_control(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
) -> Option<()> {
    let bay = *world.resource::<Workshop>()?;
    if !authorized(world, bay, actor, target, origin) {
        return None;
    }
    let held = active_hand_item(world, actor).ok()?;
    let mut input = request(actor, target);
    if let Some(used) = held {
        input.kind = InteractionKind::Using { used };
    }
    check_hand_interaction(world, input).ok()?;
    if !authorized(world, bay, actor, target, origin)
        || active_hand_item(world, actor).ok()? != held
    {
        return None;
    }
    if target == bay.extractor {
        convert_fuel(world, actor, target, held?)
    } else if target == bay.lathe && is_load_powered(world, target) {
        if let Some(item) = held {
            if world.get::<Stack>(item)?.kind() != "StationSteel" {
                return None;
            }
            load_material(world, actor, target, item, RANGE).ok()?;
        } else {
            queue_recipe(world, actor, target, RECIPE, 1, RANGE).ok()?;
        }
        Some(())
    } else {
        None
    }
}

fn convert_fuel(
    world: &mut World,
    actor: EntityUid,
    extractor: EntityUid,
    fuel: EntityUid,
) -> Option<()> {
    let source = world.get::<MeteredPowerSource>(extractor)?;
    if !source.enabled()
        || source.capacity() - source.reserve() < CREDIT
        || world.get::<Transform>(fuel)?.parent() != Some(actor)
    {
        return None;
    }
    let location = item_location(world, fuel)?.clone();
    if !matches!(&location, ItemLocation::Equipment(slot) if slot.owner == actor) {
        return None;
    }
    let remaining = world.get::<Stack>(fuel)?.count();
    let revision = world.get::<Item>(fuel)?.location_revision();
    consume_stacks(
        world,
        &[StackWithdrawal {
            source: fuel,
            location: &location,
            location_revision: revision,
            kind: FUEL_KIND,
            amount: NonZeroU32::MIN,
        }],
    )
    .ok()?;

    let source = world
        .get_mut::<MeteredPowerSource>(extractor)
        .expect("validated extractor");
    assert!(
        source.try_credit(CREDIT),
        "the exclusive withdrawal cannot change the reserve"
    );
    world.dirty::<MeteredPowerSource>(extractor);
    if remaining == 1 {
        world.queue_delete(fuel);
        world.dirty::<crucible_interaction::Hands>(actor);
    }
    Some(())
}

pub(super) fn sync_power(world: &mut World, _: f32) {
    let Some(bay) = world.resource::<Workshop>().copied() else {
        return;
    };
    let available = super::current(world, crucible_loop::RoundPhase::InRound)
        .is_some_and(|state| state.winner.is_none())
        && is_load_powered(world, bay.lathe);
    let _ = set_machine_external_power(world, bay.lathe, available);
}
