//! Canonical E-33 evidence from the authored Grand medical route.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Write},
    path::Path,
    sync::Arc,
};

use super::map_witness::MapWitness;
use crucible_access::{AccessCredential, AccessDoor};
use crucible_damage::{DamageSpecifier, apply_damage};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::INTERACTION_FEEDBACK;
use crucible_items::equipped_item;
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP, WALK};
use crucible_players::RolePriority;
use crucible_power_grid::is_load_powered;
use crucible_replication::{
    ButtonState, InputCommand, InputPayload, InputReceipt, NeutralValue, PlayerInput,
};
use crucible_testkit::TestServer;
use crucible_vitals::body_handling::dragged_by;
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};

const CASE: &str = "E-33";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4133;
const MEDIC: usize = 0;
const PATIENT: usize = 1;
const ROLES: [(&str, &str); 2] = [
    ("e33-paramedic", "Paramedic"),
    ("e33-patient", "MedicalIntern"),
];

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

impl Axis {
    fn read(self, point: Vec2) -> f32 {
        match self {
            Self::X => point.x,
            Self::Y => point.y,
        }
    }

    fn direction(self, positive: bool) -> &'static str {
        match (self, positive) {
            (Self::X, false) => MOVE_LEFT,
            (Self::X, true) => MOVE_RIGHT,
            (Self::Y, false) => MOVE_DOWN,
            (Self::Y, true) => MOVE_UP,
        }
    }
}

struct Case<'a> {
    server: &'a mut TestServer,
    bodies: [EntityUid; 2],
    sequences: [u32; 2],
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl<'a> Case<'a> {
    fn start(server: &'a mut TestServer) -> Self {
        let seats = ROLES.map(|(name, role)| {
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
        assert_eq!(seats, [MEDIC, PATIENT]);
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        let bodies = std::array::from_fn(|seat| {
            let body = server.session(seat).unwrap().entity().unwrap();
            assert!(server.runtime().rounds().participants().iter().any(|row| {
                row.player == *server.user(seat)
                    && row.role == ROLES[seat].1
                    && row.entity == Some(body)
            }));
            body
        });
        Self {
            server,
            bodies,
            sequences: [0, 0],
            actions: Vec::new(),
            observations: Vec::new(),
        }
    }

    fn world(&self) -> &crucible_ecs::World {
        self.server.runtime().world()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn transform(&self, entity: EntityUid) -> &Transform {
        self.world().get::<Transform>(entity).unwrap()
    }

    fn position(&self, entity: EntityUid) -> Vec2 {
        self.transform(entity).local_position()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        self.actions.push(json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "tick": self.server.tick().0, "operation": operation, "parameters": parameters
        }));
    }

    fn observe(&mut self, id: &str, actor: EntityUid, target: EntityUid, details: Value) {
        self.observations.push(json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "tick": self.server.tick().0, "id": id, "actor": self.net(actor), "target": self.net(target),
            "expected": "pass", "actual": "pass", "details": details
        }));
    }

    fn input(
        &mut self,
        seat: usize,
        function: &'static str,
        state: ButtonState,
        target: Option<EntityUid>,
    ) {
        self.sequences[seat] += 1;
        let seq = self.sequences[seat];
        self.action("bound_input", json!({"actor": self.net(self.bodies[seat]), "function": function,
            "state": format!("{state:?}"), "sequence": seq, "target": target.map(|entity| self.net(entity)),
            "client_tick": self.server.tick().0 + 1}));
        command(self.server, seat, seq, function, state, target, true);
    }

    fn use_item(&mut self, seat: usize, target: EntityUid) {
        self.input(seat, "Use", ButtonState::Down, Some(target));
    }

    fn walk(&mut self, axis: Axis, goal: f32) {
        let body = self.bodies[MEDIC];
        for _ in 0..5 {
            let current = axis.read(self.position(body));
            let error = goal - current;
            if error.abs() <= 0.16 {
                let point = self.position(body);
                self.action(
                    "walk_waypoint",
                    json!({"actor": self.net(body), "position": [point.x, point.y]}),
                );
                return;
            }
            let direction = axis.direction(error > 0.0);
            let stop = if error.abs() > 0.32 {
                goal - error.signum() * 0.08
            } else {
                current + error * 0.45
            };
            self.input(MEDIC, direction, ButtonState::Down, None);
            let mut reached = false;
            for _ in 0..250 {
                if (stop - axis.read(self.position(body))) * error.signum() <= 0.0 {
                    reached = true;
                    break;
                }
                self.server.step(1);
            }
            self.input(MEDIC, direction, ButtonState::Up, None);
            assert!(
                reached,
                "bound move {direction} stalled toward {goal}: {:?}",
                self.position(body)
            );
            self.server.step(8);
        }
        panic!(
            "could not settle at waypoint {goal}: {:?}",
            self.position(body)
        );
    }
}

