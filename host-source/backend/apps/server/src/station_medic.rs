//! Observation-bound StationClassic treatment task. Not registered as a model action yet.

use crucible_agent_gateway::controller::{GoalStep, GoalStop, TargetTask};
use crucible_agent_gateway::observation::Observation;
use crucible_agent_gateway::registry::{ActionPlan, ResolvedAction, command};
use crucible_ai::htn::{HtnDomain, HtnLimits, HtnMethod, HtnStep};
use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_interaction::active_hand_item;
use crucible_items::item_location;
use crucible_players::Players;
use crucible_replication::ButtonState;
use ext_station::{
    TreatmentInput, TreatmentReceipt, TreatmentReceiptState, active_treatment,
    cancel_treatment_input,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// A plan is created only after the ordinary registry validates both visible entity arguments.
pub struct MedicTask {
    actor: EntityUid,
    patient: EntityUid,
    dose: EntityUid,
    patient_net: NetEntity,
    dose_net: NetEntity,
    binding: TreatmentInput,
    waiting_use: bool,
    receipt: Option<TreatmentReceipt>,
}

impl MedicTask {
    /// Revalidate preset, assignment and ground dose without reading the patient's health.
    pub fn new(
        world: &World,
        actor: EntityUid,
        patient_net: NetEntity,
        dose_net: NetEntity,
    ) -> Option<Self> {
        if crucible_rounds::active_preset(world) != Some("StationClassic")
            || ext_station::llm_crew::job_of(world, actor).as_deref() != Some("MedicalDoctor")
        {
            return None;
        }
        let patient = world.entity_by_net(patient_net)?;
        let dose = world.entity_by_net(dose_net)?;
        if patient == actor
            || world.terminating_or_deleted(patient)
            || world.terminating_or_deleted(dose)
            || world.entity_meta(dose).and_then(|m| m.prototype()) != Some("Brutepack1")
            || item_location(world, dose).is_some()
            || active_treatment(world, actor).is_some()
        {
            return None;
        }
        let players = world.resource::<Players>()?;
        let user = players.user_of(actor)?;
        let actor_session = players.session(user)?;
        let patient_user = players.user_of(patient)?;
        if players.session(patient_user)?.entity() != Some(patient) {
            return None;
        }
        let phase = world.resource::<crucible_loop::CurrentRoundPhase>()?;
        if phase.phase != crucible_loop::RoundPhase::InRound {
            return None;
        }
        Some(Self {
            actor,
            patient,
            dose,
            patient_net,
            dose_net,
            binding: TreatmentInput {
                connection: actor_session.connection(),
                generation: actor_session.control_generation(),
                round: phase.round,
                sequence: 0,
            },
            waiting_use: false,
            receipt: None,
        })
    }

    fn near(view: &Observation, target: NetEntity) -> bool {
        let Some(a) = view.self_position() else {
            return false;
        };
        let Some(entity) = view
            .entities
            .get(&target)
            .filter(|entity| entity.grid == view.grid && view.grid.is_some())
        else {
            return false;
        };
        let Some(b) = entity.position else {
            return false;
        };
        let dx = a[0] - b[0];
        let dy = a[1] - b[1];
        dx.is_finite() && dy.is_finite() && dx * dx + dy * dy <= 1.1_f32.powi(2)
    }
}

fn domain() -> &'static HtnDomain {
    static DOMAIN: OnceLock<HtnDomain> = OnceLock::new();
    DOMAIN.get_or_init(|| {
        let method = |facts: &[&str], steps: Vec<HtnStep>| HtnMethod {
            required: facts.iter().map(|s| (*s).to_owned()).collect(),
            steps,
        };
        let task = |name: &str| HtnStep::Task(name.to_owned());
        let op = |name: &str| HtnStep::Primitive(name.to_owned());
        HtnDomain {
            tasks: BTreeMap::from([
                (
                    "treat".into(),
                    vec![method(&[], vec![task("acquire"), task("administer")])],
                ),
                (
                    "acquire".into(),
                    vec![
                        method(&["held"], vec![]),
                        method(&["ground", "near_dose"], vec![op("pickup")]),
                        method(&["ground"], vec![op("approach_dose"), op("pickup")]),
                    ],
                ),
                (
                    "administer".into(),
                    vec![
                        method(&["near_patient"], vec![op("apply")]),
                        method(&[], vec![op("approach_patient"), op("apply")]),
                    ],
                ),
            ]),
        }
    })
}

