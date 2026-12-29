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

    /// The feeds, the mixing chamber and its outlet limit.
    pub fn transfer(&self) -> GasMixerTransfer {
        self.transfer
    }
}

/// The lowest share, in percent, either feed of a tuned mixer keeps.
pub const MIXER_MIN_SHARE: u32 = 1;
/// The highest outlet limit a mixer may be tuned to, in kPa.
pub const MIXER_MAX_OUTLET_KPA: u32 = 4500;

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

/// Whether a mixer of this round has the power it needs from its own feeder, enabled or not.
pub fn gas_mixer_powered(world: &World, mixer: EntityUid) -> bool {
    world.get::<GasMixer>(mixer).is_some_and(|control| {
        current_round(world) == Some(control.round)
            && has_feeder(world, control.transfer, control.feeder)
            && is_load_powered_with_fixed_feeder(world, mixer, control.feeder)
    })
}

/// Turns a mixer of this round on or off for a controller that already checked the user, such
/// as the gas line window. False when the mixer is not of this round.
pub fn set_gas_mixer(world: &mut World, mixer: EntityUid, enabled: bool) -> bool {
    let round = current_round(world);
    match world.get_mut::<GasMixer>(mixer) {
        Some(control) if round == Some(control.round) => {
            control.enabled = enabled;
            true
        }
        _ => false,
    }
}

/// Splits the mixer's batch between its two feeds (`first_percent` of it from the first feed,
/// the rest from the second) and sets the outlet pressure it stops at. The batch size stays the
/// same. False when the mixer is not of this round or a value is out of range
/// ([`MIXER_MIN_SHARE`]..=100 - [`MIXER_MIN_SHARE`] percent, 1..=[`MIXER_MAX_OUTLET_KPA`] kPa).
pub fn tune_gas_mixer(
    world: &mut World,
    mixer: EntityUid,
    first_percent: u32,
    outlet_kpa: u32,
) -> bool {
    if !(MIXER_MIN_SHARE..=100 - MIXER_MIN_SHARE).contains(&first_percent)
        || !(1..=MIXER_MAX_OUTLET_KPA).contains(&outlet_kpa)
    {
        return false;
    }
    let round = current_round(world);
    let Some(control) = world
        .get_mut::<GasMixer>(mixer)
        .filter(|control| round == Some(control.round))
    else {
        return false;
    };
    let [first, second] = control.transfer.feeds;
    let total = u128::from(first.take_quanta) + u128::from(second.take_quanta);
    let take = (total * u128::from(first_percent) / 100).clamp(1, total - 1);
    let (Ok(left), Ok(right)) = (u64::try_from(take), u64::try_from(total - take)) else {
        return false;
    };
    control.transfer.feeds[0].take_quanta = left;
    control.transfer.feeds[1].take_quanta = right;
    control.transfer.outlet_limit_milli_kpa = outlet_kpa * 1000;
    true
}

/// The share of the batch the first feed gives, in whole percent.
pub fn first_feed_percent(transfer: &GasMixerTransfer) -> u32 {
    let [first, second] = transfer.feeds;
    let total = u128::from(first.take_quanta) + u128::from(second.take_quanta);
    if total == 0 {
        return 0;
    }
    ((u128::from(first.take_quanta) * 100 + total / 2) / total) as u32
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
