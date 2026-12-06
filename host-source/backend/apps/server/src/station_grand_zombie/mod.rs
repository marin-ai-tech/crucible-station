//! Grand outbreak logic for the installed, signed package.

use super::station_device_input::device_use_tick_is_current;
use super::station_grand_brig::combat;
use super::station_grand_chemistry::mount;
use super::station_grand_evacuation;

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
    })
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
