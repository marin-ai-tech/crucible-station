use std::collections::BTreeMap;
use std::time::Duration;

use crate::controller::{
    ActionController, DecisionInterruption, DecisionOutcome, DecisionRejection,
};
use crate::observation::{Observation, ObservedEntity, project_observation};
use crate::registry::{ActionRegistry, ActionRequest};
use crucible_ecs::World;
use crucible_ext::ServerRuntime;
use crucible_interaction::InteractionBlocker;
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{Transform, Vec2, create_grid, create_map, place, set_local_position, spawn_at};
use crucible_physics::ecs::Physics;
use crucible_physics::{InputMover, MoveButtons};
use crucible_players::{ConnectionId, NetUserId, PlayerManager, Players, RolePriority};
use crucible_replication::{NeutralValue, OutgoingUpdates, ReplicationState};
use crucible_roles::set_preferences;

fn setup() -> (ServerRuntime, NetUserId) {
    let mut runtime = ext_testbed::launcher()
        .launch(ext_testbed::config())
        .unwrap();
    let world = runtime.world_mut();
    world.insert_resource(CurrentRoundPhase {
        phase: RoundPhase::InRound,
        round: 1,
    });
    let actor = world.spawn();
    let user = NetUserId::new("scripted-test");
    PlayerManager::begin_connect(world, &user, "Test", ConnectionId(1), Duration::ZERO);
    PlayerManager::finish_connect(world, &user).unwrap();
    PlayerManager::enter_game(world, &user).unwrap();
    PlayerManager::attach(world, &user, actor).unwrap();
    (runtime, user)
}

fn observation(world: &World, user: &NetUserId) -> Observation {
    let session = world.resource::<Players>().unwrap().session(user).unwrap();
    Observation {
        tick: world.current_tick(),
        round: 1,
        user: user.clone(),
        connection: session.connection(),
        generation: session.control_generation(),
        controlled: world.net_entity(session.entity().unwrap()).unwrap(),
        entities: BTreeMap::new(),
        grid: None,
        tiles: BTreeMap::new(),
        own_role: None,
        own_inventory: Default::default(),
        events: Vec::new(),
        chat: Vec::new(),
        decisions: Vec::new(),
        speech_rejections: Vec::new(),
    }
}

fn drop_request() -> ActionRequest {
    ActionRequest {
        name: "core.drop".to_owned(),
        arguments: BTreeMap::new(),
    }
}

