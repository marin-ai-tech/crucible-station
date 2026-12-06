//! Observation of Crafting results and the server policy of the test recipe.

use crucible_crafting::{
    ConstructionFinished, CraftingError, MachineOrderFinished, RecipeUnlockRequested,
};
use crucible_ecs::{Cancellable, Component, ComponentStartup, EntityUid, System, SystemInit};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{ACTION_INTERACT, ActionEligibility, ActionStage, Hands};

#[derive(Default)]
pub struct CraftingProbe {
    pub allow_for: Option<EntityUid>,
    pub deny_finish_for: Option<EntityUid>,
    pub fail_after_outputs: Option<u32>,
    pub construction: Vec<Result<EntityUid, CraftingError>>,
    pub orders: Vec<MachineOrderFinished>,
}

#[derive(Default)]
struct TestCraftingOutput;

impl Component for TestCraftingOutput {}

struct ObserveCrafting;

impl System for ObserveCrafting {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, ActionEligibility, _>(|world, actor, request| {
            if request.action() == ACTION_INTERACT
                && request.stage() == ActionStage::Finish
                && world.resource::<CraftingProbe>().unwrap().deny_finish_for == Some(actor)
            {
                request.cancel();
            }
        });
        init.subscribe_broadcast::<RecipeUnlockRequested, _>(|world, request| {
            let probe = world.resource::<CraftingProbe>().unwrap();
            if request.policy() == Some("test") && probe.allow_for == Some(request.actor) {
                request.allow();
            }
        });
        init.subscribe_broadcast::<ConstructionFinished, _>(|world, event| {
            world
                .resource_mut::<CraftingProbe>()
                .unwrap()
                .construction
                .push(event.result.clone());
        });
        init.subscribe_broadcast::<MachineOrderFinished, _>(|world, event| {
            world
                .resource_mut::<CraftingProbe>()
                .unwrap()
                .orders
                .push(event.clone());
        });
        init.subscribe::<TestCraftingOutput, ComponentStartup, _>(|world, output, _| {
            let probe = world.resource_mut::<CraftingProbe>().unwrap();
            match probe.fail_after_outputs {
                Some(0) => {
                    world.queue_delete(output);
                }
                Some(left) => {
                    probe.fail_after_outputs = Some(left - 1);
                }
                None => {}
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<TestCraftingOutput>::new("TestCraftingOutput").from_default())
        .resource(CraftingProbe::default())
        .system(ObserveCrafting);
}
