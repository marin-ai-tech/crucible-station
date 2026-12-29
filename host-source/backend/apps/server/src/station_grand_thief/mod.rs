//! Grand's collection recovery role from the installed Station package.

use super::station_classic_dynamic::{consented_connection, hidden_role_permitted};
use super::station_grand_antagonists::{active_mode, least_crew, thief_cells};
use super::timed_use::feedback;

include!("shared.rs");

mod case;
pub(crate) use case::{SEED, run};

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    ["CrucibleThiefExhibit", MEDAL, BEACON]
        .into_iter()
        .find(|id| prototypes.get(crucible_ext::ENTITY_KIND, id).is_none())
}
