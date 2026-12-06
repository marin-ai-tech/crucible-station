//! Observation-bound delivery to a visible player; success means a confirmed floor drop.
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
    CargoDropInput, arm_cargo_delivery, cancel_cargo_delivery, cargo_delivery_committed,
    take_cargo_delivery,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

pub struct CargoTask {
    actor: EntityUid,
    recipient: EntityUid,
    recipient_net: NetEntity,
    item: EntityUid,
    item_net: NetEntity,
    input: CargoDropInput,
    waiting_drop: bool,
}

impl CargoTask {
    pub fn new(
        world: &World,
        actor: EntityUid,
        recipient_net: NetEntity,
        item_net: NetEntity,
    ) -> Option<Self> {
        if crucible_rounds::active_preset(world) != Some("StationExpanded")
            || ext_station::llm_crew::job_of(world, actor).as_deref() != Some("CargoTechnician")
        {
            return None;
        }
        let recipient = world.entity_by_net(recipient_net)?;
        let item = world.entity_by_net(item_net)?;
        if actor == recipient
            || world.terminating_or_deleted(recipient)
            || world.terminating_or_deleted(item)
            || active_hand_item(world, actor) != Ok(None)
            || item_location(world, item).is_some()
            || world.entity_meta(item).and_then(|m| m.prototype()) != Some("SheetSteel10")
        {
            return None;
        }
        let players = world.resource::<Players>()?;
        let session = players.session(players.user_of(actor)?)?;
        let recipient_session = players.session(players.user_of(recipient)?)?;
        if session.entity() != Some(actor) || recipient_session.entity() != Some(recipient) {
            return None;
        }
        let phase = world.resource::<crucible_loop::CurrentRoundPhase>()?;
        if phase.phase != crucible_loop::RoundPhase::InRound {
            return None;
        }
        Some(Self {
            actor,
            recipient,
            recipient_net,
            item,
            item_net,
            input: CargoDropInput {
                connection: session.connection(),
                generation: session.control_generation(),
                round: phase.round,
                sequence: 0,
            },
            waiting_drop: false,
        })
    }

    fn near(view: &Observation, target: NetEntity) -> bool {
        let Some(a) = view.self_position() else {
            return false;
        };
        let Some(entity) = view
            .entities
            .get(&target)
            .filter(|e| e.grid == view.grid && view.grid.is_some())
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
                    "deliver".into(),
                    vec![method(
                        &[],
                        vec![task("acquire"), task("approach"), op("drop")],
                    )],
                ),
                (
                    "acquire".into(),
                    vec![
                        method(&["held"], vec![]),
                        method(&["near_item"], vec![op("pickup")]),
                        method(&[], vec![op("walk_item"), op("pickup")]),
                    ],
                ),
                (
                    "approach".into(),
                    vec![
                        method(&["near_recipient"], vec![]),
                        method(&[], vec![op("walk_recipient")]),
                    ],
                ),
            ]),
        }
    })
}

impl TargetTask for CargoTask {
    fn visible(&self, world: &World, actor: EntityUid, view: &Observation) -> bool {
        actor == self.actor
            && ((self.waiting_drop
                && self.input.sequence != 0
                && cargo_delivery_committed(world, actor, self.item, self.recipient, self.input))
                || (view.can_target(self.recipient_net) && view.can_target(self.item_net)))
    }
    fn step(&mut self, world: &mut World, actor: EntityUid, view: &Observation) -> GoalStep {
        if actor != self.actor
            || crucible_rounds::active_preset(world) != Some("StationExpanded")
            || ext_station::llm_crew::job_of(world, actor).as_deref() != Some("CargoTechnician")
        {
            return GoalStep::Stop(GoalStop::UnknownGoal);
        }
        if self.waiting_drop {
            return if self.input.sequence != 0
                && take_cargo_delivery(world, actor, self.item, self.recipient, self.input)
            {
                GoalStep::Done
            } else {
                GoalStep::Stop(GoalStop::UnknownGoal)
            };
        }
        let held = active_hand_item(world, actor);
        let mut facts = BTreeSet::new();
        if held == Ok(Some(self.item)) {
            facts.insert("held".into());
        } else if held != Ok(None) || item_location(world, self.item).is_some() {
            return GoalStep::Stop(GoalStop::NoTool);
        }
        if Self::near(view, self.item_net) {
            facts.insert("near_item".into());
        }
        if Self::near(view, self.recipient_net) {
            facts.insert("near_recipient".into());
        }
        let Ok(plan) = domain().plan(
            "deliver",
            &facts,
            HtnLimits {
                nodes: 24,
                depth: 4,
                output: 4,
            },
        ) else {
            return GoalStep::Stop(GoalStop::UnknownGoal);
        };
        match plan.first().map(String::as_str) {
            Some("walk_item") => GoalStep::Approach {
                target: self.item_net,
            },
            Some("walk_recipient") => GoalStep::Approach {
                target: self.recipient_net,
            },
            Some("pickup") => GoalStep::Act {
                action: "core.pick_up".into(),
                resolved: ResolvedAction {
                    plan: ActionPlan::Input(command("Use", ButtonState::Down, Some(self.item_net))),
                    targets: vec![self.item_net],
                },
            },
            Some("drop") => {
                self.waiting_drop = true;
                GoalStep::Act {
                    action: "core.drop".into(),
                    resolved: ResolvedAction {
                        plan: ActionPlan::Input(command("Drop", ButtonState::Down, None)),
                        targets: vec![self.recipient_net, self.item_net],
                    },
                }
            }
            _ => GoalStep::Stop(GoalStop::UnknownGoal),
        }
    }
    fn dispatched_bound(&mut self, world: &mut World, actor: EntityUid, sequence: u32) -> bool {
        if !self.waiting_drop {
            return true;
        }
        self.input.sequence = sequence;
        actor == self.actor
            && arm_cargo_delivery(world, actor, self.item, self.recipient, self.input)
    }
    fn cancel(&mut self, world: &mut World, actor: EntityUid) {
        if actor == self.actor && self.waiting_drop && self.input.sequence != 0 {
            cancel_cargo_delivery(world, actor, self.input);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decomposes_delivery_from_current_facts() {
        let limits = HtnLimits {
            nodes: 24,
            depth: 4,
            output: 4,
        };
        let plan = |facts: &[&str]| {
            domain()
                .plan(
                    "deliver",
                    &facts.iter().map(|s| (*s).to_owned()).collect(),
                    limits,
                )
                .unwrap()
        };
        assert_eq!(plan(&[]), ["walk_item", "pickup", "walk_recipient", "drop"]);
        assert_eq!(plan(&["held", "near_recipient"]), ["drop"]);
    }
}