impl TargetTask for MedicTask {
    fn visible(&self, world: &World, actor: EntityUid, view: &Observation) -> bool {
        if actor != self.actor || !view.can_target(self.patient_net) {
            return false;
        }
        if self
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.state(world) == TreatmentReceiptState::Committed)
        {
            return true;
        }
        view.can_target(self.dose_net)
    }

    fn step(&mut self, world: &mut World, actor: EntityUid, view: &Observation) -> GoalStep {
        if actor != self.actor
            || ext_station::llm_crew::job_of(world, actor).as_deref() != Some("MedicalDoctor")
            || crucible_rounds::active_preset(world) != Some("StationClassic")
        {
            return GoalStep::Stop(GoalStop::UnknownGoal);
        }
        if self.waiting_use {
            if self.binding.sequence == 0 {
                return GoalStep::Stop(GoalStop::UnknownGoal);
            }
            if self.receipt.is_none() {
                self.receipt = TreatmentReceipt::capture_for_input(
                    world,
                    actor,
                    self.patient,
                    self.dose,
                    self.binding,
                );
            }
            return match self.receipt.as_ref().map(|receipt| receipt.state(world)) {
                Some(TreatmentReceiptState::Pending) => GoalStep::Wait { ticks: 1 },
                Some(TreatmentReceiptState::Committed) => GoalStep::Done,
                _ => GoalStep::Stop(GoalStop::UnknownGoal),
            };
        }
        let Ok(hand) = active_hand_item(world, actor) else {
            return GoalStep::Stop(GoalStop::NoTool);
        };
        if hand.is_some() && hand != Some(self.dose) {
            return GoalStep::Stop(GoalStop::NoTool);
        }
        let mut facts = BTreeSet::new();
        if hand == Some(self.dose) {
            facts.insert("held".to_owned());
        } else if item_location(world, self.dose).is_none() {
            facts.insert("ground".to_owned());
        } else {
            return GoalStep::Stop(GoalStop::NoTool);
        }
        if Self::near(view, self.dose_net) {
            facts.insert("near_dose".into());
        }
        if Self::near(view, self.patient_net) {
            facts.insert("near_patient".into());
        }
        let Ok(plan) = domain().plan(
            "treat",
            &facts,
            HtnLimits {
                nodes: 32,
                depth: 4,
                output: 4,
            },
        ) else {
            return GoalStep::Stop(GoalStop::UnknownGoal);
        };
        match plan.first().map(String::as_str) {
            Some("approach_dose") => GoalStep::Approach {
                target: self.dose_net,
            },
            Some("approach_patient") => GoalStep::Approach {
                target: self.patient_net,
            },
            Some("pickup") => GoalStep::Act {
                action: "core.pick_up".into(),
                resolved: ResolvedAction {
                    plan: ActionPlan::Input(command("Use", ButtonState::Down, Some(self.dose_net))),
                    targets: vec![self.dose_net],
                },
            },
            Some("apply") if active_treatment(world, actor).is_none() => {
                self.waiting_use = true;
                GoalStep::Act {
                    action: "station.use_tool".into(),
                    resolved: ResolvedAction {
                        plan: ActionPlan::Input(command(
                            "Use",
                            ButtonState::Down,
                            Some(self.patient_net),
                        )),
                        targets: vec![self.patient_net],
                    },
                }
            }
            _ => GoalStep::Stop(GoalStop::UnknownGoal),
        }
    }

    fn dispatched(&mut self, sequence: u32) {
        if self.waiting_use {
            self.binding.sequence = sequence;
        }
    }

    fn cancel(&mut self, world: &mut World, actor: EntityUid) {
        if actor == self.actor && self.waiting_use && self.binding.sequence != 0 {
            cancel_treatment_input(world, actor, self.patient, self.dose, self.binding);
        }
    }
}
