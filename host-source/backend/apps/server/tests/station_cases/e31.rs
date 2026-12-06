//! Opt-in StationGrand evidence for blood loss, gauze and replenishment.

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
use crucible_interaction::{DoAfterProgress, INTERACTION_FEEDBACK, active_hand_item};
use crucible_items::{Item, Stack};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2, set_parent_with};
use crucible_physics::ecs::{MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{
    ButtonState, InputCommand, InputPayload, InputReceipt, NeutralValue as N, PlayerInput,
};
use crucible_testkit::TestServer;
use crucible_vitals::{BloodStatus, blood_status, install_blood_profile};
use serde_json::{Value, json};

const CASE: &str = "E-31";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4131;
pub(crate) const TICK_RATE: u32 = 30;
const PROFILE: &str = "GrandBloodEvidenceProfile";
const REPORT: &str = "station-medical-analyzer-report";
const WOUND_RAW: i32 = 4;

fn output(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .unwrap()
}

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

struct Journal {
    output: File,
    ticks: Option<(u32, u32)>,
}

impl Journal {
    fn open(dir: &Path, name: &str) -> Self {
        Self {
            output: output(dir, name),
            ticks: None,
        }
    }

    fn record(&mut self, tick: u32, entry: Value) {
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        writeln!(self.output, "{entry}").unwrap();
    }
}

struct Ward<'a> {
    server: &'a mut TestServer,
    medic_seat: usize,
    patient_seat: usize,
    medic: EntityUid,
    patient: EntityUid,
    sequence: u32,
    actions: Journal,
    observations: Journal,
}

impl<'a> Ward<'a> {
    fn open(server: &'a mut TestServer, root: &Path) -> Self {
        let medic_seat = server.join_lobby("e31-medic").unwrap();
        let patient_seat = server.join_lobby("e31-patient").unwrap();
        let assignments = [
            (medic_seat, "MedicalDoctor"),
            (patient_seat, "MedicalIntern"),
        ];
        for (seat, role) in assignments {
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
        let round = server.runtime().rounds();
        assert_eq!(round.phase(), RoundPhase::InRound);
        let [medic, patient] = assignments.map(|(seat, role)| {
            let entity = server.session(seat).unwrap().entity().unwrap();
            assert!(round.participants().iter().any(|participant| {
                &participant.player == server.user(seat)
                    && participant.role == role
                    && participant.entity == Some(entity)
            }));
            entity
        });
        assert_ne!(medic, patient);
        Self {
            server,
            medic_seat,
            patient_seat,
            medic,
            patient,
            sequence: 0,
            actions: Journal::open(root, "actions.jsonl"),
            observations: Journal::open(root, "observations.jsonl"),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn transform(&self, entity: EntityUid) -> &Transform {
        self.world().get::<Transform>(entity).unwrap()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        let tick = self.server.tick().0;
        self.actions.record(
            tick,
            json!({
                "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": tick, "operation": operation, "parameters": parameters,
            }),
        );
    }

    fn check(&mut self, id: &str, expected: &str, details: Value) {
        let world = self.world();
        let tick = world.current_tick().0;
        let entry = json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "id": id, "expected": expected, "actual": expected, "tick": tick,
            "actor": net(world, self.medic), "target": net(world, self.patient), "details": details,
        });
        self.observations.record(tick, entry);
    }

    fn command(
        &mut self,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence += 1;
        let target = target.map(|item| self.world().net_entity(item).unwrap());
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
            self.server.send_bound_input(self.medic_seat, input)
        } else {
            self.server.send_input(self.medic_seat, input)
        };
        assert_eq!(result, InputReceipt::Queued);
        self.action("player_input_queued", json!({
            "function": function, "bound": bound, "client_tick": client_tick.0, "sequence": self.sequence,
            "target": target.map(|entity| entity.to_string()),
            "state": match state { ButtonState::Down => "down", ButtonState::Up => "up" },
        }));
        self.server.step(1);
    }

    fn use_on(&mut self, entity: EntityUid, bound: bool) {
        self.command("Use", ButtonState::Down, Some(entity), bound);
    }

