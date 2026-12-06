//! Round-owned records for the opt-in Grand terminal.

use super::{station_device_input, station_grand_chemistry};

mod view;

mod case;

include!("shared.rs");

pub(crate) use case::{PRESET, SEED, run};
