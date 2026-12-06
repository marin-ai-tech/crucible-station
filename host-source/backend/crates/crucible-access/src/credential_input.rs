//! Player input for the ID slot.

use crucible_ecs::{EntityUid, SystemInit, World};
use crucible_interaction::{Hands, active_hand_item};
use crucible_items::{STORE_HELD_ITEM, equipment_location, equipped_item, move_to_slot};
use crucible_replication::{ClientEventReceived, NeutralValue};

use crate::AccessCredential;

const CARD_SLOT: &str = "id";

/// Transfers a credential between the active hand and the wearer's ID slot.
pub fn subscribe_credential_slot(init: &mut SystemInit<'_>) {
    init.subscribe::<Hands, ClientEventReceived, _>(|world, actor, input| {
        if input.event.name.as_ref() == STORE_HELD_ITEM
            && matches!(&input.event.value, NeutralValue::Str(slot) if slot.as_ref() == CARD_SLOT)
        {
            use_card_slot(world, actor);
        }
    });
}

fn use_card_slot(world: &mut World, actor: EntityUid) {
    let Some(hand) = world
        .get::<Hands>(actor)
        .map(|hands| hands.active_slot().to_owned())
    else {
        return;
    };
    let (item, destination) = match (
        active_hand_item(world, actor),
        equipped_item(world, actor, CARD_SLOT),
    ) {
        (Ok(Some(item)), None) if world.has::<AccessCredential>(item) => (item, CARD_SLOT),
        (Ok(None), Some(item)) if world.has::<AccessCredential>(item) => (item, hand.as_str()),
        _ => return,
    };
    let Some(from) = equipment_location(world, item).cloned() else {
        return;
    };
    if move_to_slot(world, item, Some(&from), actor, destination).is_ok() {
        world.dirty::<Hands>(actor);
    }
}
