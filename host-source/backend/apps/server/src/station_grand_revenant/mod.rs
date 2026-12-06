//! The original Grand revenant rule for an installed Station package.

use super::station_classic_dynamic::hidden_role_permitted;
use super::station_device_input::{Origin, device_use_tick_is_current};
use super::station_grand_chemistry::mount;
use crucible_roles::bound_input_owner as bound_owner;

include!("../../../../extensions/ext-station/src/grand_revenant.rs");
pub(crate) use register_revenant as register;

mod case;
pub(crate) use case::{SEED, run};

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [
        BODY,
        STAFF,
        "CrucibleGrandRevenantOffer",
        "CrucibleGrandRevenantRite",
    ]
    .into_iter()
    .find(|id| prototypes.get(crucible_ext::ENTITY_KIND, id).is_none())
}

pub(super) fn allows_staff(world: &World, actor: EntityUid, staff: EntityUid) -> bool {
    current(world, RoundPhase::InRound).is_some_and(|run| {
        run.owned.contains(&staff)
            && world.entity_meta(staff).and_then(|meta| meta.prototype()) == Some(STAFF)
            && crew_mind(world, run, actor).is_some()
    })
}