#[test]
fn targeted_task_rechecks_observation_before_every_step() {
    use crate::controller::{ActionRules, GoalStep, TargetTask};
    use crate::registry::{
        ActionArguments, ActionDefinition, ActionField, ActionPlan, ActionReject, FieldKind,
    };
    use crucible_comms::SpeechMode;
    use crucible_ecs::{EntityUid, NetEntity};

    struct Rules(
        std::sync::Arc<std::sync::atomic::AtomicU32>,
        bool,
        std::sync::Arc<std::sync::atomic::AtomicU32>,
    );
    struct Driver {
        target: NetEntity,
        item: NetEntity,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicU32>,
        dispatch: bool,
        sequence: std::sync::Arc<std::sync::atomic::AtomicU32>,
    }
    struct SingleDriver {
        target: NetEntity,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicU32>,
    }
    impl TargetTask for SingleDriver {
        fn visible(&self, _: &World, _: EntityUid, view: &Observation) -> bool {
            view.can_target(self.target)
        }
        fn step(&mut self, _: &mut World, _: EntityUid, _: &Observation) -> GoalStep {
            GoalStep::Wait { ticks: 30 }
        }
        fn cancel(&mut self, _: &mut World, _: EntityUid) {
            self.cancelled
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    impl TargetTask for Driver {
        fn visible(&self, _: &World, _: EntityUid, view: &Observation) -> bool {
            view.can_target(self.target) && view.can_target(self.item)
        }
        fn step(&mut self, _: &mut World, _: EntityUid, _: &Observation) -> GoalStep {
            if self.dispatch {
                return GoalStep::Act {
                    action: "core.interact".into(),
                    resolved: crate::registry::ResolvedAction {
                        plan: ActionPlan::Input(crate::registry::command(
                            "Use",
                            crucible_replication::ButtonState::Down,
                            Some(self.target),
                        )),
                        targets: vec![self.target],
                    },
                };
            }
            GoalStep::Wait { ticks: 30 }
        }
        fn cancel(&mut self, _: &mut World, _: EntityUid) {
            self.cancelled
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        fn dispatched(&mut self, sequence: u32) {
            self.sequence
                .store(sequence, std::sync::atomic::Ordering::Relaxed);
        }
        fn dispatched_bound(&mut self, _: &mut World, _: EntityUid, sequence: u32) -> bool {
            let fail = self.sequence.load(std::sync::atomic::Ordering::Relaxed) == u32::MAX;
            self.dispatched(sequence);
            !fail
        }
    }
    impl ActionRules for Rules {
        fn render_phrase(
            &self,
            _: &World,
            _: EntityUid,
            _: &SpeechMode,
            _: &str,
            _: Option<&str>,
        ) -> Result<String, DecisionRejection> {
            Err(DecisionRejection::SpeechRejected)
        }
        fn check(
            &self,
            _: &mut World,
            _: EntityUid,
            _: &str,
            _: &ActionPlan,
        ) -> Result<(), DecisionRejection> {
            Ok(())
        }
        fn start_target_task(
            &self,
            _: &mut World,
            _: EntityUid,
            target: NetEntity,
            item: NetEntity,
        ) -> Result<Box<dyn TargetTask>, DecisionRejection> {
            Ok(Box::new(Driver {
                target,
                item,
                cancelled: self.0.clone(),
                dispatch: self.1,
                sequence: self.2.clone(),
            }))
        }
        fn start_single_target_task(
            &self,
            _: &mut World,
            _: EntityUid,
            target: NetEntity,
        ) -> Result<Box<dyn TargetTask>, DecisionRejection> {
            Ok(Box::new(SingleDriver {
                target,
                cancelled: self.0.clone(),
            }))
        }
    }
    fn resolve(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
        Ok(ActionPlan::TargetTask {
            target: args
                .entity("target")
                .ok_or(ActionReject::InvalidArguments)?,
            item: args.entity("item").ok_or(ActionReject::InvalidArguments)?,
        })
    }
    fn resolve_single(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
        Ok(ActionPlan::SingleTargetTask {
            target: args
                .entity("target")
                .ok_or(ActionReject::InvalidArguments)?,
        })
    }
    let (mut runtime, user) = setup();
    let target = runtime.world_mut().spawn();
    let item = runtime.world_mut().spawn();
    let target = runtime.world().net_entity(target).unwrap();
    let item = runtime.world().net_entity(item).unwrap();
    let mut view = observation(runtime.world(), &user);
    for entity in [target, item] {
        view.entities.insert(
            entity,
            ObservedEntity {
                position: None,
                grid: None,
                prototype: None,
                components: BTreeMap::new(),
            },
        );
    }
    let mut registry = ActionRegistry::core();
    assert!(registry.register(
        ActionDefinition {
            name: "test.target_task",
            fields: &[
                ActionField {
                    name: "target",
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
    let request = ActionRequest {
        name: "test.target_task".into(),
        arguments: serde_json::from_value(
            serde_json::json!({"target": target.raw(), "item": item.raw()}),
        )
        .unwrap(),
    };
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let sequence = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    assert!(registry.register(
        ActionDefinition {
            name: "test.single_task",
            fields: &[ActionField {
                name: "target",
                kind: FieldKind::Entity,
                required: true
            }]
        },
        resolve_single
    ));
    let single_request = ActionRequest {
        name: "test.single_task".into(),
        arguments: serde_json::from_value(serde_json::json!({"target": target.raw()})).unwrap(),
    };
    let single_cancelled = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let mut single = ActionController::with_rules(
        user.clone(),
        std::sync::Arc::new(Rules(single_cancelled.clone(), false, sequence.clone())),
    );
    let mut single_view = view.clone();
    single_view.entities.remove(&item);
    assert_eq!(
        single.submit(
            runtime.world_mut(),
            &single_view,
            &registry,
            "single",
            &single_request
        ),
        DecisionOutcome::InProgress
    );
    assert!(
        single
            .advance(runtime.world_mut(), Some(&single_view))
            .is_none()
    );
    runtime.tick();
    single_view.tick = runtime.world().current_tick();
    single_view.entities.remove(&target);
    assert_eq!(
        single
            .advance(runtime.world_mut(), Some(&single_view))
            .unwrap()
            .outcome,
        DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable)
    );
    assert_eq!(
        single_cancelled.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    view.tick = runtime.world().current_tick();
    let mut controller = ActionController::with_rules(
        user.clone(),
        std::sync::Arc::new(Rules(cancelled.clone(), false, sequence.clone())),
    );
    let mut hidden = view.clone();
    hidden.entities.remove(&item);
    assert_eq!(
        controller.submit(runtime.world_mut(), &hidden, &registry, "hidden", &request),
        DecisionOutcome::Rejected(DecisionRejection::Form(ActionReject::TargetUnavailable))
    );
    assert_eq!(
        controller.submit(runtime.world_mut(), &view, &registry, "task", &request),
        DecisionOutcome::InProgress
    );
    assert!(
        controller
            .advance(runtime.world_mut(), Some(&view))
            .is_none()
    );
    runtime.tick();
    let mut next = observation(runtime.world(), &user);
    next.entities.insert(item, view.entities[&item].clone());
    assert_eq!(
        controller
            .advance(runtime.world_mut(), Some(&next))
            .unwrap()
            .outcome,
        DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable)
    );
    assert_eq!(cancelled.load(std::sync::atomic::Ordering::Relaxed), 1);
    next.entities.insert(target, view.entities[&target].clone());
    assert_eq!(
        controller.submit(
            runtime.world_mut(),
            &next,
            &registry,
            "replace-me",
            &request
        ),
        DecisionOutcome::InProgress
    );
    assert_eq!(
        controller.submit(
            runtime.world_mut(),
            &next,
            &registry,
            "replacement",
            &drop_request()
        ),
        DecisionOutcome::InProgress
    );
    assert_eq!(cancelled.load(std::sync::atomic::Ordering::Relaxed), 2);

    let mut other = ActionController::with_rules(
        user.clone(),
        std::sync::Arc::new(Rules(cancelled.clone(), false, sequence.clone())),
    );
    assert_eq!(
        other.submit(
            runtime.world_mut(),
            &next,
            &registry,
            "old-session",
            &request
        ),
        DecisionOutcome::InProgress
    );
    PlayerManager::begin_connect(
        runtime.world_mut(),
        &user,
        "Test",
        ConnectionId(2),
        Duration::ZERO,
    );
    PlayerManager::finish_connect(runtime.world_mut(), &user).unwrap();
    let current = observation(runtime.world(), &user);
    assert_eq!(
        other
            .advance(runtime.world_mut(), Some(&current))
            .unwrap()
            .outcome,
        DecisionOutcome::Interrupted(DecisionInterruption::AssignmentChanged)
    );
    assert_eq!(cancelled.load(std::sync::atomic::Ordering::Relaxed), 3);

    // A queued Use belonging to this task is revoked when replaced in the same tick.
    let mut view = observation(runtime.world(), &user);
    view.entities.insert(target, next.entities[&target].clone());
    view.entities.insert(item, next.entities[&item].clone());
    let mut dispatcher = ActionController::with_rules(
        user.clone(),
        std::sync::Arc::new(Rules(cancelled.clone(), true, sequence.clone())),
    );
    assert_eq!(
        dispatcher.submit(runtime.world_mut(), &view, &registry, "queued", &request),
        DecisionOutcome::InProgress
    );
    assert!(
        dispatcher
            .advance(runtime.world_mut(), Some(&view))
            .is_none()
    );
    runtime.tick();
    let mut view = observation(runtime.world(), &user);
    view.entities.insert(target, next.entities[&target].clone());
    view.entities.insert(item, next.entities[&item].clone());
    assert!(
        dispatcher
            .advance(runtime.world_mut(), Some(&view))
            .is_none()
    );
    assert_ne!(sequence.load(std::sync::atomic::Ordering::Relaxed), 0);
    let tick = runtime.world().current_tick();
    let model = runtime
        .world()
        .resource::<ReplicationState>()
        .unwrap()
        .clone();
    let session = runtime
        .world()
        .resource::<Players>()
        .unwrap()
        .session(&user)
        .unwrap();
    let unrelated_sequence = sequence.load(std::sync::atomic::Ordering::Relaxed) + 10;
    let control = crucible_replication::InputControl {
        entity: session.entity().unwrap(),
        generation: session.control_generation(),
        round: 1,
        track_held: false,
    };
    let unrelated = crucible_replication::PlayerInput {
        client_tick: crucible_ecs::Tick(tick.0 + 1),
        sub_tick: 0,
        sequence: unrelated_sequence,
        payload: crate::registry::command("Drop", crucible_replication::ButtonState::Down, None),
    };
    assert_eq!(
        model.lock().receive_bound_input(&user, unrelated, control),
        crucible_replication::InputReceipt::Queued
    );
    assert_eq!(
        dispatcher.submit(
            runtime.world_mut(),
            &view,
            &registry,
            "replace-queued",
            &drop_request()
        ),
        DecisionOutcome::InProgress
    );
    let due = model.lock().take_due_inputs(crucible_ecs::Tick(tick.0 + 1));
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].input.sequence, unrelated_sequence);
    // Refusing a binding must revoke the just-queued input before another tick.
    sequence.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
    let mut refusing = ActionController::with_rules(
        user.clone(),
        std::sync::Arc::new(Rules(cancelled.clone(), true, sequence.clone())),
    );
    assert_eq!(
        refusing.submit(runtime.world_mut(), &view, &registry, "refuse", &request),
        DecisionOutcome::InProgress
    );
    assert!(refusing.advance(runtime.world_mut(), Some(&view)).is_none());
    runtime.tick();
    view.tick = runtime.world().current_tick();
    assert_eq!(
        refusing
            .advance(runtime.world_mut(), Some(&view))
            .unwrap()
            .outcome,
        DecisionOutcome::Interrupted(DecisionInterruption::InputUnavailable)
    );
    assert_ne!(
        sequence.load(std::sync::atomic::Ordering::Relaxed),
        u32::MAX
    );
    // Cancelled entries retain their sequence until the scheduled tick but emit no input.
    let tick = runtime.world().current_tick();
    assert!(
        model
            .lock()
            .take_due_inputs(crucible_ecs::Tick(tick.0 + 1))
            .is_empty()
    );
    let mut ending = ActionController::with_rules(
        user.clone(),
        std::sync::Arc::new(Rules(cancelled.clone(), false, sequence.clone())),
    );
    assert_eq!(
        ending.submit(
            runtime.world_mut(),
            &view,
            &registry,
            "round-ending",
            &request
        ),
        DecisionOutcome::InProgress
    );
    runtime
        .world_mut()
        .resource_mut::<CurrentRoundPhase>()
        .unwrap()
        .phase = RoundPhase::PostRound;
    assert_eq!(
        ending.advance(runtime.world_mut(), None).unwrap().outcome,
        DecisionOutcome::Interrupted(DecisionInterruption::AssignmentChanged)
    );
    assert_eq!(cancelled.load(std::sync::atomic::Ordering::Relaxed), 6);
}

#[test]
fn repeated_decision_dispatches_one_command() {
    let (mut runtime, user) = setup();
    let model = runtime
        .world()
        .resource::<ReplicationState>()
        .unwrap()
        .clone();
    let view = observation(runtime.world(), &user);
    let mut controller = ActionController::new(user.clone());
    let registry = ActionRegistry::core();
    let request = drop_request();
    let world = runtime.world_mut();
    assert_eq!(
        controller.submit(world, &view, &registry, "test", &request),
        DecisionOutcome::InProgress
    );
    assert_eq!(
        controller.submit(world, &view, &registry, "test", &request),
        DecisionOutcome::InProgress
    );
    assert_eq!(
        controller.advance(world, Some(&view)).unwrap().outcome,
        DecisionOutcome::Dispatched
    );
    assert_eq!(
        controller.submit(world, &view, &registry, "test", &request),
        DecisionOutcome::Dispatched
    );
    assert_eq!(controller.advance(world, Some(&view)), None);
    assert_eq!(model.lock().inputs().pending(&user), 1);
}

#[test]
fn old_observation_cannot_submit_after_reconnect_to_the_same_actor() {
    let (mut runtime, user) = setup();
    let stale = observation(runtime.world(), &user);
    let mut controller = ActionController::new(user.clone());
    let registry = ActionRegistry::core();
    let request = drop_request();
    assert_eq!(
        controller.submit(runtime.world_mut(), &stale, &registry, "old", &request),
        DecisionOutcome::InProgress
    );
    PlayerManager::begin_connect(
        runtime.world_mut(),
        &user,
        "Test",
        ConnectionId(2),
        Duration::ZERO,
    );
    PlayerManager::finish_connect(runtime.world_mut(), &user).unwrap();
    let mut current = observation(runtime.world(), &user);
    assert_eq!(stale.controlled, current.controlled);
    assert_ne!(stale.generation, current.generation);
    let previous = controller
        .advance_observation(runtime.world_mut(), &mut current)
        .unwrap();
    assert_eq!(previous.id, "old");
    assert_eq!(
        previous.outcome,
        DecisionOutcome::Interrupted(DecisionInterruption::AssignmentChanged)
    );
    assert!(current.decision_results().is_empty());
    assert_eq!(
        controller.submit(runtime.world_mut(), &stale, &registry, "test", &request),
        DecisionOutcome::Rejected(DecisionRejection::StaleAssignment)
    );
    assert_eq!(
        controller.submit(runtime.world_mut(), &current, &registry, "test", &request),
        DecisionOutcome::InProgress
    );
}

#[test]
fn stale_tick_and_changed_binding_have_distinct_safe_rejections() {
    let (mut runtime, user) = setup();
    let view = observation(runtime.world(), &user);
    let mut controller = ActionController::new(user.clone());
    let registry = ActionRegistry::core();
    let request = drop_request();

    // Each mismatched binding is rejected before any command is dispatched.
    let mut other_user = view.clone();
    other_user.user = NetUserId::new("another-user");
    let mut other_connection = view.clone();
    other_connection.connection = ConnectionId(view.connection.0 + 1);
    let mut other_generation = view.clone();
    other_generation.generation += 1;
    let mut other_round = view.clone();
    other_round.round += 1;
    let mut other_body = view.clone();
    other_body.controlled = crucible_ecs::NetEntity::from_raw(view.controlled.raw() + 1);
    for stale in [
        &other_user,
        &other_connection,
        &other_generation,
        &other_round,
        &other_body,
    ] {
        assert_eq!(
            controller.submit(
                runtime.world_mut(),
                stale,
                &registry,
                "stale-binding",
                &request
            ),
            DecisionOutcome::Rejected(DecisionRejection::StaleAssignment)
        );
    }
    assert_eq!(
        controller.submit(runtime.world_mut(), &view, &registry, "accepted", &request),
        DecisionOutcome::InProgress
    );
    let next = crucible_ecs::Tick(view.tick.0 + 1);
    runtime.world_mut().set_current_tick(next);
    assert_eq!(
        controller.submit(runtime.world_mut(), &view, &registry, "accepted", &request),
        DecisionOutcome::InProgress
    );
    assert_eq!(
        controller.submit(
            runtime.world_mut(),
            &view,
            &registry,
            "stale-tick",
            &request
        ),
        DecisionOutcome::Rejected(DecisionRejection::StaleObservation)
    );
    assert_eq!(
        runtime
            .world()
            .resource::<ReplicationState>()
            .unwrap()
            .lock()
            .inputs()
            .pending(&user),
        0
    );
}

#[test]
fn a_blocked_next_step_interrupts_movement_and_releases_its_button() {
    let (mut runtime, user) = setup();
    let mut view = observation(runtime.world(), &user);
    let world = runtime.world_mut();
    let (_, map) = create_map(world);
    let grid = create_grid(world, map, Vec2::ZERO).unwrap();
    let actor = world.entity_by_net(view.controlled).unwrap();
    place(world, actor, Some(grid), Vec2::new(1.5, 1.5), 0.0).unwrap();
    world.add_component(actor, InputMover::default()).unwrap();
    view.grid = world.net_entity(grid);
    view.tiles = BTreeMap::from([((1, 1), 1), ((2, 1), 1), ((3, 1), 1)]);
    view.entities.insert(
        view.controlled,
        ObservedEntity {
            position: Some([1.5, 1.5]),
            grid: view.grid,
            prototype: None,
            components: BTreeMap::new(),
        },
    );
    let mut controller = ActionController::new(user);
    let request = ActionRequest {
        name: "core.move_to".to_owned(),
        arguments: BTreeMap::from([("position".to_owned(), serde_json::json!([3.5, 1.5]))]),
    };
    assert_eq!(
        controller.submit(world, &view, &ActionRegistry::core(), "route", &request),
        DecisionOutcome::InProgress
    );
    assert_eq!(controller.advance(world, Some(&view)), None);
    runtime.tick();
    assert_eq!(
        runtime
            .world()
            .get::<InputMover>(actor)
            .unwrap()
            .held_move_buttons(),
        MoveButtons::RIGHT
    );

    let blocked = spawn_at(runtime.world_mut(), grid, Vec2::new(2.5, 1.5)).unwrap();
    runtime
        .world_mut()
        .add_component(blocked, InteractionBlocker::new(0.45).unwrap())
        .unwrap();
    view.tick = runtime.world().current_tick();
    let update = controller
        .advance_observation(runtime.world_mut(), &mut view)
        .unwrap();
    assert_eq!(
        update.outcome,
        DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked)
    );
    assert_eq!(view.decision_results(), &[update]);
    runtime.tick();
    assert_eq!(
        runtime
            .world()
            .get::<InputMover>(actor)
            .unwrap()
            .held_move_buttons(),
        MoveButtons::NONE
    );
}

#[test]
fn no_pending_decision_leaves_the_round_tick_available() {
    let (mut runtime, user) = setup();
    let mut controller = ActionController::new(user);
    let old_tick = runtime.world().current_tick();
    assert_eq!(controller.advance(runtime.world_mut(), None), None);
    assert!(runtime.tick() > old_tick);
}

#[test]
fn visible_airlock_rejects_gateway_use_without_ordinary_access() {
    let mut runtime = ext_station::launcher_with_round_preset("StationM2Playtest")
        .launch(ext_station::config())
        .unwrap();
    let user = NetUserId::new("scripted-passenger");
    let world = runtime.world_mut();
    PlayerManager::begin_connect(world, &user, "Passenger", ConnectionId(1), Duration::ZERO);
    PlayerManager::finish_connect(world, &user).unwrap();
    set_preferences(
        world,
        &user,
        BTreeMap::from([("Passenger".to_owned(), RolePriority::High)]),
    );
    runtime.rounds_mut().add_player(user.clone());
    runtime.rounds_mut().set_ready(user.clone(), true);
    runtime.rounds_mut().request_start();
    runtime.tick();
    assert_eq!(runtime.rounds().phase(), RoundPhase::InRound);

    let world = runtime.world_mut();
    let actor = world
        .resource::<Players>()
        .unwrap()
        .session(&user)
        .unwrap()
        .entity()
        .unwrap();
    let door = world
        .entities()
        .into_iter()
        .find(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some("Airlock")
                && world.get::<Transform>(entity).unwrap().local_position() == Vec2::new(7.5, 4.5)
        })
        .unwrap();
    let grid = world.get::<Transform>(door).unwrap().parent().unwrap();
    let door_net = world.net_entity(door).unwrap();
    // An ordinary passenger in the Use zone, out of physical contact with the gateway.
    assert_eq!(world.get::<Transform>(actor).unwrap().parent(), Some(grid));
    set_local_position(world, actor, Vec2::new(6.3, 4.5)).unwrap();
    runtime.tick();

    let capture = |runtime: &mut ServerRuntime| {
        let world = runtime.world_mut();
        let updates = world.resource_mut::<OutgoingUpdates>().unwrap().drain();
        let update = updates
            .iter()
            .find(|update| update.user == user && update.frame.to_tick == world.current_tick())
            .expect("passenger frame at the current tick");
        let model = world.resource::<ReplicationState>().unwrap().lock();
        project_observation(world, &model, update, &[]).unwrap()
    };
    let before = capture(&mut runtime);
    assert!(before.can_target(door_net));
    assert_eq!(
        before
            .own_role
            .as_ref()
            .and_then(|role| role.job.as_deref()),
        Some("Passenger")
    );
    let initial = &before.entities[&door_net].components["StationAirlock"];
    for (field, expected) in [
        ("powered", true),
        ("open", false),
        ("locked", false),
        ("denying", false),
    ] {
        assert_eq!(initial.field(field), Some(&NeutralValue::Bool(expected)));
    }

    let request = ActionRequest {
        name: "core.interact".to_owned(),
        arguments: BTreeMap::from([("target".to_owned(), serde_json::json!(door_net.raw()))]),
    };
    let mut controller = ActionController::new(user.clone());
    assert_eq!(
        controller.submit(
            runtime.world_mut(),
            &before,
            &ActionRegistry::core(),
            "try-airlock",
            &request
        ),
        DecisionOutcome::InProgress
    );
    assert_eq!(
        controller
            .advance(runtime.world_mut(), Some(&before))
            .unwrap()
            .outcome,
        DecisionOutcome::Dispatched
    );
    runtime.tick();

    let after = capture(&mut runtime);
    let rejected = &after.entities[&door_net].components["StationAirlock"];
    assert_eq!(rejected.field("denying"), Some(&NeutralValue::Bool(true)));
    assert_eq!(rejected.field("open"), initial.field("open"));
    assert_eq!(rejected.field("locked"), initial.field("locked"));
    assert!(runtime.world().get::<Physics>(door).unwrap().can_collide);
}

/// A StationExpanded round with one participant of profession `job`, whose body stands at `at`;
/// the engineering bay door (8,24).
fn expanded_round_at(job: &str, at: Vec2) -> (ServerRuntime, NetUserId, crucible_ecs::EntityUid) {
    let mut runtime = ext_station::launcher_with_round_preset("StationExpanded")
        .launch(ext_station::config_for_preset("StationExpanded"))
        .unwrap();
    let user = NetUserId::new("scripted-door-walker");
    let world = runtime.world_mut();
    PlayerManager::begin_connect(world, &user, "Walker", ConnectionId(1), Duration::ZERO);
    PlayerManager::finish_connect(world, &user).unwrap();
    set_preferences(
        world,
        &user,
        BTreeMap::from([(job.to_owned(), RolePriority::High)]),
    );
    runtime.rounds_mut().add_player(user.clone());
    runtime.rounds_mut().set_ready(user.clone(), true);
    runtime.rounds_mut().request_start();
    runtime.tick();
    assert_eq!(runtime.rounds().phase(), RoundPhase::InRound);
    let world = runtime.world_mut();
    let actor = world
        .resource::<Players>()
        .unwrap()
        .session(&user)
        .unwrap()
        .entity()
        .unwrap();
    set_local_position(world, actor, at).unwrap();
    let door = world
        .entities()
        .into_iter()
        .find(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some("Airlock")
                && world.get::<Transform>(entity).unwrap().local_position() == Vec2::new(8.5, 24.5)
        })
        .unwrap();
    runtime.tick();
    (runtime, user, door)
}

fn current_view(runtime: &mut ServerRuntime, user: &NetUserId) -> Observation {
    let world = runtime.world_mut();
    let updates = world.resource_mut::<OutgoingUpdates>().unwrap().drain();
    let update = updates
        .iter()
        .find(|update| &update.user == user && update.frame.to_tick == world.current_tick())
        .expect("participant frame at the current tick");
    let model = world.resource::<ReplicationState>().unwrap().lock();
    project_observation(world, &model, update, &[]).unwrap()
}

/// `core.move_to` into the door cell (8,24) until the decision completes.
fn walk_into_the_door(runtime: &mut ServerRuntime, user: &NetUserId) -> DecisionOutcome {
    let view = current_view(runtime, user);
    assert!(
        !view.tiles.contains_key(&(8, 24)),
        "the closed door cell is not visible"
    );
    assert!(
        view.walkable((8, 24)),
        "the closed door is passable for the route"
    );
    let request = ActionRequest {
        name: "core.move_to".to_owned(),
        arguments: BTreeMap::from([("position".to_owned(), serde_json::json!([8.5, 24.5]))]),
    };
    let mut controller = ActionController::new(user.clone());
    assert_eq!(
        controller.submit(
            runtime.world_mut(),
            &view,
            &ActionRegistry::core(),
            "into-door",
            &request
        ),
        DecisionOutcome::InProgress
    );
    let mut view = view;
    for _ in 0..150 {
        if let Some(update) = controller.advance_observation(runtime.world_mut(), &mut view) {
            return update.outcome;
        }
        runtime.tick();
        view = current_view(runtime, user);
    }
    panic!("the movement did not complete");
}

/// Scenario "Movement passes a door with access" (add-station-llm-panel-repair).
#[test]
fn move_to_enters_a_closed_door_that_admits_the_body() {
    let (mut runtime, user, door) = expanded_round_at("StationEngineer", Vec2::new(8.5, 26.5));
    assert!(runtime.world().get::<Physics>(door).unwrap().can_collide);
    assert_eq!(
        walk_into_the_door(&mut runtime, &user),
        DecisionOutcome::Completed
    );
    let world = runtime.world();
    let actor = world
        .resource::<Players>()
        .unwrap()
        .session(&user)
        .unwrap()
        .entity()
        .unwrap();
    let at = world.get::<Transform>(actor).unwrap().local_position();
    assert_eq!((at.x.floor(), at.y.floor()), (8.0, 24.0), "{at:?}");
    assert!(
        !world.get::<Physics>(door).unwrap().can_collide,
        "the door is open"
    );
}

/// Scenario "A foreign door interrupts the movement" (add-station-llm-panel-repair).
#[test]
fn move_to_into_a_door_without_access_is_path_blocked() {
    let (mut runtime, user, door) = expanded_round_at("Passenger", Vec2::new(8.5, 22.5));
    assert_eq!(
        walk_into_the_door(&mut runtime, &user),
        DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked)
    );
    assert!(runtime.world().get::<Physics>(door).unwrap().can_collide);
}

mod goal_pursuit {
    //! Goal execution by the extension rules (`add-station-llm-handbook-goals`, hybrid scheme):
    //! the gateway runs the steps that the rules give, with ordinary body input.

    use std::sync::Arc;

    use super::*;
    use crate::controller::{ActionRules, GoalStep, GoalStop};
    use crate::registry::{
        ActionArguments, ActionDefinition, ActionField, ActionPlan, ActionReject, FieldKind,
        pursue_plan,
    };
    use crucible_comms::SpeechMode;
    use crucible_ecs::{EntityUid, NetEntity};
    use crucible_map::{MapGrid, Vector2i};

    const GOAL: &str = "walk-in:bay";
    const PURSUE: &str = "test.pursue_goal";

    /// Rules with one goal: go from the corridor through the bay door (8,24) into the cell (8,26) along
    /// the cells the rules themselves give, like a Station goal route.
    struct DoorWalk;

    impl ActionRules for DoorWalk {
        fn render_phrase(
            &self,
            _: &World,
            _: EntityUid,
            _: &SpeechMode,
            _: &str,
            _: Option<&str>,
        ) -> Result<String, DecisionRejection> {
            Err(DecisionRejection::SpeechRejected)
        }

        fn check(
            &self,
            _: &mut World,
            _: EntityUid,
            _: &str,
            _: &ActionPlan,
        ) -> Result<(), DecisionRejection> {
            Ok(())
        }

        fn goal_step(&self, world: &mut World, actor: EntityUid, goal: &str) -> GoalStep {
            if goal != GOAL {
                return GoalStep::Stop(GoalStop::UnknownGoal);
            }
            let Some(transform) = world.get::<Transform>(actor) else {
                return GoalStep::Stop(GoalStop::NoRoute);
            };
            if MapGrid::tile_indices(transform.local_position()) == Vector2i::new(8, 26) {
                return GoalStep::Done;
            }
            GoalStep::Walk {
                grid: transform.parent().unwrap(),
                route: (23..=26).map(|y| Vector2i::new(8, y)).collect(),
            }
        }
    }

    fn pursue(_: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
        pursue_plan(GOAL)
    }

    fn registry() -> ActionRegistry {
        let mut registry = ActionRegistry::core();
        assert!(registry.register(
            ActionDefinition {
                name: PURSUE,
                fields: &[ActionField {
                    name: "goal",
                    kind: FieldKind::Text,
                    required: false,
                }],
            },
            pursue,
        ));
        registry
    }

    fn request(name: &str) -> ActionRequest {
        ActionRequest {
            name: name.to_owned(),
            arguments: BTreeMap::new(),
        }
    }

    /// Executes the goal from the corridor (8.5, 22.5) to an outcome.
    fn pursue_through_the_door(job: &str) -> (DecisionOutcome, ServerRuntime, EntityUid) {
        let (mut runtime, user, door) = expanded_round_at(job, Vec2::new(8.5, 22.5));
        let mut controller = ActionController::with_rules(user.clone(), Arc::new(DoorWalk));
        let mut view = current_view(&mut runtime, &user);
        assert_eq!(
            controller.submit(
                runtime.world_mut(),
                &view,
                &registry(),
                "pursue",
                &request(PURSUE)
            ),
            DecisionOutcome::InProgress
        );
        for _ in 0..300 {
            if let Some(update) = controller.advance_observation(runtime.world_mut(), &mut view) {
                assert_eq!(update.id, "pursue");
                return (update.outcome, runtime, door);
            }
            runtime.tick();
            view = current_view(&mut runtime, &user);
        }
        panic!("goal execution did not complete");
    }

    /// Scenario "The goal executor passes a door by touch": the rules gave the route cells, the bay
    /// door opened when the body pushed against it, and the body reached the goal cell.
    #[test]
    fn goal_walk_opens_a_door_the_id_admits() {
        let (outcome, runtime, door) = pursue_through_the_door("StationEngineer");
        assert_eq!(outcome, DecisionOutcome::Completed);
        assert!(!runtime.world().get::<Physics>(door).unwrap().can_collide);
    }

    /// Scenario "A foreign door interrupts goal execution": the passenger's ID does not open the bay door,
    /// the body pushes against it and stands still: `path_blocked`, the door is closed, the keys are released.
    #[test]
    fn goal_walk_into_a_door_without_access_is_path_blocked() {
        let (outcome, runtime, door) = pursue_through_the_door("Passenger");
        assert_eq!(
            outcome,
            DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked)
        );
        assert!(runtime.world().get::<Physics>(door).unwrap().can_collide);
    }

    /// Scenario "A new decision interrupts the goal": a wait and the same goal get `busy`, another
    /// decision is accepted, and the goal outcome is `interrupted:replaced`. Without rules and with a foreign goal,
    /// `unknown_goal`.
    #[test]
    fn a_new_decision_replaces_the_pursued_goal() {
        let (mut runtime, user, _) = expanded_round_at("StationEngineer", Vec2::new(8.5, 22.5));
        let registry = registry();
        let mut plain = ActionController::new(user.clone());
        let mut view = current_view(&mut runtime, &user);
        assert_eq!(
            plain.submit(
                runtime.world_mut(),
                &view,
                &registry,
                "plain",
                &request(PURSUE)
            ),
            DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
        );
        let mut controller = ActionController::with_rules(user.clone(), Arc::new(DoorWalk));
        let world = runtime.world_mut();
        assert_eq!(
            controller.submit(world, &view, &registry, "pursue", &request(PURSUE)),
            DecisionOutcome::InProgress
        );
        for _ in 0..5 {
            assert_eq!(
                controller.advance_observation(runtime.world_mut(), &mut view),
                None
            );
            runtime.tick();
            view = current_view(&mut runtime, &user);
        }
        assert!(controller.in_progress());
        assert_ne!(
            held(&runtime, &user),
            MoveButtons::NONE,
            "the body goes to the door"
        );
        let wait = ActionRequest {
            name: "core.wait".to_owned(),
            arguments: BTreeMap::from([("ticks".to_owned(), serde_json::json!(3))]),
        };
        let world = runtime.world_mut();
        for (id, decision) in [("wait", &wait), ("again", &request(PURSUE))] {
            assert_eq!(
                controller.submit(world, &view, &registry, id, decision),
                DecisionOutcome::Rejected(DecisionRejection::Busy)
            );
        }
        assert_eq!(
            controller.submit(world, &view, &registry, "drop", &drop_request()),
            DecisionOutcome::InProgress
        );
        let update = controller
            .advance_observation(runtime.world_mut(), &mut view)
            .expect("outcome of the interrupted goal");
        assert_eq!(update.id, "pursue");
        assert_eq!(
            update.outcome,
            DecisionOutcome::Interrupted(DecisionInterruption::Replaced)
        );
        runtime.tick();
        assert_eq!(held(&runtime, &user), MoveButtons::NONE, "keys released");
    }

    fn held(runtime: &ServerRuntime, user: &NetUserId) -> MoveButtons {
        let world = runtime.world();
        let actor = world
            .resource::<Players>()
            .unwrap()
            .session(user)
            .unwrap()
            .entity()
            .unwrap();
        world.get::<InputMover>(actor).unwrap().held_move_buttons()
    }
}

