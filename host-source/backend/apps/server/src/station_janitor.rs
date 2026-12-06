//! Observation-bound StationExpanded spill cleaning task.
use crucible_agent_gateway::controller::{GoalStep, GoalStop, TargetTask};
use crucible_agent_gateway::observation::Observation;
use crucible_agent_gateway::registry::{ActionPlan, ResolvedAction, command};
use crucible_ai::htn::{HtnDomain, HtnLimits, HtnMethod, HtnStep};
use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_interaction::active_hand_item;
use crucible_items::{
    ItemLocation, StorageContainer, TAKE_STORED_ITEM, equipment_location, item_location,
};
use crucible_players::Players;
use crucible_replication::{ButtonState, ClientEvent, InputPayload, NeutralValue};
use ext_station::{MopInput, MopReceipt, MopReceiptState, cancel_mop_input};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// Only a selected visible target is accepted by the registry before this is constructed.
pub struct JanitorTask {
    actor: EntityUid,
    target: EntityUid,
    target_net: NetEntity,
    mop: EntityUid,
    mop_net: NetEntity,
    binding: MopInput,
    waiting_use: bool,
    receipt: Option<MopReceipt>,
}

impl JanitorTask {
    /// Validate the preset, role and selected held or opened-own-storage mop.
    pub fn new(
        world: &World,
        actor: EntityUid,
        target_net: NetEntity,
        mop_net: NetEntity,
    ) -> Option<Self> {
        if crucible_rounds::active_preset(world) != Some("StationExpanded")
            || ext_station::llm_crew::job_of(world, actor).as_deref() != Some("Janitor")
        {
            return None;
        }
        let target = world.entity_by_net(target_net)?;
        let mop = world.entity_by_net(mop_net)?;
        if actor == target
            || world.terminating_or_deleted(target)
            || world.terminating_or_deleted(mop)
            || world.entity_meta(target).and_then(|m| m.prototype()) != Some("PuddleSmear")
            || world.entity_meta(mop).and_then(|m| m.prototype()) != Some("MopItem")
            || !(active_hand_item(world, actor) == Ok(Some(mop))
                || Self::own_open_storage(world, actor, mop).is_some())
        {
            return None;
        }
        let players = world.resource::<Players>()?;
        let user = players.user_of(actor)?;
        let actor_session = players.session(user)?;
        let phase = world.resource::<crucible_loop::CurrentRoundPhase>()?;
        if phase.phase != crucible_loop::RoundPhase::InRound {
            return None;
        }
        Some(Self {
            actor,
            target,
            target_net,
            mop,
            mop_net,
            binding: MopInput {
                connection: actor_session.connection(),
                generation: actor_session.control_generation(),
                round: phase.round,
                sequence: 0,
            },
            waiting_use: false,
            receipt: None,
        })
    }
    fn own_open_storage(world: &World, actor: EntityUid, mop: EntityUid) -> Option<NetEntity> {
        let ItemLocation::Storage(location) = item_location(world, mop)? else {
            return None;
        };
        let storage = location.owner;
        if equipment_location(world, storage).is_none_or(|location| location.owner != actor)
            || world.get::<StorageContainer>(storage)?.viewer() != Some(actor)
        {
            return None;
        }
        world.net_entity(storage)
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
                    vec![method(
                        &[],
                        vec![task("acquire"), task("approach"), task("interact")],
                    )],
                ),
                (
                    "acquire".into(),
                    vec![
                        method(&["held"], vec![]),
                        method(&["stored"], vec![op("take")]),
                    ],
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

impl TargetTask for JanitorTask {
    fn visible(&self, world: &World, actor: EntityUid, view: &Observation) -> bool {
        actor == self.actor
            && (self
                .receipt
                .as_ref()
                .is_some_and(|r| r.state(world, actor) == MopReceiptState::Committed)
                || (view.can_target(self.target_net) && view.can_target(self.mop_net)))
    }
    fn step(&mut self, world: &mut World, actor: EntityUid, view: &Observation) -> GoalStep {
        if actor != self.actor
            || crucible_rounds::active_preset(world) != Some("StationExpanded")
            || ext_station::llm_crew::job_of(world, actor).as_deref() != Some("Janitor")
        {
            return GoalStep::Stop(GoalStop::UnknownGoal);
        }
        if self.waiting_use {
            if self.binding.sequence == 0 {
                return GoalStep::Stop(GoalStop::UnknownGoal);
            }
            if self.receipt.is_none() {
                self.receipt =
                    MopReceipt::capture(world, actor, self.target, self.mop, self.binding);
            }
            return match self
                .receipt
                .as_ref()
                .map(|receipt| receipt.state(world, actor))
            {
                Some(MopReceiptState::Pending) => GoalStep::Wait { ticks: 1 },
                Some(MopReceiptState::Committed) => GoalStep::Done,
                _ => GoalStep::Stop(GoalStop::UnknownGoal),
            };
        }
        let hand = active_hand_item(world, actor);
        let mut facts = BTreeSet::new();
        let storage = if hand == Ok(Some(self.mop)) {
            facts.insert("held".into());
            None
        } else if hand == Ok(None) {
            let Some(storage) = Self::own_open_storage(world, actor, self.mop) else {
                return GoalStep::Stop(GoalStop::NoTool);
            };
            if !view
                .own_inventory
                .storages
                .get(&storage)
                .is_some_and(|s| s.open && s.items.contains_key(&self.mop_net))
            {
                return GoalStep::Stop(GoalStop::NoTool);
            }
            facts.insert("stored".into());
            Some(storage)
        } else {
            return GoalStep::Stop(GoalStop::NoTool);
        };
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
            Some("take") => {
                let Some(storage) = storage else {
                    return GoalStep::Stop(GoalStop::NoTool);
                };
                GoalStep::Act {
                    action: "core.take_stored".into(),
                    resolved: ResolvedAction {
                        plan: ActionPlan::Input(InputPayload::Event(ClientEvent {
                            name: TAKE_STORED_ITEM.into(),
                            value: NeutralValue::Struct(vec![
                                ("storage".into(), NeutralValue::Entity(storage)),
                                ("item".into(), NeutralValue::Entity(self.mop_net)),
                            ]),
                        })),
                        targets: vec![storage, self.mop_net],
                    },
                }
            }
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
            cancel_mop_input(world, actor, self.target, self.mop, self.binding);
        }
    }
}
