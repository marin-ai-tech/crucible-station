mod canonical;
mod delivery;

include!("shared.rs");

pub(crate) use canonical::{SEED, run};
