//! Grand outbreak logic for the installed, signed package.

use super::station_device_input::device_use_tick_is_current;
use super::station_grand_antagonists::{self, active_mode, least_crew};
use super::station_grand_brig::combat;
use super::station_grand_chemistry::mount;
use super::station_grand_evacuation;
use crucible_loop::ObjectiveOutcome;
use crucible_rounds::RoundObjectiveProvider;

use crucible_map::MapGrid;

include!("shared.rs");

pub(crate) fn is_turned(world: &World, actor: EntityUid) -> bool {
    matches!(
        zombie_condition(world, actor),
        Some(ZombieCondition::Turned { .. })
    )
}

pub(super) fn install(
    world: &mut World,
    hub: EntityUid,
    station: EntityUid,
    round: u32,
    shuttle: &str,
) -> Result<(), String> {
    install_site(world, hub, station, round, |world, hub, station, round| {
        station_grand_evacuation::install(world, hub, station, round, shuttle)
    })?;
    // The stock client can draw the analyzer of an ordinary shift.
    if station_grand_antagonists::mode(world).is_some() {
        for entity in entities_on_tile(world, station, MapGrid::tile_indices(ANALYZER_AT)) {
            if world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(ANALYZER) {
                world.remove_component::<PrototypeOverride>(entity);
            }
        }
    }
    Ok(())
}

/// The key of the outbreak result in an ordinary shift.
pub(super) const SURVIVAL: &str = "station-grand-zombie.survival";

/// Begins the outbreak of an ordinary shift. `false` means that too few people are on the station.
pub(super) fn begin(world: &mut World) -> bool {
    current(world)
        .map(|site| site.round)
        .is_some_and(|round| launch(world, round, false).is_some())
}

/// Living crew members of the round and whether they are free of the infection.
fn crew(world: &World) -> Vec<(EntityUid, bool)> {
    let Some(site) = scoped(world) else {
        return Vec::new();
    };
    world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| {
            let mind = world.get::<Mind>(uid)?;
            (mind.round() == site.round
                && mind.public_role().is_some()
                && !world.terminating_or_deleted(mind.body()))
            .then(|| (mind.body(), survivor(world, mind.body())))
        })
        .collect()
}

pub(super) fn everyone_turned(world: &World) -> bool {
    zombie_outbreak(world).is_some() && crew(world).iter().all(|&(_, free)| !free)
}

/// The crew survives when somebody free of the infection leaves on the shuttle.
pub(super) fn shift_results(world: &World) -> Vec<ObjectiveOutcome> {
    if zombie_outbreak(world).is_none() {
        return Vec::new();
    }
    let survived = evacuation_snapshot(world)
        .is_some_and(|snapshot| snapshot.outcomes.iter().any(|row| row.evacuated));
    vec![ObjectiveOutcome {
        player: None,
        objective: SURVIVAL.into(),
        completed: survived,
        private_role_name: None,
        description: Some("Evacuate at least one crew member free of the infection.".into()),
    }]
}

pub(super) struct Survival;

impl RoundObjectiveProvider for Survival {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        shift_results(world)
    }
}

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [
        (crucible_ext::ENTITY_KIND, ANALYZER),
        (crucible_status::ACTION_DEFINITION_KIND, combat::TOGGLE),
    ]
    .into_iter()
    .find_map(|(kind, id)| prototypes.get(kind, id).is_none().then_some(id))
    .or_else(|| station_grand_evacuation::missing_prototype(prototypes))
}
