//! Installed Grand west brig timer.

use super::station_grand_chemistry;

mod case;
pub(super) mod combat;
mod native;

include!("shared.rs");

pub(crate) use case::{PRESET, SEED, run};
pub(crate) use combat::register_replicated;

pub(crate) fn register_signed(ctx: &mut RegisterContext<'_>) {
    register(ctx);
    combat::register(ctx);
}

pub(crate) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [
        (crucible_ext::ENTITY_KIND, TIMER_PROTOTYPE),
        (crucible_status::ACTION_DEFINITION_KIND, combat::TOGGLE),
    ]
    .into_iter()
    .find_map(|(kind, id)| prototypes.get(kind, id).is_none().then_some(id))
}

/// The site alone, without the witness that writes every player's state to the log.
pub(crate) fn select_site(ctx: &mut RegisterContext<'_>) {
    ctx.resource(Enabled);
}

pub(crate) fn select(ctx: &mut RegisterContext<'_>) {
    ctx.resource(Enabled).resource(native::Enabled);
}
