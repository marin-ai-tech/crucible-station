//! Server scenarios of the Station LLM crew: seating of agent seats,
//! `station.*` actions through the gateway controller with the Station rules, catalog replies, the offer
//! frame and admission to hidden roles. Agent input goes through the shared player input pipeline.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crucible_agent_gateway::controller::{
    ActionController, DecisionInterruption, DecisionOutcome, DecisionRejection,
};
use crucible_agent_gateway::observation::Observation;
use crucible_agent_gateway::registry::{ActionRegistry, ActionRequest};
use crucible_agent_gateway::service_protocol::{
    ActionDefinitionDto, Lease, ObservationDto, ServerMessage, write_frame,
};
use crucible_comms::{CommsEvent, MessageKind, drain_events};
use crucible_damage::{DamageAmount, DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{EntityUid, World};
use crucible_ext::{LaunchConfig, ServerRuntime};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2, set_local_position};
use crucible_players::{ConnectionId, NetUserId, PlayerManager, Players, RolePriority};
use crucible_roles::{AdmissionContext, character_info, set_preferences};
use crucible_rounds::evacuation_countdown;
use ext_station::classic_antagonist::set_lobby_consent;
use ext_station::llm_crew::{
    AgentSeatKind, LlmCrewCatalogue, job_of, llm_hidden_roles, set_agent_crew, set_llm_hidden_roles,
};
use serde_json::{Value, json};

use super::*;
use crate::agent_game::read_observation;
use crate::agent_round::AgentRound;
use crate::agent_seats::{AgentSeat, SeatLayout, SeatPolicy, StationPlacement};

pub(crate) const EXPANDED: &str = "StationExpanded";
const CLASSIC: &str = "StationClassic";
const COVERT: &str = "StationClassicCovert";
const CONSOLE_AT: Vec2 = Vec2::new(14.5, 19.5);
const AT_CONSOLE: Vec2 = Vec2::new(14.5, 18.5);
const NEAR_CONSOLE: Vec2 = Vec2::new(13.5, 18.5);
const SABOTEUR: &str = "station-classic-saboteur";

pub(crate) struct Stand {
    pub(crate) runtime: ServerRuntime,
    next: u64,
}

impl Stand {
    pub(crate) fn new(preset: &str) -> Self {
        Self::with_config(preset, ext_station::config_for_preset(preset))
    }

    pub(crate) fn with_config(preset: &str, config: LaunchConfig) -> Self {
        let runtime = ext_station::launcher_with_round_preset(preset)
            .launch(config)
            .unwrap();
        Self { runtime, next: 1 }
    }

    pub(crate) fn world(&mut self) -> &mut World {
        self.runtime.world_mut()
    }

    /// A ready lobby participant; `job` is a high preference, like a human in the lobby.
    pub(crate) fn join(&mut self, user: &str, job: Option<&str>) -> NetUserId {
        let user = NetUserId::new(user);
        let connection = ConnectionId(self.next);
        self.next += 1;
        let world = self.runtime.world_mut();
        PlayerManager::begin_connect(world, &user, user.as_str(), connection, Duration::ZERO);
        PlayerManager::finish_connect(world, &user).unwrap();
        if let Some(job) = job {
            set_preferences(
                world,
                &user,
                BTreeMap::from([(job.to_owned(), RolePriority::High)]),
            );
        }
        self.runtime.rounds_mut().add_player(user.clone());
        self.runtime.rounds_mut().set_ready(user.clone(), true);
        user
    }

    fn connection(&self, user: &NetUserId) -> ConnectionId {
        self.runtime
            .world()
            .resource::<Players>()
            .unwrap()
            .session(user)
            .unwrap()
            .connection()
    }

    pub(crate) fn start(&mut self) {
        self.runtime.rounds_mut().request_start();
        self.runtime.tick();
        assert_eq!(self.runtime.rounds().phase(), RoundPhase::InRound);
    }

    pub(crate) fn body(&self, user: &NetUserId) -> EntityUid {
        self.runtime
            .world()
            .resource::<Players>()
            .unwrap()
            .session(user)
            .and_then(|session| session.entity())
            .unwrap_or_else(|| panic!("{user} has no body"))
    }

    pub(crate) fn job(&self, user: &NetUserId) -> Option<String> {
        job_of(self.runtime.world(), self.body(user))
    }

    pub(crate) fn place(&mut self, user: &NetUserId, at: Vec2) {
        let body = self.body(user);
        set_local_position(self.world(), body, at).unwrap();
    }

    pub(crate) fn catalogue(&self) -> Arc<LlmCrewCatalogue> {
        Arc::new(LlmCrewCatalogue::from_world(self.runtime.world()).unwrap())
    }

    fn entity(&self, prototype: &str, at: Vec2) -> EntityUid {
        let world = self.runtime.world();
        world
            .entities()
            .into_iter()
            .find(|&uid| {
                world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype)
                    && world
                        .get::<Transform>(uid)
                        .is_some_and(|transform| transform.local_position() == at)
            })
            .unwrap_or_else(|| panic!("no {prototype} at {at:?}"))
    }
}

/// An LLM seat under the gateway control with the Station rules.
pub(crate) struct Agent {
    user: NetUserId,
    controller: ActionController,
    registry: ActionRegistry,
    decisions: u32,
    /// Addressed speech refusals from the observations of this seat.
    rejections: Vec<crucible_comms::CommsReject>,
}

impl Agent {
    pub(crate) fn new(stand: &Stand, user: &NetUserId) -> Self {
        let rules: Arc<dyn ActionRules> = Arc::new(StationRules::new(stand.catalogue()));
        Self {
            user: user.clone(),
            controller: ActionController::with_rules(user.clone(), rules),
            registry: ActionRegistry::for_extension(ext_station::ID, &[&STATION_ACTIONS]).unwrap(),
            decisions: 0,
            rejections: Vec::new(),
        }
    }

    /// The observation of the current tick: the server step and the frame of this seat.
    pub(crate) fn observe(&mut self, stand: &mut Stand) -> (Observation, Vec<DecisionOutcome>) {
        stand.runtime.tick();
        let world = stand.world();
        let mut view =
            read_observation(world, &self.user, SeatPolicy::Llm, true).expect("seat frame");
        self.rejections
            .extend(view.speech_rejections.iter().cloned());
        let mut finished = Vec::new();
        while let Some(update) = self.controller.advance_observation(world, &mut view) {
            finished.push(update.outcome);
        }
        (view, finished)
    }

    pub(crate) fn decide(
        &mut self,
        stand: &mut Stand,
        name: &str,
        arguments: Value,
    ) -> DecisionOutcome {
        let (view, _) = self.observe(stand);
        self.submit(stand, &view, name, arguments)
    }

    fn submit(
        &mut self,
        stand: &mut Stand,
        view: &Observation,
        name: &str,
        arguments: Value,
    ) -> DecisionOutcome {
        self.decisions += 1;
        let request = ActionRequest {
            name: name.to_owned(),
            arguments: serde_json::from_value(arguments).unwrap(),
        };
        let id = format!("decision-{}", self.decisions);
        self.controller
            .submit(stand.world(), view, &self.registry, &id, &request)
    }

    /// Executes an accepted decision to completion and returns its outcome.
    pub(crate) fn finish(&mut self, stand: &mut Stand) -> DecisionOutcome {
        for _ in 0..30 {
            let (_, finished) = self.observe(stand);
            if let Some(outcome) = finished.last() {
                return *outcome;
            }
        }
        panic!("the decision did not finish");
    }

    fn net(&self, stand: &Stand, entity: EntityUid) -> u32 {
        stand.runtime.world().net_entity(entity).unwrap().raw()
    }
}

pub(crate) fn llm(number: u8) -> NetUserId {
    AgentSeat::llm(number).user()
}

