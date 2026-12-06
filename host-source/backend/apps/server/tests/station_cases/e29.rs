//! Opt-in StationGrand evidence for resuscitation and returning to the original assignment.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    sync::Arc,
};

use super::map_witness::MapWitness;
use super::station_healing::{
    TreatmentInput, TreatmentReceipt, TreatmentReceiptState, active_treatment,
};
use crucible_damage::{DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, active_hand_item};
use crucible_items::Stack;
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_RIGHT, MOVE_UP};
use crucible_players::{
    ConnectionId, DisconnectReason, PlayerControlled, PlayerDisconnected, PlayerManager,
    RolePriority,
};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{
    AdmissionContext, Mind, is_authoritative, observed_body_is_current,
    temporary_observation_is_reserved, temporary_observer_for_body,
};
use crucible_testkit::TestServer;
use crucible_vitals::{DeathTransition, VitalState, Vitals, kill};
use serde_json::{Value, json};

const CASE: &str = "E-29";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4129;
const DOCTOR: &str = "MedicalDoctor";
const PATIENT_ROLE: &str = "MedicalIntern";
const PATIENT_NAME: &str = "e29-patient";
const EPINEPHRINE: &str = "CrucibleEpinephrineDose";
const DEFIBRILLATOR: &str = "CrucibleFieldDefibrillator";

fn output(root: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap()
}

fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("observed network entity")
        .to_string()
}

struct Journal {
    file: File,
    ticks: Option<(u32, u32)>,
}

impl Journal {
    fn open(root: &Path, name: &str) -> Self {
        Self {
            file: output(root, name),
            ticks: None,
        }
    }

    fn write(&mut self, tick: u32, value: Value) {
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        writeln!(self.file, "{value}").unwrap();
    }
}

struct Case<'a> {
    server: &'a mut TestServer,
    doctor_seat: usize,
    patient_seat: usize,
    doctor: EntityUid,
    patient: EntityUid,
    sequence: u32,
    actions: Journal,
    observations: Journal,
}