mod extension_namespace {
    use super::*;
    use crate::registry::{
        ActionArguments, ActionDefinition, ActionPlan, ActionReject, CORE_NAMESPACE,
        ExtensionActionForm, ExtensionActions, NamespaceError,
    };
    use crate::service_protocol::ActionDefinitionDto;
    use crucible_ecs::NetEntity;
    use crucible_replication::ButtonState;

    fn drop_held(_: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
        // The same command as a player's drop key and `core.drop`.
        Ok(ActionPlan::Input(crate::registry::command(
            "Drop",
            ButtonState::Down,
            None,
        )))
    }

    const TESTBED_FORMS: &[ExtensionActionForm] = &[ExtensionActionForm {
        definition: ActionDefinition {
            name: "testbed.drop_held",
            fields: &[],
        },
        resolve: drop_held,
    }];
    const OTHER_FORMS: &[ExtensionActionForm] = &[ExtensionActionForm {
        definition: ActionDefinition {
            name: "sample.drop_held",
            fields: &[],
        },
        resolve: drop_held,
    }];

    fn testbed() -> ExtensionActions {
        ExtensionActions {
            namespace: ext_testbed::ID,
            forms: TESTBED_FORMS,
        }
    }

    fn other() -> ExtensionActions {
        ExtensionActions {
            namespace: "sample",
            forms: OTHER_FORMS,
        }
    }

