//! Configured, power-gated supply and exhaust controls.

use crate::{FixedPowerSource, PowerGridReady, PowerLoad, is_load_powered_with_fixed_feeder};
use crucible_access::{AccessReader, check_access};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_environment::{BulkGasTransfer, queue_bulk_gas_transfer};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::Transform;
use crucible_replication::{ButtonState, InputCommandReceived};

use crucible_roles::bound_input_owner;

#[derive(Clone, PartialEq, Eq)]
pub struct ReturnVent {
    transfer: BulkGasTransfer,
    feeder: EntityUid,
    round: u32,
    enabled: bool,
}

impl Component for ReturnVent {}

impl ReturnVent {
    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

/// An air alarm controls exhaust from its own monitored cell to a configured receiver.
#[derive(Clone, PartialEq, Eq)]
pub struct PanicAlarm {
    exhaust: BulkGasTransfer,
    feeder: EntityUid,
    round: u32,
    panic: bool,
}

impl Component for PanicAlarm {}

impl PanicAlarm {
    pub fn panic(&self) -> bool {
        self.panic
    }
}

fn current_round(world: &World) -> Option<u32> {
    world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
}

fn has_feeder(world: &World, transfer: &BulkGasTransfer, feeder: EntityUid) -> bool {
    !world.terminating_or_deleted(feeder)
        && world
            .get::<Transform>(feeder)
            .is_some_and(|pose| pose.anchored() && pose.parent() == Some(transfer.outlet.grid))
        && world
            .get::<FixedPowerSource>(feeder)
            .zip(world.get::<PowerLoad>(transfer.vent))
            .is_some_and(|(source, load)| source.layer == load.layer)
}

/// Install on existing authored devices and cells, initially off.
pub fn install_return_vent(
    world: &mut World,
    transfer: BulkGasTransfer,
    feeder: EntityUid,
) -> bool {
    let Some(round) = current_round(world) else {
        return false;
    };
    install_return_vent_for_round(world, transfer, feeder, round)
}

/// Binds the return vent to the round whose map is being prepared.
pub fn install_return_vent_for_round(
    world: &mut World,
    transfer: BulkGasTransfer,
    feeder: EntityUid,
    round: u32,
) -> bool {
    if feeder == transfer.vent
        || !transfer.is_configured(world)
        || !has_feeder(world, &transfer, feeder)
        || !world.has::<AccessReader>(transfer.vent)
        || world.has::<PanicAlarm>(transfer.vent)
    {
        return false;
    }
    world
        .add_component(
            transfer.vent,
            ReturnVent {
                transfer,
                feeder,
                round,
                enabled: false,
            },
        )
        .is_ok()
}

/// Install an explicit, initially inactive Panic mode. The exhaust inlet is
/// the alarm itself and the outlet is a separate mounted, powered device.
pub fn install_panic_alarm(world: &mut World, exhaust: BulkGasTransfer, feeder: EntityUid) -> bool {
    let Some(round) = current_round(world) else {
        return false;
    };
    if feeder == exhaust.vent
        || feeder == exhaust.supply
        || !exhaust.is_configured(world)
        || !has_feeder(world, &exhaust, feeder)
        || !world.has::<AccessReader>(exhaust.supply)
        || world.has::<ReturnVent>(exhaust.supply)
    {
        return false;
    }
    world
        .add_component(
            exhaust.supply,
            PanicAlarm {
                exhaust,
                feeder,
                round,
                panic: false,
            },
        )
        .is_ok()
}

fn allowed(world: &World, transfer: &BulkGasTransfer) -> bool {
    world.get::<ReturnVent>(transfer.vent).is_some_and(|vent| {
        vent.enabled
            && current_round(world) == Some(vent.round)
            && &vent.transfer == transfer
            && world.has::<AccessReader>(transfer.vent)
            && is_load_powered_with_fixed_feeder(world, transfer.vent, vent.feeder)
    })
}

fn panic_exhaust_allowed(world: &World, transfer: &BulkGasTransfer) -> bool {
    world
        .get::<PanicAlarm>(transfer.supply)
        .is_some_and(|alarm| {
            alarm.panic
                && current_round(world) == Some(alarm.round)
                && &alarm.exhaust == transfer
                && world.has::<AccessReader>(transfer.supply)
                && is_load_powered_with_fixed_feeder(world, transfer.vent, alarm.feeder)
        })
}

fn capture(world: &World, actor: EntityUid, device: EntityUid) -> Option<ReturnVent> {
    let vent = world.get::<ReturnVent>(device)?;
    (current_round(world) == Some(vent.round)
        && vent.transfer.is_configured(world)
        && has_feeder(world, &vent.transfer, vent.feeder)
        && world.get::<Transform>(actor)?.grid_uid() == Some(vent.transfer.outlet.grid)
        && active_hand_item(world, actor) == Ok(None))
    .then(|| vent.clone())
}

fn toggle(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let target = input
        .target
        .and_then(|entity| world.entity_by_net(entity))?;
    let previous = capture(world, actor, target)?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: 1.5,
    };
    check_hand_interaction(world, request).ok()?;
    if !check_access(world, actor, target)
        || bound_input_owner(world, actor, origin) != Some(&user)
        || capture(world, actor, target).as_ref() != Some(&previous)
        || check_hand_interaction(world, request).is_err()
    {
        return None;
    }
    world.get_mut::<ReturnVent>(target)?.enabled = !previous.enabled;
    Some(())
}

