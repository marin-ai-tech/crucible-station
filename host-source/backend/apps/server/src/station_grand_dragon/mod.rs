//! The original Grand dragon rule for an installed Station package.

use super::station_classic_dynamic::hidden_role_permitted;
use super::station_device_input::{Origin, device_use_tick_is_current};
use super::station_grand_antagonists::{active_mode, end_round_by};
use super::station_grand_brig::combat::is_combat_enabled;
use crucible_roles::bound_input_owner as bound_owner;

const CREW_FACTION: &str = "StationAiCrew";

include!("../../../../extensions/ext-station/src/grand_dragon.rs");

/// Without a player in the body there was no encounter to report.
pub(super) fn shift_results(world: &World) -> Vec<ObjectiveOutcome> {
    current(world, RoundPhase::InRound)
        .filter(|run| run.mind.is_some())
        .map(|run| outcome(world, run))
        .into_iter()
        .collect()
}

mod case;
pub(crate) use case::SEED;

pub(crate) fn run(
    server: &mut crucible_testkit::TestServer,
    root: &std::path::Path,
    map_version: impl FnOnce(&World) -> String,
) {
    case::run(server, root, map_version, is_combat_enabled);
}

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [OFFER, DRAGON, RIFT, PIKE, CARP]
        .into_iter()
        .find(|id| prototypes.get(crucible_ext::ENTITY_KIND, id).is_none())
}

pub(super) fn allows_pike(world: &World, actor: EntityUid, pike: EntityUid) -> bool {
    current(world, RoundPhase::InRound).is_some_and(|run| {
        run.pike == pike
            && world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(run.grid)
            && world
                .query::<Mind>()
                .into_snapshot()
                .into_iter()
                .any(|uid| {
                    world.get::<Mind>(uid).is_some_and(|mind| {
                        mind.round() == run.round
                            && mind.body() == actor
                            && mind.public_role().is_some()
                    })
                })
    })
}
