//! One explicit device close route from a committed fire start.

use std::sync::Arc;

use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, Tick, World};
use crucible_environment::{
    CellKey, FireCommitted, FireScopeId, FireTransition, owns_fire_observer,
};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_loop::RoundRestartCleanup;

use crate::door_close_sink::{INPUT, anchor_cell, is_live_close_sink, wire_close_output_guarded};
use crate::ecs_bridge::{enqueue_signal_guarded, has_only_link, port_direction};
use crate::{BridgeError, Direction, unregister_port};

pub const FIRE_ALARM_OUTPUT: &str = "fire-close";

#[derive(Default)]
struct FireAlarmEpoch(u64);

#[derive(Clone, Copy)]
struct Route {
    scope: FireScopeId,
    target: EntityUid,
    door_cell: CellKey,
    epoch: u64,
}

impl Route {
    fn live(self, world: &World, observer: EntityUid) -> bool {
        self.current_epoch(world)
            && owns_fire_observer(world, self.scope, observer)
            && is_live_close_sink(world, self.target)
            && anchor_cell(world, self.target) == Some(self.door_cell)
            && port_direction(world, self.target, INPUT) == Some(Direction::Input)
    }

    fn current_epoch(self, world: &World) -> bool {
        world
            .resource::<FireAlarmEpoch>()
            .is_some_and(|epoch| epoch.0 == self.epoch)
    }

    fn single_link(self, world: &World, observer: EntityUid) -> bool {
        has_only_link(world, observer, FIRE_ALARM_OUTPUT, self.target, INPUT)
    }
}

/// Marker for one installed fire-to-close route.
pub struct DeviceFireAlarm {
    identity: Arc<()>,
    route: Route,
    active: bool,
    last_start: Option<Tick>,
    queued_at: Option<Tick>,
}

impl Component for DeviceFireAlarm {}

/// Bind the registered fire observer to one existing anchored close input on its grid.
pub fn install_fire_alarm(
    world: &mut World,
    observer: EntityUid,
    scope: FireScopeId,
    target: EntityUid,
) -> Result<(), BridgeError> {
    if observer == target || world.has::<DeviceFireAlarm>(observer) {
        return Err(BridgeError::Component(
            "invalid or already installed fire alarm".into(),
        ));
    }
    let observer_cell = anchor_cell(world, observer).ok_or(BridgeError::EntityUnavailable)?;
    let door_cell = anchor_cell(world, target)
        .filter(|cell| cell.grid == observer_cell.grid)
        .ok_or(BridgeError::EntityUnavailable)?;
    let epoch = world
        .resource::<FireAlarmEpoch>()
        .ok_or(BridgeError::ModuleUnavailable)?
        .0;
    let route = Route {
        scope,
        target,
        door_cell,
        epoch,
    };
    if !route.live(world, observer) {
        return Err(BridgeError::EntityUnavailable);
    }
    let identity = Arc::new(());
    world
        .add_component(
            observer,
            DeviceFireAlarm {
                identity: Arc::clone(&identity),
                route,
                active: false,
                last_start: None,
                queued_at: None,
            },
        )
        .map_err(|error| BridgeError::Component(error.to_string()))?;

    let still_ours = |world: &World, uid| {
        world
            .get::<DeviceFireAlarm>(uid)
            .is_some_and(|alarm| Arc::ptr_eq(&alarm.identity, &identity) && !alarm.active)
    };
    let wired =
        wire_close_output_guarded(world, observer, FIRE_ALARM_OUTPUT, target, |world, uid| {
            still_ours(world, uid) && route.live(world, uid)
        });
    if let Err(error) = wired {
        if still_ours(world, observer) {
            world.remove_component::<DeviceFireAlarm>(observer);
        }
        return Err(error);
    }
    world
        .get_mut::<DeviceFireAlarm>(observer)
        .expect("guarded marker")
        .active = true;
    Ok(())
}

fn observe(world: &mut World, observer: EntityUid, fire: &FireCommitted) {
    let Some(alarm) = world.get::<DeviceFireAlarm>(observer) else {
        return;
    };
    let tick = fire.tick();
    if !alarm.active
        || !matches!(fire.transition(), FireTransition::Started { batches, .. } if *batches > 0)
        || fire.scope() != alarm.route.scope
        || fire.observer() != observer
        || alarm.last_start.is_some_and(|prior| prior >= tick)
        || !fire.is_current(world)
        || !alarm.route.live(world, observer)
    {
        return;
    }
    let queued = alarm.route.single_link(world, observer)
        && enqueue_signal_guarded(
            world,
            observer,
            FIRE_ALARM_OUTPUT,
            &[1],
            Some(allows_delivery),
        )
        .is_ok_and(|recipients| recipients == 1);
    let alarm = world
        .get_mut::<DeviceFireAlarm>(observer)
        .expect("alarm remained live");
    alarm.last_start = Some(tick);
    alarm.queued_at = queued.then_some(tick);
}

fn allows_delivery(world: &World, observer: EntityUid, target: EntityUid) -> bool {
    let current = world.current_tick().0;
    world.get::<DeviceFireAlarm>(observer).is_some_and(|alarm| {
        alarm.active
            && alarm.route.target == target
            && alarm.queued_at.and_then(|tick| tick.0.checked_add(1)) == Some(current)
            && alarm.route.live(world, observer)
            && alarm.route.single_link(world, observer)
    })
}

struct FireAlarmSystem;

impl System for FireAlarmSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(FireAlarmEpoch::default());
        init.subscribe::<DeviceFireAlarm, FireCommitted, _>(|world, observer, event| {
            observe(world, observer, event)
        });
        init.subscribe::<DeviceFireAlarm, ComponentRemove, _>(|world, observer, _| {
            if world
                .get::<DeviceFireAlarm>(observer)
                .is_some_and(|alarm| alarm.active && alarm.route.current_epoch(world))
            {
                let _ = unregister_port(world, observer, FIRE_ALARM_OUTPUT);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(epoch) = world.resource_mut::<FireAlarmEpoch>() {
                epoch.0 = epoch.0.checked_add(1).expect("fire alarm epoch exhausted");
            }
        });
    }
}

/// Optional server module. Each observer, scope and close sink must be installed explicitly.
pub struct DeviceFireAlarmModule;

impl CoreModule for DeviceFireAlarmModule {
    fn id(&self) -> &'static str {
        "device-fire-alarm"
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["device-door-close", "environment", "map"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(ComponentSpec::<DeviceFireAlarm>::new("DeviceFireAlarm"));
        ctx.system(FireAlarmSystem);
    }
}
