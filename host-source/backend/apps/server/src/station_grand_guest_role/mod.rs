//! Installed Grand emergency response guest offer.

use super::station_grand_chemistry::{current_round, mount};
use super::station_healing::release_medical_observation;

include!("shared.rs");

mod case;
pub(crate) use case::{PRESET, SEED, run};

pub(crate) fn select(ctx: &mut RegisterContext<'_>) {
    ctx.resource(Enabled);
}

pub(crate) fn install_selected(
    world: &mut World,
    grid: EntityUid,
    round: u32,
) -> Result<(), String> {
    if world.resource::<Enabled>().is_some() {
        install_site(world, grid, round, |_, _| {})?;
    }
    Ok(())
}

pub(crate) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    prototypes
        .get(crucible_ext::ENTITY_KIND, VOLUNTEER)
        .is_none()
        .then_some(VOLUNTEER)
}
