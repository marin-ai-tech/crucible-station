//! Grand Revolution from the installed, signed package.

use super::station_grand_chemistry::mount;
use super::station_grand_mindshield::{
    FLASH, MEMBER_ID, Recruitment, Revolutionary, StationMindShield, assign, recruit, round_crew,
};

include!("shared.rs");

pub(super) fn allows_baton(world: &World, actor: EntityUid, weapon: EntityUid) -> bool {
    current(world, RoundPhase::InRound).is_some_and(|route| {
        route.baton == weapon && round_crew(world, route.grid, route.number, actor).is_some()
    })
}

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [FLASH, CUFFS, BATON]
        .into_iter()
        .find(|id| prototypes.get(crucible_ext::ENTITY_KIND, id).is_none())
}

mod case;
pub(crate) use case::{SEED, run};