fn entity_at(case: &Case<'_>, prototype: &str, grid: EntityUid, position: Vec2) -> EntityUid {
    case.world()
        .entities()
        .into_iter()
        .find(|&entity| {
            case.world()
                .entity_meta(entity)
                .and_then(|meta| meta.prototype())
                == Some(prototype)
                && case
                    .world()
                    .get::<Transform>(entity)
                    .is_some_and(|transform| {
                        transform.parent() == Some(grid) && transform.local_position() == position
                    })
        })
        .expect("entity at authored position")
}

fn write(root: &Path, name: &str, entries: &[Value]) {
    let mut output = BufWriter::new(File::create_new(root.join(name)).unwrap());
    for entry in entries {
        writeln!(output, "{entry}").unwrap();
    }
    output.flush().unwrap();
}

pub(crate) fn command(
    server: &mut TestServer,
    seat: usize,
    sequence: u32,
    function: &'static str,
    state: ButtonState,
    target: Option<EntityUid>,
    bound: bool,
) {
    let input = PlayerInput {
        client_tick: Tick(server.tick().0 + 1),
        sub_tick: 0,
        sequence,
        payload: InputPayload::Command(InputCommand {
            function: Arc::from(function),
            state,
            coordinates: None,
            target: target.and_then(|target| server.runtime().world().net_entity(target)),
        }),
    };
    let receipt = if bound {
        server.send_bound_input(seat, input)
    } else {
        server.send_input(seat, input)
    };
    assert_eq!(receipt, InputReceipt::Queued);
    server.step(2);
}

pub(crate) fn feedback(server: &TestServer, seat: usize, since: usize) -> Vec<&NeutralValue> {
    server.client(seat).events[since..]
        .iter()
        .filter(|message| message.event.name.as_ref() == INTERACTION_FEEDBACK)
        .map(|message| &message.event.value)
        .collect()
}

