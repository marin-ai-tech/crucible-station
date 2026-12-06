//! Neutral bounded decomposition. Planning does not inspect or mutate the world.
use crate::planner::{self, Budget, Domain, StepRef};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HtnStep {
    Task(String),
    Primitive(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtnMethod {
    pub required: BTreeSet<String>,
    pub steps: Vec<HtnStep>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtnDomain {
    pub tasks: BTreeMap<String, Vec<HtnMethod>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HtnLimits {
    pub nodes: u32,
    pub depth: u32,
    pub output: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HtnError {
    InvalidDomain,
    NoMethod,
    Budget,
    OutputLimit,
}

impl HtnDomain {
    /// Validate references before any planning. A domain may contain cycles; limits bound them.
    pub fn validate(&self) -> Result<(), HtnError> {
        const MAX_ENTRIES: usize = 65_536;
        const MAX_ID_BYTES: usize = 256;
        let valid_id = |id: &str| id.len() <= MAX_ID_BYTES && !id.trim().is_empty();
        let mut entries = self.tasks.len();
        if entries > MAX_ENTRIES {
            return Err(HtnError::InvalidDomain);
        }
        for (name, methods) in &self.tasks {
            if !valid_id(name) || methods.is_empty() {
                return Err(HtnError::InvalidDomain);
            }
            entries = entries
                .checked_add(methods.len())
                .ok_or(HtnError::InvalidDomain)?;
            if entries > MAX_ENTRIES {
                return Err(HtnError::InvalidDomain);
            }
            for method in methods {
                entries = entries
                    .checked_add(method.required.len())
                    .and_then(|n| n.checked_add(method.steps.len()))
                    .ok_or(HtnError::InvalidDomain)?;
                if entries > MAX_ENTRIES || method.required.iter().any(|fact| !valid_id(fact)) {
                    return Err(HtnError::InvalidDomain);
                }
                for step in &method.steps {
                    match step {
                        HtnStep::Task(id) if !valid_id(id) || !self.tasks.contains_key(id) => {
                            return Err(HtnError::InvalidDomain);
                        }
                        HtnStep::Primitive(id) if !valid_id(id) => {
                            return Err(HtnError::InvalidDomain);
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    pub fn plan(
        &self,
        root: &str,
        facts: &BTreeSet<String>,
        limits: HtnLimits,
    ) -> Result<Vec<String>, HtnError> {
        if limits.depth > 64 || limits.nodes > 65_536 || limits.output > 65_536 {
            return Err(HtnError::InvalidDomain);
        }
        self.validate()?;
        if !self.tasks.contains_key(root) {
            return Err(HtnError::InvalidDomain);
        }
        let mut remaining = limits.nodes;
        let mut budget = Budget::new(&mut remaining, limits.nodes);
        let mut result = Vec::new();
        planner::expand(
            &Input {
                domain: self,
                facts,
            },
            root,
            limits.depth,
            &mut budget,
            limits.output,
            &mut result,
        )
        .map_err(|error| match error {
            planner::PlanError::NoMethod => HtnError::NoMethod,
            planner::PlanError::Budget => HtnError::Budget,
            planner::PlanError::OutputLimit => HtnError::OutputLimit,
        })?;
        Ok(result)
    }
}

struct Input<'a> {
    domain: &'a HtnDomain,
    facts: &'a BTreeSet<String>,
}
impl Domain for Input<'_> {
    type Method = HtnMethod;
    type Primitive = String;
    fn methods(&self, id: &str) -> Option<&[Self::Method]> {
        self.domain.tasks.get(id).map(Vec::as_slice)
    }
    fn applicable(&self, method: &Self::Method) -> bool {
        method.required.is_subset(self.facts)
    }
    fn len(&self, method: &Self::Method) -> usize {
        method.steps.len()
    }
    fn step<'a>(&self, method: &'a Self::Method, index: usize) -> StepRef<'a, Self::Primitive> {
        match &method.steps[index] {
            HtnStep::Task(id) => StepRef::Task(id),
            HtnStep::Primitive(id) => StepRef::Primitive(id),
        }
    }
}
