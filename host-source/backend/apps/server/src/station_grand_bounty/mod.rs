//! Grand bounty printing, packing, dispatch and receipt for the installed package.

use super::station_device_input::Origin;
use super::station_grand_freight as freight;

mod case;
mod shipment;

include!("shared.rs");

pub(crate) use case::{SEED, run};

pub(crate) fn select_dispatch(ctx: &mut RegisterContext<'_>) {
    ctx.resource(shipment::Enabled);
}

pub(crate) fn dispatch_enabled(world: &World) -> bool {
    shipment::enabled(world)
}
