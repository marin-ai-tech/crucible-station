use crate::definitions::{Catalog, Operator, Step, When};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct Observation {
    pub(crate) target: bool,
    pub(crate) visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanError {
    NoMethod,
    Budget,
    OutputLimit,
}

pub(crate) struct Budget<'a> {
    tick_remaining: &'a mut u32,
    request_remaining: u32,
}
impl<'a> Budget<'a> {
    pub(crate) fn new(tick_remaining: &'a mut u32, request: u32) -> Self {
        Self {
            tick_remaining,
            request_remaining: request,
        }
    }
    pub(crate) fn spend(&mut self) -> bool {
        if *self.tick_remaining == 0 || self.request_remaining == 0 {
            return false;
        }
        *self.tick_remaining -= 1;
        self.request_remaining -= 1;
        true
    }
}

pub(crate) enum StepRef<'a, T> {
    Task(&'a str),
    Primitive(&'a T),
}
pub(crate) trait Domain {
    type Method;
    type Primitive: Clone;
    fn methods(&self, id: &str) -> Option<&[Self::Method]>;
    fn applicable(&self, method: &Self::Method) -> bool;
    fn len(&self, method: &Self::Method) -> usize;
    fn step<'a>(&self, method: &'a Self::Method, index: usize) -> StepRef<'a, Self::Primitive>;
}

pub(crate) fn expand<D: Domain>(
    domain: &D,
    id: &str,
    depth: u32,
    budget: &mut Budget<'_>,
    max_output: usize,
    output: &mut Vec<D::Primitive>,
) -> Result<(), PlanError> {
    if depth == 0 || !budget.spend() {
        return Err(PlanError::Budget);
    }
    let methods = domain.methods(id).ok_or(PlanError::NoMethod)?;
    for method in methods.iter().filter(|method| domain.applicable(method)) {
        let checkpoint = output.len();
        let mut complete = true;
        for index in 0..domain.len(method) {
            let result = match domain.step(method, index) {
                StepRef::Task(task) => expand(domain, task, depth - 1, budget, max_output, output),
                StepRef::Primitive(operator) => {
                    if !budget.spend() {
                        return Err(PlanError::Budget);
                    }
                    if output.len() >= max_output {
                        return Err(PlanError::OutputLimit);
                    }
                    output.push(operator.clone());
                    Ok(())
                }
            };
            match result {
                Ok(()) => {}
                Err(PlanError::NoMethod) => {
                    complete = false;
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        if complete {
            return Ok(());
        }
        output.truncate(checkpoint);
    }
    Err(PlanError::NoMethod)
}

struct CreatureDomain<'a> {
    catalog: &'a Catalog,
    observation: Observation,
}
impl Domain for CreatureDomain<'_> {
    type Method = crate::definitions::Method<Arc<crucible_effects::EffectBlock>>;
    type Primitive = Arc<Operator>;
    fn methods(&self, id: &str) -> Option<&[Self::Method]> {
        self.catalog.tasks.get(id).map(Vec::as_slice)
    }
    fn applicable(&self, method: &Self::Method) -> bool {
        match method.condition {
            When::Always => true,
            When::Target => self.observation.target,
            When::VisibleTarget => self.observation.visible,
            When::NoTarget => !self.observation.target,
        }
    }
    fn len(&self, method: &Self::Method) -> usize {
        method.steps.len()
    }
    fn step<'a>(&self, method: &'a Self::Method, index: usize) -> StepRef<'a, Self::Primitive> {
        match &method.steps[index] {
            Step::Task(id) => StepRef::Task(id),
            Step::Operator(op) => StepRef::Primitive(op),
        }
    }
}

pub(crate) fn plan(
    catalog: &Catalog,
    task: &str,
    observer: Observation,
    depth: u32,
    budget: &mut Budget<'_>,
) -> Result<Vec<Arc<Operator>>, PlanError> {
    let mut output = Vec::new();
    expand(
        &CreatureDomain {
            catalog,
            observation: observer,
        },
        task,
        depth,
        budget,
        usize::MAX,
        &mut output,
    )?;
    Ok(output)
}

