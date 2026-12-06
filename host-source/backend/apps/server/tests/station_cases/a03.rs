//! U4.1 A-03 server evidence using explicitly staged Grand props and injury.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_items::equipped_item;
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_physics::InputMover;
use crucible_physics::ecs::{MOVE_LEFT, MOVE_UP};
use crucible_players::{RolePriority, SessionStatus};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use crucible_vitals::body_handling::{buckled_to, dragged_by};
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};

const CASE: &str = "A-03";
pub(crate) const SEED: u64 = 4103;
pub(crate) const PRESET: &str = "StationGrand";
const PULL: &str = "TryPullObject";
const PATIENT_DAMAGE: i32 = 12_000;

fn new_file(directory: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(directory.join(name))
        .unwrap_or_else(|error| panic!("could not create {name}: {error}"))
}

fn write_record(file: &mut File, value: Value) {
    writeln!(file, "{value}").expect("write A-03 evidence");
}

fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("entity network ID")
        .to_string()
}

struct Scenario<'a> {
    server: &'a mut TestServer,
    sequence: u32,
    actions: File,
    checks: File,
}

impl Scenario<'_> {
    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn transform(&self, entity: EntityUid) -> &Transform {
        self.world().get::<Transform>(entity).unwrap()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        let tick = self.world().current_tick().0;
        let round = self.server.runtime().rounds().round();
        write_record(
            &mut self.actions,
            json!({"case": CASE, "operation": operation,
            "tick": tick, "round": round, "parameters": parameters}),
        );
    }

    fn check(
        &mut self,
        id: &str,
        actor: EntityUid,
        target: EntityUid,
        actual: bool,
        details: Value,
    ) {
        let world = self.world();
        let tick = world.current_tick().0;
        let round = world
            .resource::<CurrentRoundPhase>()
            .unwrap()
            .round
            .to_string();
        let actor = net(world, actor);
        let target = net(world, target);
        let actual = if actual { "pass" } else { "fail" };
        write_record(
            &mut self.checks,
            json!({"case": CASE, "id": id, "expected": "pass",
            "actual": actual, "tick": tick, "actor": actor, "target": target,
            "round": round, "details": details}),
        );
        assert_eq!(actual, "pass", "{CASE}/{id}");
    }

    fn step(&mut self, ticks: u32) {
        self.action("advance", json!({"ticks": ticks}));
        self.server.step(ticks);
    }

    fn command(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
    ) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sequence: self.sequence,
            sub_tick: 0,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
        };
        let actor = self.server.session(seat).unwrap().entity().unwrap();
        self.action(
            "bound_input",
            json!({"actor": net(self.world(), actor),
            "seat": seat, "function": function, "state": format!("{state:?}"),
            "target": target.map(|uid| net(self.world(), uid)), "sequence": self.sequence,
            "client_tick": input.client_tick.0, "sub_tick": input.sub_tick}),
        );
        assert_eq!(
            self.server.send_bound_input(seat, input),
            InputReceipt::Queued
        );
        self.step(1);
    }

    fn act(&mut self, seat: usize, function: &str, target: EntityUid) {
        self.command(seat, function, ButtonState::Down, Some(target));
    }

    fn walk_until(&mut self, seat: usize, direction: &str, at: impl Fn(Vec2) -> bool) {
        let body = self.server.session(seat).unwrap().entity().unwrap();
        if at(self.transform(body).world_position()) {
            return;
        }
        self.command(seat, direction, ButtonState::Down, None);
        for _ in 0..30 {
            if at(self.transform(body).world_position()) {
                break;
            }
            self.step(1);
        }
        self.command(seat, direction, ButtonState::Up, None);
        let position = self.transform(body).world_position();
        assert!(at(position), "{direction} stopped at {position:?}");
    }

    fn patient_condition(&mut self, patient: EntityUid, raw: i32, condition: VitalState) {
        self.action(
            "controlled_damage_setup",
            json!({"target": net(self.world(), patient),
            "damage_type": "Blunt", "amount_raw": raw}),
        );
        let world = self.server.runtime_mut().world_mut();
        let mut damage = DamageSpecifier::default();
        damage.set("Blunt", DamageAmount::from_raw(raw));
        assert!(matches!(
            apply_damage(world, patient, damage),
            Ok(DamageOutcome::Changed(_))
        ));
        assert_eq!(world.get::<Vitals>(patient).unwrap().state(), condition);
    }
}

