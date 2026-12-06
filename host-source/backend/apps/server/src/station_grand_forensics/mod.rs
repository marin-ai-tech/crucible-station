//! Round-owned evidence and voluntary comparison samples for the Grand detective.

use super::station_grand_chemistry;

mod case;

include!("shared.rs");

pub(crate) use case::{PRESET, SEED, run};
