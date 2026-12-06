//! An opt-in Station mixer on two mounted feeds and a physically powered chamber.

use crate::{FixedPowerSource, PowerLoad, is_load_powered_with_fixed_feeder};
use crucible_access::{AccessReader, check_worn_access};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_environment::{GasMixerTransfer, queue_gas_mixer_transfer};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase, TickPhase};
use crucible_map::Transform;
use crucible_replication::{ButtonState, InputCommandReceived};

use crucible_roles::bound_input_owner as bound_owner;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GasMixer {
    transfer: GasMixerTransfer,
    feeder: EntityUid,
    round: u32,
    enabled: bool,
}

impl Component for GasMixer {}

impl GasMixer {
    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

fn current_round(world: &World) -> Option<u32> {
    world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
}

fn has_feeder(world: &World, transfer: GasMixerTransfer, feeder: EntityUid) -> bool {
    feeder != transfer.mixer
        && transfer.feeds.iter().all(|feed| feed.owner != feeder)
        && !world.terminating_or_deleted(feeder)
        && world
            .get::<Transform>(feeder)
            .is_some_and(|pose| pose.anchored() && pose.parent() == Some(transfer.outlet.grid))
        && world
            .get::<FixedPowerSource>(feeder)
            .zip(world.get::<PowerLoad>(transfer.mixer))
            .is_some_and(|(source, load)| {
                source.layer == load.layer && load.minimum > 0 && load.requested >= load.minimum
            })
}

/// Binds existing authored endpoints, access reader and feeder. The mixer starts off.
pub fn install_gas_mixer(world: &mut World, transfer: GasMixerTransfer, feeder: EntityUid) -> bool {
    let Some(round) = current_round(world) else {
        return false;
    };
    if !world.has::<AccessReader>(transfer.mixer)
        || !transfer.is_configured(world)
        || !has_feeder(world, transfer, feeder)
    {
        return false;
    }
    world
        .add_component(
            transfer.mixer,
            GasMixer {
                transfer,
                feeder,
                round,
                enabled: false,
            },
        )
        .is_ok()
}

fn allowed(world: &World, transfer: &GasMixerTransfer) -> bool {
    world.get::<GasMixer>(transfer.mixer).is_some_and(|mixer| {
        mixer.enabled
            && mixer.transfer == *transfer
            && current_round(world) == Some(mixer.round)
            && world.has::<AccessReader>(transfer.mixer)
            && has_feeder(world, *transfer, mixer.feeder)
            && is_load_powered_with_fixed_feeder(world, transfer.mixer, mixer.feeder)
    })
}

fn control(world: &World, actor: EntityUid, device: EntityUid) -> Option<GasMixer> {
    let mixer = *world.get::<GasMixer>(device)?;
    (current_round(world) == Some(mixer.round)
        && mixer.transfer.is_configured(world)
        && has_feeder(world, mixer.transfer, mixer.feeder)
        && world.get::<Transform>(actor)?.grid_uid() == Some(mixer.transfer.outlet.grid)
        && active_hand_item(world, actor) == Ok(None))
    .then_some(mixer)
}

fn toggle(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let target = world.entity_by_net(input.target?)?;
    let before = control(world, actor, target)?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: 1.5,
    };
    check_hand_interaction(world, request).ok()?;
    if bound_owner(world, actor, origin) != Some(&user)
        || control(world, actor, target) != Some(before)
        || !check_worn_access(world, actor, target)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    world.get_mut::<GasMixer>(target)?.enabled = !before.enabled;
    Some(())
}

struct GasMixerInput;

impl System for GasMixerInput {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = toggle(world, actor, input);
            }
        });
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, component: &'static str, phase: &'static str) {
    ctx.component(ComponentSpec::<GasMixer>::new(component))
        .system(GasMixerInput)
        .tick_phase(TickPhase::Input, phase, |world, _| {
            // The extension phase sees both the new input and the current allocation.
            for entity in world.query::<GasMixer>().into_snapshot() {
                let transfer = world.get::<GasMixer>(entity).unwrap().transfer;
                queue_gas_mixer_transfer(world, transfer, allowed);
            }
        });
}
