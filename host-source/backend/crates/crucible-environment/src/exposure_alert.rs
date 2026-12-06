//! Routes committed exposure warnings to the player controlling the affected body.

use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_players::{PlayerControlled, Players, SessionStatus};
use crucible_replication::{EventTarget, NeutralValue, send_network_event};

use crate::{EnvironmentExposure, ExposureChanged, RangeState};

fn range_name(range: RangeState) -> NeutralValue {
    NeutralValue::str(match range {
        RangeState::Normal => "normal",
        RangeState::Low => "low",
        RangeState::High => "high",
    })
}

/// Emits the configured warning only for the current authoritative session.
pub fn notify(
    world: &mut World,
    body: EntityUid,
    change: &ExposureChanged,
    profile: &str,
) -> Option<()> {
    let exposure = world.get::<EnvironmentExposure>(body)?;
    if exposure.profile_id() != profile
        || exposure.condition() != change.current
        || change.previous == change.current
        || world.terminating_or_deleted(body)
    {
        return None;
    }
    let phase = world.resource::<CurrentRoundPhase>()?;
    let user = &world.get::<PlayerControlled>(body)?.user;
    let session = world.resource::<Players>()?.session(user)?;
    if phase.phase != RoundPhase::InRound
        || session.status() != SessionStatus::InGame
        || session.entity() != Some(body)
    {
        return None;
    }

    let target = EventTarget::Player(user.clone());
    let value = NeutralValue::Struct(vec![
        ("body".into(), NeutralValue::Entity(world.net_entity(body)?)),
        ("round".into(), NeutralValue::UInt(u64::from(phase.round))),
        (
            "controlGeneration".into(),
            NeutralValue::UInt(session.control_generation()),
        ),
        (
            "breathless".into(),
            NeutralValue::Bool(change.current.breathless),
        ),
        ("pressure".into(), range_name(change.current.pressure)),
        ("temperature".into(), range_name(change.current.temperature)),
    ]);
    send_network_event(world, target, "station-survival-exposure-warning", value);
    Some(())
}

struct ExposureWarnings(&'static str);

impl System for ExposureWarnings {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let profile = self.0;
        init.subscribe::<EnvironmentExposure, ExposureChanged, _>(move |world, body, change| {
            let _ = notify(world, body, change, profile);
        });
    }
}

/// Registers owner-only notifications for committed changes to an authored profile.
pub fn register(ctx: &mut RegisterContext<'_>, profile: &'static str) {
    ctx.system(ExposureWarnings(profile));
}
