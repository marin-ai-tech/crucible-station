//! Observation-bound StationExpanded uncuff task for `station.release_restraint`.
use crucible_agent_gateway::controller::{GoalStep, GoalStop, TargetTask};
use crucible_agent_gateway::observation::Observation;
use crucible_agent_gateway::registry::{ActionPlan, ResolvedAction, command};
use crucible_ai::htn::{HtnDomain, HtnLimits, HtnMethod, HtnStep};
use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_interaction::active_hand_item;
use crucible_players::Players;
use crucible_replication::ButtonState;
use ext_station::{SecurityInput, UncuffReceipt, UncuffReceiptState, cancel_uncuff_input};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// Only a selected visible target is accepted by the registry before this is constructed.
pub struct ReleaseTask {
    actor: EntityUid,
    target: EntityUid,
    target_net: NetEntity,
    binding: SecurityInput,
    waiting_use: bool,
    receipt: Option<UncuffReceipt>,
}

impl ReleaseTask {
    /// Validate only public role, preset and selected controlled body, without reading restraints.
    pub fn new(world: &World, actor: EntityUid, target_net: NetEntity) -> Option<Self> {
        if crucible_rounds::active_preset(world) != Some("StationExpanded")
            || ext_station::llm_crew::job_of(world, actor).as_deref() != Some("SecurityOfficer")
        {
            return None;
        }
        let target = world.entity_by_net(target_net)?;
        if actor == target
            || world.terminating_or_deleted(target)
            || active_hand_item(world, actor) != Ok(None)
        {
            return None;
        }
        let players = world.resource::<Players>()?;
        let user = players.user_of(actor)?;
        let actor_session = players.session(user)?;
        let target_user = players.user_of(target)?;
        if players.session(target_user)?.entity() != Some(target) {
            return None;
        }
        let phase = world.resource::<crucible_loop::CurrentRoundPhase>()?;
        if phase.phase != crucible_loop::RoundPhase::InRound {
            return None;
        }
        Some(Self {
            actor,
            target,
            target_net,
            binding: SecurityInput {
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
                    "release".into(),
                    vec![method(&[], vec![task("approach"), task("interact")])],
                ),
                (
                    "approach".into(),
                    vec![method(&["near"], vec![]), method(&[], vec![op("walk")])],
                ),
                ("interact".into(), vec![method(&[], vec![op("use")])]),
            ]),
        }
    })
}

impl TargetTask for ReleaseTask {
    fn visible(&self, _: &World, actor: EntityUid, view: &Observation) -> bool {
        actor == self.actor && view.can_target(self.target_net)
    }
    fn step(&mut self, world: &mut World, actor: EntityUid, view: &Observation) -> GoalStep {
        if actor != self.actor
            || crucible_rounds::active_preset(world) != Some("StationExpanded")
            || ext_station::llm_crew::job_of(world, actor).as_deref() != Some("SecurityOfficer")
        {
            return GoalStep::Stop(GoalStop::UnknownGoal);
        }
        if self.waiting_use {
            if self.binding.sequence == 0 {
                return GoalStep::Stop(GoalStop::UnknownGoal);
            }
            if self.receipt.is_none() {
                self.receipt = UncuffReceipt::capture(world, actor, self.target, self.binding);
            }
            return match self.receipt.as_ref().map(|receipt| receipt.state(world)) {
                Some(UncuffReceiptState::Pending) => GoalStep::Wait { ticks: 1 },
                Some(UncuffReceiptState::Committed) => GoalStep::Done,
                _ => GoalStep::Stop(GoalStop::UnknownGoal),
            };
        }
        if active_hand_item(world, actor) != Ok(None) {
            return GoalStep::Stop(GoalStop::NoTool);
        }
        let mut facts = BTreeSet::new();
        if Self::near(view, self.target_net) {
            facts.insert("near".into());
        }
        let Ok(plan) = domain().plan(
            "release",
            &facts,
            HtnLimits {
                nodes: 24,
                depth: 4,
                output: 3,
            },
        ) else {
            return GoalStep::Stop(GoalStop::UnknownGoal);
        };
        match plan.first().map(String::as_str) {
            Some("walk") => GoalStep::Approach {
                target: self.target_net,
            },
            Some("use") => {
                self.waiting_use = true;
                GoalStep::Act {
                    action: "core.interact".into(),
                    resolved: ResolvedAction {
                        plan: ActionPlan::Input(command(
                            "Use",
                            ButtonState::Down,
                            Some(self.target_net),
                        )),
                        targets: vec![self.target_net],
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
            cancel_uncuff_input(world, actor, self.target, self.binding);
        }
    }
}
