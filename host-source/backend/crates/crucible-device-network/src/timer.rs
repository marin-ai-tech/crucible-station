//! Optional original one-shot signal timer; no client protocol or preset is implied.
use std::num::NonZeroU32;

use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentData, ComponentSpec, CoreModule, FieldError, RegisterContext};
use crucible_loop::{RoundRestartCleanup, TimerId, Timers};
use crucible_proto::{FieldType, PrototypeSet};

use crate::ecs_bridge::{network_revision, register_port_pair};
use crate::{BridgeError, DeviceSignal, enqueue_signal, unregister_port};

const INPUT: &str = "trigger";
const OUTPUT: &str = "out";
const MAX_DELAY: u32 = 3600;

/// Prototype data only: it does not create ports until explicitly activated.
pub struct DeviceTimerDefinition {
    delay: NonZeroU32,
}
impl Component for DeviceTimerDefinition {}
impl DeviceTimerDefinition {
    pub fn delay_ticks(&self) -> NonZeroU32 {
        self.delay
    }
}

fn read_timer_definition(data: &ComponentData<'_>) -> Result<DeviceTimerDefinition, FieldError> {
    let delay = data
        .int("delayTicks")?
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value <= MAX_DELAY)
        .and_then(NonZeroU32::new)
        .ok_or_else(|| FieldError {
            component: data.component().to_owned(),
            field: "delayTicks".into(),
            pos: data.get("delayTicks").map(|node| node.pos),
            message: "delayTicks must be an integer between 1 and 3600".into(),
        })?;
    Ok(DeviceTimerDefinition { delay })
}

/// Active runtime state of an explicitly installed timer.
pub struct DeviceTimer {
    delay: NonZeroU32,
    generation: u64,
    pending: Option<TimerId>,
    ports_active: bool,
}
impl Component for DeviceTimer {}

/// Result of attempting to enqueue a due timer's output, not proof of delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimerResult {
    Enqueued { targets: usize },
    TopologyChanged,
    Rejected(BridgeError),
    ClockOverflow,
    GenerationExhausted,
}

/// Addressed to the timer entity after a due or rejected timer operation.
pub struct DeviceTimerOutcome {
    pub result: TimerResult,
}

#[derive(Default)]
struct TimerEnabled {
    last_generation: u64,
}

/// Separately enabled timer logic. No existing preset enables it implicitly.
pub struct DeviceTimerModule;
impl CoreModule for DeviceTimerModule {
    fn id(&self) -> &'static str {
        "device-timer"
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["device-network"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.resource(TimerEnabled::default());
        ctx.component(ComponentSpec::<DeviceTimer>::new("DeviceTimer"));
        ctx.component(
            ComponentSpec::<DeviceTimerDefinition>::new("DeviceTimerDefinition")
                .field("delayTicks", FieldType::Int)
                .from_prototype(read_timer_definition),
        );
        ctx.system(TimerSystem);
    }
    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        set.iter_kind("entity")
            .filter(|prototype| !prototype.is_abstract)
            .filter_map(|prototype| {
                prototype
                    .component("DeviceTimerDefinition")
                    .and_then(|component| {
                        read_timer_definition(&ComponentData::new(
                            "DeviceTimerDefinition",
                            &component.data,
                        ))
                        .err()
                        .map(|error| format!("{}: {}: {error}", prototype.file, prototype.id))
                    })
            })
            .collect()
    }
}

struct TimerSystem;
impl System for TimerSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<DeviceTimer, DeviceSignal, _>(|world, uid, signal| {
            if signal.port != INPUT {
                return;
            }
            match signal.payload.as_slice() {
                [1] => arm(world, uid),
                [0] => cancel(world, uid),
                _ => {}
            }
        });
        init.subscribe::<DeviceTimer, ComponentRemove, _>(|world, uid, _| {
            let ports_active = world
                .get::<DeviceTimer>(uid)
                .is_some_and(|timer| timer.ports_active);
            cancel(world, uid);
            if ports_active {
                let _ = unregister_port(world, uid, INPUT);
                let _ = unregister_port(world, uid, OUTPUT);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            let timers: Vec<_> = world
                .entities()
                .into_iter()
                .filter(|uid| world.has::<DeviceTimer>(*uid))
                .collect();
            for uid in timers {
                cancel(world, uid);
            }
        });
    }
}

/// Explicitly installs a timer on a live entity. No ports are created by prototype loading.
pub fn install_device_timer(
    world: &mut World,
    uid: EntityUid,
    delay: NonZeroU32,
) -> Result<(), BridgeError> {
    install_checked(world, uid, delay, false)
}

/// Explicitly activate a timer defined by loaded prototype data.
pub fn activate_device_timer(world: &mut World, uid: EntityUid) -> Result<(), BridgeError> {
    let delay = world
        .get::<DeviceTimerDefinition>(uid)
        .ok_or_else(|| BridgeError::Component("device timer definition missing".into()))?
        .delay;
    install_checked(world, uid, delay, true)
}

