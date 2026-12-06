//! Bound activation of an edible item in the current character's active hand.

use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, active_hand_item, check_actor_action,
};
use crucible_items::Item;
use crucible_map::Transform;
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_substances::{Quantity, Solution, ingest_checked};

use crate::bound_input_owner;

#[derive(Default)]
struct FoodPortion;
impl Component for FoodPortion {}

fn held_food_identity(world: &World, actor: EntityUid, food: EntityUid) -> Option<(u64, u64)> {
    if world.terminating_or_deleted(food)
        || !world.has::<FoodPortion>(food)
        || active_hand_item(world, actor) != Ok(Some(food))
        || world.get::<Transform>(food)?.parent() != Some(actor)
    {
        return None;
    }
    let item = world.get::<Item>(food)?;
    Some((item.identity(), item.location_revision()))
}

fn eat(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
    bite: Quantity,
) -> Option<()> {
    let origin = input.origin?;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let food = active_hand_item(world, actor).ok().flatten()?;
    let identity = held_food_identity(world, actor, food)?;
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    let taken = ingest_checked(world, actor, food, bite, |world| {
        bound_input_owner(world, actor, origin) == Some(&user)
            && held_food_identity(world, actor, food) == Some(identity)
    })
    .ok()?;
    if !taken.is_empty()
        && world
            .get::<Solution>(food)
            .is_some_and(|meal| meal.volume().raw() == 0)
    {
        world.queue_delete(food);
        world.dirty::<Hands>(actor);
    }
    Some(())
}

struct HeldPortion(Quantity);

impl System for HeldPortion {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let bite = self.0;
        init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
            if input.function.as_ref() == "ActivateItemInHand" && input.state == ButtonState::Down {
                let _ = eat(world, actor, input, bite);
            }
        });
    }
}

/// Registers a prototype marker and the quantity consumed per accepted bite.
pub fn register(ctx: &mut RegisterContext<'_>, component: &'static str, bite: Quantity) {
    ctx.component(ComponentSpec::<FoodPortion>::new(component).from_default())
        .system(HeldPortion(bite));
}