#[cfg(test)]
mod differential {
    use super::*;
    use crate::htn::{HtnMethod, HtnStep};
    use std::collections::{BTreeMap, BTreeSet};

    struct Fixture(BTreeMap<String, Vec<HtnMethod>>);
    impl Domain for Fixture {
        type Method = HtnMethod;
        type Primitive = String;
        fn methods(&self, id: &str) -> Option<&[Self::Method]> {
            self.0.get(id).map(Vec::as_slice)
        }
        fn applicable(&self, method: &Self::Method) -> bool {
            method.required.is_empty()
        }
        fn len(&self, method: &Self::Method) -> usize {
            method.steps.len()
        }
        fn step<'a>(&self, method: &'a Self::Method, index: usize) -> StepRef<'a, String> {
            match &method.steps[index] {
                HtnStep::Task(id) => StepRef::Task(id),
                HtnStep::Primitive(id) => StepRef::Primitive(id),
            }
        }
    }

    // The previous recursion, kept as an independent reference for ordering and budget accounting.
    fn previous(
        fixture: &Fixture,
        id: &str,
        depth: u32,
        budget: &mut Budget<'_>,
        output: &mut Vec<String>,
    ) -> Result<(), PlanError> {
        if depth == 0 || !budget.spend() {
            return Err(PlanError::Budget);
        }
        let methods = fixture.0.get(id).ok_or(PlanError::NoMethod)?;
        for method in methods.iter().filter(|method| method.required.is_empty()) {
            let checkpoint = output.len();
            let mut complete = true;
            for step in &method.steps {
                let result = match step {
                    HtnStep::Task(id) => previous(fixture, id, depth - 1, budget, output),
                    HtnStep::Primitive(op) => {
                        if !budget.spend() {
                            return Err(PlanError::Budget);
                        }
                        output.push(op.clone());
                        Ok(())
                    }
                };
                match result {
                    Ok(()) => {}
                    Err(PlanError::Budget | PlanError::OutputLimit) => return result,
                    Err(PlanError::NoMethod) => {
                        complete = false;
                        break;
                    }
                }
            }
            if complete {
                return Ok(());
            }
            output.truncate(checkpoint);
        }
        Err(PlanError::NoMethod)
    }

    #[test]
    fn matches_previous_order_and_shared_budget() {
        let make = |required: &[&str], steps| HtnMethod {
            required: required
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<BTreeSet<_>>(),
            steps,
        };
        let fixture = Fixture(BTreeMap::from([
            (
                "root".into(),
                vec![
                    make(
                        &[],
                        vec![
                            HtnStep::Primitive("discard".into()),
                            HtnStep::Task("no".into()),
                        ],
                    ),
                    make(
                        &[],
                        vec![
                            HtnStep::Task("nested".into()),
                            HtnStep::Primitive("end".into()),
                        ],
                    ),
                ],
            ),
            ("no".into(), vec![make(&["absent"], vec![])]),
            (
                "nested".into(),
                vec![make(&[], vec![HtnStep::Primitive("first".into())])],
            ),
        ]));
        for depth in 0..5 {
            for available in 0..24 {
                let mut old_shared = available;
                let mut new_shared = available;
                for _ in 0..2 {
                    let mut a = Vec::new();
                    let mut b = Vec::new();
                    let old = previous(
                        &fixture,
                        "root",
                        depth,
                        &mut Budget::new(&mut old_shared, 12),
                        &mut a,
                    );
                    let new = expand(
                        &fixture,
                        "root",
                        depth,
                        &mut Budget::new(&mut new_shared, 12),
                        usize::MAX,
                        &mut b,
                    );
                    assert_eq!(
                        (new, b, new_shared),
                        (old, a, old_shared),
                        "depth={depth}, budget={available}"
                    );
                }
            }
        }
    }
}
