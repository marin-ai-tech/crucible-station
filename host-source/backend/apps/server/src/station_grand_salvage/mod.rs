//! Captures an authored derelict and runs the Grand salvage recovery contract.

use super::station_device_input::Origin;
use super::station_grand_chemistry;

mod recovery;

include!("shared.rs");

pub(crate) use recovery::{SEED, run};

pub(crate) fn select_recovery(ctx: &mut RegisterContext<'_>) {
    ctx.resource(recovery::Enabled);
}

pub(crate) fn install_signed(
    world: &mut World,
    loaded: &LoadedMap,
    station: EntityUid,
    round: u32,
    source: &ParsedMap,
) -> Result<(), String> {
    let mut installed = install_with_map(world, loaded, station, round, source, |_, _| true)?;
    let result = installed.install_recovery(world, loaded);
    if result.is_err() {
        installed.rollback(world);
    }
    result
}
