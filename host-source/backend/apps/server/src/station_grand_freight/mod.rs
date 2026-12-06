//! Grand freight dispatch for the installed Station package.

mod crew;
mod dispatch;
#[path = "../../../../extensions/ext-station/src/grand_dock.rs"]
pub(super) mod dock;
pub(super) mod layout;

include!("shared.rs");

pub(crate) use dispatch::{SEED, run};
