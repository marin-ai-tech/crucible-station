//! Server-side factions, HTN planning and movement through the shared physics.

mod definitions;
pub mod htn;
mod navigation;
mod planner;
mod runtime;

pub use definitions::{
    AI_BUDGET_KIND, AI_FACTION_KIND, AI_TASK_KIND, AiModule, FACTIONS_COMPONENT, MODULE_ID,
};
pub use navigation::{SightGeometry, bounded_grid_path};
pub use runtime::{
    AI_COMPONENT, AiContactApplied, AiController, AiFactions, AiTickStats, TargetMemory,
};
