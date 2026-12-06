//! Installed Grand PDA messaging and cartridge ownership.

use super::station_grand_chemistry;

include!("shared.rs");

#[path = "installed_case.rs"]
mod case;

pub(crate) use case::{PRESET, SEED, run};
