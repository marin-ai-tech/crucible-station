//! Game agent gateway. Passes decisions through ordinary sessions and neutral input.

pub mod controller;
pub mod journal;
pub mod local_bridge;
mod movement;
pub mod observation;
pub mod policy;
pub mod registry;
pub mod service_protocol;

pub use controller::{
    ActionController, ActionRules, DecisionInterruption, DecisionOutcome, DecisionRejection,
    DecisionUpdate, GoalStep, GoalStop,
};
pub use registry::{
    ActionRegistry, ActionRequest, ExtensionActionForm, ExtensionActions, NamespaceError,
};