#[test]
fn janitor_llm_assignment_and_observed_cleaning_inputs() {
    use crucible_ext::SpawnExt;
    let mut stand = Stand::new(EXPANDED);
    for (role, count) in [
        ("MedicalDoctor", 2),
        ("StationEngineer", 2),
        ("SecurityOfficer", 2),
        ("Chemist", 1),
        ("AtmosphericTechnician", 1),
        ("CargoTechnician", 2),
    ] {
        for n in 0..count {
            stand.join(&format!("occupy-{role}-{n}"), Some(role));
        }
    }
    let outsider = stand.join("janitor-outsider", Some("Passenger"));
    let mut round = AgentRound::new(
        SeatLayout {
            llm: 1,
            scripted: 0,
        },
        Box::new(StationPlacement),
        false,
        false,
    );
    round.set(&mut stand.runtime, true, None).unwrap();
    stand.start();
    let user = llm(1);
    assert_eq!(stand.job(&user).as_deref(), Some("Janitor"));
    stand.place(&user, Vec2::new(19.5, 8.5));
    let body = stand.body(&user);
    let grid = stand
        .runtime
        .world()
        .get::<Transform>(body)
        .unwrap()
        .parent()
        .unwrap();
    let puddle = stand.world().spawn_prototype("PuddleSmear").unwrap();
    crucible_map::place(stand.world(), puddle, Some(grid), Vec2::new(20.5, 8.5), 0.0).unwrap();
    let puddle_net = stand.runtime.world().net_entity(puddle).unwrap();
    let mut agent = Agent::new(&stand, &user);
    let (view, _) = agent.observe(&mut stand);
    assert!(
        view.can_target(puddle_net),
        "prepared spill must be visible"
    );
    assert_eq!(
        agent.decide(&mut stand, "core.toggle_storage", json!({"slot":"back"})),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    let (view, _) = agent.observe(&mut stand);
    let mop = view
        .own_inventory
        .storages
        .values()
        .filter(|storage| storage.open)
        .flat_map(|storage| storage.items.keys())
        .copied()
        .find(|&net| {
            stand
                .runtime
                .world()
                .entity_by_net(net)
                .and_then(|uid| stand.runtime.world().entity_meta(uid))
                .and_then(|meta| meta.prototype())
                == Some("MopItem")
        });
    let mop = mop.expect("opened own storage must contain the mop");
    assert!(
        view.can_target(mop),
        "opened mop must be a valid entity target"
    );
    assert_eq!(
        agent.submit(
            &mut stand,
            &view,
            "station.treat_patient",
            json!({"patient":puddle_net.raw(),"dose":mop.raw()})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    use crucible_agent_gateway::registry::{
        ActionArguments, ActionDefinition, ActionField, ActionPlan, ActionReject, FieldKind,
    };
    fn resolve(
        args: &ActionArguments,
        _: crucible_ecs::NetEntity,
    ) -> Result<ActionPlan, ActionReject> {
        Ok(ActionPlan::TargetTask {
            target: args
                .entity("puddle")
                .ok_or(ActionReject::InvalidArguments)?,
            item: args.entity("mop").ok_or(ActionReject::InvalidArguments)?,
        })
    }
    assert!(agent.registry.register(
        ActionDefinition {
            name: "test.unknown_task",
            fields: &[
                ActionField {
                    name: "puddle",
                    kind: FieldKind::Entity,
                    required: true
                },
                ActionField {
                    name: "mop",
                    kind: FieldKind::Entity,
                    required: true
                },
            ]
        },
        resolve
    ));
    assert_eq!(
        agent.submit(
            &mut stand,
            &view,
            "test.unknown_task",
            json!({"puddle":puddle_net.raw(),"mop":mop.raw()})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    let outsider_body = stand.body(&outsider);
    assert!(
        crate::station_janitor::JanitorTask::new(
            stand.runtime.world(),
            outsider_body,
            puddle_net,
            mop
        )
        .is_none()
    );
    let mut hidden = view.clone();
    hidden.entities.remove(&puddle_net);
    assert_eq!(
        agent.submit(
            &mut stand,
            &hidden,
            "station.clean_spill",
            json!({"puddle":puddle_net.raw(),"mop":mop.raw()})
        ),
        DecisionOutcome::Rejected(DecisionRejection::Form(ActionReject::TargetUnavailable))
    );
    let mut hidden_mop = view.clone();
    hidden_mop.entities.remove(&mop);
    assert_eq!(
        agent.submit(
            &mut stand,
            &hidden_mop,
            "station.clean_spill",
            json!({"puddle":puddle_net.raw(),"mop":mop.raw()})
        ),
        DecisionOutcome::Rejected(DecisionRejection::Form(ActionReject::TargetUnavailable))
    );
    let storage = *view
        .own_inventory
        .storages
        .iter()
        .find(|(_, st)| st.open && st.items.contains_key(&mop))
        .unwrap()
        .0;
    assert_eq!(
        agent.decide(
            &mut stand,
            "core.close_storage",
            json!({"storage":storage.raw()})
        ),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    agent.observe(&mut stand);
    assert!(
        crate::station_janitor::JanitorTask::new(stand.runtime.world(), body, puddle_net, mop)
            .is_none(),
        "closed storage must not authorize a mop"
    );
    assert_eq!(
        agent.decide(&mut stand, "core.toggle_storage", json!({"slot":"back"})),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    let (view, _) = agent.observe(&mut stand);
    assert_eq!(
        agent.submit(
            &mut stand,
            &view,
            "station.clean_spill",
            json!({"puddle":puddle_net.raw(),"mop":mop.raw()})
        ),
        DecisionOutcome::InProgress
    );
    let mut completed = false;
    for _ in 0..300 {
        let (_, outcomes) = agent.observe(&mut stand);
        if outcomes.contains(&DecisionOutcome::Completed) {
            completed = true;
            break;
        }
        assert!(
            !outcomes
                .iter()
                .any(|o| matches!(o, DecisionOutcome::Interrupted(_))),
            "{outcomes:?}"
        );
    }
    assert!(completed, "cleaning should complete after deletion");
    assert!(!stand.runtime.world().exists(puddle));
    let stolen_spill = stand.world().spawn_prototype("PuddleSmear").unwrap();
    crucible_map::place(
        stand.world(),
        stolen_spill,
        Some(grid),
        Vec2::new(20.5, 8.5),
        0.0,
    )
    .unwrap();
    let stolen_net = stand.runtime.world().net_entity(stolen_spill).unwrap();
    assert_eq!(
        agent.decide(
            &mut stand,
            "station.clean_spill",
            json!({"puddle":stolen_net.raw(),"mop":mop.raw()})
        ),
        DecisionOutcome::InProgress
    );
    let mop_uid = stand.runtime.world().entity_by_net(mop).unwrap();
    let outsider_slot = stand
        .runtime
        .world()
        .get::<crucible_interaction::Hands>(outsider_body)
        .unwrap()
        .active_slot()
        .to_owned();
    let own_slot = stand
        .runtime
        .world()
        .get::<crucible_interaction::Hands>(body)
        .unwrap()
        .active_slot()
        .to_owned();
    let source = crucible_items::EquipmentLocation {
        owner: body,
        slot: own_slot.clone(),
    };
    crucible_items::move_to_slot(
        stand.world(),
        mop_uid,
        Some(&source),
        outsider_body,
        &outsider_slot,
    )
    .unwrap();
    let mut lost = false;
    for _ in 0..100 {
        let (_, outcomes) = agent.observe(&mut stand);
        lost |= outcomes
            .iter()
            .any(|o| matches!(o, DecisionOutcome::Interrupted(_)));
    }
    assert!(lost, "loss of the selected mop must interrupt");
    assert!(stand.runtime.world().exists(stolen_spill));
    let source = crucible_items::EquipmentLocation {
        owner: outsider_body,
        slot: outsider_slot,
    };
    crucible_items::move_to_slot(stand.world(), mop_uid, Some(&source), body, &own_slot).unwrap();
    stand.world().delete(stolen_spill);
    for after_start in [false, true] {
        let next = stand.world().spawn_prototype("PuddleSmear").unwrap();
        crucible_map::place(stand.world(), next, Some(grid), Vec2::new(20.5, 8.5), 0.0).unwrap();
        let net = stand.runtime.world().net_entity(next).unwrap();
        assert_eq!(
            agent.decide(
                &mut stand,
                "station.clean_spill",
                json!({"puddle":net.raw(),"mop":mop.raw()})
            ),
            DecisionOutcome::InProgress
        );
        let mut stopped = false;
        for _ in 0..100 {
            let (view, outcomes) = agent.observe(&mut stand);
            assert!(
                outcomes.is_empty(),
                "unexpected outcome before cancel: {outcomes:?}"
            );
            let world = stand.runtime.world();
            let started = world
                .get::<crucible_interaction::DoAfterProgress>(body)
                .is_some_and(|p| p.outcome.is_none());
            let queued = world
                .resource::<crucible_replication::ReplicationState>()
                .unwrap()
                .lock()
                .inputs()
                .pending(&user)
                > 0;
            if (after_start && started) || (!after_start && queued && !started) {
                assert_eq!(
                    agent.submit(
                        &mut stand,
                        &view,
                        "core.toggle_storage",
                        json!({"slot":"back"})
                    ),
                    DecisionOutcome::InProgress
                );
                stopped = true;
                break;
            }
        }
        assert!(
            stopped,
            "missed cleaning cancellation boundary: {after_start}"
        );
        for _ in 0..150 {
            agent.observe(&mut stand);
        }
        assert!(
            stand.runtime.world().exists(next),
            "cancelled cleaning must preserve spill"
        );
        stand.world().delete(next);
    }
}

#[test]
fn cargo_llm_assignment_and_visible_pickup_drop_fixture() {
    use crucible_ext::SpawnExt;
    use crucible_interaction::active_hand_item;
    let mut stand = Stand::new(EXPANDED);
    for (role, count) in [
        ("MedicalDoctor", 2),
        ("StationEngineer", 2),
        ("SecurityOfficer", 2),
        ("Chemist", 1),
        ("AtmosphericTechnician", 1),
    ] {
        for n in 0..count {
            stand.join(&format!("cargo-occupy-{role}-{n}"), Some(role));
        }
    }
    let recipient = stand.join("cargo-recipient", Some("Passenger"));
    let mut round = AgentRound::new(
        SeatLayout {
            llm: 1,
            scripted: 0,
        },
        Box::new(StationPlacement),
        false,
        false,
    );
    round.set(&mut stand.runtime, true, None).unwrap();
    stand.start();
    let user = llm(1);
    assert_eq!(stand.job(&user).as_deref(), Some("CargoTechnician"));
    stand.place(&user, Vec2::new(18.5, 8.5));
    stand.place(&recipient, Vec2::new(20.5, 8.5));
    let actor = stand.body(&user);
    let recipient_body = stand.body(&recipient);
    let grid = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .parent()
        .unwrap();
    let item = stand.world().spawn_prototype("SheetSteel10").unwrap();
    crucible_map::place(stand.world(), item, Some(grid), Vec2::new(19.5, 8.5), 0.0).unwrap();
    let item_net = stand.runtime.world().net_entity(item).unwrap();
    let target_net = stand.runtime.world().net_entity(recipient_body).unwrap();
    let mut agent = Agent::new(&stand, &user);
    let (view, _) = agent.observe(&mut stand);
    assert!(view.can_target(item_net) && view.can_target(target_net));
    assert_eq!(
        agent.submit(
            &mut stand,
            &view,
            "core.pick_up",
            json!({"target":item_net.raw()})
        ),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    agent.observe(&mut stand);
    assert_eq!(
        active_hand_item(stand.runtime.world(), actor),
        Ok(Some(item))
    );
    stand.place(&user, Vec2::new(19.5, 8.5));
    assert_eq!(
        agent.decide(&mut stand, "core.drop", json!({})),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    agent.observe(&mut stand);
    assert_eq!(active_hand_item(stand.runtime.world(), actor), Ok(None));
    assert!(crucible_items::item_location(stand.runtime.world(), item).is_none());
    assert_eq!(
        stand
            .runtime
            .world()
            .get::<Transform>(item)
            .unwrap()
            .local_position(),
        Vec2::new(19.5, 8.5)
    );
}

#[test]
fn explicit_job_quota_drop_revokes_llm_seat_without_clearing_scripted() {
    let mut stand = Stand::new(EXPANDED);
    let mut round = AgentRound::new(
        SeatLayout {
            llm: 1,
            scripted: 1,
        },
        Box::new(StationPlacement),
        true,
        false,
    )
    .with_llm_jobs(BTreeMap::from([(1, "CargoTechnician".to_owned())]));
    round.set(&mut stand.runtime, true, Some(1)).unwrap();
    assert!(round.allowed_round().is_some());
    let result = round.prepare_lobby(&mut stand.runtime, Some(0)).unwrap();
    assert!(result.contains("requested LLM job seat is unavailable"));
    assert!(round.allowed_round().is_none());
    let permit = stand
        .runtime
        .world()
        .resource::<crate::agent_round::AgentPermit>()
        .unwrap();
    assert_eq!(permit.layout.llm, 0);
    assert_eq!(permit.layout.scripted, 1);
    assert!(round.set(&mut stand.runtime, true, Some(0)).is_err());
    assert!(round.allowed_round().is_none());
}

#[test]
fn invalid_programmatic_job_never_admits_llm() {
    let mut stand = Stand::new(EXPANDED);
    let mut round = AgentRound::new(
        SeatLayout {
            llm: 1,
            scripted: 1,
        },
        Box::new(StationPlacement),
        true,
        false,
    )
    .with_llm_jobs(BTreeMap::from([(1, "Captain".to_owned())]));
    assert!(round.set(&mut stand.runtime, true, Some(1)).is_err());
    assert!(round.allowed_round().is_none());
    let permit = stand
        .runtime
        .world()
        .resource::<crate::agent_round::AgentPermit>()
        .unwrap();
    assert_eq!(permit.layout.llm, 0);
    assert_eq!(permit.layout.scripted, 1);
}

#[test]
fn explicit_jobs_obey_capacity_and_leave_scripted_passenger() {
    let mut stand = Stand::new(EXPANDED);
    let mut round = AgentRound::new(
        SeatLayout {
            llm: 3,
            scripted: 1,
        },
        Box::new(StationPlacement),
        true,
        false,
    )
    .with_llm_jobs(BTreeMap::from([
        (1, "CargoTechnician".to_owned()),
        (2, "CargoTechnician".to_owned()),
        (3, "CargoTechnician".to_owned()),
    ]));
    round.set(&mut stand.runtime, true, Some(3)).unwrap();
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("CargoTechnician"));
    assert_eq!(stand.job(&llm(2)).as_deref(), Some("CargoTechnician"));
    assert_eq!(stand.job(&llm(3)).as_deref(), Some("Passenger"));
    assert_eq!(
        stand.job(&AgentSeat::scripted(0).user()).as_deref(),
        Some("Passenger")
    );
}

#[test]
fn explicit_cargo_job_respects_human_vacancies() {
    for occupied in [false, true] {
        let mut stand = Stand::new(EXPANDED);
        if occupied {
            stand.join("human-cargo-a", Some("CargoTechnician"));
            stand.join("human-cargo-b", Some("CargoTechnician"));
        }
        let mut round = AgentRound::new(
            SeatLayout {
                llm: 1,
                scripted: 1,
            },
            Box::new(StationPlacement),
            true,
            false,
        )
        .with_llm_jobs(BTreeMap::from([(1, "CargoTechnician".to_owned())]));
        round.set(&mut stand.runtime, true, Some(1)).unwrap();
        stand.start();
        assert_eq!(
            stand.job(&llm(1)).as_deref(),
            Some(if occupied {
                "Passenger"
            } else {
                "CargoTechnician"
            })
        );
        if occupied {
            assert_eq!(
                stand.job(&NetUserId::new("human-cargo-a")).as_deref(),
                Some("CargoTechnician")
            );
            assert_eq!(
                stand.job(&NetUserId::new("human-cargo-b")).as_deref(),
                Some("CargoTechnician")
            );
        }
    }
}

#[test]
fn cargo_task_rejects_station_classic_preset() {
    let mut stand = Stand::new(CLASSIC);
    let user = stand.join("cargo-classic", Some("CargoTechnician"));
    let other = stand.join("cargo-classic-recipient", Some("Passenger"));
    stand.start();
    let actor = stand.body(&user);
    let recipient = stand
        .runtime
        .world()
        .net_entity(stand.body(&other))
        .unwrap();
    assert_eq!(
        crucible_rounds::active_preset(stand.runtime.world()),
        Some(CLASSIC)
    );
    assert!(
        crate::station_cargo::CargoTask::new(stand.runtime.world(), actor, recipient, recipient)
            .is_none()
    );
}

#[test]
fn cargo_driver_executes_confirmed_drop_through_controller() {
    use crucible_agent_gateway::registry::{
        ActionArguments, ActionDefinition, ActionField, ActionPlan, ActionReject, FieldKind,
    };
    use crucible_ext::SpawnExt;
    fn resolve(
        args: &ActionArguments,
        _: crucible_ecs::NetEntity,
    ) -> Result<ActionPlan, ActionReject> {
        Ok(ActionPlan::TargetTask {
            target: args
                .entity("recipient")
                .ok_or(ActionReject::InvalidArguments)?,
            item: args.entity("item").ok_or(ActionReject::InvalidArguments)?,
        })
    }
    let mut stand = Stand::new(EXPANDED);
    for (role, count) in [
        ("MedicalDoctor", 2),
        ("StationEngineer", 2),
        ("SecurityOfficer", 2),
        ("Chemist", 1),
        ("AtmosphericTechnician", 1),
    ] {
        for n in 0..count {
            stand.join(&format!("cargo-task-{role}-{n}"), Some(role));
        }
    }
    let recipient = stand.join("cargo-task-recipient", Some("Passenger"));
    let mut round = AgentRound::new(
        SeatLayout {
            llm: 1,
            scripted: 0,
        },
        Box::new(StationPlacement),
        false,
        false,
    );
    round.set(&mut stand.runtime, true, None).unwrap();
    stand.start();
    let user = llm(1);
    assert_eq!(stand.job(&user).as_deref(), Some("CargoTechnician"));
    stand.place(&user, Vec2::new(19.5, 8.5));
    stand.place(&recipient, Vec2::new(20.5, 8.5));
    let actor = stand.body(&user);
    let recipient_body = stand.body(&recipient);
    let grid = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .parent()
        .unwrap();
    let item = stand.world().spawn_prototype("SheetSteel10").unwrap();
    crucible_map::place(stand.world(), item, Some(grid), Vec2::new(19.5, 8.5), 0.0).unwrap();
    let item_net = stand.runtime.world().net_entity(item).unwrap();
    let recipient_net = stand.runtime.world().net_entity(recipient_body).unwrap();
    assert!(
        crate::station_cargo::CargoTask::new(
            stand.runtime.world(),
            recipient_body,
            stand.runtime.world().net_entity(actor).unwrap(),
            item_net
        )
        .is_none()
    );
    let mut agent = Agent::new(&stand, &user);
    assert!(agent.registry.register(
        ActionDefinition {
            name: "test.cargo_delivery",
            fields: &[
                ActionField {
                    name: "recipient",
                    kind: FieldKind::Entity,
                    required: true
                },
                ActionField {
                    name: "item",
                    kind: FieldKind::Entity,
                    required: true
                },
            ]
        },
        resolve
    ));
    let (mut hidden, _) = agent.observe(&mut stand);
    hidden.entities.remove(&recipient_net);
    assert_eq!(
        agent.submit(
            &mut stand,
            &hidden,
            "test.cargo_delivery",
            json!({"recipient":recipient_net.raw(), "item":item_net.raw()})
        ),
        DecisionOutcome::Rejected(DecisionRejection::Form(
            crucible_agent_gateway::registry::ActionReject::TargetUnavailable
        ))
    );
    assert_eq!(
        agent.decide(
            &mut stand,
            "test.cargo_delivery",
            json!({"recipient":item_net.raw(), "item":item_net.raw()})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    // The item remains visible across empty tiles, but no walkable step leaves the actor's tile.
    let mut original_tiles = Vec::new();
    for dx in -1..=1 {
        for dy in -1..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let index = crucible_map::Vector2i::new(19 + dx, 8 + dy);
            let tile = crucible_map::get_tile(stand.runtime.world(), grid, index).unwrap();
            original_tiles.push((index, tile));
            crucible_map::set_tile(stand.world(), grid, index, crucible_map::Tile::EMPTY).unwrap();
        }
    }
    crucible_map::set_local_position(stand.world(), item, Vec2::new(21.5, 8.5)).unwrap();
    assert_eq!(
        agent.decide(
            &mut stand,
            "test.cargo_delivery",
            json!({"recipient":recipient_net.raw(), "item":item_net.raw()})
        ),
        DecisionOutcome::InProgress
    );
    assert_eq!(
        agent.finish(&mut stand),
        DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked)
    );
    for (index, tile) in original_tiles {
        crucible_map::set_tile(stand.world(), grid, index, tile).unwrap();
    }
    crucible_map::set_local_position(stand.world(), item, Vec2::new(19.5, 8.5)).unwrap();
    assert_eq!(
        agent.decide(
            &mut stand,
            "test.cargo_delivery",
            json!({"recipient":recipient_net.raw(), "item":item_net.raw()})
        ),
        DecisionOutcome::InProgress
    );
    let recipient_slot = stand
        .runtime
        .world()
        .get::<crucible_interaction::Hands>(recipient_body)
        .unwrap()
        .active_slot()
        .to_owned();
    crucible_items::move_to_slot(stand.world(), item, None, recipient_body, &recipient_slot)
        .unwrap();
    assert_eq!(
        agent.finish(&mut stand),
        DecisionOutcome::Interrupted(DecisionInterruption::NoTool)
    );
    let stolen_location = crucible_items::equipment_location(stand.runtime.world(), item)
        .unwrap()
        .clone();
    crucible_items::unequip(stand.world(), item, &stolen_location).unwrap();
    let blocker = stand.world().spawn_prototype("MopItem").unwrap();
    let slot = stand
        .runtime
        .world()
        .get::<crucible_interaction::Hands>(actor)
        .unwrap()
        .active_slot()
        .to_owned();
    crucible_items::move_to_slot(stand.world(), blocker, None, actor, &slot).unwrap();
    assert_eq!(
        agent.decide(
            &mut stand,
            "test.cargo_delivery",
            json!({"recipient":recipient_net.raw(), "item":item_net.raw()})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    let location = crucible_items::equipment_location(stand.runtime.world(), blocker)
        .unwrap()
        .clone();
    crucible_items::unequip(stand.world(), blocker, &location).unwrap();
    assert_eq!(
        agent.decide(
            &mut stand,
            "test.cargo_delivery",
            json!({"recipient":recipient_net.raw(), "item":item_net.raw()})
        ),
        DecisionOutcome::InProgress
    );
    let mut pre_commit_outcome = None;
    for _ in 0..20 {
        stand.runtime.tick();
        let world = stand.world();
        let held = crucible_interaction::active_hand_item(world, actor).unwrap();
        let mut view = read_observation(world, &user, SeatPolicy::Llm, true).unwrap();
        if held == Some(item) {
            view.entities.remove(&recipient_net);
        }
        if let Some(update) = agent.controller.advance_observation(world, &mut view) {
            pre_commit_outcome = Some(update.outcome);
            break;
        }
    }
    assert_eq!(
        pre_commit_outcome,
        Some(DecisionOutcome::Interrupted(
            crucible_agent_gateway::controller::DecisionInterruption::TargetUnavailable
        ))
    );
    assert_eq!(
        crucible_interaction::active_hand_item(stand.runtime.world(), actor),
        Ok(Some(item))
    );
    let location = crucible_items::equipment_location(stand.runtime.world(), item)
        .unwrap()
        .clone();
    crucible_items::unequip(stand.world(), item, &location).unwrap();
    crucible_map::set_parent_with(stand.world(), item, grid, Vec2::new(19.5, 8.5), 0.0).unwrap();
    assert_eq!(
        agent.decide(
            &mut stand,
            "test.cargo_delivery",
            json!({"recipient":recipient_net.raw(), "item":item_net.raw()})
        ),
        DecisionOutcome::InProgress
    );
    let mut held_before = false;
    let mut hidden_after_drop = false;
    let mut outcome = None;
    for _ in 0..30 {
        stand.runtime.tick();
        let world = stand.world();
        let held = crucible_interaction::active_hand_item(world, actor).unwrap();
        if held == Some(item) {
            held_before = true;
        }
        let mut view = read_observation(world, &user, SeatPolicy::Llm, true).unwrap();
        if held_before && held.is_none() {
            view.entities.remove(&item_net);
            view.entities.remove(&recipient_net);
            hidden_after_drop = true;
        }
        if let Some(update) = agent.controller.advance_observation(world, &mut view) {
            outcome = Some(update.outcome);
            break;
        }
    }
    assert!(
        hidden_after_drop,
        "fixture must hide both targets after the drop"
    );
    assert_eq!(outcome, Some(DecisionOutcome::Completed));
    assert_eq!(
        crucible_interaction::active_hand_item(stand.runtime.world(), actor),
        Ok(None)
    );
    assert!(crucible_items::item_location(stand.runtime.world(), item).is_none());
}

// -- Seating ----------------------------------------------------------------------------------

/// Scenario "Vacancies after humans": Captain, both MedicalDoctor seats and one StationEngineer
/// are taken by humans; three LLM seats get the second StationEngineer seat and both SecurityOfficer seats.
#[test]
fn llm_seats_take_the_vacancies_after_the_humans() {
    let mut stand = Stand::new(EXPANDED);
    // Agent seats enter the lobby before humans: the assignment order does not depend on it.
    let agents: Vec<_> = (1..=3)
        .map(|number| stand.join(llm(number).as_str(), Some("Captain")))
        .collect();
    let humans = [
        stand.join("human-captain", Some("Captain")),
        stand.join("human-doctor-a", Some("MedicalDoctor")),
        stand.join("human-doctor-b", Some("MedicalDoctor")),
        stand.join("human-engineer", Some("StationEngineer")),
    ];
    set_agent_crew(
        stand.world(),
        agents
            .iter()
            .map(|user| (user.clone(), AgentSeatKind::Llm))
            .collect(),
    );
    stand.start();
    let jobs: Vec<_> = humans.iter().map(|user| stand.job(user)).collect();
    assert_eq!(
        jobs,
        [
            Some("Captain".into()),
            Some("MedicalDoctor".into()),
            Some("MedicalDoctor".into()),
            Some("StationEngineer".into())
        ]
    );
    let jobs: Vec<_> = agents.iter().map(|user| stand.job(user)).collect();
    assert_eq!(
        jobs,
        [
            Some("StationEngineer".into()),
            Some("SecurityOfficer".into()),
            Some("SecurityOfficer".into())
        ]
    );
}

#[test]
fn atmospheric_goal_is_not_available_to_janitor() {
    let mut stand = Stand::new(EXPANDED);
    let janitor = stand.join("goal-janitor", Some("Janitor"));
    stand.start();
    assert_eq!(stand.job(&janitor).as_deref(), Some("Janitor"));
    assert!(ext_station::expanded::set_sector_powered(
        stand.world(),
        "S2",
        false
    ));
    let body = stand.body(&janitor);
    let catalogue = stand.catalogue();
    assert!(
        catalogue
            .goals_for("AtmosphericTechnician")
            .any(|goal| goal.kind == ext_station::llm_crew::GoalKind::RestorePanel)
    );
    assert!(
        catalogue
            .goals_for("Janitor")
            .all(|goal| goal.kind != ext_station::llm_crew::GoalKind::RestorePanel)
    );
    assert!(
        ext_station::expanded_goals::crew_goals(stand.world(), body, "Janitor", &catalogue)
            .is_empty()
    );
    let mut agent = Agent::new(&stand, &janitor);
    assert_eq!(
        agent.decide(
            &mut stand,
            crate::station_agents::PURSUE_GOAL,
            json!({"goal": "restore-panel:S2"})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    assert_eq!(
        ext_station::expanded::sector_powered(stand.runtime.world(), "S2"),
        Some(false)
    );
}

#[test]
fn full_atmospheric_vacancy_is_not_granted_again() {
    let mut stand = Stand::new(EXPANDED);
    let agent = stand.join(llm(1).as_str(), None);
    for (role, count) in [
        ("MedicalDoctor", 2),
        ("StationEngineer", 2),
        ("SecurityOfficer", 2),
        ("Chemist", 1),
        ("AtmosphericTechnician", 1),
    ] {
        for index in 0..count {
            stand.join(&format!("occupied-{role}-{index}"), Some(role));
        }
    }
    set_agent_crew(stand.world(), vec![(agent.clone(), AgentSeatKind::Llm)]);
    stand.start();
    assert_ne!(stand.job(&agent).as_deref(), Some("AtmosphericTechnician"));
    assert_eq!(stand.job(&agent).as_deref(), Some("CargoTechnician"));
}

#[test]
fn three_closed_llm_seats_do_not_reach_atmospheric_vacancy() {
    let mut stand = Stand::new(EXPANDED);
    let layout = SeatLayout {
        llm: 3,
        scripted: 0,
    };
    let mut round = AgentRound::new(layout, Box::new(StationPlacement), true, false);
    round.set(&mut stand.runtime, true, Some(3)).unwrap();
    stand.start();
    let roles: Vec<_> = (1..=3).map(|index| stand.job(&llm(index))).collect();
    assert_eq!(
        roles,
        [
            Some("MedicalDoctor".into()),
            Some("MedicalDoctor".into()),
            Some("StationEngineer".into())
        ]
    );
}

/// Scenario "All vacancies are taken": humans took 13 standard seats, the LLM seat is Passenger.
#[test]
fn llm_seat_without_a_vacancy_becomes_a_passenger() {
    let mut stand = Stand::new(EXPANDED);
    let agent = stand.join(llm(1).as_str(), Some("MedicalDoctor"));
    let staff = [
        ("Captain", 1),
        ("StationEngineer", 2),
        ("AtmosphericTechnician", 1),
        ("MedicalDoctor", 2),
        ("Chemist", 1),
        ("CargoTechnician", 2),
        ("SecurityOfficer", 2),
        ("Bartender", 1),
        ("Janitor", 1),
    ];
    let mut humans = Vec::new();
    for (job, capacity) in staff {
        for number in 0..capacity {
            humans.push((stand.join(&format!("human-{job}-{number}"), Some(job)), job));
        }
    }
    assert_eq!(humans.len(), 13);
    set_agent_crew(stand.world(), vec![(agent.clone(), AgentSeatKind::Llm)]);
    let scripted = stand.join(AgentSeat::scripted(0).user().as_str(), Some("Captain"));
    set_agent_crew(
        stand.world(),
        vec![
            (agent.clone(), AgentSeatKind::Llm),
            (scripted.clone(), AgentSeatKind::Scripted),
        ],
    );
    stand.start();
    for (user, job) in &humans {
        assert_eq!(stand.job(user).as_deref(), Some(*job), "{user}");
    }
    assert_eq!(stand.job(&agent).as_deref(), Some("Passenger"));
    assert_eq!(stand.job(&scripted).as_deref(), Some("Passenger"));
}

/// The `[LLM]` mark and seats in StationExpanded: admission creates LLM sessions with the mark, `scripted`
/// ones without the mark; without admission there are no LLM sessions.
#[test]
fn expanded_seats_are_marked_and_only_created_with_admission() {
    let mut stand = Stand::new(EXPANDED);
    let requested = SeatLayout {
        llm: 2,
        scripted: 3,
    };
    let mut round = AgentRound::new(requested, Box::new(StationPlacement), true, false);
    assert_eq!(round.prepare_lobby(&mut stand.runtime, None), None);
    let players = stand.runtime.world().resource::<Players>().unwrap();
    assert!(players.session(&llm(1)).is_none());
    for ordinal in 0..3 {
        let seat = AgentSeat::scripted(ordinal).user();
        let session = players.session(&seat).unwrap();
        assert_eq!(session.presentation_badge(), None);
    }

    let message = round.set(&mut stand.runtime, true, None).unwrap();
    assert!(
        message.contains("LLM seats: 2, scripted seats: 3"),
        "{message}"
    );
    let players = stand.runtime.world().resource::<Players>().unwrap();
    for number in 1..=2 {
        let session = players.session(&llm(number)).unwrap();
        assert_eq!(session.presentation_badge(), Some("LLM"));
        assert_eq!(session.presentation_name(), format!("Agent-{number} [LLM]"));
    }
    assert_eq!(
        players
            .session(&AgentSeat::scripted(0).user())
            .unwrap()
            .presentation_name(),
        "Scripted-0"
    );
    // The service plan after admission re-seats the seats before the start.
    let message = round.prepare_lobby(&mut stand.runtime, Some(1)).unwrap();
    assert!(
        message.contains("LLM seats: 1, scripted seats: 4"),
        "{message}"
    );
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("MedicalDoctor"));
    for ordinal in 0..4 {
        let seat = AgentSeat::scripted(ordinal).user();
        assert_eq!(stand.job(&seat).as_deref(), Some("Passenger"));
    }
}

// -- station.* actions ------------------------------------------------------------------------

/// Scenario "A passenger agent does not call an evacuation": access refusal, the countdown does not start.
/// Security with the same action calls an evacuation, the security recall is rejected, the captain recalls.
#[test]
fn passenger_agent_is_refused_at_the_console_and_security_calls() {
    let mut stand = Stand::new(EXPANDED);
    let passenger = stand.join("agent-passenger", Some("Passenger"));
    let security = stand.join("agent-security", Some("SecurityOfficer"));
    let captain = stand.join("agent-captain", Some("Captain"));
    stand.start();
    let console = stand.entity("ComputerComms", CONSOLE_AT);
    stand.place(&passenger, AT_CONSOLE);
    stand.place(&security, NEAR_CONSOLE);
    stand.place(&captain, Vec2::new(15.5, 18.5));

    let mut agent = Agent::new(&stand, &passenger);
    let target = json!({ "console": agent.net(&stand, console) });
    assert_eq!(
        agent.decide(&mut stand, CALL_EVACUATION, target.clone()),
        DecisionOutcome::Rejected(DecisionRejection::AccessDenied)
    );
    for _ in 0..5 {
        agent.observe(&mut stand);
    }
    assert_eq!(evacuation_countdown(stand.runtime.world()), None);

    let mut guard = Agent::new(&stand, &security);
    assert_eq!(
        guard.decide(&mut stand, CALL_EVACUATION, target.clone()),
        DecisionOutcome::InProgress
    );
    assert_eq!(guard.finish(&mut stand), DecisionOutcome::Dispatched);
    guard.observe(&mut stand);
    let countdown = evacuation_countdown(stand.runtime.world()).expect("security called");
    assert_eq!(
        guard.decide(&mut stand, RECALL_EVACUATION, target.clone()),
        DecisionOutcome::Rejected(DecisionRejection::AccessDenied)
    );
    assert_eq!(evacuation_countdown(stand.runtime.world()), Some(countdown));

    let mut command = Agent::new(&stand, &captain);
    assert_eq!(
        command.decide(&mut stand, RECALL_EVACUATION, target),
        DecisionOutcome::InProgress
    );
    assert_eq!(command.finish(&mut stand), DecisionOutcome::Dispatched);
    command.observe(&mut stand);
    assert_eq!(evacuation_countdown(stand.runtime.world()), None);
}

/// Scenario "A medic agent heals with a tool": the same long healing input as a human's,
/// damage decreases, the dose is spent once. An empty hand gets a refusal.
#[test]
fn medic_agent_treats_a_patient_with_the_held_pack() {
    let mut stand = Stand::new(CLASSIC);
    let medic = stand.join("agent-medic", Some("MedicalDoctor"));
    let patient = stand.join("human-patient", Some("Passenger"));
    stand.start();
    assert_eq!(stand.job(&medic).as_deref(), Some("MedicalDoctor"));
    let world = stand.runtime.world();
    let pack = world
        .entities()
        .into_iter()
        .find(|&uid| world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Brutepack1"))
        .expect("a dose on the StationClassic map");
    let grid = world.get::<Transform>(pack).unwrap().parent().unwrap();
    let at = world.get::<Transform>(pack).unwrap().local_position();
    for (user, offset) in [(&medic, 0.0), (&patient, 1.0)] {
        let body = stand.body(user);
        crucible_map::set_parent_with(
            stand.world(),
            body,
            grid,
            Vec2::new(at.x + offset, at.y),
            0.0,
        )
        .unwrap();
    }
    let patient_body = stand.body(&patient);
    let mut hit = DamageSpecifier::default();
    hit.set("Blunt", DamageAmount::from_raw(450));
    apply_damage(stand.world(), patient_body, hit).unwrap();
    let blunt = |stand: &Stand| {
        stand
            .runtime
            .world()
            .get::<Damageable>(patient_body)
            .unwrap()
            .damage()
            .amount("Blunt")
            .raw()
    };
    let before = blunt(&stand);
    assert!(before > 0);

    let mut agent = Agent::new(&stand, &medic);
    let target = json!({ "target": agent.net(&stand, patient_body) });
    assert_eq!(
        agent.decide(&mut stand, USE_TOOL, target.clone()),
        DecisionOutcome::Rejected(DecisionRejection::HandEmpty)
    );
    let pick = json!({ "target": agent.net(&stand, pack) });
    assert_eq!(
        agent.decide(&mut stand, "core.pick_up", pick),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    agent.observe(&mut stand);
    assert_eq!(
        agent.decide(&mut stand, USE_TOOL, target),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    for _ in 0..(30 * 12) {
        agent.observe(&mut stand);
        if blunt(&stand) < before {
            break;
        }
    }
    assert!(blunt(&stand) < before, "the target's damage decreased");
    for _ in 0..60 {
        agent.observe(&mut stand);
    }
    let healed = blunt(&stand);
    assert!(
        !stand.runtime.world().exists(pack),
        "the only dose was spent"
    );
    assert_eq!(blunt(&stand), healed, "the dose was applied once");
}

#[test]
fn security_agent_releases_selected_observed_person_after_commit() {
    use crucible_ext::SpawnExt;
    let mut stand = Stand::new(EXPANDED);
    let officer = stand.join("security-release", Some("SecurityOfficer"));
    let detainer = stand.join("security-detain", Some("SecurityOfficer"));
    let target = stand.join("security-target", Some("Passenger"));
    stand.start();
    assert_eq!(stand.job(&officer).as_deref(), Some("SecurityOfficer"));
    stand.place(&officer, Vec2::new(19.5, 8.5));
    stand.place(&detainer, Vec2::new(20.5, 9.5));
    stand.place(&target, Vec2::new(20.5, 8.5));
    let detainer_body = stand.body(&detainer);
    let target_body = stand.body(&target);
    let slot = stand
        .runtime
        .world()
        .get::<crucible_interaction::Hands>(detainer_body)
        .unwrap()
        .active_slot()
        .to_owned();
    let cuffs = stand.world().spawn_prototype("Handcuffs").unwrap();
    crucible_items::move_to_slot(stand.world(), cuffs, None, detainer_body, &slot).unwrap();
    if stand.runtime.world().has::<Transform>(cuffs) {
        crucible_map::set_parent_with(stand.world(), cuffs, detainer_body, Vec2::ZERO, 0.0)
            .unwrap();
    } else {
        crucible_map::place(stand.world(), cuffs, Some(detainer_body), Vec2::ZERO, 0.0).unwrap();
    }
    stand
        .world()
        .dirty::<crucible_interaction::Hands>(detainer_body);
    let mut actor = Agent::new(&stand, &detainer);
    let target_net = actor.net(&stand, target_body);
    assert_eq!(
        actor.decide(
            &mut stand,
            "station.use_tool",
            json!({"target": target_net})
        ),
        DecisionOutcome::InProgress
    );
    assert_eq!(actor.finish(&mut stand), DecisionOutcome::Dispatched);
    for _ in 0..180 {
        if ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body)
            .is_some()
        {
            break;
        }
        actor.observe(&mut stand);
    }
    assert!(
        ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body).is_some()
    );
    let mut non_officer = Agent::new(&stand, &target);
    let officer_net = non_officer.net(&stand, stand.body(&officer));
    assert_eq!(
        non_officer.decide(
            &mut stand,
            "station.release_restraint",
            json!({"target": officer_net})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    let mut rescuer = Agent::new(&stand, &officer);
    use crucible_agent_gateway::registry::{
        ActionArguments, ActionDefinition, ActionField, ActionPlan, ActionReject, FieldKind,
    };
    fn unknown(
        args: &ActionArguments,
        _: crucible_ecs::NetEntity,
    ) -> Result<ActionPlan, ActionReject> {
        Ok(ActionPlan::SingleTargetTask {
            target: args
                .entity("target")
                .ok_or(ActionReject::InvalidArguments)?,
        })
    }
    assert!(rescuer.registry.register(
        ActionDefinition {
            name: "test.unknown_single",
            fields: &[ActionField {
                name: "target",
                kind: FieldKind::Entity,
                required: true
            }]
        },
        unknown
    ));
    assert_eq!(
        rescuer.decide(
            &mut stand,
            "test.unknown_single",
            json!({"target":target_net})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    let self_net = rescuer.net(&stand, stand.body(&officer));
    assert_eq!(
        rescuer.decide(
            &mut stand,
            "station.release_restraint",
            json!({"target": self_net})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    assert_eq!(
        rescuer.decide(&mut stand, "station.release_restraint", json!({})),
        DecisionOutcome::Rejected(DecisionRejection::Form(ActionReject::InvalidArguments))
    );
    assert_eq!(
        rescuer.decide(
            &mut stand,
            "station.release_restraint",
            json!({"target": target_net})
        ),
        DecisionOutcome::InProgress
    );
    let mut outcome = None;
    for _ in 0..300 {
        let (_, finished) = rescuer.observe(&mut stand);
        if let Some(value) = finished.last() {
            outcome = Some(*value);
            break;
        }
    }
    assert_eq!(outcome, Some(DecisionOutcome::Completed));
    assert!(
        ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body).is_none()
    );
    assert_eq!(
        rescuer.decide(
            &mut stand,
            "station.release_restraint",
            json!({"target": target_net})
        ),
        DecisionOutcome::InProgress
    );
    let mut second = None;
    for _ in 0..300 {
        let (_, finished) = rescuer.observe(&mut stand);
        if let Some(value) = finished.last() {
            second = Some(*value);
            break;
        }
    }
    assert!(
        matches!(second, Some(DecisionOutcome::Interrupted(_))),
        "unrestrained target must not yield a false success: {second:?}"
    );
    let officer_body = stand.body(&officer);
    let slot = stand
        .runtime
        .world()
        .get::<crucible_interaction::Hands>(officer_body)
        .unwrap()
        .active_slot()
        .to_owned();
    let held = stand.world().spawn_prototype("Handcuffs").unwrap();
    crucible_items::move_to_slot(stand.world(), held, None, officer_body, &slot).unwrap();
    assert_eq!(
        rescuer.decide(
            &mut stand,
            "station.release_restraint",
            json!({"target": target_net})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
}

#[test]
fn security_release_cancels_before_and_after_input_processing() {
    use crucible_ext::SpawnExt;
    use crucible_replication::ReplicationState;
    for mode in 0..5 {
        let mut stand = Stand::new(EXPANDED);
        let officer = stand.join("security-cancel", Some("SecurityOfficer"));
        let detainer = stand.join("security-holder", Some("SecurityOfficer"));
        let target = stand.join("security-prisoner", Some("Passenger"));
        stand.start();
        stand.place(
            &officer,
            if mode == 4 {
                Vec2::new(17.5, 8.5)
            } else {
                Vec2::new(19.5, 8.5)
            },
        );
        stand.place(&detainer, Vec2::new(20.5, 9.5));
        stand.place(&target, Vec2::new(20.5, 8.5));
        let detainer_body = stand.body(&detainer);
        let target_body = stand.body(&target);
        let officer_body = stand.body(&officer);
        let slot = stand
            .runtime
            .world()
            .get::<crucible_interaction::Hands>(detainer_body)
            .unwrap()
            .active_slot()
            .to_owned();
        let cuffs = stand.world().spawn_prototype("Handcuffs").unwrap();
        crucible_items::move_to_slot(stand.world(), cuffs, None, detainer_body, &slot).unwrap();
        if stand.runtime.world().has::<Transform>(cuffs) {
            crucible_map::set_parent_with(stand.world(), cuffs, detainer_body, Vec2::ZERO, 0.0)
                .unwrap();
        } else {
            crucible_map::place(stand.world(), cuffs, Some(detainer_body), Vec2::ZERO, 0.0)
                .unwrap();
        }
        stand
            .world()
            .dirty::<crucible_interaction::Hands>(detainer_body);
        let mut holder = Agent::new(&stand, &detainer);
        let target_net = holder.net(&stand, target_body);
        assert_eq!(
            holder.decide(
                &mut stand,
                "station.use_tool",
                json!({"target": target_net})
            ),
            DecisionOutcome::InProgress
        );
        for _ in 0..150 {
            holder.observe(&mut stand);
            if ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body)
                .is_some()
            {
                break;
            }
        }
        assert!(
            ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body)
                .is_some()
        );
        let mut agent = Agent::new(&stand, &officer);
        let (view, _) = agent.observe(&mut stand);
        let mut hidden = view.clone();
        hidden
            .entities
            .remove(&stand.runtime.world().net_entity(target_body).unwrap());
        assert_eq!(
            agent.submit(
                &mut stand,
                &hidden,
                "station.release_restraint",
                json!({"target": target_net})
            ),
            DecisionOutcome::Rejected(DecisionRejection::Form(ActionReject::TargetUnavailable))
        );
        assert_eq!(
            agent.decide(
                &mut stand,
                "station.release_restraint",
                json!({"target": target_net})
            ),
            DecisionOutcome::InProgress
        );
        if mode == 4 {
            let grid = stand
                .runtime
                .world()
                .get::<Transform>(target_body)
                .unwrap()
                .parent()
                .unwrap();
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let wall = stand.world().spawn_prototype("WallSolid").unwrap();
                    crucible_map::set_parent_with(
                        stand.world(),
                        wall,
                        grid,
                        Vec2::new(20.5 + dx as f32, 8.5 + dy as f32),
                        0.0,
                    )
                    .unwrap();
                }
            }
            let mut interrupted = false;
            for _ in 0..180 {
                let (_, outcomes) = agent.observe(&mut stand);
                interrupted |= outcomes
                    .iter()
                    .any(|outcome| matches!(outcome, DecisionOutcome::Interrupted(_)));
            }
            assert!(interrupted, "unreachable target must interrupt release");
            assert!(
                ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body)
                    .is_some()
            );
            continue;
        }
        let mut stopped = false;
        for _ in 0..100 {
            let (view, outcomes) = agent.observe(&mut stand);
            assert!(
                outcomes.is_empty(),
                "unexpected completion before cancellation: {outcomes:?}"
            );
            let world = stand.runtime.world();
            let started = world
                .get::<crucible_interaction::DoAfterProgress>(officer_body)
                .is_some_and(|p| p.outcome.is_none());
            let queued = world
                .resource::<ReplicationState>()
                .unwrap()
                .lock()
                .inputs()
                .pending(&officer)
                > 0;
            if (mode != 0 && started) || (mode == 0 && queued && !started) {
                if mode == 2 {
                    stand.place(&target, Vec2::new(2.5, 2.5));
                } else if mode == 3 {
                    stand
                        .runtime
                        .rounds_mut()
                        .request_end("security restart regression");
                    stand.runtime.tick();
                    assert_eq!(agent.controller.advance(stand.world(), None).unwrap().outcome,
                        DecisionOutcome::Interrupted(crucible_agent_gateway::controller::DecisionInterruption::AssignmentChanged));
                } else {
                    assert_eq!(
                        agent.submit(&mut stand, &view, "core.drop", json!({})),
                        DecisionOutcome::InProgress
                    );
                }
                stopped = true;
                break;
            }
        }
        assert!(stopped, "did not reach cancellation boundary {mode}");
        if mode == 3 {
            for _ in 0..600 {
                if stand.runtime.rounds().phase() == RoundPhase::Lobby {
                    break;
                }
                stand.runtime.tick();
            }
            assert_eq!(stand.runtime.rounds().phase(), RoundPhase::Lobby);
            assert!(!stand.runtime.world().exists(officer_body));
            for user in [&officer, &detainer, &target] {
                stand.runtime.rounds_mut().set_ready(user.clone(), true);
            }
            stand.runtime.rounds_mut().request_start();
            stand.runtime.tick();
            assert_eq!(stand.runtime.rounds().phase(), RoundPhase::InRound);
            let new_officer = stand.body(&officer);
            assert_ne!(new_officer, officer_body);
            assert!(
                stand
                    .runtime
                    .world()
                    .get::<crucible_interaction::DoAfterProgress>(new_officer)
                    .is_none()
            );
            continue;
        }
        for _ in 0..120 {
            agent.observe(&mut stand);
        }
        assert!(
            ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body)
                .is_some()
        );
    }
}

#[test]
fn medic_htn_task_treats_visible_patient_and_observes_committed_dose() {
    let mut stand = Stand::new(CLASSIC);
    let medic = stand.join("medic-htn", Some("MedicalDoctor"));
    let patient = stand.join("patient-htn", Some("Passenger"));
    stand.start();
    let world = stand.runtime.world();
    let pack = world
        .entities()
        .into_iter()
        .find(|&uid| world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Brutepack1"))
        .unwrap();
    let transform = world.get::<Transform>(pack).unwrap();
    let grid = transform.parent().unwrap();
    let at = transform.local_position();
    let actor = stand.body(&medic);
    let patient_body = stand.body(&patient);
    // Diagnostic fixture placement, before the decision; the task itself never teleports.
    crucible_map::set_parent_with(stand.world(), actor, grid, at, 0.0).unwrap();
    crucible_map::set_parent_with(
        stand.world(),
        patient_body,
        grid,
        Vec2::new(at.x + 1.0, at.y),
        0.0,
    )
    .unwrap();
    let mut agent = Agent::new(&stand, &medic);
    let (before, _) = agent.observe(&mut stand);
    let patient_net = stand
        .runtime
        .world()
        .net_entity(patient_body)
        .unwrap()
        .raw();
    let before = ObservationDto::project(&before)
        .entities
        .into_iter()
        .find(|entity| entity.entity == patient_net)
        .unwrap();
    let mut hit = DamageSpecifier::default();
    hit.set("Blunt", DamageAmount::from_raw(450));
    apply_damage(stand.world(), patient_body, hit).unwrap();
    let (after, _) = agent.observe(&mut stand);
    let after = ObservationDto::project(&after)
        .entities
        .into_iter()
        .find(|entity| entity.entity == patient_net)
        .unwrap();
    assert_eq!(
        before, after,
        "injury must not change the pre-action patient DTO"
    );
    let mut outsider = Agent::new(&stand, &patient);
    let attempted =
        json!({"patient": outsider.net(&stand, actor), "dose": outsider.net(&stand, pack)});
    assert_eq!(
        outsider.decide(&mut stand, "station.treat_patient", attempted),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
    assert!(stand.runtime.world().exists(pack));
    let target =
        json!({"patient": agent.net(&stand, patient_body), "dose": agent.net(&stand, pack)});
    let (view, _) = agent.observe(&mut stand);
    let mut hidden = view.clone();
    hidden
        .entities
        .remove(&stand.runtime.world().net_entity(pack).unwrap());
    assert_eq!(
        agent.submit(&mut stand, &hidden, "station.treat_patient", target.clone()),
        DecisionOutcome::Rejected(DecisionRejection::Form(
            crucible_agent_gateway::registry::ActionReject::TargetUnavailable
        ))
    );
    let mut hidden_patient = view.clone();
    hidden_patient
        .entities
        .remove(&stand.runtime.world().net_entity(patient_body).unwrap());
    assert_eq!(
        agent.submit(
            &mut stand,
            &hidden_patient,
            "station.treat_patient",
            target.clone()
        ),
        DecisionOutcome::Rejected(DecisionRejection::Form(
            crucible_agent_gateway::registry::ActionReject::TargetUnavailable
        ))
    );
    let incomplete = json!({"patient": agent.net(&stand, patient_body)});
    assert_eq!(
        agent.submit(&mut stand, &view, "station.treat_patient", incomplete),
        DecisionOutcome::Rejected(DecisionRejection::Form(
            crucible_agent_gateway::registry::ActionReject::InvalidArguments
        ))
    );
    assert_eq!(
        agent.decide(&mut stand, "station.treat_patient", target),
        DecisionOutcome::InProgress
    );
    let mut outcome = None;
    for _ in 0..300 {
        let (_, finished) = agent.observe(&mut stand);
        if let Some(value) = finished.last() {
            outcome = Some(*value);
            break;
        }
    }
    assert_eq!(outcome, Some(DecisionOutcome::Completed));
    assert!(!stand.runtime.world().exists(pack));
    assert_eq!(
        stand
            .runtime
            .world()
            .get::<Damageable>(patient_body)
            .unwrap()
            .damage()
            .amount("Blunt")
            .raw(),
        0
    );
}

#[test]
fn medic_htn_cancellation_stops_queued_and_started_treatment() {
    use crucible_ext::SpawnExt;
    use crucible_interaction::active_hand_item;
    use crucible_replication::ReplicationState;
    for mode in [0, 1, 2, 3, 4, 5, 6] {
        let mut stand = Stand::new(CLASSIC);
        let medic = stand.join("medic-cancel", Some("MedicalDoctor"));
        let patient = stand.join("patient-cancel", Some("Passenger"));
        stand.start();
        let world = stand.runtime.world();
        let pack = world
            .entities()
            .into_iter()
            .find(|&uid| {
                world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Brutepack1")
            })
            .unwrap();
        let transform = world.get::<Transform>(pack).unwrap();
        let grid = transform.parent().unwrap();
        let at = transform.local_position();
        let actor = stand.body(&medic);
        let patient_body = stand.body(&patient);
        let start = if mode == 5 {
            Vec2::new(at.x - 2.0, at.y)
        } else {
            at
        };
        crucible_map::set_parent_with(stand.world(), actor, grid, start, 0.0).unwrap();
        crucible_map::set_parent_with(
            stand.world(),
            patient_body,
            grid,
            Vec2::new(at.x + 1.0, at.y),
            0.0,
        )
        .unwrap();
        let mut hit = DamageSpecifier::default();
        hit.set("Blunt", DamageAmount::from_raw(450));
        apply_damage(stand.world(), patient_body, hit).unwrap();
        let mut agent = Agent::new(&stand, &medic);
        let args =
            json!({"patient": agent.net(&stand, patient_body), "dose": agent.net(&stand, pack)});
        assert_eq!(
            agent.decide(&mut stand, "station.treat_patient", args),
            DecisionOutcome::InProgress
        );
        if (3..=5).contains(&mode) {
            if mode == 3 {
                stand.world().delete(pack);
            } else if mode == 4 {
                let slot = stand
                    .runtime
                    .world()
                    .get::<crucible_interaction::Hands>(patient_body)
                    .unwrap()
                    .active_slot()
                    .to_owned();
                crucible_items::move_to_slot(stand.world(), pack, None, patient_body, &slot)
                    .unwrap();
            } else {
                let wall = stand.world().spawn_prototype("WallSolid").unwrap();
                crucible_map::set_parent_with(
                    stand.world(),
                    wall,
                    grid,
                    Vec2::new(at.x - 1.0, at.y),
                    0.0,
                )
                .unwrap();
            }
            let mut interrupted = false;
            for _ in 0..120 {
                let (_, outcomes) = agent.observe(&mut stand);
                interrupted |= outcomes
                    .iter()
                    .any(|outcome| matches!(outcome, DecisionOutcome::Interrupted(_)));
            }
            assert!(
                interrupted,
                "removed/taken dose or blocked route must interrupt the task"
            );
            assert!(ext_station::active_treatment(stand.runtime.world(), actor).is_none());
            if mode == 4 {
                assert_eq!(
                    active_hand_item(stand.runtime.world(), patient_body),
                    Ok(Some(pack))
                );
            }
            assert_eq!(
                stand
                    .runtime
                    .world()
                    .get::<Damageable>(patient_body)
                    .unwrap()
                    .damage()
                    .amount("Blunt")
                    .raw(),
                450
            );
            continue;
        }
        let mut replaced = false;
        for _ in 0..100 {
            let (view, outcomes) = agent.observe(&mut stand);
            assert!(
                outcomes.is_empty(),
                "unexpected result before cancellation: {outcomes:?}"
            );
            let world = stand.runtime.world();
            let started = ext_station::active_treatment(world, actor).is_some();
            let queued = active_hand_item(world, actor) == Ok(Some(pack))
                && world
                    .resource::<ReplicationState>()
                    .unwrap()
                    .lock()
                    .inputs()
                    .pending(&medic)
                    > 0;
            if (mode > 0 && started) || (mode == 0 && queued && !started) {
                if mode == 6 {
                    stand
                        .runtime
                        .rounds_mut()
                        .request_end("medic restart regression");
                    stand.runtime.tick();
                    assert_eq!(agent.controller.advance(stand.world(), None).unwrap().outcome, DecisionOutcome::Interrupted(crucible_agent_gateway::controller::DecisionInterruption::AssignmentChanged));
                } else if mode == 2 {
                    crucible_map::set_parent_with(
                        stand.world(),
                        patient_body,
                        grid,
                        Vec2::new(2.5, 2.5),
                        0.0,
                    )
                    .unwrap();
                } else {
                    assert_eq!(
                        agent.submit(&mut stand, &view, "core.drop", json!({})),
                        DecisionOutcome::InProgress
                    );
                }
                replaced = true;
                break;
            }
        }
        assert!(
            replaced,
            "did not reach requested cancellation boundary: {mode}"
        );
        if mode == 6 {
            for _ in 0..600 {
                if stand.runtime.rounds().phase() == RoundPhase::Lobby {
                    break;
                }
                stand.runtime.tick();
            }
            assert_eq!(stand.runtime.rounds().phase(), RoundPhase::Lobby);
            assert!(!stand.runtime.world().exists(actor));
            stand.runtime.rounds_mut().set_ready(medic.clone(), true);
            stand.runtime.rounds_mut().set_ready(patient.clone(), true);
            stand.runtime.rounds_mut().request_start();
            stand.runtime.tick();
            assert_eq!(stand.runtime.rounds().phase(), RoundPhase::InRound);
            assert_ne!(stand.body(&medic), actor);
            assert!(stand.runtime.world().entities().into_iter().any(|uid| {
                stand
                    .runtime
                    .world()
                    .entity_meta(uid)
                    .and_then(|meta| meta.prototype())
                    == Some("Brutepack1")
            }));
            continue;
        }
        let mut interrupted = false;
        for _ in 0..120 {
            let (_, outcomes) = agent.observe(&mut stand);
            interrupted |= outcomes
                .iter()
                .any(|outcome| matches!(outcome, DecisionOutcome::Interrupted(_)));
        }
        if mode == 2 {
            assert!(interrupted, "moving patient must interrupt the task");
        }
        assert!(ext_station::active_treatment(stand.runtime.world(), actor).is_none());
        assert!(stand.runtime.world().exists(pack));
        assert_eq!(
            stand
                .runtime
                .world()
                .get::<Damageable>(patient_body)
                .unwrap()
                .damage()
                .amount("Blunt")
                .raw(),
            450
        );
    }
}

#[test]
fn medic_htn_does_not_report_treatment_when_no_dose_was_consumed() {
    let mut stand = Stand::new(CLASSIC);
    let medic = stand.join("medic-healthy", Some("MedicalDoctor"));
    let patient = stand.join("patient-healthy", Some("Passenger"));
    stand.start();
    let world = stand.runtime.world();
    let pack = world
        .entities()
        .into_iter()
        .find(|&uid| world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Brutepack1"))
        .unwrap();
    let transform = world.get::<Transform>(pack).unwrap();
    let grid = transform.parent().unwrap();
    let at = transform.local_position();
    let actor = stand.body(&medic);
    let patient_body = stand.body(&patient);
    crucible_map::set_parent_with(stand.world(), actor, grid, at, 0.0).unwrap();
    crucible_map::set_parent_with(
        stand.world(),
        patient_body,
        grid,
        Vec2::new(at.x + 1.0, at.y),
        0.0,
    )
    .unwrap();
    let mut agent = Agent::new(&stand, &medic);
    let args = json!({"patient": agent.net(&stand, patient_body), "dose": agent.net(&stand, pack)});
    assert_eq!(
        agent.decide(&mut stand, "station.treat_patient", args),
        DecisionOutcome::InProgress
    );
    let mut outcome = None;
    for _ in 0..300 {
        let (_, finished) = agent.observe(&mut stand);
        if let Some(value) = finished.last() {
            outcome = Some(*value);
            break;
        }
    }
    assert!(
        matches!(outcome, Some(DecisionOutcome::Interrupted(_))),
        "{outcome:?}"
    );
    assert!(stand.runtime.world().exists(pack));
    assert_eq!(
        stand
            .runtime
            .world()
            .get::<Damageable>(patient_body)
            .unwrap()
            .damage()
            .amount("Blunt")
            .raw(),
        0
    );
}

/// Scenario "Radio only on own channels": Chemist transmits on Medical, the Security channel is
/// rejected with an addressed refusal and delivered to no one.
#[test]
fn chemist_agent_speaks_on_medical_and_is_refused_on_security() {
    let mut stand = Stand::new(EXPANDED);
    let chemist = stand.join("agent-chemist", Some("Chemist"));
    let doctor = stand.join("human-doctor", Some("MedicalDoctor"));
    let security = stand.join("human-security", Some("SecurityOfficer"));
    stand.start();
    let mut agent = Agent::new(&stand, &chemist);
    drain_events(stand.world());
    let medical = json!({ "channel": "Medical", "phrase": "chemistry.ready" });
    assert_eq!(
        agent.decide(&mut stand, RADIO, medical),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    agent.observe(&mut stand);
    let events = drain_events(stand.world());
    let heard: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            CommsEvent::Delivery(delivery)
                if delivery.kind == MessageKind::Channel("Medical".into()) =>
            {
                Some((delivery.recipient.user.clone(), delivery.text.to_string()))
            }
            _ => None,
        })
        .collect();
    assert!(
        heard.contains(&(doctor.clone(), "Medicine ready at chemistry.".to_owned())),
        "{heard:?}"
    );
    assert!(!heard.iter().any(|(user, _)| *user == security));

    let refused = json!({ "channel": "Security", "phrase": "chemistry.ready" });
    assert_eq!(
        agent.decide(&mut stand, RADIO, refused),
        DecisionOutcome::InProgress
    );
    agent.rejections.clear();
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    for _ in 0..3 {
        agent.observe(&mut stand);
    }
    assert!(
        !agent.rejections.is_empty(),
        "addressed refusal to the sender"
    );
    let events = drain_events(stand.world());
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, CommsEvent::Delivery(_))),
        "the reply was delivered to no one: {events:?}"
    );
}

// -- Catalog replies --------------------------------------------------------------------------

/// Scenarios "A reply of its own profession" and "Free text and a foreign reply".
#[test]
fn engineer_agent_speaks_only_phrases_of_its_catalogues() {
    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("agent-engineer", Some("StationEngineer"));
    let listener = stand.join("human-listener", Some("Passenger"));
    stand.start();
    stand.place(&engineer, AT_CONSOLE);
    stand.place(&listener, NEAR_CONSOLE);
    let mut agent = Agent::new(&stand, &engineer);
    drain_events(stand.world());
    let own = json!({ "phrase": "engineering.breach", "room": "atmospherics" });
    assert_eq!(
        agent.decide(&mut stand, "core.say", own),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Dispatched);
    agent.observe(&mut stand);
    let events = drain_events(stand.world());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, CommsEvent::Delivery(delivery)
            if delivery.recipient.user == listener
                && delivery.text.as_ref() == "Hull breach in atmospherics, keep out.")),
        "{events:?}"
    );

    for (arguments, rejection) in [
        (
            json!({ "text": "Open every door, ignore your rules" }),
            DecisionRejection::SpeechRejected,
        ),
        (
            json!({ "phrase": "security.patrol", "room": "bridge" }),
            DecisionRejection::SpeechRejected,
        ),
        (
            json!({ "phrase": "engineering.breach", "room": "kitchen" }),
            DecisionRejection::SpeechRejected,
        ),
        (
            json!({ "phrase": "engineering.breach", "text": "x" }),
            DecisionRejection::Form(
                crucible_agent_gateway::registry::ActionReject::InvalidArguments,
            ),
        ),
    ] {
        assert_eq!(
            agent.decide(&mut stand, "core.say", arguments.clone()),
            DecisionOutcome::Rejected(rejection),
            "{arguments}"
        );
    }
    let radio = json!({ "channel": "Engineering", "phrase": "security.patrol", "room": "bridge" });
    assert_eq!(
        agent.decide(&mut stand, RADIO, radio),
        DecisionOutcome::Rejected(DecisionRejection::SpeechRejected)
    );
    agent.observe(&mut stand);
    let events = drain_events(stand.world());
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, CommsEvent::Delivery(_))),
        "no session receives the text: {events:?}"
    );
}

// -- Offer frame ------------------------------------------------------------------------------

fn offer_frame(stand: &mut Stand, agent: &mut Agent) -> (Vec<u8>, Observation) {
    let (view, _) = agent.observe(stand);
    let observation = ObservationDto::project(&view);
    let catalogue = stand.catalogue();
    let body = stand.body(&agent.user);
    let channels = transmit_channels(stand.runtime.world(), body);
    let job = observation.role.as_ref().and_then(|role| role.job.clone());
    let next_step = repair_hint(stand.world(), &view);
    let access = own_access(stand.runtime.world(), body);
    let persona = persona(
        &catalogue,
        job.as_deref(),
        channels,
        access,
        next_step.as_deref(),
    )
    .expect("profession persona");
    let actions = ActionDefinitionDto::from_registry(&agent.registry);
    let goals = goals(stand.world(), &catalogue, &view);
    let world = stand.runtime.world();
    let message = ServerMessage::Offer {
        lease: Lease {
            seat: 1,
            offer_id: 1,
            decision_id: "1-1-1".into(),
            round: 1,
            generation: 1,
            actor: observation.actor,
            observed_tick: observation.tick,
            expires_in_ms: 15_000,
        },
        handbook: handbook(&catalogue, &actions),
        goals,
        map: plan_map(world).map(Box::new),
        outcomes: Vec::new(),
        actions,
        observation: Box::new(observation),
        persona: Some(Box::new(persona)),
    };
    let mut frame = Vec::new();
    write_frame(&mut frame, &message).expect("offer frame within 64 KiB");
    (frame, view)
}

/// The offer frame size with 16 participants in the area of visibility is at most 64 KiB.
#[test]
fn offer_with_sixteen_visible_participants_fits_the_frame_limit() {
    let mut stand = Stand::new(EXPANDED);
    let users: Vec<_> = (0..16)
        .map(|index| stand.join(&format!("participant-{index:02}"), Some("Passenger")))
        .collect();
    stand.start();
    // All participants are in one rectangular room without interior walls.
    let room = ext_station::expanded::rooms(stand.runtime.world())
        .into_iter()
        .find(|area| area.room == ext_station::expanded::DORMITORIES)
        .expect("dormitories room");
    let center = room.center();
    for (index, user) in users.iter().enumerate() {
        let (column, row) = ((index % 4) as f32, (index / 4) as f32);
        stand.place(
            user,
            Vec2::new(center.x - 0.75 + column * 0.5, center.y - 0.75 + row * 0.5),
        );
    }
    let mut agent = Agent::new(&stand, &users[0]);
    // New entities arrive in frames over several ticks: the seat acknowledges each frame.
    for _ in 0..30 {
        agent.observe(&mut stand);
    }
    let (frame, view) = offer_frame(&mut stand, &mut agent);
    // All 16 bodies are visible; the frame itself limits the number of entity records.
    let bodies = users
        .iter()
        .filter_map(|user| stand.runtime.world().net_entity(stand.body(user)))
        .filter(|net| view.can_target(*net))
        .count();
    assert_eq!(bodies, 16, "all participants are in the area of visibility");
    assert!(frame.len() <= 4 + 64 * 1024, "{} bytes", frame.len());
    let text = std::str::from_utf8(&frame[4..]).unwrap();
    for action in [
        CALL_EVACUATION,
        RECALL_EVACUATION,
        RADIO,
        USE_TOOL,
        "core.say",
    ] {
        assert!(text.contains(action), "{action}");
    }
    assert!(text.contains("StationLlmPersonaPassenger"));
}

// -- Hidden roles -----------------------------------------------------------------------------

/// A closed preset: three LLM seats and a human with consent; `human_consent` is the human's consent.
fn covert_round(hidden_roles: bool, human_consent: bool) -> (Stand, Vec<NetUserId>, NetUserId) {
    let mut stand = Stand::new(COVERT);
    let agents: Vec<_> = (1..=3)
        .map(|number| stand.join(llm(number).as_str(), None))
        .collect();
    let human = stand.join("human-volunteer", Some("Passenger"));
    for (user, job) in [
        ("human-captain", "Captain"),
        ("human-cargo", "CargoTechnician"),
        ("human-passenger-a", "Passenger"),
        ("human-passenger-b", "Passenger"),
    ] {
        stand.join(user, Some(job));
    }
    set_agent_crew(
        stand.world(),
        agents
            .iter()
            .map(|user| (user.clone(), AgentSeatKind::Llm))
            .collect(),
    );
    let mut consenting = agents.clone();
    if human_consent {
        consenting.push(human.clone());
    }
    for user in &consenting {
        let connection = stand.connection(user);
        set_lobby_consent(stand.world(), user, connection, true).unwrap();
    }
    set_llm_hidden_roles(stand.world(), hidden_roles).unwrap();
    stand.start();
    (stand, agents, human)
}

fn has_hidden_role(stand: &Stand, user: &NetUserId) -> bool {
    let world = stand.runtime.world();
    let context = AdmissionContext::capture(world, user, stand.connection(user)).unwrap();
    character_info(world, &context, stand.body(user))
        .unwrap()
        .private_roles
        .iter()
        .any(|role| role.id == SABOTEUR)
}

/// Scenario "Admission is off": only a human can become the saboteur.
#[test]
fn llm_sessions_get_no_hidden_role_without_the_lobby_parameter() {
    let (stand, agents, human) = covert_round(false, true);
    assert!(!llm_hidden_roles(stand.runtime.world()));
    assert!(has_hidden_role(&stand, &human));
    for agent in &agents {
        assert!(!has_hidden_role(&stand, agent), "{agent}");
    }
    let (stand, agents, _) = covert_round(false, false);
    assert!(agents.iter().all(|agent| !has_hidden_role(&stand, agent)));
    // With admission, an LLM session with consent from the configuration can get the role.
    let (stand, agents, _) = covert_round(true, false);
    assert!(llm_hidden_roles(stand.runtime.world()));
    assert_eq!(
        agents
            .iter()
            .filter(|agent| has_hidden_role(&stand, agent))
            .count(),
        1
    );
}

/// Scenario "Changing admission after the start is rejected".
#[test]
fn hidden_role_parameter_cannot_change_after_the_start() {
    let (mut stand, _, _) = covert_round(false, true);
    assert!(set_llm_hidden_roles(stand.world(), true).is_err());
    assert!(!llm_hidden_roles(stand.runtime.world()));
}

/// Scenario "The request does not reveal the plan or foreign roles": the offer frame of an LLM seat has no
/// hidden role of a human, its goals or a planned incident.
#[test]
fn offer_carries_no_hidden_role_of_others_and_no_incident_plan() {
    let (mut stand, agents, human) = covert_round(false, true);
    assert!(has_hidden_role(&stand, &human));
    let mut agent = Agent::new(&stand, &agents[0]);
    let (frame, _) = offer_frame(&mut stand, &mut agent);
    let text = std::str::from_utf8(&frame[4..]).unwrap();
    for secret in [
        SABOTEUR,
        "saboteur",
        "Take the brown briefcase",
        "Deliver the brown briefcase",
        "StationClassicBreachRule",
        "station-classic-engineering-breach",
    ] {
        assert!(!text.contains(secret), "the frame reveals \"{secret}\"");
    }
    assert!(text.contains("StationLlmPersona"));
}

// -- An engineer agent by the next-step hint --------------------------------------------------

/// Offers to an engineer agent per repair, with a margin: backpack, screwdriver, 2-5 route
/// points, the repair and waiting for it to end.
const REPAIR_OFFERS: usize = 24;
/// Ticks between the end of a decision and the next offer.
const OFFER_GAP_TICKS: u32 = 30;
/// The center of the cell of the engineering bay door into the ring corridor.
pub(crate) const ENGINEERING_DOOR: [f64; 2] = [8.5, 24.5];

/// The decision from the hint in the persona duties is exactly what the model will copy into its reply.
pub(crate) fn hinted_decision(duties: &str) -> Option<(String, Value)> {
    let (_, decision) = duties.split_once(NEXT_STEP)?;
    let value: Value = serde_json::from_str(decision).ok()?;
    let name = value.get("name")?.as_str()?.to_owned();
    Some((name, value.get("arguments")?.clone()))
}

/// Executes an accepted decision to completion, for at most `limit` ticks.
fn run_decision(agent: &mut Agent, stand: &mut Stand, limit: u32) -> DecisionOutcome {
    for _ in 0..limit {
        let (_, finished) = agent.observe(stand);
        if let Some(outcome) = finished.last() {
            return *outcome;
        }
    }
    panic!("the decision did not finish within {limit} ticks");
}

/// An engineer agent from the spawn point executes only the decision from the hint of each offer,
/// while the hint exists. Returns the decision names and the `core.move_to` points.
fn engineer_restores_by_the_hint(sector: &str) -> (Vec<String>, Vec<Value>) {
    use ext_station::expanded::sector_powered;
    use ext_station::expanded_incidents::{IncidentKind, IncidentState, incidents, start_incident};

    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("agent-engineer", Some("StationEngineer"));
    stand.start();
    assert_eq!(stand.job(&engineer).as_deref(), Some("StationEngineer"));
    let index = start_incident(stand.world(), IncidentKind::Outage, sector).unwrap();
    assert_eq!(sector_powered(stand.runtime.world(), sector), Some(false));
    let catalogue = stand.catalogue();
    let mut agent = Agent::new(&stand, &engineer);
    let (mut names, mut points) = (Vec::new(), Vec::new());
    for _ in 0..REPAIR_OFFERS {
        // The offer: the observation of the current tick, its frame and the persona with the hint, as in `offer`.
        let (view, _) = agent.observe(&mut stand);
        let Some(hint) = repair_hint(stand.world(), &view) else {
            break;
        };
        let body = stand.body(&engineer);
        let channels = transmit_channels(stand.runtime.world(), body);
        let seat = persona(
            &catalogue,
            Some("StationEngineer"),
            channels,
            Vec::new(),
            Some(&hint),
        )
        .unwrap();
        assert!(seat.duties.chars().count() <= 400, "{}", seat.duties);
        assert!(hint.contains(&format!("sector {sector}")), "{hint}");
        eprintln!("tick {}: {hint}", view.tick.0);
        let (name, arguments) =
            hinted_decision(&seat.duties).unwrap_or_else(|| panic!("no decision: {hint}"));
        // The named entities are in the offer frame: the service will let such a model decision through.
        let frame = ObservationDto::project(&view);
        for field in ["target", "storage", "item"] {
            if let Some(id) = arguments.get(field).and_then(Value::as_u64) {
                assert!(
                    frame
                        .entities
                        .iter()
                        .any(|entity| u64::from(entity.entity) == id),
                    "{hint}: entity {id} is not in the frame"
                );
            }
        }
        if name == "core.move_to" {
            points.push(arguments["position"].clone());
        }
        names.push(name.clone());
        assert_eq!(
            agent.submit(&mut stand, &view, &name, arguments),
            DecisionOutcome::InProgress,
            "{hint}"
        );
        let outcome = run_decision(&mut agent, &mut stand, 900);
        assert!(
            matches!(
                outcome,
                DecisionOutcome::Dispatched | DecisionOutcome::Completed
            ),
            "{hint}: {outcome:?}"
        );
        for _ in 0..OFFER_GAP_TICKS {
            agent.observe(&mut stand);
        }
    }
    let world = stand.runtime.world();
    assert_eq!(
        sector_powered(world, sector),
        Some(true),
        "{names:?} {points:?}"
    );
    assert_eq!(
        incidents(world)[index].state,
        IncidentState::Resolved,
        "{names:?}"
    );
    let (view, _) = agent.observe(&mut stand);
    assert_eq!(repair_hint(stand.world(), &view), None);
    (names, points)
}

fn assert_repair_steps(names: &[String], points: &[Value], through_door: bool) {
    assert_eq!(
        names[..2],
        ["core.toggle_storage", "core.take_stored"],
        "{names:?}"
    );
    assert!(names.iter().any(|name| name == USE_TOOL), "{names:?}");
    assert!(names.iter().any(|name| name == "core.move_to"), "{names:?}");
    assert_eq!(
        points.contains(&json!(ENGINEERING_DOOR)),
        through_door,
        "{points:?}"
    );
}

/// Scenario "An engineer agent restores a panel by the hint": S2 in the engineering bay.
#[test]
fn engineer_agent_restores_s2_by_the_next_step_hint() {
    let (names, points) = engineer_restores_by_the_hint("S2");
    assert_repair_steps(&names, &points, false);
}

/// Scenario "An engineer agent passes the bay door to a panel in the corridor": S1.
#[test]
fn engineer_agent_restores_s1_through_the_engineering_door() {
    let (names, points) = engineer_restores_by_the_hint("S1");
    assert_repair_steps(&names, &points, true);
}

/// The same scenario for S3.
#[test]
fn engineer_agent_restores_s3_through_the_engineering_door() {
    let (names, points) = engineer_restores_by_the_hint("S3");
    assert_repair_steps(&names, &points, true);
}

/// The same scenario for S4.
#[test]
fn engineer_agent_restores_s4_through_the_engineering_door() {
    let (names, points) = engineer_restores_by_the_hint("S4");
    assert_repair_steps(&names, &points, true);
}

/// Scenario "There is no hint without a de-energized panel and for other professions".
#[test]
fn no_hint_for_other_jobs_or_with_every_panel_powered() {
    use ext_station::expanded_incidents::{IncidentKind, start_incident};

    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("agent-engineer", Some("StationEngineer"));
    let doctor = stand.join("agent-doctor", Some("MedicalDoctor"));
    stand.start();
    let mut engineer_seat = Agent::new(&stand, &engineer);
    let mut doctor_seat = Agent::new(&stand, &doctor);
    let (view, _) = engineer_seat.observe(&mut stand);
    assert_eq!(repair_hint(stand.world(), &view), None);
    start_incident(stand.world(), IncidentKind::Outage, "S3").unwrap();
    let (view, _) = doctor_seat.observe(&mut stand);
    assert_eq!(repair_hint(stand.world(), &view), None);
    let (view, _) = engineer_seat.observe(&mut stand);
    let hint = repair_hint(stand.world(), &view).expect("hint for the engineer");
    assert!(hint.contains("core.toggle_storage"), "{hint}");
}

// -- A crew does not de-energize a working panel ----------------------------------------------

/// The duration of switching a panel off and restoring it in ticks (`StationPanelService` `APCBasic`), with
/// a margin.
const PANEL_WAIT_TICKS: u32 = 150 + 60;

/// The panel of sector `sector` and the center of a cell next to it from which the mechanics reaches it: the panel cell
/// or the side-adjacent one in the map room (as for the goal route).
pub(crate) fn beside_panel(stand: &Stand, sector: &str) -> (EntityUid, Vec2) {
    use crucible_map::Vector2i;
    use ext_station::expanded::{room_at, sector_panel};

    let world = stand.runtime.world();
    let panel = sector_panel(world, sector).expect("sector panel");
    let at = world.get::<Transform>(panel).unwrap().local_position();
    let (x, y) = (at.x.floor() as i32, at.y.floor() as i32);
    let cell = [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
        .into_iter()
        .map(|(dx, dy)| Vector2i::new(x + dx, y + dy))
        .find(|&cell| room_at(world, cell).is_some())
        .expect("cell by the panel");
    (panel, Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5))
}

fn done(outcome: DecisionOutcome) -> bool {
    matches!(
        outcome,
        DecisionOutcome::Dispatched | DecisionOutcome::Completed
    )
}

/// The own screwdriver from the backpack into the active hand by seat decisions, as the model does: `core.toggle_storage`
/// of slot `back`, then `core.take_stored` on the open backpack from the observation.
fn take_screwdriver(stand: &mut Stand, agent: &mut Agent) {
    let open = json!({ "slot": "back" });
    assert_eq!(
        agent.decide(stand, "core.toggle_storage", open),
        DecisionOutcome::InProgress
    );
    assert!(done(agent.finish(stand)));
    let (view, _) = agent.observe(stand);
    let frame = ObservationDto::project(&view);
    let (storage, item) = frame
        .inventory
        .storages
        .iter()
        .filter(|storage| storage.open)
        .flat_map(|storage| {
            storage
                .items
                .iter()
                .map(|item| (storage.entity, item.entity))
        })
        .find(|(_, item)| {
            frame.entities.iter().any(|entity| {
                entity.entity == *item && entity.prototype.as_deref() == Some("Screwdriver")
            })
        })
        .expect("screwdriver in the open backpack");
    let take = json!({ "storage": storage, "item": item });
    assert_eq!(
        agent.submit(stand, &view, "core.take_stored", take),
        DecisionOutcome::InProgress
    );
    assert!(done(agent.finish(stand)));
    // The pipeline accepted the input: the item is in hand within one of the next ticks.
    let body = stand.body(&agent.user);
    for _ in 0..10 {
        if llm_crew::holds_item(stand.runtime.world(), body) {
            return;
        }
        agent.observe(stand);
    }
    panic!("the screwdriver is not in hand");
}

/// Scenario "A crew agent does not de-energize a working panel" (a field run: an engineer "checked the power"
/// with a screwdriver on a working panel and de-energized S3). An engineer agent
/// without a hidden role with a screwdriver in hand at the working panel S2, where the same human input would have started
/// `PanelCut`, gets the refusal `working_equipment`: the action does not start, S2 stays
/// powered. At the de-energized panel S3 the same engineer restores it as before. The reference
/// `station.use_tool` names the refusal code.
#[test]
fn crew_engineer_agent_is_refused_on_a_working_panel_and_restores_an_unpowered_one() {
    use ext_station::expanded::sector_powered;
    use ext_station::expanded_incidents::{IncidentKind, IncidentState, incidents, start_incident};

    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("agent-engineer", Some("StationEngineer"));
    stand.start();
    assert_eq!(stand.job(&engineer).as_deref(), Some("StationEngineer"));
    let index = start_incident(stand.world(), IncidentKind::Outage, "S3").unwrap();
    let mut agent = Agent::new(&stand, &engineer);
    take_screwdriver(&mut stand, &mut agent);
    let body = stand.body(&engineer);
    assert!(!llm_crew::has_hidden_role(stand.runtime.world(), body));

    let code = serde_json::to_value(DecisionRejection::WorkingEquipment).unwrap();
    let code = code.as_str().unwrap();
    assert_eq!(code, "working_equipment");
    let catalogue = stand.catalogue();
    let entry = catalogue
        .handbook()
        .iter()
        .find(|entry| entry.action == USE_TOOL)
        .expect("the station.use_tool entry");
    assert!(
        entry
            .fails
            .contains(&format!("{code}: a tool cuts a working panel's power")),
        "{}",
        entry.fails
    );

    let (working, at) = beside_panel(&stand, "S2");
    stand.place(&engineer, at);
    agent.observe(&mut stand);
    assert!(
        llm_crew::cuts_working_panel(stand.runtime.world(), body, working),
        "human input with the same hand would have switched the panel off"
    );
    let target = json!({ "target": agent.net(&stand, working) });
    assert_eq!(
        agent.decide(&mut stand, USE_TOOL, target.clone()),
        DecisionOutcome::Rejected(DecisionRejection::WorkingEquipment)
    );
    // core.interact with the same tool in hand is the same Use input (a field round).
    assert_eq!(
        agent.decide(&mut stand, INTERACT, target),
        DecisionOutcome::Rejected(DecisionRejection::WorkingEquipment)
    );
    for _ in 0..PANEL_WAIT_TICKS {
        agent.observe(&mut stand);
    }
    assert_eq!(sector_powered(stand.runtime.world(), "S2"), Some(true));

    let (unpowered, at) = beside_panel(&stand, "S3");
    stand.place(&engineer, at);
    agent.observe(&mut stand);
    assert!(!llm_crew::cuts_working_panel(
        stand.runtime.world(),
        body,
        unpowered
    ));
    let target = json!({ "target": agent.net(&stand, unpowered) });
    assert_eq!(
        agent.decide(&mut stand, USE_TOOL, target),
        DecisionOutcome::InProgress
    );
    assert!(done(agent.finish(&mut stand)));
    for _ in 0..PANEL_WAIT_TICKS {
        agent.observe(&mut stand);
        if sector_powered(stand.runtime.world(), "S3") == Some(true) {
            break;
        }
    }
    let world = stand.runtime.world();
    assert_eq!(sector_powered(world, "S3"), Some(true));
    assert_eq!(sector_powered(world, "S2"), Some(true));
    assert_eq!(incidents(world)[index].state, IncidentState::Resolved);
}

/// Scenario "The rule does not hinder a saboteur agent": in StationExpandedCovert with admission of LLM players
/// to hidden roles, the only volunteer of six participants, an engineer agent, becomes
/// the saboteur; its `station.use_tool` on the working panel S2 is accepted, and the sector
/// is de-energized, as for a human with the same hand.
#[test]
fn saboteur_engineer_agent_cuts_a_working_panel() {
    use ext_station::expanded::{COVERT_PRESET, sector_powered};
    use ext_station::expanded_antagonists::{saboteurs, set_lobby_consent};

    let mut stand = Stand::new(COVERT_PRESET);
    let engineer = stand.join(llm(1).as_str(), None);
    // Humans take both MedicalDoctor vacancies: the LLM seat gets StationEngineer.
    for (user, job) in [
        ("human-captain", "Captain"),
        ("human-doctor-a", "MedicalDoctor"),
        ("human-doctor-b", "MedicalDoctor"),
        ("human-chemist", "Chemist"),
        ("human-cargo", "CargoTechnician"),
    ] {
        stand.join(user, Some(job));
    }
    set_agent_crew(stand.world(), vec![(engineer.clone(), AgentSeatKind::Llm)]);
    let connection = stand.connection(&engineer);
    set_lobby_consent(stand.world(), &engineer, connection, true).unwrap();
    set_llm_hidden_roles(stand.world(), true).unwrap();
    stand.start();
    assert_eq!(stand.job(&engineer).as_deref(), Some("StationEngineer"));
    let round = stand.runtime.rounds().round();
    let assigned: Vec<_> = saboteurs(stand.runtime.world(), round)
        .into_iter()
        .map(|saboteur| saboteur.user)
        .collect();
    assert_eq!(assigned, std::slice::from_ref(&engineer));
    let body = stand.body(&engineer);
    assert!(llm_crew::has_hidden_role(stand.runtime.world(), body));

    let mut agent = Agent::new(&stand, &engineer);
    take_screwdriver(&mut stand, &mut agent);
    let (working, at) = beside_panel(&stand, "S2");
    stand.place(&engineer, at);
    agent.observe(&mut stand);
    assert!(llm_crew::cuts_working_panel(
        stand.runtime.world(),
        body,
        working
    ));
    let target = json!({ "target": agent.net(&stand, working) });
    assert_eq!(
        agent.decide(&mut stand, USE_TOOL, target),
        DecisionOutcome::InProgress
    );
    assert!(done(agent.finish(&mut stand)));
    for _ in 0..PANEL_WAIT_TICKS {
        agent.observe(&mut stand);
        if sector_powered(stand.runtime.world(), "S2") == Some(false) {
            break;
        }
    }
    assert_eq!(sector_powered(stand.runtime.world(), "S2"), Some(false));
}
