//! Standard player selection of an active hand.

use crucible_ecs::SystemInit;
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, SELECT_ACTIVE_HAND_EVENT, check_actor_action,
    select_active_hand,
};
use crucible_replication::{ClientEventReceived, NeutralValue};

pub fn subscribe(init: &mut SystemInit<'_>) {
    init.subscribe::<Hands, ClientEventReceived, _>(|world, actor, input| {
        if input.event.name.as_ref() != SELECT_ACTIVE_HAND_EVENT {
            return;
        }
        let value = &input.event.value;
        let (Some(NeutralValue::Entity(issuer)), Some(NeutralValue::Str(slot))) =
            (value.field("actor"), value.field("slot"))
        else {
            return;
        };
        if world.net_entity(actor) == Some(*issuer)
            && world
                .get::<Hands>(actor)
                .is_some_and(|hands| hands.active_slot() != slot.as_ref())
            && check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_ok()
            && select_active_hand(world, actor, slot).is_ok()
        {
            world.dirty::<Hands>(actor);
        }
    });
}