impl<'a> Case<'a> {
    fn launch(server: &'a mut TestServer, root: &Path) -> Self {
        let doctor_seat = server.join_lobby("e29-doctor").unwrap();
        let patient_seat = server.join_lobby(PATIENT_NAME).unwrap();
        let seats = [(doctor_seat, DOCTOR), (patient_seat, PATIENT_ROLE)];
        for (seat, role) in seats {
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        let rounds = server.runtime().rounds();
        assert_eq!(rounds.phase(), RoundPhase::InRound);
        let [doctor, patient] = seats.map(|(seat, role)| {
            let body = server.session(seat).unwrap().entity().unwrap();
            assert!(rounds.participants().iter().any(|entry| {
                &entry.player == server.user(seat)
                    && entry.role == role
                    && entry.entity == Some(body)
            }));
            body
        });
        assert_ne!(doctor, patient);
        Self {
            server,
            doctor_seat,
            patient_seat,
            doctor,
            patient,
            sequence: 0,
            actions: Journal::open(root, "actions.jsonl"),
            observations: Journal::open(root, "observations.jsonl"),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn transform(&self, entity: EntityUid) -> &Transform {
        self.world().get::<Transform>(entity).unwrap()
    }

    fn position(&self, entity: EntityUid) -> Vec2 {
        self.transform(entity).local_position()
    }

    fn round(&self) -> u32 {
        self.server.runtime().rounds().round()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        let tick = self.server.tick().0;
        let round = self.round().to_string();
        self.actions.write(
            tick,
            json!({
                "case": CASE, "tick": tick, "round": round, "operation": operation,
                "parameters": parameters,
            }),
        );
    }

    fn observe(&mut self, id: &str, result: &str, actor: EntityUid, details: Value) {
        let world = self.world();
        let tick = world.current_tick().0;
        let row = json!({
            "case": CASE, "id": id, "actual": result, "expected": result, "tick": tick,
            "round": self.round().to_string(), "actor": net(world, actor),
            "target": net(world, self.patient), "details": details,
        });
        self.observations.write(tick, row);
    }

    fn command(
        &mut self,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence += 1;
        let target = target.map(|id| self.world().net_entity(id).unwrap());
        let client_tick = Tick(self.server.tick().0 + 1);
        let input = PlayerInput {
            client_tick,
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: Arc::from(function),
                state,
                coordinates: None,
                target,
            }),
        };
        let result = if bound {
            self.server.send_bound_input(self.doctor_seat, input)
        } else {
            self.server.send_input(self.doctor_seat, input)
        };
        assert_eq!(result, InputReceipt::Queued);
        self.action(
            "player_input_queued",
            json!({
                "actor": net(self.world(), self.doctor), "function": function,
                "state": match state { ButtonState::Down => "down", ButtonState::Up => "up" },
                "target": target.map(|id| id.to_string()), "bound": bound,
                "client_tick": client_tick.0, "sequence": self.sequence,
            }),
        );
        self.server.step(1);
    }

    fn walk(&mut self, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.command(direction, ButtonState::Down, None, true);
        for _ in 0..90 {
            if reached(self.position(self.doctor)) {
                self.command(direction, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!("doctor cannot reach the medbay service position with {direction}");
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.doctor).unwrap()
    }

    fn charges(&self, item: EntityUid) -> u32 {
        self.world().get::<Stack>(item).unwrap().count()
    }

    fn use_on(&mut self, target: EntityUid, bound: bool) {
        self.command("Use", ButtonState::Down, Some(target), bound);
    }

    fn pickup(&mut self, item: EntityUid) {
        assert_eq!(self.hand(), None);
        self.use_on(item, true);
        assert_eq!(self.hand(), Some(item));
        assert_eq!(self.charges(item), 1);
    }

    fn life(&self) -> VitalState {
        self.world().get::<Vitals>(self.patient).unwrap().state()
    }

    fn asphyxiation(&self) -> i32 {
        self.world()
            .get::<Damageable>(self.patient)
            .unwrap()
            .damage()
            .amount("Asphyxiation")
            .raw()
    }

    fn supply(&self, grid: EntityUid, prototype: &str, position: Vec2) -> EntityUid {
        let world = self.world();
        world
            .query::<(Stack, Transform)>()
            .into_snapshot()
            .into_iter()
            .find(|&item| {
                world.entity_meta(item).and_then(|meta| meta.prototype()) == Some(prototype)
                    && self.transform(item).grid_uid() == Some(grid)
                    && self.position(item) == position
            })
            .expect("normal Grand startup supply at its authored medbay position")
    }

    fn mind(&self) -> EntityUid {
        let world = self.world();
        let user = self.server.user(self.patient_seat);
        let mut assignments = world
            .query::<Mind>()
            .into_snapshot()
            .into_iter()
            .filter(|&entity| {
                let mind = world.get::<Mind>(entity).unwrap();
                mind.user() == user && mind.round() == self.round()
            });
        let entity = assignments
            .next()
            .expect("patient's original role assignment");
        assert!(assignments.next().is_none());
        let mind = world.get::<Mind>(entity).unwrap();
        assert_eq!(mind.body(), self.patient);
        assert_eq!(mind.public_role(), Some(PATIENT_ROLE));
        entity
    }

    fn progress(&self) -> DoAfterProgress {
        *self.world().get::<DoAfterProgress>(self.doctor).unwrap()
    }

    fn start_treatment(&mut self, dose: EntityUid) -> (TreatmentReceipt, DoAfterProgress) {
        assert_eq!(self.hand(), Some(dose));
        let doctor = self.server.session(self.doctor_seat).unwrap();
        let input = TreatmentInput {
            connection: doctor.connection(),
            generation: doctor.control_generation(),
            round: self.round(),
            sequence: self.sequence + 1,
        };
        self.use_on(self.patient, true);
        let receipt = TreatmentReceipt::capture_for_input(
            self.world(),
            self.doctor,
            self.patient,
            dose,
            input,
        )
        .expect("accepted treatment from the recorded bound input");
        assert_eq!(receipt.state(self.world()), TreatmentReceiptState::Pending);
        let progress = self.progress();
        assert!(self.server.tick().0 < progress.deadline.0);
        self.action(
            "treatment_pending",
            json!({
                "request": progress.id.raw(), "deadline": progress.deadline.0,
                "supply": net(self.world(), dose), "input_sequence": input.sequence,
            }),
        );
        (receipt, progress)
    }

    fn wait_for(&mut self, progress: DoAfterProgress) -> DoAfterOutcome {
        self.server
            .step(progress.deadline.0.saturating_sub(self.server.tick().0) + 2);
        let actual = self.progress();
        assert_eq!(actual.id, progress.id);
        let (_, outcome) = actual.outcome.expect("request ended by original deadline");
        outcome
    }

    fn patient_context(&self) -> AdmissionContext {
        let session = self.server.session(self.patient_seat).unwrap();
        AdmissionContext::capture(self.world(), session.user(), session.connection()).unwrap()
    }

    fn controlled_by_patient(&self, entity: EntityUid) -> bool {
        self.world()
            .get::<PlayerControlled>(entity)
            .is_some_and(|attached| &attached.user == self.server.user(self.patient_seat))
    }

    fn disconnect(&mut self, context: &AdmissionContext) {
        let elapsed = self.world().resource::<SimTime>().unwrap().elapsed();
        assert!(PlayerManager::disconnect(
            self.world_mut(),
            &context.user,
            context.connection,
            DisconnectReason::ConnectionLost,
            elapsed,
        ));
        self.action(
            "virtual_patient_connection_lost",
            json!({
                "api": "PlayerManager::disconnect", "user": context.user.as_str(),
                "connection": context.connection.0,
            }),
        );
    }

    fn reconnect(&mut self, previous: &AdmissionContext) -> AdmissionContext {
        let elapsed = self.world().resource::<SimTime>().unwrap().elapsed();
        let connection = ConnectionId(200);
        assert_ne!(previous.connection, connection);
        let world = self.world_mut();
        PlayerManager::begin_connect(world, &previous.user, PATIENT_NAME, connection, elapsed);
        PlayerManager::finish_connect(world, &previous.user).unwrap();
        self.action(
            "virtual_patient_reconnect",
            json!({
                "api": "PlayerManager::begin_connect + PlayerManager::finish_connect",
                "user": previous.user.as_str(), "old_connection": previous.connection.0,
                "connection": connection.0,
            }),
        );
        self.patient_context()
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut case = Case::launch(server, root);
    let map = verify_map(case.world());
    let (doctor, patient) = (case.doctor, case.patient);
    let grid = case.transform(doctor).grid_uid().unwrap();
    let round = case.round();
    let mind = case.mind();
    let original_owner = case.patient_context();
    assert!(is_authoritative(case.world(), &original_owner, patient));
    assert_eq!(case.transform(patient).grid_uid(), Some(grid));
    let starts = [doctor, patient].map(|body| case.position(body));
    let teleports = [doctor, patient].map(|body| case.transform(body).teleport_count());
    assert_eq!(starts[0].x, 14.5);
    assert!([40.5, 41.5].contains(&starts[0].y));
    assert_eq!(starts[1], Vec2::new(14.5, 44.5));
    case.action(
        "round_start_from_ready_preferences",
        json!({
            "doctor": net(case.world(), doctor), "doctor_role": DOCTOR,
            "patient": net(case.world(), patient), "patient_role": PATIENT_ROLE,
            "patient_mind": mind.to_string(),
        }),
    );

    let epi_at = Vec2::new(16.25, 44.5);
    let defib_at = Vec2::new(16.75, 44.5);
    let epi = case.supply(grid, EPINEPHRINE, epi_at);
    let defib = case.supply(grid, DEFIBRILLATOR, defib_at);
    let epi_net = net(case.world(), epi);
    let defib_net = net(case.world(), defib);
    case.walk(MOVE_RIGHT, |p| p.x >= 15.4);
    case.walk(MOVE_UP, |p| p.y >= 44.2);
    let bedside = case.position(doctor);
    assert!((bedside - starts[0]).length() > 2.0);
    assert!((bedside - starts[1]).length() <= 1.5);
    case.pickup(epi);
    case.observe(
        "medbay_route_and_mapped_supplies",
        "bound_pickup",
        doctor,
        json!({
            "doctor_start": [starts[0].x, starts[0].y], "doctor_bedside": [bedside.x, bedside.y],
            "patient_start": [starts[1].x, starts[1].y], "grid": net(case.world(), grid),
            "epinephrine": epi_net, "epinephrine_start": [epi_at.x, epi_at.y],
            "epinephrine_in_hand": net(case.world(), case.hand().unwrap()),
            "defibrillator": defib_net, "defibrillator_start": [defib_at.x, defib_at.y],
        }),
    );

    assert_eq!(case.life(), VitalState::Alive);
    let critical = case
        .world()
        .get::<Vitals>(patient)
        .unwrap()
        .profile()
        .critical_at();
    let mut injury = DamageSpecifier::default();
    injury.set("Asphyxiation", critical);
    case.action(
        "controlled_critical_injury",
        json!({
            "api": "apply_damage", "patient": net(case.world(), patient),
            "damage_type": "Asphyxiation", "raw": critical.raw(),
        }),
    );
    apply_damage(case.world_mut(), patient, injury).unwrap();
    assert_eq!(case.life(), VitalState::Critical);
    assert_eq!(case.asphyxiation(), critical.raw());
    case.observe(
        "critical_stimulus",
        "critical",
        patient,
        json!({
            "life_state": format!("{:?}", case.life()), "asphyxiation_raw": case.asphyxiation(),
        }),
    );
    case.use_on(patient, false);
    assert!(active_treatment(case.world(), doctor).is_none());
    assert_eq!(case.life(), VitalState::Critical);
    assert_eq!(case.charges(epi), 1);
    case.observe(
        "unbound_epinephrine_refused",
        "dose_preserved",
        doctor,
        json!({
            "dose": epi_net, "remaining_doses": case.charges(epi),
            "asphyxiation_raw": case.asphyxiation(),
        }),
    );

    let (receipt, progress) = case.start_treatment(epi);
    assert_eq!(case.wait_for(progress), DoAfterOutcome::Completed);
    assert_eq!(
        receipt.state(case.world()),
        TreatmentReceiptState::Committed
    );
    assert!(!case.world().exists(epi));
    assert_eq!(case.hand(), None);
    assert_eq!(case.life(), VitalState::Alive);
    assert!(case.asphyxiation() < critical.raw());
    case.observe("bound_epinephrine_committed", "dose_spent_critical_cleared", doctor, json!({
        "request": progress.id.raw(), "dose": epi_net, "dose_exists": case.world().exists(epi),
        "life_state": format!("{:?}", case.life()),
        "before_asphyxiation_raw": critical.raw(), "after_asphyxiation_raw": case.asphyxiation(),
    }));

    case.pickup(defib);
    case.use_on(patient, true);
    assert!(active_treatment(case.world(), doctor).is_none());
    assert_eq!(case.life(), VitalState::Alive);
    assert_eq!(case.charges(defib), 1);
    case.observe("living_patient_defib_refused", "charge_preserved", doctor, json!({
        "device_in_hand": net(case.world(), case.hand().unwrap()), "charge": case.charges(defib),
        "life_state": format!("{:?}", case.life()),
    }));

    case.action(
        "controlled_death",
        json!({
            "api": "crucible_vitals::kill", "patient": net(case.world(), patient),
        }),
    );
    assert_eq!(kill(case.world_mut(), patient), DeathTransition::Died);
    case.server.step(2);
    assert_eq!(case.life(), VitalState::Dead);
    let observer = case
        .server
        .session(case.patient_seat)
        .unwrap()
        .entity()
        .unwrap();
    let observer_net = net(case.world(), observer);
    let observed = temporary_observer_for_body(case.world(), patient).unwrap();
    assert_eq!(observed, original_owner);
    assert_ne!(observer, patient);
    assert_eq!(case.mind(), mind);
    assert!(temporary_observation_is_reserved(case.world(), patient));
    assert!(observed_body_is_current(case.world(), &observed, patient));
    assert!(case.controlled_by_patient(observer));
    assert!(!case.controlled_by_patient(patient));
    assert!(!is_authoritative(case.world(), &observed, patient));
    assert!(!is_authoritative(case.world(), &observed, observer));
    case.observe(
        "death_reserves_body_and_controls_observer",
        "same_mind_no_role_control",
        patient,
        json!({
            "observer": observer_net, "mind": case.mind().to_string(),
            "life_state": format!("{:?}", case.life()),
            "connection": observed.connection.0, "reserved_role": PATIENT_ROLE,
        }),
    );

    let (interrupted, progress) = case.start_treatment(defib);
    case.command("Drop", ButtonState::Down, None, true);
    assert_eq!(case.hand(), None);
    assert!(matches!(
        case.wait_for(progress),
        DoAfterOutcome::Interrupted(_)
    ));
    assert_eq!(
        interrupted.state(case.world()),
        TreatmentReceiptState::Interrupted
    );
    assert_eq!(case.life(), VitalState::Dead);
    assert_eq!(case.charges(defib), 1);
    assert!(observed_body_is_current(case.world(), &observed, patient));
    case.observe(
        "dropping_device_cancels_defib",
        "charge_preserved",
        doctor,
        json!({
            "request": progress.id.raw(), "deadline": progress.deadline.0, "device": defib_net,
            "charge": case.charges(defib), "observer": observer_net,
        }),
    );

    case.pickup(defib);
    let (interrupted, progress) = case.start_treatment(defib);
    case.disconnect(&observed);
    assert!(matches!(
        case.wait_for(progress),
        DoAfterOutcome::Interrupted(_)
    ));
    assert_eq!(
        interrupted.state(case.world()),
        TreatmentReceiptState::Interrupted
    );
    assert_eq!(case.life(), VitalState::Dead);
    assert_eq!(case.charges(defib), 1);
    assert_eq!(case.mind(), mind);
    assert!(temporary_observation_is_reserved(case.world(), patient));
    assert!(temporary_observer_for_body(case.world(), patient).is_none());
    assert!(case.world().has::<PlayerDisconnected>(observer));
    case.observe("patient_disconnect_cancels_defib", "charge_and_offline_reservation_preserved", doctor, json!({
        "request": progress.id.raw(), "deadline": progress.deadline.0, "device": defib_net,
        "charge": case.charges(defib), "observer": observer_net, "mind": case.mind().to_string(),
    }));

    let current = case.reconnect(&observed);
    assert_eq!(current.user, observed.user);
    assert_eq!(current.round, round);
    assert_eq!(case.life(), VitalState::Dead);
    assert!(case.controlled_by_patient(observer));
    assert!(observed_body_is_current(case.world(), &current, patient));
    assert!(!observed_body_is_current(case.world(), &observed, patient));
    assert!(!is_authoritative(case.world(), &current, patient));
    assert!(!is_authoritative(case.world(), &current, observer));
    assert_eq!(case.mind(), mind);
    case.observe(
        "reconnect_restores_observer_without_body_control",
        "same_observer_fresh_binding",
        patient,
        json!({
            "observer": observer_net, "mind": case.mind().to_string(),
            "old_connection": observed.connection.0, "current_connection": current.connection.0,
        }),
    );

    assert_eq!(case.charges(defib), 1);
    let (_, progress) = case.start_treatment(defib);
    assert_eq!(case.wait_for(progress), DoAfterOutcome::Completed);
    // Return changes the patient's control generation. Verify the completed request together
    // with the authoritative charge, life and attachment changes.
    assert_eq!(case.charges(defib), 0);
    assert_eq!(case.life(), VitalState::Alive);
    assert_eq!(case.hand(), Some(defib));
    assert_eq!(case.mind(), mind);
    assert_eq!(case.patient_context(), current);
    assert_eq!(
        case.server.session(case.patient_seat).unwrap().entity(),
        Some(patient)
    );
    assert!(case.controlled_by_patient(patient));
    assert!(is_authoritative(case.world(), &current, patient));
    assert!(!is_authoritative(case.world(), &observed, patient));
    assert!(!case.world().exists(observer));
    assert!(!temporary_observation_is_reserved(case.world(), patient));
    assert_eq!(case.round(), round);
    for (body, baseline) in [doctor, patient].into_iter().zip(teleports) {
        assert_eq!(case.transform(body).grid_uid(), Some(grid));
        assert_eq!(case.transform(body).teleport_count(), baseline);
    }
    case.observe("bound_defib_restores_original_mind_and_body", "one_charge_spent_original_control", doctor, json!({
        "request": progress.id.raw(), "device": defib_net,
        "charge_before": 1, "charge_after": case.charges(defib),
        "life_state": format!("{:?}", case.life()),
        "mind": case.mind().to_string(), "observer": observer_net, "observer_exists": case.world().exists(observer),
        "controlled_body": net(case.world(), patient), "user": current.user.as_str(),
        "role": PATIENT_ROLE, "connection": current.connection.0, "teleports_before_and_after": teleports,
    }));

    let world = case.world();
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let seed = world.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    let participants: Vec<_> = case.server.runtime().rounds().participants().iter().map(|entry| {
        json!({"id": net(world, entry.entity.unwrap()), "name": entry.player.as_str(), "role": entry.role})
    }).collect();
    let (first_action_tick, last_action_tick) = case.actions.ticks.unwrap();
    let (first_tick, observed_tick) = case.observations.ticks.unwrap();
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "round": round.to_string(), "map_sha256": map.sha256, "map_version": map.version,
        "map_entities": map.entities, "participants": participants, "grid": net(world, grid),
        "patient": net(world, patient), "mind": mind.to_string(), "observer": observer_net,
        "epinephrine": epi_net, "defibrillator": defib_net,
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "two virtual seats choose MedicalDoctor and MedicalIntern, Ready and enter the same StationGrand round",
            "the doctor walks from a mapped role spawn and uses bound input on the normal Grand medbay supplies",
            "the operator applies Asphyxiation at the patient's critical threshold and later invokes the server Vitals death stimulus",
            "the doctor applies epinephrine through the same bound Use path as other treatments",
            "the doctor drops a device during pending defibrillation; the operator drops and reconnects the virtual patient's session during a different attempt",
            "a fresh bound Use spends one charge and the server reattaches the current session to the same admitted body and Mind",
        ],
    });
    writeln!(output(root, "config.json"), "{config}").unwrap();
}