    fn walk(&mut self, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.command(direction, ButtonState::Down, None, true);
        for _ in 0..90 {
            if reached(self.transform(self.medic).local_position()) {
                self.command(direction, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!("medic could not reach bedside using {direction}");
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.medic).unwrap()
    }

    fn pickup(&mut self, item: EntityUid) {
        assert_eq!(self.hand(), None);
        self.use_on(item, true);
        assert_eq!(self.hand(), Some(item));
    }

    fn drop(&mut self) {
        self.command("Drop", ButtonState::Down, None, true);
        assert_eq!(self.hand(), None);
    }

    fn assert_single_dose(&self, item: EntityUid) {
        assert_eq!(self.hand(), Some(item));
        assert_eq!(self.world().get::<Stack>(item).unwrap().count(), 1);
    }

    fn blood(&self) -> BloodStatus {
        blood_status(self.world(), self.patient).unwrap()
    }

    fn damage(&self, kind: &str) -> i32 {
        self.world()
            .get::<Damageable>(self.patient)
            .unwrap()
            .damage()
            .amount(kind)
            .raw()
    }

    fn scan(&mut self, piercing: i32, loss: i32) -> Value {
        let since = self.server.client(self.medic_seat).events.len();
        self.use_on(self.patient, true);
        let mut reports = self.server.client(self.medic_seat).events[since..]
            .iter()
            .filter(|message| message.event.name.as_ref() == REPORT);
        let report = &reports
            .next()
            .expect("private medical analyzer report")
            .event
            .value;
        assert!(reports.next().is_none());
        assert!(
            self.server
                .client(self.patient_seat)
                .events
                .iter()
                .all(|message| message.event.name.as_ref() != REPORT)
        );
        let patient = self.world().net_entity(self.patient).unwrap();
        assert_eq!(report.field("patient"), Some(&N::Entity(patient)));
        assert_eq!(report.field("lifeState"), Some(&N::str("alive")));
        assert_eq!(report.field("unitsPerPoint"), Some(&N::UInt(100)));
        assert_eq!(
            report.field("total"),
            Some(&N::Int(i64::from(piercing + loss)))
        );
        let types = report.field("damageTypes").unwrap();
        for (kind, raw) in [("Piercing", piercing), ("Bloodloss", loss)] {
            if raw == 0 {
                assert!(types.field(kind).is_none() || types.field(kind) == Some(&N::Int(0)));
            } else {
                assert_eq!(types.field(kind), Some(&N::Int(i64::from(raw))));
            }
        }
        assert_eq!(
            report.field("damageGroups").unwrap().field("Airloss"),
            Some(&N::Int(i64::from(loss)))
        );
        assert_eq!(self.damage("Bloodloss"), loss);
        json!({
            "patient": patient.to_string(), "clinician_reports": 1, "patient_reports": 0,
            "life_state": "alive", "piercing_raw": piercing, "bloodloss_raw": loss,
            "airloss_group_raw": loss, "total_raw": piercing + loss,
        })
    }

    fn treat(&mut self, supply: EntityUid) {
        self.assert_single_dose(supply);
        let dose_net = net(self.world(), supply);
        let session = self.server.session(self.medic_seat).unwrap();
        let input = TreatmentInput {
            connection: session.connection(),
            generation: session.control_generation(),
            round: self.server.runtime().rounds().round(),
            sequence: self.sequence + 1,
        };
        self.use_on(self.patient, true);
        let world = self.world();
        let receipt =
            TreatmentReceipt::capture_for_input(world, self.medic, self.patient, supply, input)
                .expect("pending treatment from the exact bound input");
        assert_eq!(receipt.state(world), TreatmentReceiptState::Pending);
        let deadline = world.get::<DoAfterProgress>(self.medic).unwrap().deadline.0;
        self.server.step(deadline - self.server.tick().0 + 1);
        assert_eq!(
            receipt.state(self.world()),
            TreatmentReceiptState::Committed
        );
        assert!(!self.world().exists(supply));
        assert_eq!(self.hand(), None);
        self.action(
            "treatment_completion_observed",
            json!({"dose": dose_net, "deadline": deadline}),
        );
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut ward = Ward::open(server, root);
    let map = verify_map(ward.world());
    assert_eq!(
        ward.world().resource::<SimTime>().unwrap().tick_rate(),
        TICK_RATE
    );
    let grid = ward.transform(ward.medic).grid_uid().unwrap();
    let medic_start = ward.transform(ward.medic).local_position();
    let patient_start = ward.transform(ward.patient).local_position();
    assert_eq!(medic_start.x, 14.5);
    assert!([40.5, 41.5].contains(&medic_start.y));
    assert_eq!(patient_start, Vec2::new(14.5, 44.5));
    assert_eq!(ward.transform(ward.patient).grid_uid(), Some(grid));
    let teleports = [ward.medic, ward.patient].map(|body| ward.transform(body).teleport_count());

    assert!(blood_status(ward.world(), ward.patient).is_none());
    assert!(install_blood_profile(
        ward.server.runtime_mut().world_mut(),
        ward.patient,
        PROFILE
    ));
    let initial = ward.blood();
    assert_eq!(initial.capacity, 100);
    assert_eq!(initial.volume, initial.capacity);
    assert_eq!(initial.bleed_per_step, 0);
    assert_eq!(initial.step_ticks, 30);
    assert!(!initial.low_volume);

    let [analyzer, gauze, bag] = [
        ("GrandBloodEvidenceAnalyzer", Vec2::new(15.5, 45.5)),
        ("GrandBloodEvidenceGauze", Vec2::new(16.5, 43.5)),
        ("GrandBloodEvidenceBag", Vec2::new(16.5, 45.5)),
    ]
    .map(|(prototype, position)| {
        let entity = ward.server.runtime_mut().spawn(prototype).unwrap();
        let world = ward.server.runtime_mut().world_mut();
        set_parent_with(world, entity, grid, position, 0.0).unwrap();
        entity
    });
    let [analyzer_at, gauze_at, bag_at] = [analyzer, gauze, bag].map(|supply| {
        let point = ward.transform(supply).local_position();
        [point.x, point.y]
    });
    let gauze_net = net(ward.world(), gauze);
    let bag_net = net(ward.world(), bag);
    let gauze_identity = ward
        .world()
        .get::<Item>(gauze)
        .unwrap()
        .identity()
        .to_string();
    let bag_identity = ward
        .world()
        .get::<Item>(bag)
        .unwrap()
        .identity()
        .to_string();
    assert_ne!(gauze_identity, bag_identity);
    let setup = json!({
        "profile": PROFILE, "patient": net(ward.world(), ward.patient),
        "capacity": initial.capacity, "low_below": 90, "step_ticks": initial.step_ticks,
        "loss_damage_raw": 50, "bleed_per_damage_unit": 1,
        "analyzer": net(ward.world(), analyzer), "gauze": gauze_net, "blood_bag": bag_net,
        "medic_start": [medic_start.x, medic_start.y], "patient_start": [patient_start.x, patient_start.y],
        "supply_cells": {"analyzer": analyzer_at, "gauze": gauze_at, "blood_bag": bag_at},
        "gauze_item_identity": gauze_identity, "bag_item_identity": bag_identity,
    });
    ward.action("recorded_medbay_fixture", setup.clone());

    ward.walk(MOVE_RIGHT, |p| p.x >= 15.3);
    ward.walk(MOVE_UP, |p| p.y >= 44.3);
    ward.pickup(bag);
    let event_start = ward.server.client(ward.medic_seat).events.len();
    ward.use_on(ward.patient, true);
    ward.assert_single_dose(bag);
    assert!(active_treatment(ward.world(), ward.medic).is_none());
    assert_eq!(ward.blood(), initial);
    let message = "The patient does not need blood.";
    assert!(
        ward.server.client(ward.medic_seat).events[event_start..]
            .iter()
            .any(|event| event.event.name.as_ref() == INTERACTION_FEEDBACK
                && event.event.value == N::str(message))
    );
    ward.check(
        "full_reserve_refuses_bag",
        "dose_preserved",
        json!({
            "bag": bag_net, "bag_item_identity": bag_identity, "volume": initial.volume,
            "remaining_doses": 1, "feedback": message,
        }),
    );
    ward.drop();

    ward.pickup(analyzer);
    let baseline = ward.scan(0, 0);
    ward.check("baseline_private_scan", "healthy", baseline);

    let mut wound = DamageSpecifier::default();
    wound.set("Piercing", DamageAmount::from_raw(WOUND_RAW));
    apply_damage(ward.server.runtime_mut().world_mut(), ward.patient, wound).unwrap();
    let bleeding = ward.blood();
    assert_eq!(bleeding.volume, initial.capacity);
    assert_eq!(bleeding.bleed_per_step, 4);
    assert_eq!(ward.damage("Piercing"), WOUND_RAW);
    ward.action(
        "controlled_piercing_injury",
        json!({
            "api": "apply_damage", "patient": net(ward.world(), ward.patient),
            "piercing_raw": WOUND_RAW, "ticks_until_loss": bleeding.step_ticks,
        }),
    );
    ward.check("piercing_starts_bleeding", "active", json!({
        "piercing_raw": WOUND_RAW, "volume": bleeding.volume, "bleed_per_step": bleeding.bleed_per_step,
    }));

    ward.server.step(bleeding.step_ticks * 3);
    let low = ward.blood();
    assert!(low.low_volume);
    assert_eq!(low.volume, 88);
    assert_eq!(ward.damage("Bloodloss"), 50);
    let mut observed = ward.scan(WOUND_RAW, 50);
    observed["authoritative_volume"] = json!(low.volume);
    observed["authoritative_bleed_per_step"] = json!(low.bleed_per_step);
    ward.check("bloodloss_private_scan", "reported", observed);
    ward.drop();

    ward.pickup(gauze);
    ward.use_on(ward.patient, false);
    ward.assert_single_dose(gauze);
    assert!(active_treatment(ward.world(), ward.medic).is_none());
    assert_eq!(ward.blood().bleed_per_step, bleeding.bleed_per_step);
    ward.check(
        "unbound_gauze_refused",
        "dose_preserved",
        json!({
            "gauze": gauze_net, "gauze_item_identity": gauze_identity, "remaining_doses": 1,
            "bleed_per_step": ward.blood().bleed_per_step,
        }),
    );

    ward.treat(gauze);
    let stopped = ward.blood();
    assert_eq!(stopped.bleed_per_step, 0);
    assert!(stopped.low_volume);
    assert_eq!(stopped.volume, low.volume - 2 * bleeding.bleed_per_step);
    ward.server.step(stopped.step_ticks);
    assert_eq!(ward.blood(), stopped);
    ward.check(
        "gauze_stops_active_bleeding",
        "stabilized",
        json!({
            "gauze": gauze_net, "gauze_item_identity": gauze_identity, "dose_spent": true,
            "volume": stopped.volume, "before_treatment_volume": low.volume, "bleed_per_step": 0,
            "stable_for_ticks": stopped.step_ticks, "low_volume": true,
        }),
    );

    ward.pickup(bag);
    ward.treat(bag);
    let recovered = ward.blood();
    assert_eq!(
        recovered.volume,
        (stopped.volume + 25).min(stopped.capacity)
    );
    assert_eq!(recovered.volume, recovered.capacity);
    assert_eq!(recovered.bleed_per_step, 0);
    assert!(!recovered.low_volume);
    ward.check("blood_bag_restores_reserve", "full", json!({
        "bag": bag_net, "bag_item_identity": bag_identity, "dose_spent": true,
        "before_volume": stopped.volume, "volume": recovered.volume, "capacity": recovered.capacity,
    }));

    let accrued = ward.damage("Bloodloss");
    assert!(accrued > 50);
    ward.server.step(recovered.step_ticks);
    assert_eq!(ward.blood(), recovered);
    assert_eq!(ward.damage("Bloodloss"), accrued);
    ward.pickup(analyzer);
    let mut final_report = ward.scan(WOUND_RAW, accrued);
    final_report["new_bloodloss_damage_raw"] = json!(0);
    final_report["stable_for_ticks"] = json!(recovered.step_ticks);
    ward.check("followup_private_scan", "loss_stopped", final_report);

    for (body, teleport_count) in [ward.medic, ward.patient].into_iter().zip(teleports) {
        assert_eq!(ward.transform(body).grid_uid(), Some(grid));
        assert_eq!(ward.transform(body).teleport_count(), teleport_count);
    }

    let world = ward.world();
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let seed = world.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    let participants: Vec<_> = ward.server.runtime().rounds().participants().iter().map(|entry| {
        json!({"id": net(world, entry.entity.unwrap()), "name": entry.player.as_str(), "role": entry.role})
    }).collect();
    let (first_action_tick, last_action_tick) = ward.actions.ticks.unwrap();
    let (first_tick, observed_tick) = ward.observations.ticks.unwrap();
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(),
        "round": ward.server.runtime().rounds().round().to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
        "participants": participants, "grid": net(world, grid), "fixture": setup,
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "ordinary Doctor and Intern admission at the Grand medbay spawns",
            "opt-in derived BloodReserve profile only on the patient; no actor repositioning",
            "controlled Piercing via apply_damage with subsystem-driven bleeding and Bloodloss",
            "authored analyzer, gauze and blood bag picked up and used via bound input except the refusal probe",
            "private analyzer exposes Bloodloss and Airloss; volume and bleeding are measured on the server",
            "gauze stops bleeding, blood bag stops new blood-loss damage; existing damage remains",
        ],
    });
    writeln!(output(root, "config.json"), "{config}").unwrap();
}