    fn request(name: &str) -> ActionRequest {
        ActionRequest {
            name: name.to_owned(),
            arguments: BTreeMap::new(),
        }
    }

    /// Scenario: the offer contains the active extension's actions.
    #[test]
    fn offer_lists_active_extension_forms_and_the_action_is_ordinary_input() {
        let (mut runtime, user) = setup();
        let registry = ActionRegistry::for_extension(ext_testbed::ID, &[&testbed(), &other()])
            .expect("test extension catalogue");
        assert_eq!(
            registry.namespaces().into_iter().collect::<Vec<_>>(),
            [CORE_NAMESPACE, ext_testbed::ID]
        );
        let offered: Vec<_> = ActionDefinitionDto::from_registry(&registry)
            .into_iter()
            .map(|action| action.name)
            .collect();
        assert!(offered.iter().any(|name| name == "core.drop"));
        assert!(offered.iter().any(|name| name == "testbed.drop_held"));
        assert!(!offered.iter().any(|name| name.starts_with("sample.")));
        let core_count = ActionDefinitionDto::from_registry(&ActionRegistry::core()).len();
        assert_eq!(offered.len(), core_count + 1);

        let actor = NetEntity::from_raw(1);
        assert_eq!(
            registry
                .resolve(&request("testbed.drop_held"), actor, |_| false)
                .unwrap()
                .plan,
            registry
                .resolve(&request("core.drop"), actor, |_| false)
                .unwrap()
                .plan,
        );

        let model = runtime
            .world()
            .resource::<ReplicationState>()
            .unwrap()
            .clone();
        let view = observation(runtime.world(), &user);
        let mut controller = ActionController::new(user.clone());
        let world = runtime.world_mut();
        let extension = request("testbed.drop_held");
        assert_eq!(
            controller.submit(world, &view, &registry, "extension", &extension),
            DecisionOutcome::InProgress
        );
        assert_eq!(
            controller.advance(world, Some(&view)).unwrap().outcome,
            DecisionOutcome::Dispatched
        );
        // A repeated decision returns the stored result without a second input.
        assert_eq!(
            controller.submit(world, &view, &registry, "extension", &extension),
            DecisionOutcome::Dispatched
        );
        assert_eq!(model.lock().inputs().pending(&user), 1);
    }

