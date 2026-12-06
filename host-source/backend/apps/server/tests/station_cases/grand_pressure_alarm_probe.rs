//! Evidence observer for authoritative pressure commits and signal deliveries.

use crucible_device_network::DeviceSignal;
use crucible_ecs::{Component, System, SystemInit, Tick};
use crucible_environment::EdgeSealPressureCommitted;
use crucible_ext::{ComponentSpec, RegisterContext};

#[derive(Default)]
pub(crate) struct Observations {
    pub(crate) pressure: Option<(Tick, f64)>,
    pub(crate) signals: Vec<DeviceSignal>,
}

impl Component for Observations {}

struct AlarmProbe;

impl System for AlarmProbe {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Observations, EdgeSealPressureCommitted, _>(|world, owner, sample| {
            assert_eq!(sample.owner(), owner);
            assert_eq!(sample.tick(), world.current_tick());
            world.get_mut::<Observations>(owner).unwrap().pressure =
                Some((sample.tick(), sample.difference_kpa()));
        });
        init.subscribe::<Observations, DeviceSignal, _>(|world, target, signal| {
            world
                .get_mut::<Observations>(target)
                .unwrap()
                .signals
                .push(signal.clone());
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Observations>::new(
        "GrandPressureAlarmObservations",
    ))
    .system(AlarmProbe);
}
