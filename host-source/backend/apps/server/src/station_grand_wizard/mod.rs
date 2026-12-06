//! The original Grand Wizard rule for an installed Station package.

#[path = "../../../../extensions/ext-station/src/grand_wizard/forms.rs"]
mod forms;
#[path = "../../../../extensions/ext-station/src/grand_dock.rs"]
mod grand_dock;
#[path = "../../../../extensions/ext-station/src/grand_wizard/layout.rs"]
mod layout;
#[path = "../../../../extensions/ext-station/src/grand_wizard/shop.rs"]
mod shop;

use super::station_classic_dynamic::{consented_connection, hidden_role_permitted};
use super::station_device_input::device_use_tick_is_current;
use crucible_roles::bound_input_owner as bound_owner;

include!("../../../../extensions/ext-station/src/grand_wizard.rs");

mod case;
pub(crate) use case::{SEED, run};

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [
        "CrucibleWizardControl",
        "CrucibleWizardCoins",
        "CrucibleWizardArcOffer",
        "CrucibleWizardMothOffer",
        "CrucibleWizardArcFocus",
        "CrucibleWizardMothFocus",
        "CrucibleWizardMothBody",
    ]
    .into_iter()
    .find(|id| prototypes.get(crucible_ext::ENTITY_KIND, id).is_none())
}