    /// Scenario: a foreign namespace is rejected.
    #[test]
    fn inactive_namespace_is_unsupported_and_leaves_input_unchanged() {
        let (mut runtime, user) = setup();
        let registry =
            ActionRegistry::for_extension(ext_testbed::ID, &[&testbed(), &other()]).unwrap();
        let model = runtime
            .world()
            .resource::<ReplicationState>()
            .unwrap()
            .clone();
        let view = observation(runtime.world(), &user);
        let mut controller = ActionController::new(user.clone());
        let world = runtime.world_mut();
        let tick = world.current_tick();
        for (id, name) in [
            ("foreign", "sample.drop_held"),
            ("unregistered", "station.call_evacuation"),
        ] {
            assert_eq!(
                controller.submit(world, &view, &registry, id, &request(name)),
                DecisionOutcome::Rejected(DecisionRejection::Form(ActionReject::UnknownAction))
            );
        }
        assert_eq!(controller.advance(world, Some(&view)), None);
        assert_eq!(world.current_tick(), tick);
        assert_eq!(model.lock().inputs().pending(&user), 0);
        // Without its extension being active, the test form is foreign as well.
        let station_registry = ActionRegistry::for_extension("station", &[&testbed()]).unwrap();
        assert_eq!(
            station_registry
                .resolve(&request("testbed.drop_held"), view.controlled, |_| false)
                .map(|resolved| resolved.plan),
            Err(ActionReject::UnknownAction)
        );
    }

    #[test]
    fn extension_cannot_claim_core_or_another_namespace() {
        const OUTSIDE: &[ExtensionActionForm] = &[ExtensionActionForm {
            definition: ActionDefinition {
                name: "core.drop_held",
                fields: &[],
            },
            resolve: drop_held,
        }];
        let mut registry = ActionRegistry::core();
        assert_eq!(
            registry.register_namespace(&ExtensionActions {
                namespace: ext_testbed::ID,
                forms: OUTSIDE,
            }),
            Err(NamespaceError::InvalidForm("core.drop_held"))
        );
        assert_eq!(
            registry.register_namespace(&ExtensionActions {
                namespace: CORE_NAMESPACE,
                forms: OUTSIDE,
            }),
            Err(NamespaceError::InvalidNamespace(CORE_NAMESPACE))
        );
        assert_eq!(registry.register_namespace(&testbed()), Ok(()));
        assert_eq!(
            registry.register_namespace(&testbed()),
            Err(NamespaceError::Duplicate("testbed.drop_held"))
        );
        assert_eq!(
            registry.namespaces().into_iter().collect::<Vec<_>>(),
            [CORE_NAMESPACE, ext_testbed::ID]
        );
    }
}
