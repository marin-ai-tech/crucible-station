use std::sync::Arc;

use crucible_comms::{
    AnnouncementProvider, AnnouncementScope, publish_announcement, register_announcement_provider,
};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_rounds::{RoundRuleInvoked, active_preset};

use super::{dynamic_station, environment_fixture};
const EVENT: &str = "station-classic-engineering-breach";
const SOURCE: &str = "station-classic-incident";

struct Breach {
    round: u32,
    isolated: bool,
}

struct IncidentAnnouncements;

impl AnnouncementProvider for IncidentAnnouncements {
    fn authorize(&self, _: &World, source: &str, scope: AnnouncementScope) -> Option<Arc<str>> {
        (source == SOURCE && matches!(scope, AnnouncementScope::Round))
            .then(|| Arc::from("Station control"))
    }

    fn contains_hub(&self, _: &World, _: EntityUid, _: EntityUid) -> bool {
        false
    }
}

struct IncidentSystem;

impl System for IncidentSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundRuleInvoked, _>(|world, event| {
            begin(world, event);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Breach>()
                .is_some_and(|breach| breach.round == event.round)
            {
                world.remove_resource::<Breach>();
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(round) = world
            .resource::<Breach>()
            .filter(|breach| !breach.isolated)
            .map(|breach| breach.round)
        else {
            return;
        };
        if !is_current_round(world, round) || !environment_fixture::classic_breach_isolated(world) {
            return;
        }
        if let Some(breach) = world.resource_mut::<Breach>() {
            breach.isolated = true;
        }
        tracing::info!(round, "Station engineering breach isolated");
        announce(world, round, "Engineering breach isolated.");
    }
}

fn is_current_round(world: &World, round: u32) -> bool {
    active_preset(world).is_some_and(dynamic_station::supports_classic_breach)
        && world
            .resource::<CurrentRoundPhase>()
            .is_some_and(|phase| phase.round == round && phase.phase == RoundPhase::InRound)
}

fn can_begin(world: &World, round: u32) -> bool {
    is_current_round(world, round)
        && !world
            .resource::<Breach>()
            .is_some_and(|breach| breach.round == round)
}

pub(crate) fn dynamic_eligible(world: &World, round: u32) -> bool {
    can_begin(world, round) && environment_fixture::classic_breach_available(world)
}

// Used by the server build and the ext-station tests, not by the ext-station lib.
#[allow(dead_code)]
pub(crate) fn active_breach(world: &World, round: u32) -> bool {
    world
        .resource::<Breach>()
        .is_some_and(|breach| breach.round == round && !breach.isolated)
}

fn begin(world: &mut World, event: &RoundRuleInvoked) {
    let dynamic = active_preset(world) == Some(dynamic_station::PRESET);
    if event.event != EVENT
        || !can_begin(world, event.round)
        || (dynamic && !crucible_rounds::dynamic_invocation_pending(world, event))
    {
        return;
    }
    if let Err(error) = environment_fixture::begin_classic_breach(world) {
        tracing::error!(round = event.round, %error, "could not start station breach");
        return;
    }
    world.insert_resource(Breach {
        round: event.round,
        isolated: false,
    });
    if dynamic {
        crucible_rounds::confirm_dynamic_launch(world, event);
    }
    register_announcement_provider(world, SOURCE, IncidentAnnouncements);
    tracing::info!(round = event.round, "Station engineering breach started");
    announce(
        world,
        event.round,
        "Pressure breach in engineering. Isolate the affected area.",
    );
}

fn announce(world: &mut World, round: u32, message: &str) {
    if let Err(error) =
        publish_announcement(world, round, SOURCE, AnnouncementScope::Round, message)
    {
        tracing::warn!(
            round,
            ?error,
            "could not publish station incident announcement"
        );
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(IncidentSystem);
}
