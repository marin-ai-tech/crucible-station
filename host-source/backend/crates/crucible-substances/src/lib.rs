//! Solutions, reactions and metabolism over neutral prototypes.

mod definitions;
mod heater;
mod metabolism;
mod mixture;
mod reaction;

pub use definitions::{
    METABOLISM_PROFILE_KIND, MODULE_ID, REACTION_KIND, SUBSTANCE_KIND, SubstancesModule,
};
pub use heater::{
    SolutionHeater, register_solution_heater, subscribe_solution_heater, update_solution_heaters,
};
pub use metabolism::{
    ACTION_CONSUME, METABOLISM_COMPONENT, Metabolism, MetabolismActivity, MetabolismStageApplied,
    NeedChanged, NeedState, administer_solution, ingest, ingest_checked, ingest_exact_checked,
    updates_before_metabolism,
};
pub use mixture::{Mixture, Quantity, SOLUTION_COMPONENT, Solution};
pub use reaction::{
    REACTION_LIMIT, ReactionApplication, ReactionCommitted, ReactionOutcome, ReactionRecipe,
    SolutionWithdrawal, TransferOutcome, add_substance, dispose, react, reaction_recipes,
    set_temperature, transfer, transfer_substance, withdraw_pure_solution,
};

use std::fmt;

use crucible_interaction::InteractionReject;

#[derive(Clone, Debug, PartialEq)]
pub enum SubstanceError {
    ModuleUnavailable,
    Unavailable,
    SameVessel,
    UnknownSubstance(String),
    UnknownProfile(String),
    InvalidMixture,
    InvalidTemperature,
    CapacityExceeded,
    QuantityOverflow,
    ReactionBudgetExhausted,
    ConsumeRejected(InteractionReject),
    DeadlineOverflow,
}

impl fmt::Display for SubstanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ModuleUnavailable => f.write_str("the substances module is unavailable"),
            Self::Unavailable => f.write_str("the vessel or the actor is unavailable"),
            Self::SameVessel => f.write_str("cannot pour into the same vessel"),
            Self::UnknownSubstance(id) => write!(f, "unknown substance {id}"),
            Self::UnknownProfile(id) => write!(f, "unknown metabolism profile {id}"),
            Self::InvalidMixture => f.write_str("invalid composition"),
            Self::InvalidTemperature => f.write_str("invalid temperature"),
            Self::CapacityExceeded => f.write_str("capacity exceeded"),
            Self::QuantityOverflow => f.write_str("quantity is out of range"),
            Self::ReactionBudgetExhausted => {
                f.write_str("the limit of consecutive reactions is exhausted")
            }
            Self::ConsumeRejected(reject) => write!(f, "consumption rejected: {reject:?}"),
            Self::DeadlineOverflow => f.write_str("the stage tick is out of range"),
        }
    }
}

impl std::error::Error for SubstanceError {}
