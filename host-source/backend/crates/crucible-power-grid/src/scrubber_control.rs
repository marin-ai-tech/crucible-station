//! Selective gas devices with ordinary bound hand controls and metered power.

use crate::{
    FixedPowerSource, PowerGridReady, PowerLoad, is_load_powered, is_load_powered_with_fixed_feeder,
};
use crucible_access::{AccessReader, check_access};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_environment::{CellKey, SelectiveGasTransfer, queue_selective_gas_transfer};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::Transform;
use crucible_replication::{ButtonState, InputCommandReceived};

use crucible_roles::bound_input_owner;

const RANGE: f32 = 1.5;

#[derive(Clone, PartialEq, Eq)]
pub struct GasScrubber {
    transfer: SelectiveGasTransfer,
    filter_feeder: Option<EntityUid>,
    round: u32,
    enabled: bool,
}

impl Component for GasScrubber {}

impl GasScrubber {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The cell the scrubber draws from.
    pub fn inlet(&self) -> CellKey {
        self.transfer.inlet
    }

    /// The cell the scrubber delivers its substance to.
    pub fn outlet(&self) -> CellKey {
        self.transfer.outlet
    }

    /// The substance the scrubber takes out.
    pub fn substance(&self) -> &str {
        &self.transfer.substance
    }

    /// Whether it is an inline filter with its own feeder rather than a room scrubber.
    pub fn is_filter(&self) -> bool {
        self.filter_feeder.is_some()
    }

    fn in_round(&self, world: &World) -> bool {
        current_round(world) == Some(self.round)
    }

    /// Installs a filter that delivers its configured species to a mounted
    /// process receiver. The receiver can directly serve as a mixer feed.
    pub fn install_filter(
        world: &mut World,
        transfer: SelectiveGasTransfer,
        feeder: EntityUid,
    ) -> bool {
        install(world, transfer, Some(feeder))
    }
}

fn current_round(world: &World) -> Option<u32> {
    world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
}

/// Binds a placed, wired device to its explicit waste container and cells.
/// Required capabilities are supplied by authored content instead of added here.
pub fn install_gas_scrubber(world: &mut World, transfer: SelectiveGasTransfer) -> bool {
    install(world, transfer, None)
}

fn installed_feeder(world: &World, transfer: &SelectiveGasTransfer, feeder: EntityUid) -> bool {
    feeder != transfer.device
        && feeder != transfer.waste
        && !world.terminating_or_deleted(feeder)
        && world
            .get::<Transform>(feeder)
            .is_some_and(|pose| pose.anchored() && pose.parent() == Some(transfer.inlet.grid))
        && world
            .get::<FixedPowerSource>(feeder)
            .zip(world.get::<PowerLoad>(transfer.device))
            .is_some_and(|(source, load)| {
                source.layer == load.layer && load.minimum > 0 && load.requested >= load.minimum
            })
}

fn install(
    world: &mut World,
    transfer: SelectiveGasTransfer,
    filter_feeder: Option<EntityUid>,
) -> bool {
    let Some(round) = current_round(world) else {
        return false;
    };
    install_for_round(world, transfer, filter_feeder, round)
}

/// Installs a meter-fed device on the map prepared for a particular round.
pub fn install_for_round(
    world: &mut World,
    transfer: SelectiveGasTransfer,
    filter_feeder: Option<EntityUid>,
    round: u32,
) -> bool {
    if filter_feeder.is_some_and(|feeder| !installed_feeder(world, &transfer, feeder))
        || !world.has::<PowerLoad>(transfer.device)
        || !world.has::<AccessReader>(transfer.device)
        || !transfer.is_configured(world)
    {
        return false;
    }
    world
        .add_component(
            transfer.device,
            GasScrubber {
                transfer,
                filter_feeder,
                round,
                enabled: false,
            },
        )
        .is_ok()
}

fn can_transfer(world: &World, request: &SelectiveGasTransfer) -> bool {
    world
        .get::<GasScrubber>(request.device)
        .is_some_and(|scrubber| {
            scrubber.enabled
                && scrubber.in_round(world)
                && &scrubber.transfer == request
                && world.has::<AccessReader>(request.device)
                && match scrubber.filter_feeder {
                    Some(feeder) => {
                        installed_feeder(world, request, feeder)
                            && is_load_powered_with_fixed_feeder(world, request.device, feeder)
                    }
                    None => is_load_powered(world, request.device),
                }
        })
}

/// Whether a scrubber of this round has the power it needs, enabled or not.
pub fn scrubber_powered(world: &World, device: EntityUid) -> bool {
    world.get::<GasScrubber>(device).is_some_and(|scrubber| {
        scrubber.in_round(world)
            && match scrubber.filter_feeder {
                Some(feeder) => {
                    installed_feeder(world, &scrubber.transfer, feeder)
                        && is_load_powered_with_fixed_feeder(world, device, feeder)
                }
                None => is_load_powered(world, device),
            }
    })
}

/// Turns a scrubber of this round on or off for a controller that already checked the user,
/// such as the air alarm window. False when the scrubber is not of this round.
pub fn set_gas_scrubber(world: &mut World, device: EntityUid, enabled: bool) -> bool {
    let round = current_round(world);
    match world.get_mut::<GasScrubber>(device) {
        Some(scrubber) if round == Some(scrubber.round) => {
            scrubber.enabled = enabled;
            true
        }
        _ => false,
    }
}

fn capture(world: &World, actor: EntityUid, device: EntityUid) -> Option<GasScrubber> {
    let scrubber = world.get::<GasScrubber>(device)?;
    (scrubber.in_round(world)
        && scrubber.transfer.is_configured(world)
        && world.get::<Transform>(actor)?.grid_uid() == Some(scrubber.transfer.inlet.grid)
        && active_hand_item(world, actor) == Ok(None))
    .then(|| scrubber.clone())
}

fn toggle(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let device = input
        .target
        .and_then(|entity| world.entity_by_net(entity))?;
    let previous = capture(world, actor, device)?;
    let request = InteractionRequest {
        actor,
        target: device,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if !check_access(world, actor, device)
        || bound_input_owner(world, actor, origin) != Some(&user)
        || capture(world, actor, device).as_ref() != Some(&previous)
        || check_hand_interaction(world, request).is_err()
    {
        return None;
    }
    world.get_mut::<GasScrubber>(device)?.enabled = !previous.enabled;
    Some(())
}

struct GasScrubberSystem;

impl System for GasScrubberSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = toggle(world, actor, input);
            }
        });
        init.subscribe_broadcast::<PowerGridReady, _>(|world, _| {
            for device in world.query::<GasScrubber>().into_snapshot() {
                let scrubber = world.get::<GasScrubber>(device).expect("scoped machine");
                if can_transfer(world, &scrubber.transfer) {
                    let transfer = scrubber.transfer.clone();
                    queue_selective_gas_transfer(world, transfer, can_transfer);
                }
            }
        });
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, component: &str) {
    ctx.component(ComponentSpec::<GasScrubber>::new(component))
        .system(GasScrubberSystem);
}
