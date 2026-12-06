//! Decision journal of a local scenario. The runner defines the participant bindings.

use serde::{Deserialize, Serialize};

use crate::controller::DecisionOutcome;
use crate::registry::ActionRequest;

/// Journal schema version and the scenario whose state the runner must restore.
pub const JOURNAL_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    pub version: u32,
    pub seed: u64,
    pub tick_rate: u32,
    pub players: Vec<String>,
    pub initial_positions: Vec<(u32, [f32; 2])>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "snake_case")]
pub enum DecisionEntry {
    Submitted {
        tick: u32,
        seat: usize,
        id: String,
        request: ActionRequest,
        outcome: DecisionOutcome,
    },
    Advanced {
        tick: u32,
        seat: usize,
        id: String,
        outcome: DecisionOutcome,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoundOutcome {
    pub tick: u32,
    pub round: u32,
    pub rule: String,
    pub rule_fallback: Option<String>,
    pub end_source: String,
    pub end_reason: String,
    pub duration_ticks: u32,
    pub chat_deliveries: usize,
    pub participants: Vec<(usize, String)>,
    pub objectives: Vec<(Option<usize>, String, bool)>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    pub version: u32,
    pub scenario: Scenario,
    pub entries: Vec<DecisionEntry>,
    pub outcome: RoundOutcome,
}

impl Journal {
    /// First compares the execution records in tick order, then the round outcome.
    pub fn verify_replay(&self, replay: &Self) -> Result<(), String> {
        if self.version != JOURNAL_VERSION || replay.version != JOURNAL_VERSION {
            return Err(format!("the journal version must be {JOURNAL_VERSION}"));
        }
        if self.scenario != replay.scenario {
            return Err("the parameters of the source scenario differ".into());
        }
        for (index, (expected, actual)) in self.entries.iter().zip(&replay.entries).enumerate() {
            if expected != actual {
                return Err(format!(
                    "record {index} during replay: expected {expected:?}, got {actual:?}"
                ));
            }
        }
        if self.entries.len() != replay.entries.len() {
            return Err(format!(
                "record {}: journal lengths {} and {} differ",
                self.entries.len().min(replay.entries.len()),
                self.entries.len(),
                replay.entries.len()
            ));
        }
        if self.outcome != replay.outcome {
            return Err(format!(
                "round outcome: expected {:?}, got {:?}",
                self.outcome, replay.outcome
            ));
        }
        Ok(())
    }
}