fn capture_alarm(world: &World, actor: EntityUid, target: EntityUid) -> Option<PanicAlarm> {
    let alarm = world.get::<PanicAlarm>(target)?;
    (current_round(world) == Some(alarm.round)
        && alarm.exhaust.is_configured(world)
        && has_feeder(world, &alarm.exhaust, alarm.feeder)
        && world.get::<Transform>(actor)?.grid_uid() == Some(alarm.exhaust.inlet.grid)
        && active_hand_item(world, actor) == Ok(None))
    .then(|| alarm.clone())
}

fn toggle_panic(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let target = world.entity_by_net(input.target?)?;
    let previous = capture_alarm(world, actor, target)?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: 1.5,
    };
    check_hand_interaction(world, request).ok()?;
    if !check_access(world, actor, target)
        || bound_input_owner(world, actor, origin) != Some(&user)
        || capture_alarm(world, actor, target).as_ref() != Some(&previous)
        || check_hand_interaction(world, request).is_err()
    {
        return None;
    }
    world.get_mut::<PanicAlarm>(target)?.panic = !previous.panic;
    Some(())
}

struct ReturnVentSystem;

impl System for ReturnVentSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = toggle(world, actor, input);
                let _ = toggle_panic(world, actor, input);
            }
        });
        init.subscribe_broadcast::<PowerGridReady, _>(|world, _| {
            for entity in world.query::<ReturnVent>().into_snapshot() {
                let vent = world.get::<ReturnVent>(entity).expect("scoped vent");
                if allowed(world, &vent.transfer) {
                    queue_bulk_gas_transfer(world, vent.transfer.clone(), allowed);
                }
            }
            for entity in world.query::<PanicAlarm>().into_snapshot() {
                let alarm = world
                    .get::<PanicAlarm>(entity)
                    .expect("configured panic alarm");
                if panic_exhaust_allowed(world, &alarm.exhaust) {
                    queue_bulk_gas_transfer(world, alarm.exhaust.clone(), panic_exhaust_allowed);
                }
            }
        });
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, return_vent: &str, panic_alarm: &str) {
    ctx.component(ComponentSpec::<ReturnVent>::new(return_vent))
        .component(ComponentSpec::<PanicAlarm>::new(panic_alarm))
        .system(ReturnVentSystem);
}