pub(crate) fn reported_location(report: &NeutralValue) -> Vec2 {
    let NeutralValue::Str(report) = report else {
        panic!("crew monitor did not return a text report");
    };
    let (_, coordinates) = report.rsplit_once(" | location ").unwrap();
    let (x, y) = coordinates.split_once(", ").unwrap();
    Vec2::new(x.parse().unwrap(), y.parse().unwrap())
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut case = Case::start(server);
    let [medic, patient] = case.bodies;
    let grid = case.transform(medic).grid_uid().unwrap();
    assert_eq!(case.transform(patient).grid_uid(), Some(grid));
    let map = verify_map(case.world());
    assert!(map.entities > 0);
    let spawn = case.position(medic);
    assert_eq!(spawn, Vec2::new(40.5, 41.5));
    let patient_spawn = case.position(patient);
    assert_eq!(patient_spawn, Vec2::new(14.5, 44.5));
    let medic_transfers = case.transform(medic).teleport_count();
    let patient_transfers = case.transform(patient).teleport_count();
    let uniform = equipped_item(case.world(), patient, "jumpsuit").expect("issued intern uniform");
    assert_eq!(
        case.world()
            .entity_meta(uniform)
            .and_then(|meta| meta.prototype()),
        Some("CrucibleGrandMedicalUniform")
    );
    let card = equipped_item(case.world(), medic, "id").expect("issued paramedic credential");
    assert!(
        case.world()
            .get::<AccessCredential>(card)
            .unwrap()
            .tags()
            .contains("Medical")
    );
    case.observe(
        "authored_medical_admission",
        medic,
        patient,
        json!({
            "roles": ["Paramedic", "MedicalIntern"], "medic": [spawn.x, spawn.y],
            "patient": [patient_spawn.x, patient_spawn.y], "uniform": case.net(uniform),
            "medical_credential": case.net(card), "map": map.version
        }),
    );

    assert_eq!(
        case.world().get::<Vitals>(patient).unwrap().state(),
        VitalState::Alive
    );
    let since = case.server.client(PATIENT).events.len();
    for _ in 0..3 {
        case.use_item(PATIENT, uniform);
    }
    assert!(
        feedback(case.server, PATIENT, since).contains(&&NeutralValue::str(
            "Suit sensors share vital readings and location."
        ))
    );
    case.observe(
        "location_opt_in_before_injury",
        patient,
        uniform,
        json!({"state": "Alive", "mode": "Location"}),
    );

    let door = entity_at(&case, "Airlock", grid, Vec2::new(21.5, 43.5));
    let monitor = entity_at(&case, "CrucibleCrewMonitor", grid, Vec2::new(13.5, 41.5));
    assert!(is_load_powered(case.world(), door));
    assert!(is_load_powered(case.world(), monitor));
    case.input(MEDIC, WALK, ButtonState::Down, None);
    case.walk(Axis::Y, 43.5);
    case.walk(Axis::X, 22.75);
    assert!(!case.world().get::<AccessDoor>(door).unwrap().is_open());
    case.use_item(MEDIC, door);
    assert!(case.world().get::<AccessDoor>(door).unwrap().is_open());
    case.walk(Axis::X, 13.5);
    case.walk(Axis::Y, 42.5);
    assert_eq!(case.transform(medic).teleport_count(), medic_transfers);
    case.observe("walked_from_paramedic_start", medic, monitor, json!({
        "airlock": case.net(door), "door_opened_with": case.net(card), "teleport_count": medic_transfers
    }));

    let damage = case
        .world()
        .get::<Vitals>(patient)
        .unwrap()
        .profile()
        .critical_at();
    let mut injury = DamageSpecifier::default();
    injury.set("Asphyxiation", damage);
    case.action(
        "controlled_patient_injury",
        json!({"target": case.net(patient), "damage_raw": damage.raw()}),
    );
    apply_damage(case.server.runtime_mut().world_mut(), patient, injury).unwrap();
    assert_eq!(
        case.world().get::<Vitals>(patient).unwrap().state(),
        VitalState::Critical
    );
    let since = case.server.client(MEDIC).events.len();
    let patient_events = case.server.client(PATIENT).events.len();
    case.use_item(MEDIC, monitor);
    assert!(feedback(case.server, PATIENT, patient_events).is_empty());
    let reports = feedback(case.server, MEDIC, since);
    assert_eq!(
        reports,
        [&NeutralValue::str(format!(
            "Crew monitor:\ne33-patient | Critical | damage {} | location {:.2}, {:.2}",
            damage.raw(),
            patient_spawn.x,
            patient_spawn.y
        ))]
    );
    let reported = reported_location(reports[0]);
    let NeutralValue::Str(report) = reports[0] else {
        panic!("crew monitor did not return a text report");
    };
    let report = report.to_string();
    case.observe(
        "powered_monitor_reports_critical_location",
        medic,
        patient,
        json!({
            "monitor": case.net(monitor), "position": [reported.x, reported.y], "feedback": report, "patient_reports": 0
        }),
    );

    case.walk(Axis::X, reported.x);
    case.walk(Axis::Y, reported.y - 0.9);
    case.input(MEDIC, "TryPullObject", ButtonState::Down, Some(patient));
    assert_eq!(dragged_by(case.world(), patient), Some(medic));
    case.walk(Axis::Y, case.position(monitor).y + 0.15);
    let recovered = case.position(patient);
    assert!(recovered.y <= reported.y - 1.0);
    assert!((recovered - case.position(monitor)).length_squared() < 4.0);
    assert_eq!(dragged_by(case.world(), patient), Some(medic));
    assert_eq!(case.transform(medic).teleport_count(), medic_transfers);
    assert_eq!(case.transform(patient).teleport_count(), patient_transfers);
    case.input(MEDIC, "TryPullObject", ButtonState::Down, Some(patient));
    case.input(MEDIC, WALK, ButtonState::Up, None);
    assert_eq!(dragged_by(case.world(), patient), None);
    assert_eq!(case.server.runtime().rounds().phase(), RoundPhase::InRound);
    case.observe(
        "recovered_reported_patient_by_tow",
        medic,
        patient,
        json!({
            "reported": [reported.x, reported.y], "recovered": [recovered.x, recovered.y],
            "teleport_counts": [medic_transfers, patient_transfers]
        }),
    );

    let participants = [MEDIC, PATIENT]
        .map(|seat| json!({"id": case.net(case.bodies[seat]), "role": ROLES[seat].1}));
    let config = json!({
        "case": CASE, "preset": PRESET, "round": case.server.runtime().rounds().round().to_string(),
        "seed": case.world().resource::<SimRng>().unwrap().seed().to_string(),
        "tick_rate": case.world().resource::<SimTime>().unwrap().tick_rate(),
        "map_sha256": map.sha256, "map_version": map.version,
        "participants": participants,
        "first_tick": case.observations.first().unwrap()["tick"], "observed_tick": case.observations.last().unwrap()["tick"],
        "conditions": [
            "Two virtual crew members use the real Grand admissions, role kits and authored spawn positions",
            "The wearer opts into location before the test applies controlled asphyxiation",
            "The paramedic uses bound movement, opens the normal Medical entrance and requests the powered readout",
            "The readout steers a regular pull and walking recovery, without teleporting either body"
        ]
    });
    write(root, "config.json", &[config]);
    write(root, "actions.jsonl", &case.actions);
    write(root, "observations.jsonl", &case.observations);
}
