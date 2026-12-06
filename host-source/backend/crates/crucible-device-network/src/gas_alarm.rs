//! A manually wired alarm output backed by a committed gas reading.

use std::sync::Arc;

use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, World};
use crucible_environment::{CellKey, GasCellObserver, GasCellSampleCommitted};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};

use crate::binary_receiver::INPUT as RECEIVER_INPUT;
use crate::door_close_sink::anchor_cell;
use crate::ecs_bridge::{
    enqueue_signal_guarded, has_only_link, port_direction, register_output_guarded,
};
use crate::{BinarySignalReceiver, BridgeError, Direction, unregister_port};

pub const GAS_ALARM_OUTPUT: &str = "gas-alarm";

#[derive(Clone, Copy)]
struct Route {
    cell: CellKey,
    target: EntityUid,
    target_cell: CellKey,
}

impl Route {
    fn live(self, world: &World, source: EntityUid) -> bool {
        !world.terminating_or_deleted(source)
            && !world.terminating_or_deleted(self.target)
            && world.has::<GasCellObserver>(source)
            && anchor_cell(world, source) == Some(self.cell)
            && anchor_cell(world, self.target) == Some(self.target_cell)
            && world.has::<BinarySignalReceiver>(self.target)
            && port_direction(world, self.target, RECEIVER_INPUT) == Some(Direction::Input)
    }

    fn wired(self, world: &World, source: EntityUid) -> bool {
        self.live(world, source)
            && has_only_link(world, source, GAS_ALARM_OUTPUT, self.target, RECEIVER_INPUT)
    }
}

pub struct DeviceGasAlarm {
    identity: Arc<()>,
    route: Route,
    substance: String,
    threshold_quanta: u64,
    active: bool,
    queued: Option<GasCellSampleCommitted>,
}

impl Component for DeviceGasAlarm {}

/// Registers an opt-in output for an already installed gas observer and a
/// specific anchored binary receiver. Wiring is a separate ordinary action.
/// The alarm goes high at or above the threshold and clears below it.
pub fn install_gas_alarm(
    world: &mut World,
    source: EntityUid,
    cell: CellKey,
    substance: &str,
    threshold_quanta: u64,
    target: EntityUid,
) -> Result<(), BridgeError> {
    if threshold_quanta == 0 || substance.trim().is_empty() || source == target {
        return Err(BridgeError::Component(
            "invalid gas alarm threshold or scope".into(),
        ));
    }
    let target_cell = anchor_cell(world, target)
        .filter(|target_cell| target_cell.grid == cell.grid)
        .ok_or(BridgeError::EntityUnavailable)?;
    let route = Route {
        cell,
        target,
        target_cell,
    };
    if !route.live(world, source) {
        return Err(BridgeError::EntityUnavailable);
    }
    let identity = Arc::new(());
    world
        .add_component(
            source,
            DeviceGasAlarm {
                identity: Arc::clone(&identity),
                route,
                substance: substance.to_owned(),
                threshold_quanta,
                active: false,
                queued: None,
            },
        )
        .map_err(|error| BridgeError::Component(error.to_string()))?;
    let still_ours = |world: &World, entity| {
        world
            .get::<DeviceGasAlarm>(entity)
            .is_some_and(|alarm| Arc::ptr_eq(&alarm.identity, &identity) && !alarm.active)
    };
    if let Err(error) = register_output_guarded(world, source, GAS_ALARM_OUTPUT, |world, entity| {
        still_ours(world, entity) && route.live(world, entity)
    }) {
        if still_ours(world, source) {
            world.remove_component::<DeviceGasAlarm>(source);
        }
        return Err(error);
    }
    world
        .get_mut::<DeviceGasAlarm>(source)
        .expect("guarded alarm marker")
        .active = true;
    Ok(())
}

fn on_sample(world: &mut World, source: EntityUid, report: &GasCellSampleCommitted) {
    let Some(alarm) = world.get::<DeviceGasAlarm>(source) else {
        return;
    };
    if !alarm.active
        || report.observer() != source
        || report.cell() != alarm.route.cell
        || report.substance() != alarm.substance
        || !report.is_current(world)
        || !alarm.route.wired(world, source)
        || alarm
            .queued
            .as_ref()
            .is_some_and(|queued| queued.tick() >= report.tick())
    {
        return;
    }
    let desired = report.quantity_quanta() >= alarm.threshold_quanta;
    if world
        .get::<BinarySignalReceiver>(alarm.route.target)
        .is_none_or(|receiver| receiver.value() == desired)
    {
        return;
    }
    if enqueue_signal_guarded(
        world,
        source,
        GAS_ALARM_OUTPUT,
        &[u8::from(desired)],
        Some(can_deliver),
    ) == Ok(1)
    {
        world
            .get_mut::<DeviceGasAlarm>(source)
            .expect("live alarm")
            .queued = Some(report.clone());
    }
}

fn can_deliver(world: &World, source: EntityUid, target: EntityUid) -> bool {
    let Some(alarm) = world.get::<DeviceGasAlarm>(source) else {
        return false;
    };
    alarm.active
        && alarm.route.target == target
        && alarm.route.wired(world, source)
        && alarm.queued.as_ref().is_some_and(|report| {
            report.tick().0.checked_add(1) == Some(world.current_tick().0)
                && report.binding_is_live(world)
        })
}

struct GasAlarmSystem;

impl System for GasAlarmSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<DeviceGasAlarm, GasCellSampleCommitted, _>(|world, source, report| {
            on_sample(world, source, report);
        });
        init.subscribe::<DeviceGasAlarm, ComponentRemove, _>(|world, source, _| {
            if world
                .get::<DeviceGasAlarm>(source)
                .is_some_and(|alarm| alarm.active)
            {
                let _ = unregister_port(world, source, GAS_ALARM_OUTPUT);
            }
        });
    }
}

/// An optional gas-to-device adapter. No preset or map installs it by default.
pub struct DeviceGasAlarmModule;

impl CoreModule for DeviceGasAlarmModule {
    fn id(&self) -> &'static str {
        "device-gas-alarm"
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["device-network", "environment", "map"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(ComponentSpec::<DeviceGasAlarm>::new("DeviceGasAlarm"));
        ctx.system(GasAlarmSystem);
    }
}
