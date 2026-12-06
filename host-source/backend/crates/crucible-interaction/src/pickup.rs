use crucible_ecs::{Component, EntityUid, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_items::{EquipmentLocation, equipment_location, move_to_slot, unequip};
use crucible_map::{Vec2, set_parent_with};
use crucible_proto::FieldType;

use crate::{Hands, InteractHand};

/// Enables pickup from the floor. Bound items require an extension's input policy.
#[derive(Default)]
pub struct GroundPickup {
    requires_bound_input: bool,
}

impl Component for GroundPickup {}

impl GroundPickup {
    pub fn requires_bound_input(&self) -> bool {
        self.requires_bound_input
    }
}

pub fn register_ground_pickup(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<GroundPickup>::new("GroundPickup")
            .field("requiresBoundInput", FieldType::Bool)
            .from_prototype(|data| {
                Ok(GroundPickup {
                    requires_bound_input: data.bool("requiresBoundInput")?.unwrap_or(false),
                })
            }),
    );
}

pub fn subscribe_ground_pickup(init: &mut SystemInit<'_>) {
    init.subscribe::<GroundPickup, InteractHand, _>(|world, item, event| {
        if event.handled
            || world
                .get::<GroundPickup>(item)
                .is_some_and(GroundPickup::requires_bound_input)
        {
            return;
        }
        event.handled = pickup_to_hand(world, event.request.actor, item);
    });
}

/// Moves an item after the caller has checked the interaction or bound input.
pub fn pickup_to_hand(world: &mut World, actor: EntityUid, item: EntityUid) -> bool {
    let Some(slot) = world
        .get::<Hands>(actor)
        .map(|hands| hands.active_slot().to_owned())
    else {
        return false;
    };
    if move_to_slot(world, item, None, actor, &slot).is_err() {
        return false;
    }
    if set_parent_with(world, item, actor, Vec2::ZERO, 0.0).is_err() {
        let _ = unequip(world, item, &EquipmentLocation { owner: actor, slot });
        return false;
    }
    world.dirty::<Hands>(actor);
    true
}

/// Releases a held item at a checked destination, restoring its slot if placement fails.
pub fn release_held_at(
    world: &mut World,
    actor: EntityUid,
    item: EntityUid,
    parent: EntityUid,
    position: Vec2,
) -> bool {
    let Some(location) = equipment_location(world, item)
        .cloned()
        .filter(|slot| slot.owner == actor)
    else {
        return false;
    };
    if unequip(world, item, &location).is_err() {
        return false;
    }
    if set_parent_with(world, item, parent, position, 0.0).is_err() {
        let _ = move_to_slot(world, item, None, actor, &location.slot);
        return false;
    }
    world.dirty::<Hands>(actor);
    true
}