fn map_object(world: &World, prototype: &str) -> EntityUid {
    let mut objects = world.entities().into_iter().filter(|&entity| {
        world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(prototype)
    });
    let object = objects.next().expect("fixture object loaded on Grand");
    assert!(objects.next().is_none(), "duplicate {prototype}");
    object
}

use super::MapWitness;

pub(crate) fn run(
    server: &mut TestServer,
    directory: &Path,
    round_duration: Option<u64>,
    enable_fixture: impl FnOnce(&mut World),
    map_witness: impl FnOnce(&World) -> MapWitness,
) {
    let actions = new_file(directory, "actions.jsonl");
    let checks = new_file(directory, "observations.jsonl");
    const ROLES: [&str; 2] = ["ChiefMedicalOfficer", "MedicalIntern"];
    let mut scenario = Scenario {
        server,
        sequence: 0,
        actions,
        checks,
    };
    scenario.action(
        "enable_handling_fixture",
        json!({"scope": "medbay crate and chair"}),
    );
    enable_fixture(scenario.server.runtime_mut().world_mut());
    let mut seats = [0usize; 2];
    for (index, (name, role)) in ["a03-doctor", "a03-patient"]
        .into_iter()
        .zip(ROLES)
        .enumerate()
    {
        scenario.action("join_lobby", json!({"name": name}));
        let seat = scenario.server.join_lobby(name).unwrap();
        seats[index] = seat;
        let user = scenario.server.user(seat).clone();
        scenario.action(
            "set_preferences",
            json!({"name": name, "role": role, "priority": "High"}),
        );
        set_preferences(
            scenario.server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(role.to_owned(), RolePriority::High)]),
        );
        scenario.action("set_ready", json!({"name": name, "ready": true}));
        scenario.server.set_ready(seat, true);
    }
    scenario.action("request_start", json!({"source": "test operator"}));
    scenario.server.runtime_mut().rounds_mut().request_start();
    scenario.step(2);
    assert_eq!(
        scenario.server.runtime().rounds().phase(),
        RoundPhase::InRound
    );
    let map = map_witness(scenario.world());
    let [actor, patient] = seats.map(|seat| {
        let session = scenario.server.session(seat).unwrap();
        assert_eq!(session.status(), SessionStatus::InGame);
        session.entity().unwrap()
    });
    for (body, role) in [actor, patient].into_iter().zip(ROLES) {
        let world = scenario.world();
        let card = equipped_item(world, body, "id").unwrap();
        assert_eq!(world.get::<RoleDocument>(card).unwrap().role, role);
    }
    let first_tick = scenario.world().current_tick().0;
    let [doctor_seat, patient_seat] = seats;
    let grid = scenario.transform(actor).parent();
    let crate_uid = map_object(scenario.world(), "CrucibleStationTowCrate");
    let chair = map_object(scenario.world(), "CrucibleStationHandlingChair");
    assert!(grid.is_some());
    for entity in [patient, crate_uid, chair] {
        assert_eq!(scenario.transform(entity).parent(), grid);
    }
    assert_eq!(
        scenario.transform(actor).local_position(),
        Vec2::new(14.5, 42.5)
    );
    assert_eq!(
        scenario.transform(patient).local_position(),
        Vec2::new(14.5, 44.5)
    );
    assert!(scenario.transform(chair).anchored());
    scenario.check(
        "admitted_and_props",
        actor,
        chair,
        scenario
            .world()
            .get::<RoleDocument>(equipped_item(scenario.world(), actor, "id").unwrap())
            .unwrap()
            .role
            == ROLES[0]
            && scenario
                .world()
                .get::<RoleDocument>(equipped_item(scenario.world(), patient, "id").unwrap())
                .unwrap()
                .role
                == ROLES[1]
            && scenario.transform(chair).anchored()
            && scenario.transform(crate_uid).parent() == grid
            && scenario.transform(chair).parent() == grid,
        json!({"patient": net(scenario.world(), patient), "crate": net(scenario.world(), crate_uid),
            "chair": net(scenario.world(), chair), "fixture": true}),
    );

    let starting_crate = scenario.transform(crate_uid).world_position();
    let crate_teleports = scenario.transform(crate_uid).teleport_count();
    let patient_teleports = scenario.transform(patient).teleport_count();
    scenario.act(doctor_seat, PULL, crate_uid);
    assert_eq!(dragged_by(scenario.world(), crate_uid), Some(actor));
    scenario.check(
        "crate_pulled",
        actor,
        crate_uid,
        dragged_by(scenario.world(), crate_uid) == Some(actor),
        json!({"input": PULL}),
    );
    scenario.walk_until(doctor_seat, MOVE_UP, |point| point.y >= 43.05);
    assert!(scenario.transform(crate_uid).world_position().x > starting_crate.x + 0.05);
    assert_eq!(dragged_by(scenario.world(), crate_uid), Some(actor));
    let moved_crate = scenario.transform(crate_uid).world_position();
    scenario.check(
        "crate_displaced",
        actor,
        crate_uid,
        moved_crate.x > starting_crate.x + 0.05
            && dragged_by(scenario.world(), crate_uid) == Some(actor)
            && scenario.transform(crate_uid).teleport_count() == crate_teleports,
        json!({"before": [starting_crate.x, starting_crate.y],
            "after": [moved_crate.x, moved_crate.y], "teleports": crate_teleports}),
    );
    scenario.act(doctor_seat, PULL, crate_uid);
    assert_eq!(dragged_by(scenario.world(), crate_uid), None);
    assert_eq!(scenario.transform(crate_uid).parent(), grid);
    assert_eq!(
        scenario.transform(crate_uid).teleport_count(),
        crate_teleports
    );
    scenario.check(
        "crate_released",
        actor,
        crate_uid,
        dragged_by(scenario.world(), crate_uid).is_none()
            && scenario.transform(crate_uid).parent() == grid
            && scenario.transform(crate_uid).teleport_count() == crate_teleports,
        json!({}),
    );

    scenario.walk_until(patient_seat, MOVE_LEFT, |point| point.x <= 13.65);
    scenario.walk_until(doctor_seat, MOVE_UP, |point| point.y >= 43.65);
    scenario.act(doctor_seat, PULL, patient);
    assert_eq!(dragged_by(scenario.world(), patient), None);
    scenario.check(
        "healthy_pull_denied",
        actor,
        patient,
        dragged_by(scenario.world(), patient).is_none()
            && scenario.world().get::<Vitals>(patient).unwrap().state() == VitalState::Alive,
        json!({"input": PULL}),
    );
    // Stage and later clear the simulated injury through ordinary damage commits.
    // Each action under test is a bound player input on the loaded Grand deck.
    scenario.patient_condition(patient, PATIENT_DAMAGE, VitalState::Critical);
    scenario.act(doctor_seat, PULL, patient);
    assert_eq!(dragged_by(scenario.world(), patient), Some(actor));
    scenario.check(
        "patient_pulled",
        actor,
        patient,
        dragged_by(scenario.world(), patient) == Some(actor)
            && scenario.world().get::<Vitals>(patient).unwrap().state() == VitalState::Critical,
        json!({"condition": "controlled Blunt damage", "amount_raw": PATIENT_DAMAGE}),
    );
    scenario.act(doctor_seat, "Use", chair);
    assert_eq!(buckled_to(scenario.world(), patient), Some(chair));
    assert_eq!(buckled_to(scenario.world(), actor), None);
    assert_eq!(dragged_by(scenario.world(), patient), None);
    scenario.check(
        "patient_buckled",
        actor,
        patient,
        buckled_to(scenario.world(), patient) == Some(chair)
            && buckled_to(scenario.world(), actor).is_none()
            && dragged_by(scenario.world(), patient).is_none(),
        json!({"chair": net(scenario.world(), chair), "input": "Use"}),
    );

    scenario.patient_condition(patient, -PATIENT_DAMAGE, VitalState::Alive);
    let seated = scenario.transform(patient).world_position();
    assert!(
        !scenario
            .world()
            .get::<InputMover>(patient)
            .unwrap()
            .can_move
    );
    scenario.command(patient_seat, MOVE_LEFT, ButtonState::Down, None);
    scenario.step(6);
    scenario.command(patient_seat, MOVE_LEFT, ButtonState::Up, None);
    assert!(
        scenario
            .transform(patient)
            .world_position()
            .approx_eq(seated, 1e-5)
    );
    scenario.check(
        "seated_move_blocked",
        patient,
        chair,
        !scenario
            .world()
            .get::<InputMover>(patient)
            .unwrap()
            .can_move
            && scenario
                .transform(patient)
                .world_position()
                .approx_eq(seated, 1e-5)
            && buckled_to(scenario.world(), patient) == Some(chair),
        json!({"ticks": 6}),
    );

    scenario.act(doctor_seat, "Use", chair);
    assert_eq!(buckled_to(scenario.world(), patient), None);
    assert!(
        scenario
            .world()
            .get::<InputMover>(patient)
            .unwrap()
            .can_move
    );
    scenario.check(
        "patient_unbuckled",
        actor,
        patient,
        buckled_to(scenario.world(), patient).is_none()
            && scenario
                .world()
                .get::<InputMover>(patient)
                .unwrap()
                .can_move,
        json!({"chair": net(scenario.world(), chair), "input": "Use"}),
    );
    scenario.walk_until(patient_seat, MOVE_LEFT, |point| point.x <= seated.x - 0.10);
    assert_eq!(scenario.transform(patient).parent(), grid);
    assert_eq!(
        scenario.transform(patient).teleport_count(),
        patient_teleports
    );
    let final_position = scenario.transform(patient).world_position();
    scenario.check(
        "patient_moved_after_release",
        patient,
        chair,
        final_position.x <= seated.x - 0.10
            && scenario.transform(patient).parent() == grid
            && scenario.transform(patient).teleport_count() == patient_teleports,
        json!({"seated": [seated.x, seated.y], "after": [final_position.x, final_position.y],
            "teleports": patient_teleports}),
    );

    let world = scenario.world();
    assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
    write_record(
        &mut new_file(directory, "config.json"),
        json!({
            "case": CASE, "preset": PRESET, "map_sha256": map.sha256, "map_version": map.version,
            "map_entities": map.entities,
            "grid": net(world, grid.unwrap()), "seed": world.resource::<SimRng>().unwrap().seed().to_string(),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "round": scenario.server.runtime().rounds().round().to_string(),
            "first_tick": first_tick, "observed_tick": world.current_tick().0,
            "lobby_seconds": 90, "round_seconds": round_duration,
            "participants": [{"id": net(world, actor), "name": "a03-doctor", "role": ROLES[0]},
                {"id": net(world, patient), "name": "a03-patient", "role": ROLES[1]}],
            "conditions": ["two synthetic virtual sessions admitted to StationGrand",
                "test operator starts the round", "opt-in fixture creates crate and chair in medbay",
                "test operator applies and later removes controlled Blunt damage to patient",
                "server-only evidence; no native client or default map placement claim"]
        }),
    );
}
