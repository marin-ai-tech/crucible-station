//! Inventory events and transactional moves for containers worn by an actor.

use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{Hands, active_hand_item};
use crucible_items::{
    CLOSE_STORAGE, ItemLocation, OPEN_STORAGE_SLOT, STORE_HELD_ITEM, StorageContainer,
    TAKE_STORED_ITEM, TransferDestination, equipment_location, equipped_item, item_location,
    transfer,
};
use crucible_map::{Vec2, set_parent_with};
use crucible_replication::{ClientEventReceived, NeutralValue};

type StoragePolicy = fn(&World, EntityUid) -> bool;

fn equipped_storage(
    world: &World,
    actor: EntityUid,
    slot: &str,
    protected: StoragePolicy,
) -> Option<EntityUid> {
    let storage = equipped_item(world, actor, slot)?;
    (!protected(world, storage)).then_some(storage)
}

struct StorageSystem(StoragePolicy);

impl System for StorageSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let protected = self.0;
        init.subscribe::<Hands, ClientEventReceived, _>(move |world, actor, input| {
            match (input.event.name.as_ref(), &input.event.value) {
                (OPEN_STORAGE_SLOT, NeutralValue::Str(slot)) => {
                    let Some(bag) = equipped_storage(world, actor, slot, protected) else {
                        return;
                    };
                    let Some(storage) = world.get_mut::<StorageContainer>(bag) else {
                        return;
                    };
                    let viewer = (storage.viewer() != Some(actor)).then_some(actor);
                    storage.set_viewer(viewer);
                    world.dirty::<StorageContainer>(bag);
                }
                (CLOSE_STORAGE, NeutralValue::Entity(net)) => {
                    let Some(bag) = world.entity_by_net(*net) else {
                        return;
                    };
                    if !protected(world, bag)
                        && equipment_location(world, bag).is_some_and(|place| place.owner == actor)
                        && let Some(storage) = world.get_mut::<StorageContainer>(bag)
                        && storage.viewer() == Some(actor)
                    {
                        storage.set_viewer(None);
                        world.dirty::<StorageContainer>(bag);
                    }
                }
                (STORE_HELD_ITEM, NeutralValue::Str(slot)) => {
                    store_held_item(world, actor, slot, protected)
                }
                (TAKE_STORED_ITEM, request) => {
                    if let (Some(NeutralValue::Entity(item)), Some(NeutralValue::Entity(bag))) =
                        (request.field("item"), request.field("storage"))
                        && let (Some(item), Some(bag)) =
                            (world.entity_by_net(*item), world.entity_by_net(*bag))
                    {
                        take_stored_item(world, actor, bag, item, protected);
                    }
                }
                _ => {}
            }
        });
    }
}

fn store_held_item(world: &mut World, actor: EntityUid, slot: &str, protected: StoragePolicy) {
    let Some(bag) = equipped_storage(world, actor, slot, protected) else {
        return;
    };
    if world.get::<StorageContainer>(bag).is_none() {
        return;
    }
    let Ok(Some(item)) = active_hand_item(world, actor) else {
        return;
    };
    let Some(source) = item_location(world, item).cloned() else {
        return;
    };
    let destination = TransferDestination::Storage {
        owner: bag,
        position: None,
    };
    if relocate(world, item, &source, destination, bag) {
        world.dirty::<Hands>(actor);
        world.dirty::<StorageContainer>(bag);
        tracing::debug!(target: "crucible_roles", ?actor, ?item, ?bag, "stored held item");
    }
}

fn take_stored_item(
    world: &mut World,
    actor: EntityUid,
    bag: EntityUid,
    item: EntityUid,
    protected: StoragePolicy,
) {
    if protected(world, bag)
        || equipment_location(world, bag).is_none_or(|place| place.owner != actor)
        || world
            .get::<StorageContainer>(bag)
            .is_none_or(|storage| storage.viewer() != Some(actor))
    {
        return;
    }
    let Some(source @ ItemLocation::Storage(_)) = item_location(world, item).cloned() else {
        return;
    };
    if !matches!(&source, ItemLocation::Storage(place) if place.owner == bag) {
        return;
    }
    let Some(slot) = world
        .get::<Hands>(actor)
        .map(|hands| hands.active_slot().to_owned())
    else {
        return;
    };
    let destination = TransferDestination::Equipment {
        owner: actor,
        slot: &slot,
    };
    if relocate(world, item, &source, destination, actor) {
        world.dirty::<Hands>(actor);
        world.dirty::<StorageContainer>(bag);
        tracing::debug!(target: "crucible_roles", ?actor, ?item, ?bag, %slot, "retrieved stored item");
    }
}

/// Transfers an item and resets its pose relative to the new owner.
pub fn relocate(
    world: &mut World,
    item: EntityUid,
    source: &ItemLocation,
    destination: TransferDestination<'_>,
    parent: EntityUid,
) -> bool {
    relocate_at(world, item, source, destination, parent, Vec2::ZERO)
}

/// Transfers an item and restores its custody if the new placement fails.
pub fn relocate_at(
    world: &mut World,
    item: EntityUid,
    source: &ItemLocation,
    destination: TransferDestination<'_>,
    parent: EntityUid,
    position: Vec2,
) -> bool {
    if transfer(world, item, Some(source), destination).is_err() {
        return false;
    }
    if let Err(error) = set_parent_with(world, item, parent, position, 0.0) {
        let restore = match source {
            ItemLocation::Equipment(place) => TransferDestination::Equipment {
                owner: place.owner,
                slot: &place.slot,
            },
            ItemLocation::Storage(place) => TransferDestination::Storage {
                owner: place.owner,
                position: Some(place.position),
            },
        };
        let current = item_location(world, item).cloned();
        let restored = transfer(world, item, current.as_ref(), restore);
        tracing::error!(target: "crucible_roles", %error, ?item, ?restored, "could not place transferred item");
        return false;
    }
    true
}

/// Registers worn-container input, excluding containers protected by the host.
pub fn register(ctx: &mut RegisterContext<'_>, protected: StoragePolicy) {
    ctx.system(StorageSystem(protected));
}
