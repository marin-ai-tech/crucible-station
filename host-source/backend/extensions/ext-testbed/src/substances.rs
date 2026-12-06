//! Observation of authoritative state after substance events on the Testbed.

use crucible_ecs::{Component, EntityUid, System, SystemInit};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_substances::{
    MetabolismStageApplied, Mixture, NeedChanged, ReactionCommitted, Solution,
};

#[derive(Default)]
pub struct TestSubstanceProbe {
    pub source: Option<EntityUid>,
    pub reactions: Vec<ObservedReaction>,
    pub stages: Vec<MetabolismStageApplied>,
    pub needs: Vec<NeedChanged>,
}

impl Component for TestSubstanceProbe {}

pub struct ObservedReaction {
    pub event: ReactionCommitted,
    pub source: Option<Mixture>,
    pub destination: Mixture,
}

struct ObserveSubstances;

impl System for ObserveSubstances {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<TestSubstanceProbe, ReactionCommitted, _>(|world, vessel, event| {
            let source = world
                .get::<TestSubstanceProbe>(vessel)
                .unwrap()
                .source
                .and_then(|source| world.get::<Solution>(source))
                .map(|solution| solution.contents().clone());
            let destination = world.get::<Solution>(vessel).unwrap().contents().clone();
            let state = world.get_mut::<TestSubstanceProbe>(vessel).unwrap();
            state.reactions.push(ObservedReaction {
                event: event.clone(),
                source,
                destination,
            });
        });
        init.subscribe::<TestSubstanceProbe, MetabolismStageApplied, _>(|world, actor, event| {
            world
                .get_mut::<TestSubstanceProbe>(actor)
                .unwrap()
                .stages
                .push(event.clone());
        });
        init.subscribe::<TestSubstanceProbe, NeedChanged, _>(|world, actor, event| {
            world
                .get_mut::<TestSubstanceProbe>(actor)
                .unwrap()
                .needs
                .push(event.clone());
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<TestSubstanceProbe>::new("TestSubstanceProbe").from_default())
        .system(ObserveSubstances);
}
