//! The installed Grand collector and mothership.

#[path = "../../../../extensions/ext-station/src/grand_dock.rs"]
mod grand_dock;
#[path = "../../../../extensions/ext-station/src/xenoborg_intake/ship.rs"]
mod ship;
#[path = "../../../../extensions/ext-station/src/xenoborg_intake/workshop.rs"]
mod workshop;

use super::station_device_input::{Origin, device_use_tick_is_current};
use super::station_grand_chemistry::mount;
use crucible_roles::bound_input_owner as bound_owner;

const HUB_KEY: &str = "station-roles";
pub(super) const MOTHERSHIP_MAP: &str = ship::MAP;

include!("../../../../extensions/ext-station/src/xenoborg_intake.rs");

mod case;
pub(crate) use case::{SEED, run};

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [
        (crucible_roles::ROLE_SLOT_SET_KIND, ROLE_SLOTS),
        (crucible_ext::ENTITY_KIND, CHASSIS),
        (crucible_ext::ENTITY_KIND, CORE),
        (crucible_ext::ENTITY_KIND, BRAIN),
    ]
    .into_iter()
    .find_map(|(kind, id)| prototypes.get(kind, id).is_none().then_some(id))
}

pub(super) fn allows_wrench(world: &World, actor: EntityUid, wrench: EntityUid) -> bool {
    current(world, RoundPhase::InRound)
        .and_then(|state| state.core)
        .is_some_and(|binding| {
            !is_collector_body(world, actor)
                && world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(binding.grid)
                && world.entity_meta(wrench).and_then(|meta| meta.prototype()) == Some("Wrench")
        })
}

pub(super) fn install(
    world: &mut World,
    station: EntityUid,
    round: u32,
    mothership: &str,
) -> Result<(), String> {
    install_with_ship(world, station, round, mothership)
}
