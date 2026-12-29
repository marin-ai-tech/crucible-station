//! An opt-in powered pump with one exact, floor-mounted vessel socket.

use crate::{FixedPowerSource, PowerLoad, is_load_powered_with_fixed_feeder};
use crucible_access::{AccessReader, check_worn_access};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_environment::{GasVessel, VesselFillTransfer, queue_vessel_fill};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::{Item, item_location};
use crucible_loop::{CurrentRoundPhase, RoundPhase, TickPhase};
use crucible_map::{MapGrid, Transform, Vec2, get_tile};
use crucible_replication::{ButtonState, InputCommandReceived};

use crucible_roles::{bound_input_owner as bound_owner, bound_pickup::requires_bound_input};

#[derive(Clone, Copy, PartialEq)]
struct Dock {
    item: u64,
    revision: u64,
    position: Vec2,
}

#[derive(Clone, Copy, PartialEq)]
pub struct GasPump {
    request: VesselFillTransfer,
    feeder: EntityUid,
    round: u32,
    dock: Option<Dock>,
}

impl Component for GasPump {}

impl GasPump {
    pub fn enabled(&self) -> bool {
        self.dock.is_some()
    }

    /// The cell it pumps from and the vessel it fills.
    pub fn request(&self) -> VesselFillTransfer {
        self.request
    }
}

fn current_round(world: &World) -> Option<u32> {
    world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
}

fn has_feeder(world: &World, request: VesselFillTransfer, feeder: EntityUid) -> bool {
    feeder != request.pump
        && feeder != request.vessel
        && !world.terminating_or_deleted(feeder)
        && world
            .get::<Transform>(feeder)
            .is_some_and(|pose| pose.anchored() && pose.parent() == Some(request.inlet.grid))
        && world
            .get::<FixedPowerSource>(feeder)
            .zip(world.get::<PowerLoad>(request.pump))
            .is_some_and(|(source, load)| {
                source.layer == load.layer && load.minimum > 0 && load.requested >= load.minimum
            })
}

fn docking(world: &World, request: VesselFillTransfer) -> Option<Dock> {
    let pose = world.get::<Transform>(request.vessel)?;
    let item = world.get::<Item>(request.vessel)?;
    let at = pose.local_position();
    let map = world.get::<Transform>(request.pump)?.map_uid()?;
    let grid = request.inlet.grid;
    (pose.map_uid() == Some(map)
        && pose.parent() == Some(grid)
        && pose.grid_uid() == Some(grid)
        && !pose.anchored()
        && at.x.is_finite()
        && at.y.is_finite()
        && MapGrid::tile_indices(at) == request.inlet.indices
        && !get_tile(world, grid, request.inlet.indices)?.is_empty()
        && requires_bound_input(world, request.vessel)
        && world.has::<GasVessel>(request.vessel)
        && item_location(world, request.vessel).is_none()
        && !world.terminating_or_deleted(request.vessel))
    .then_some(Dock {
        item: item.identity(),
        revision: item.location_revision(),
        position: at,
    })
}

/// Install an off-by-default pump. The configured vessel is portable and
/// must be on the pump's floor tile when an operator starts the pump.
pub fn install_gas_pump(world: &mut World, request: VesselFillTransfer, feeder: EntityUid) -> bool {
    let Some(round) = current_round(world) else {
        return false;
    };
    if !world.has::<AccessReader>(request.pump)
        || !world.has::<Item>(request.vessel)
        || !requires_bound_input(world, request.vessel)
        || !request.is_configured(world)
        || !has_feeder(world, request, feeder)
    {
        return false;
    }
    world
        .add_component(
            request.pump,
            GasPump {
                request,
                feeder,
                round,
                dock: None,
            },
        )
        .is_ok()
}

fn allowed(world: &World, request: &VesselFillTransfer) -> bool {
    world.get::<GasPump>(request.pump).is_some_and(|pump| {
        pump.request == *request
            && pump.dock.is_some()
            && docking(world, *request) == pump.dock
            && current_round(world) == Some(pump.round)
            && world.has::<AccessReader>(request.pump)
            && has_feeder(world, *request, pump.feeder)
            && is_load_powered_with_fixed_feeder(world, request.pump, pump.feeder)
    })
}

/// Whether a pump of this round has the power it needs from its own feeder, running or not.
pub fn gas_pump_powered(world: &World, pump: EntityUid) -> bool {
    world.get::<GasPump>(pump).is_some_and(|control| {
        current_round(world) == Some(control.round)
            && has_feeder(world, control.request, control.feeder)
            && is_load_powered_with_fixed_feeder(world, pump, control.feeder)
    })
}

/// Whether the pump's vessel stands on its socket now, ready to be filled.
pub fn gas_pump_docked(world: &World, pump: EntityUid) -> bool {
    world
        .get::<GasPump>(pump)
        .is_some_and(|control| docking(world, control.request).is_some())
}

/// Starts or stops a pump of this round for a controller that already checked the user, such
/// as the gas line window. Starting needs the vessel on the socket. False when it cannot.
pub fn set_gas_pump(world: &mut World, pump: EntityUid, on: bool) -> bool {
    let round = current_round(world);
    let Some(control) = world
        .get::<GasPump>(pump)
        .copied()
        .filter(|control| round == Some(control.round))
    else {
        return false;
    };
    let dock = if on {
        match docking(world, control.request) {
            Some(dock) => Some(dock),
            None => return false,
        }
    } else {
        None
    };
    world.get_mut::<GasPump>(pump).expect("pump").dock = dock;
    true
}

fn control(world: &World, actor: EntityUid, device: EntityUid) -> Option<(GasPump, Option<Dock>)> {
    let pump = *world.get::<GasPump>(device)?;
    let dock = docking(world, pump.request);
    (current_round(world) == Some(pump.round)
        && pump.request.is_configured(world)
        && has_feeder(world, pump.request, pump.feeder)
        && world.get::<Transform>(actor)?.grid_uid() == Some(pump.request.inlet.grid)
        && active_hand_item(world, actor) == Ok(None)
        && (pump.enabled() || dock.is_some()))
    .then_some((pump, dock))
}

fn toggle(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let target = world.entity_by_net(input.target?)?;
    let (before, dock) = control(world, actor, target)?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: 1.5,
    };
    check_hand_interaction(world, request).ok()?;
    if bound_owner(world, actor, origin) != Some(&user)
        || control(world, actor, target) != Some((before, dock))
        || !check_worn_access(world, actor, target)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    world.get_mut::<GasPump>(target)?.dock = if before.enabled() { None } else { dock };
    Some(())
}

struct GasPumpInput;

impl System for GasPumpInput {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = toggle(world, actor, input);
            }
        });
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, component: &'static str, phase: &'static str) {
    ctx.component(ComponentSpec::<GasPump>::new(component))
        .system(GasPumpInput)
        .tick_phase(TickPhase::Input, phase, |world, _| {
            for entity in world.query::<GasPump>().into_snapshot() {
                let pump = *world.get::<GasPump>(entity).unwrap();
                if !pump.enabled() {
                    continue;
                }
                if current_round(world) != Some(pump.round)
                    || docking(world, pump.request) != pump.dock
                {
                    world.get_mut::<GasPump>(entity).unwrap().dock = None;
                    continue;
                }
                queue_vessel_fill(world, pump.request, allowed);
            }
        });
}
