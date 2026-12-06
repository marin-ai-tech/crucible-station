//! Opt-in evidence for diagnosis and supported wound treatment on StationGrand.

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
use crucible_damage::{DamageAmount, DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, active_hand_item};
use crucible_items::{Item, Stack};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2, set_parent_with};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{
    ButtonState, InputCommand, InputPayload, InputReceipt, NeutralValue as N, PlayerInput,
};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

const CASE: &str = "E-27";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4127;
const REPORT: &str = "station-medical-analyzer-report";
const SLOTS: [(&str, &str); 2] = [
    ("e27-medic", "MedicalDoctor"),
    ("e27-patient", "MedicalIntern"),
];
const MEDIC: usize = 0;
const PATIENT: usize = 1;
const BLUNT: i32 = 450;
const HEAT: i32 = 700;

fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("observed network entity")
        .to_string()
}

fn output(root: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap()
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

    fn write(&mut self, tick: u32, entry: Value) {
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        writeln!(self.file, "{entry}").unwrap();
    }
}

struct Seat {
    index: usize,
    body: EntityUid,
    sequence: u32,
}

struct Case<'a> {
    server: &'a mut TestServer,
    seats: [Seat; 2],
    actions: Journal,
    observations: Journal,
}

impl<'a> Case<'a> {
    fn launch(server: &'a mut TestServer, root: &Path) -> Self {
        let seats = SLOTS.map(|(name, role)| {
            let seat = server.join_lobby(name).unwrap();
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
            seat
        });
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        let round = server.runtime().rounds();
        assert_eq!(round.phase(), RoundPhase::InRound);
        let seats = std::array::from_fn(|slot| {
            let index = seats[slot];
            let body = server.session(index).unwrap().entity().unwrap();
            assert!(round.participants().iter().any(|entry| {
                &entry.player == server.user(index)
                    && entry.role == SLOTS[slot].1
                    && entry.entity == Some(body)
            }));
            Seat {
                index,
                body,
                sequence: 0,
            }
        });
        assert_ne!(seats[MEDIC].body, seats[PATIENT].body);
        Self {
            server,
            seats,
            actions: Journal::open(root, "actions.jsonl"),
            observations: Journal::open(root, "observations.jsonl"),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn transform(&self, slot: usize) -> &Transform {
        self.world()
            .get::<Transform>(self.seats[slot].body)
            .unwrap()
    }

    fn position(&self, slot: usize) -> Vec2 {
        self.transform(slot).local_position()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        let tick = self.server.tick().0;
        self.actions.write(
            tick,
            json!({
                "case": CASE, "operation": operation, "parameters": parameters, "tick": tick,
                "round": self.server.runtime().rounds().round().to_string(),
            }),
        );
    }

    fn observe(&mut self, id: &str, result: &str, details: Value) {
        let world = self.world();
        let tick = world.current_tick().0;
        let entry = json!({
            "case": CASE, "id": id, "actual": result, "expected": result, "tick": tick,
            "round": self.server.runtime().rounds().round().to_string(),
            "actor": net(world, self.seats[MEDIC].body), "target": net(world, self.seats[PATIENT].body),
            "details": details,
        });
        self.observations.write(tick, entry);
    }

    fn command(
        &mut self,
        slot: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.seats[slot].sequence += 1;
        let seat = &self.seats[slot];
        let sequence = seat.sequence;
        let index = seat.index;
        let actor = net(self.world(), seat.body);
        let target = target.map(|entity| self.world().net_entity(entity).unwrap());
        let tick = Tick(self.server.tick().0 + 1);
        let input = PlayerInput {
            client_tick: tick,
            sub_tick: 0,
            sequence,
            payload: InputPayload::Command(InputCommand {
                function: Arc::from(function),
                state,
                coordinates: None,
                target,
            }),
        };
        let queued = if bound {
            self.server.send_bound_input(index, input)
        } else {
            self.server.send_input(index, input)
        };
        assert_eq!(queued, InputReceipt::Queued);
        self.action("player_input_queued", json!({
            "actor": actor, "function": function, "client_tick": tick.0, "sequence": sequence, "bound": bound,
            "state": match state { ButtonState::Down => "down", ButtonState::Up => "up" },
            "target": target.map(|entity| entity.to_string()),
        }));
        self.server.step(1);
    }

    fn use_on(&mut self, entity: EntityUid, bound: bool) {
        self.command(MEDIC, "Use", ButtonState::Down, Some(entity), bound);
    }

    fn walk(&mut self, slot: usize, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.command(slot, direction, ButtonState::Down, None, true);
        for _ in 0..90 {
            if reached(self.position(slot)) {
                self.command(slot, direction, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "{} could not reach service position via {direction}",
            SLOTS[slot].0
        );
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.seats[MEDIC].body).unwrap()
    }

    fn scan(&mut self, bound: bool) -> Option<N> {
        let index = self.seats[MEDIC].index;
        let since = self.server.client(index).events.len();
        self.use_on(self.seats[PATIENT].body, bound);
        let mut reports = self.server.client(index).events[since..]
            .iter()
            .filter(|message| message.event.name.as_ref() == REPORT);
        let report = reports.next().map(|message| message.event.value.clone());
        assert!(
            reports.next().is_none(),
            "one input may return at most one report"
        );
        assert!(
            self.server
                .client(self.seats[PATIENT].index)
                .events
                .iter()
                .all(|event| { event.event.name.as_ref() != REPORT }),
            "private scan was delivered to the patient seat"
        );
        report
    }

    fn damage(&self) -> &Damageable {
        self.world()
            .get::<Damageable>(self.seats[PATIENT].body)
            .unwrap()
    }

    fn check_damage(&self, blunt: i32, heat: i32) {
        let patient = self.damage();
        assert_eq!(patient.damage().amount("Blunt").raw(), blunt);
        assert_eq!(patient.damage().amount("Heat").raw(), heat);
        assert_eq!(patient.total().raw(), blunt + heat);
    }

    fn check_report(&mut self, blunt: i32, heat: i32) -> Value {
        let report = self
            .scan(true)
            .expect("medic receives a private patient report");
        let patient = self.world().net_entity(self.seats[PATIENT].body).unwrap();
        assert_eq!(report.field("patient"), Some(&N::Entity(patient)));
        assert_eq!(report.field("lifeState"), Some(&N::str("alive")));
        assert_eq!(report.field("unitsPerPoint"), Some(&N::UInt(100)));
        assert_eq!(
            report.field("total"),
            Some(&N::Int(i64::from(blunt + heat)))
        );
        for (container, field, raw) in [
            ("damageTypes", "Blunt", blunt),
            ("damageGroups", "Brute", blunt),
            ("damageTypes", "Heat", heat),
            ("damageGroups", "Burn", heat),
        ] {
            let measured = report.field(container).unwrap().field(field);
            if raw == 0 {
                assert!(measured.is_none() || measured == Some(&N::Int(0)));
            } else {
                assert_eq!(measured, Some(&N::Int(i64::from(raw))));
            }
        }
        self.check_damage(blunt, heat);
        json!({
            "patient": patient.to_string(), "operator_reports": 1, "patient_reports": 0,
            "state": "alive", "units_per_point": 100, "total_raw": blunt + heat,
            "type_blunt_raw": blunt, "group_brute_raw": blunt, "type_heat_raw": heat, "group_burn_raw": heat,
        })
    }

    fn start_treatment(&mut self, dose: EntityUid) -> (TreatmentReceipt, u32) {
        let actor = self.seats[MEDIC].body;
        let patient = self.seats[PATIENT].body;
        assert_eq!(self.hand(), Some(dose));
        let session = self.server.session(self.seats[MEDIC].index).unwrap();
        let input = TreatmentInput {
            connection: session.connection(),
            generation: session.control_generation(),
            round: self.server.runtime().rounds().round(),
            sequence: self.seats[MEDIC].sequence + 1,
        };
        self.use_on(patient, true);
        let world = self.world();
        let receipt = TreatmentReceipt::capture_for_input(world, actor, patient, dose, input)
            .expect("actual pending treatment from the exact medic input");
        assert_eq!(receipt.state(world), TreatmentReceiptState::Pending);
        let deadline = world.get::<DoAfterProgress>(actor).unwrap().deadline.0;
        (receipt, deadline)
    }

    fn complete_treatment(&mut self, dose: EntityUid) {
        let dose_net = net(self.world(), dose);
        let (treatment, deadline) = self.start_treatment(dose);
        self.server.step(deadline - self.server.tick().0 + 1);
        assert_eq!(
            treatment.state(self.world()),
            TreatmentReceiptState::Committed
        );
        assert!(!self.world().exists(dose));
        assert_eq!(self.hand(), None);
        self.action(
            "treatment_completion_observed",
            json!({"deadline": deadline, "dose": dose_net}),
        );
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut case = Case::launch(server, root);
    let map = verify_map(case.world());
    let doctor = case.seats[MEDIC].body;
    let patient = case.seats[PATIENT].body;
    let grid = case.transform(MEDIC).grid_uid().unwrap();
    assert_eq!(case.transform(PATIENT).grid_uid(), Some(grid));
    let teleports = [
        case.transform(MEDIC).teleport_count(),
        case.transform(PATIENT).teleport_count(),
    ];
    assert_eq!(case.position(MEDIC).x, 14.5);
    assert!([40.5, 41.5].contains(&case.position(MEDIC).y));
    assert_eq!(case.position(PATIENT), Vec2::new(14.5, 44.5));
    case.action(
        "medbay_admission_observed",
        json!({
            "medic": net(case.world(), doctor), "patient": net(case.world(), patient),
            "medic_role": SLOTS[MEDIC].1, "patient_role": SLOTS[PATIENT].1,
        }),
    );

    let dose = case
        .world()
        .query::<(Stack, Transform)>()
        .into_snapshot()
        .into_iter()
        .find(|&item| {
            let world = case.world();
            world.entity_meta(item).and_then(|meta| meta.prototype()) == Some("Brutepack1")
                && world.get::<Transform>(item).is_some_and(|transform| {
                    transform.grid_uid() == Some(grid)
                        && transform.local_position() == Vec2::new(16.5, 44.5)
                })
        })
        .expect("authored medbay bruise pack");
    let dose_net = net(case.world(), dose);
    let dose_identity = case
        .world()
        .get::<Item>(dose)
        .unwrap()
        .identity()
        .to_string();
    let analyzer_at = Vec2::new(15.5, 41.5);
    let analyzer = case
        .server
        .runtime_mut()
        .spawn("GrandMedicalEvidenceAnalyzer")
        .unwrap();
    set_parent_with(
        case.server.runtime_mut().world_mut(),
        analyzer,
        grid,
        analyzer_at,
        0.0,
    )
    .unwrap();
    let analyzer_net = net(case.world(), analyzer);

    let dressing_at = Vec2::new(15.5, 45.5);
    let dressing = case
        .server
        .runtime_mut()
        .spawn("CrucibleBurnDressing")
        .unwrap();
    set_parent_with(
        case.server.runtime_mut().world_mut(),
        dressing,
        grid,
        dressing_at,
        0.0,
    )
    .unwrap();
    let dressing_net = net(case.world(), dressing);
    let dressing_identity = case
        .world()
        .get::<Item>(dressing)
        .unwrap()
        .identity()
        .to_string();
    assert_ne!(dressing_identity, dose_identity);

    case.check_damage(0, 0);
    let mut injury = DamageSpecifier::default();
    injury.set("Blunt", DamageAmount::from_raw(BLUNT));
    injury.set("Heat", DamageAmount::from_raw(HEAT));
    apply_damage(case.server.runtime_mut().world_mut(), patient, injury).unwrap();
    case.check_damage(BLUNT, HEAT);
    case.action(
        "controlled_medbay_fixture",
        json!({
            "analyzer": analyzer_net, "analyzer_pos": [analyzer_at.x, analyzer_at.y],
            "patient": net(case.world(), patient), "injury_api": "apply_damage",
            "blunt_raw": BLUNT, "heat_raw": HEAT,
            "mapped_bruise_pack": dose_net, "pack_item_identity": dose_identity,
            "burn_dressing": dressing_net, "dressing_pos": [dressing_at.x, dressing_at.y],
            "dressing_item_identity": dressing_identity,
        }),
    );
    case.server.step(1);

    case.use_on(analyzer, true);
    assert_eq!(case.hand(), Some(analyzer));
    let distance = (case.position(MEDIC) - case.position(PATIENT)).length();
    assert!(distance > 1.5);
    assert!(case.scan(true).is_none());
    case.observe(
        "scan_out_of_reach_refused",
        "no_report",
        json!({"distance": distance, "analyzer": analyzer_net}),
    );
    case.walk(MEDIC, MOVE_RIGHT, |p| p.x >= 15.3);
    case.walk(MEDIC, MOVE_UP, |p| p.y >= 44.2);
    assert!((case.position(MEDIC) - case.position(PATIENT)).length() <= 1.5);
    assert!(case.scan(false).is_none());
    case.observe(
        "unbound_scan_refused",
        "no_report",
        json!({"bound": false, "analyzer": analyzer_net}),
    );
    let initial_report = case.check_report(BLUNT, HEAT);
    assert_eq!(case.hand(), Some(analyzer));
    case.observe(
        "private_wound_scan",
        "brute_and_burn_reported",
        initial_report,
    );

    case.command(MEDIC, "Drop", ButtonState::Down, None, true);
    assert_eq!(case.hand(), None);
    case.use_on(dose, true);
    assert_eq!(case.hand(), Some(dose));
    assert_eq!(case.world().get::<Stack>(dose).unwrap().count(), 1);
    let (interrupted, deadline) = case.start_treatment(dose);
    case.walk(PATIENT, MOVE_LEFT, |p| p.x <= 12.8);
    assert!(case.server.tick().0 < deadline);
    let distance = (case.position(MEDIC) - case.position(PATIENT)).length();
    assert!(distance > 1.5);
    assert_eq!(
        interrupted.state(case.world()),
        TreatmentReceiptState::Interrupted
    );
    let progress = case.world().get::<DoAfterProgress>(doctor).unwrap();
    assert!(matches!(
        progress.outcome,
        Some((_, DoAfterOutcome::Interrupted(_)))
    ));
    assert_eq!(case.world().get::<Stack>(dose).unwrap().count(), 1);
    assert_eq!(case.hand(), Some(dose));
    case.check_damage(BLUNT, HEAT);
    case.observe(
        "walkaway_treatment_refused",
        "dose_preserved",
        json!({
            "treatment_deadline": deadline, "walkaway_distance": distance, "dose": dose_net, "remaining_doses": 1,
            "blunt_raw": BLUNT, "heat_raw": HEAT, "pack_item_identity": dose_identity,
        }),
    );

    case.walk(PATIENT, MOVE_RIGHT, |p| p.x >= 14.45);
    case.complete_treatment(dose);
    case.check_damage(0, HEAT);
    case.observe(
        "bruise_treatment_committed",
        "brute_healed",
        json!({
            "blunt_after_raw": 0, "heat_after_raw": HEAT, "dose_spent": true,
            "dose": dose_net, "pack_item_identity": dose_identity,
        }),
    );

    case.use_on(analyzer, true);
    assert_eq!(case.hand(), Some(analyzer));
    let followup = case.check_report(0, HEAT);
    case.observe("followup_scan", "burn_remains", followup);

    case.command(MEDIC, "Drop", ButtonState::Down, None, true);
    assert_eq!(case.hand(), None);
    case.use_on(dressing, true);
    assert_eq!(case.hand(), Some(dressing));
    assert_eq!(case.world().get::<Stack>(dressing).unwrap().count(), 1);
    case.use_on(patient, false);
    assert!(active_treatment(case.world(), doctor).is_none());
    assert_eq!(case.hand(), Some(dressing));
    assert_eq!(case.world().get::<Stack>(dressing).unwrap().count(), 1);
    case.check_damage(0, HEAT);
    case.observe(
        "unbound_burn_treatment_refused",
        "dose_preserved",
        json!({
            "bound": false, "dressing": dressing_net, "remaining_doses": 1,
            "heat_raw": HEAT, "dressing_item_identity": dressing_identity,
        }),
    );

    case.complete_treatment(dressing);
    case.check_damage(0, 0);
    case.observe(
        "burn_treatment_committed",
        "burn_healed",
        json!({
            "blunt_after_raw": 0, "heat_after_raw": 0, "dose_spent": true,
            "dressing": dressing_net, "dressing_item_identity": dressing_identity,
        }),
    );

    case.use_on(analyzer, true);
    assert_eq!(case.hand(), Some(analyzer));
    let final_report = case.check_report(0, 0);
    case.observe("final_private_scan", "all_wounds_resolved", final_report);
    for (slot, baseline) in teleports.into_iter().enumerate() {
        assert_eq!(case.transform(slot).grid_uid(), Some(grid));
        assert_eq!(case.transform(slot).teleport_count(), baseline);
    }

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
        "round": case.server.runtime().rounds().round().to_string(),
        "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
        "participants": participants, "grid": net(world, grid), "patient": net(world, patient),
        "analyzer": analyzer_net, "mapped_bruise_pack": dose_net, "pack_item_identity": dose_identity,
        "burn_dressing": dressing_net, "dressing_item_identity": dressing_identity,
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "ordinary MedicalDoctor and MedicalIntern admission at mapped medbay starts",
            "the test operator places the opt-in analyzer and original burn dressing with ordinary bound pickup",
            "controlled apply_damage applies Blunt and Heat to the admitted patient before diagnosis",
            "doctor reaches the patient and picks up the mapped bruise pack with ordinary bound inputs",
            "patient walks away during the first treatment and returns for the second treatment",
            "a private scan measures residual Burn after the mapped bruise pack is used",
            "the medic treats Burn with the bound dressing input and verifies no damage in a final private scan",
        ],
    });
    writeln!(output(root, "config.json"), "{config}").unwrap();
}
