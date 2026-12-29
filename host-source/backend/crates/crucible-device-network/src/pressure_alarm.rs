//! Opt-in close signal from a committed pressure difference at an existing seal.

use std::sync::Arc;

use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, Tick, World};
use crucible_environment::{CellKey, EdgeSealPressureCommitted, owns_edge_seal};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_loop::RoundRestartCleanup;

use crate::door_close_sink::{INPUT, anchor_cell, is_live_close_sink, wire_close_output_guarded};
use crate::ecs_bridge::{enqueue_signal_guarded, has_only_link, port_direction};
use crate::{BridgeError, Direction, unregister_port};

pub const PRESSURE_ALARM_OUTPUT: &str = "pressure-close";

#[derive(Clone, Copy)]
struct Route {
    cells: [CellKey; 2],
    target: EntityUid,
    door_cell: CellKey,
    epoch: u64,
}

impl Route {
    fn live(self, world: &World, owner: EntityUid) -> bool {
        let [a, b] = self.cells;
        world
            .resource::<AlarmEpoch>()
            .is_some_and(|epoch| epoch.0 == self.epoch)
            && owns_edge_seal(world, owner, a, b)
            && is_live_close_sink(world, self.target)
            && anchor_cell(world, self.target) == Some(self.door_cell)
            && port_direction(world, self.target, INPUT) == Some(Direction::Input)
    }
}

pub struct DevicePressureAlarm {
    identity: Arc<()>,
    route: Route,
    limit_kpa: f64,
    active: bool,
    latched: bool,
    last: Option<Tick>,
}

impl Component for DevicePressureAlarm {}

#[derive(Default)]
struct AlarmEpoch(u64);

/// Installs one pressure source on a live seal and wires it to one existing
/// close sink on the same grid. This operation does not alter gas topology.
pub fn install_pressure_alarm(
    world: &mut World,
    owner: EntityUid,
    [a, b]: [CellKey; 2],
    target: EntityUid,
    limit_kpa: f64,
) -> Result<(), BridgeError> {
    if !limit_kpa.is_finite() || limit_kpa <= 0.0 || owner == target {
        return Err(BridgeError::Component(
            "invalid pressure alarm scope or limit".into(),
        ));
    }
    if world.has::<DevicePressureAlarm>(owner) {
        return Err(BridgeError::Component(
            "pressure alarm already installed".into(),
        ));
    }
    let door_cell = anchor_cell(world, target)
        .filter(|cell| cell.grid == a.grid)
        .ok_or(BridgeError::EntityUnavailable)?;
    let epoch = world
        .resource::<AlarmEpoch>()
        .ok_or(BridgeError::ModuleUnavailable)?
        .0;
    let route = Route {
        cells: [a.min(b), a.max(b)],
        target,
        door_cell,
        epoch,
    };
    if !route.live(world, owner) {
        return Err(BridgeError::EntityUnavailable);
    }
    let identity = Arc::new(());
    world
        .add_component(
            owner,
            DevicePressureAlarm {
                identity: Arc::clone(&identity),
                route,
                limit_kpa,
                active: false,
                latched: false,
                last: None,
            },
        )
        .map_err(|error| BridgeError::Component(error.to_string()))?;
    let still_ours = |world: &World, uid: EntityUid| {
        world
            .get::<DevicePressureAlarm>(uid)
            .is_some_and(|alarm| Arc::ptr_eq(&alarm.identity, &identity) && !alarm.active)
    };
    let connected =
        wire_close_output_guarded(world, owner, PRESSURE_ALARM_OUTPUT, target, |world, uid| {
            still_ours(world, uid) && route.live(world, uid)
        });
    if let Err(error) = connected {
        if still_ours(world, owner) {
            world.remove_component::<DevicePressureAlarm>(owner);
        }
        return Err(error);
    }
    world
        .get_mut::<DevicePressureAlarm>(owner)
        .expect("guarded marker")
        .active = true;
    Ok(())
}

/// The two cells of the seal a live pressure alarm on `owner` watches. Read-only.
pub(crate) fn watched_cells(world: &World, owner: EntityUid) -> Option<[CellKey; 2]> {
    world
        .get::<DevicePressureAlarm>(owner)
        .filter(|alarm| alarm.active)
        .map(|alarm| alarm.route.cells)
}

/// The alarm on `owner` has latched: the last committed difference on its seal was above its
/// limit and the close signal was queued. Read-only.
pub fn pressure_alarm_latched(world: &World, owner: EntityUid) -> bool {
    world
        .get::<DevicePressureAlarm>(owner)
        .is_some_and(|alarm| alarm.active && alarm.latched)
}

fn observe(world: &mut World, owner: EntityUid, reading: &EdgeSealPressureCommitted) {
    let Some(alarm) = world.get::<DevicePressureAlarm>(owner) else {
        return;
    };
    if !alarm.active
        || reading.owner() != owner
        || reading.cells() != alarm.route.cells
        || reading.tick() != world.current_tick()
        || alarm.last.is_some_and(|last| last >= reading.tick())
        || !alarm.route.live(world, owner)
    {
        return;
    }
    let above = reading.difference_kpa() > alarm.limit_kpa;
    let target = alarm.route.target;
    let mut latched = above && alarm.latched;
    if above && !latched && has_only_link(world, owner, PRESSURE_ALARM_OUTPUT, target, INPUT) {
        latched = enqueue_signal_guarded(
            world,
            owner,
            PRESSURE_ALARM_OUTPUT,
            &[1],
            Some(allows_close_delivery),
        )
        .is_ok();
    }
    let alarm = world
        .get_mut::<DevicePressureAlarm>(owner)
        .expect("alarm remained live");
    alarm.last = Some(reading.tick());
    alarm.latched = latched;
}

fn allows_close_delivery(world: &World, source: EntityUid, target: EntityUid) -> bool {
    world
        .get::<DevicePressureAlarm>(source)
        .is_some_and(|alarm| {
            alarm.active
                && alarm.latched
                && alarm.route.target == target
                && alarm.route.live(world, source)
                && has_only_link(world, source, PRESSURE_ALARM_OUTPUT, target, INPUT)
        })
}

struct PressureAlarmSystem;

impl System for PressureAlarmSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(AlarmEpoch::default());
        init.subscribe::<DevicePressureAlarm, EdgeSealPressureCommitted, _>(
            |world, owner, event| {
                observe(world, owner, event);
            },
        );
        init.subscribe::<DevicePressureAlarm, ComponentRemove, _>(|world, owner, _| {
            if world
                .get::<DevicePressureAlarm>(owner)
                .is_some_and(|alarm| {
                    alarm.active
                        && world
                            .resource::<AlarmEpoch>()
                            .is_some_and(|epoch| epoch.0 == alarm.route.epoch)
                })
            {
                let _ = unregister_port(world, owner, PRESSURE_ALARM_OUTPUT);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(epoch) = world.resource_mut::<AlarmEpoch>() {
                epoch.0 = epoch
                    .0
                    .checked_add(1)
                    .expect("pressure alarm epoch exhausted");
            }
        });
    }
}

/// Explicit opt-in; ordinary launchers do not install pressure alarms.
pub struct DevicePressureAlarmModule;

impl CoreModule for DevicePressureAlarmModule {
    fn id(&self) -> &'static str {
        "device-pressure-alarm"
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["device-door-close", "environment", "map"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(ComponentSpec::<DevicePressureAlarm>::new(
            "DevicePressureAlarm",
        ));
        ctx.system(PressureAlarmSystem);
    }
}