fn install_checked(
    world: &mut World,
    uid: EntityUid,
    delay: NonZeroU32,
    require_definition: bool,
) -> Result<(), BridgeError> {
    if world.resource::<TimerEnabled>().is_none() {
        return Err(BridgeError::ModuleUnavailable);
    }
    if delay.get() > MAX_DELAY {
        return Err(BridgeError::LimitExceeded);
    }
    if world.resource::<Timers>().is_none() {
        return Err(BridgeError::ModuleUnavailable);
    }
    if world.has::<DeviceTimer>(uid) {
        return Err(BridgeError::Component(
            "device timer already installed".into(),
        ));
    }
    let state = world
        .resource_mut::<TimerEnabled>()
        .expect("timer module checked");
    let generation = state
        .last_generation
        .checked_add(1)
        .ok_or_else(|| BridgeError::Component("timer generation exhausted".into()))?;
    state.last_generation = generation;
    world
        .add_component(
            uid,
            DeviceTimer {
                delay,
                generation,
                pending: None,
                ports_active: false,
            },
        )
        .map_err(|error| BridgeError::Component(error.to_string()))?;
    let ours = |world: &World, entity| {
        world
            .get::<DeviceTimer>(entity)
            .is_some_and(|timer| timer.generation == generation && !timer.ports_active)
            && (!require_definition
                || world
                    .get::<DeviceTimerDefinition>(entity)
                    .is_some_and(|definition| definition.delay == delay))
    };
    if world.terminating_or_deleted(uid) || !ours(world, uid) {
        if world
            .get::<DeviceTimer>(uid)
            .is_some_and(|timer| timer.generation == generation && !timer.ports_active)
        {
            world.remove_component::<DeviceTimer>(uid);
        }
        return Err(BridgeError::EntityUnavailable);
    }
    if let Err(error) = register_port_pair(world, uid, INPUT, OUTPUT, ours) {
        if world
            .get::<DeviceTimer>(uid)
            .is_some_and(|timer| timer.generation == generation && !timer.ports_active)
        {
            world.remove_component::<DeviceTimer>(uid);
        }
        return Err(error);
    }
    world
        .get_mut::<DeviceTimer>(uid)
        .expect("timer validated before atomic port commit")
        .ports_active = true;
    Ok(())
}

fn cancel(world: &mut World, uid: EntityUid) {
    let pending = world
        .get_mut::<DeviceTimer>(uid)
        .and_then(|timer| timer.pending.take());
    if let Some(id) = pending
        && let Some(timers) = world.resource_mut::<Timers>()
    {
        timers.cancel(id);
    }
}

fn report(world: &mut World, uid: EntityUid, result: TimerResult) {
    if !world.terminating_or_deleted(uid) && world.has::<DeviceTimer>(uid) {
        world.raise(uid, &mut DeviceTimerOutcome { result });
    }
}

fn arm(world: &mut World, uid: EntityUid) {
    let Some(timer) = world.get::<DeviceTimer>(uid) else {
        return;
    };
    if !timer.ports_active {
        return;
    }
    let Some(generation) = world
        .resource::<TimerEnabled>()
        .and_then(|state| state.last_generation.checked_add(1))
    else {
        report(world, uid, TimerResult::GenerationExhausted);
        return;
    };
    let Some(due) = world.current_tick().0.checked_add(timer.delay.get()) else {
        report(world, uid, TimerResult::ClockOverflow);
        return;
    };
    let Some(revision) = network_revision(world) else {
        report(
            world,
            uid,
            TimerResult::Rejected(BridgeError::ModuleUnavailable),
        );
        return;
    };
    cancel(world, uid);
    world
        .resource_mut::<TimerEnabled>()
        .expect("timer module")
        .last_generation = generation;
    let Some(timers) = world.resource_mut::<Timers>() else {
        report(
            world,
            uid,
            TimerResult::Rejected(BridgeError::ModuleUnavailable),
        );
        return;
    };
    let id = timers.schedule_at(Tick(due), move |world| {
        fire(world, uid, generation, revision)
    });
    if let Some(timer) = world.get_mut::<DeviceTimer>(uid) {
        timer.generation = generation;
        timer.pending = Some(id);
    } else if let Some(timers) = world.resource_mut::<Timers>() {
        timers.cancel(id);
    }
}

fn fire(world: &mut World, uid: EntityUid, generation: u64, revision: u64) {
    if world.terminating_or_deleted(uid) {
        return;
    }
    let Some(timer) = world.get_mut::<DeviceTimer>(uid) else {
        return;
    };
    if timer.generation != generation || timer.pending.take().is_none() {
        return;
    }
    let result = if network_revision(world) != Some(revision) {
        TimerResult::TopologyChanged
    } else {
        match enqueue_signal(world, uid, OUTPUT, &[1]) {
            Ok(targets) => TimerResult::Enqueued { targets },
            Err(error) => TimerResult::Rejected(error),
        }
    };
    report(world, uid, result);
}
