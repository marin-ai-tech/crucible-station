//! A physical disposal route for hands and towed bodies on opt-in Grand.

use super::station_grand_chemistry;

mod case;

include!("shared.rs");

pub(crate) use case::{PRESET, SEED, run};

pub(crate) fn select(ctx: &mut RegisterContext<'_>) {
    ctx.resource(Enabled);
}

pub(crate) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    LAYOUT
        .into_iter()
        .map(|(id, _, _)| id)
        .find(|id| prototypes.get(crucible_ext::ENTITY_KIND, id).is_none())
}
