//! Observation of environment state transitions after an authoritative update.

use crucible_ecs::{Component, System, SystemInit};
use crucible_environment::{ExposureChanged, GasSample, sample_entity};
use crucible_ext::{ComponentSpec, RegisterContext};

#[derive(Default)]
pub struct TestExposureProbe(pub Vec<(ExposureChanged, GasSample)>);

impl Component for TestExposureProbe {}

struct WatchExposure;

impl System for WatchExposure {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<TestExposureProbe, ExposureChanged, _>(|world, actor, event| {
            let sample = sample_entity(world, actor);
            world
                .get_mut::<TestExposureProbe>(actor)
                .unwrap()
                .0
                .push((*event, sample));
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<TestExposureProbe>::new("TestExposureProbe").from_default())
        .system(WatchExposure);
}
