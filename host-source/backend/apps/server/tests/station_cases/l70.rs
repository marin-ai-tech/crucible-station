//! An authored round event and a crew response from the ordinary spawn points.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use crucible_access::{AccessCredential, AccessDoor};
use crucible_ecs::{EntityUid, World};
use crucible_items::equipped_item;
use crucible_loop::{RoundPhase, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_replication::NeutralValue as N;
use crucible_roles::{SpawnPoint, SpawnPointKind};
use crucible_rounds::{dynamic_launches, dynamic_remaining_budget};
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::classic_harness::{
    Inputs, announcements, body, client_field, consent_to_hidden_role, engineering_pressure,
    entity_at, grid_of, join, position, prototype, start, step_until_announcement,
};

const CASE: &str = "L-70";
pub(crate) const PRESET: &str = "StationDynamic";
pub(crate) const SEED: u64 = 84_001;
const MAP: &str = "content/station/maps/classic.yml";
const FIRST_PULSE: u32 = 1800;
const BREACH_EVENT: &str = "station-classic-engineering-breach";
const INNER_HATCH: Vec2 = Vec2::new(2.5, 9.5);
const EXTERIOR_AIRLOCK: Vec2 = Vec2::new(0.5, 11.5);
const JOBS: [&str; 6] = [
    "Captain",
    "Passenger",
    "Passenger",
    "Passenger",
    "Passenger",
    "Passenger",
];

#[derive(Default)]
struct Evidence {
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Evidence {
    fn action(&mut self, server: &TestServer, operation: &str, parameters: Value) {
        self.actions.push(json!({
            "case": CASE, "round": server.runtime().rounds().round().to_string(),
            "tick": server.tick().0, "operation": operation, "parameters": parameters,
        }));
    }

    fn observe(
        &mut self,
        server: &TestServer,
        actor: EntityUid,
        target: EntityUid,
        id: &str,
        confirmed: &str,
        details: Value,
    ) {
        let world = server.runtime().world();
        self.observations.push(json!({
            "case": CASE, "round": server.runtime().rounds().round().to_string(),
            "tick": server.tick().0, "actor": world.net_entity(actor).unwrap().to_string(),
            "target": world.net_entity(target).unwrap().to_string(), "id": id,
            "expected": confirmed, "actual": confirmed, "details": details,
        }));
    }
}

fn write(root: &Path, name: &str, entries: &[Value]) {
    let mut file = BufWriter::new(File::create_new(root.join(name)).unwrap());
    for entry in entries {
        writeln!(file, "{entry}").unwrap();
    }
    file.flush().unwrap();
}

fn open(server: &TestServer, hatch: EntityUid) -> bool {
    server
        .runtime()
        .world()
        .get::<AccessDoor>(hatch)
        .unwrap()
        .is_open()
}

fn coordinates(at: Vec2) -> [f32; 2] {
    [at.x, at.y]
}

fn operate(
    evidence: &mut Evidence,
    server: &mut TestServer,
    inputs: &mut Inputs,
    seat: usize,
    hatch: EntityUid,
    operation: &str,
) {
    let actor = body(server, seat);
    let world = server.runtime().world();
    let grid = grid_of(world, actor);
    let at = position(world, actor, grid);
    let door_at = position(world, hatch, grid);
    assert!((at - door_at).length_squared() <= 2.25);
    evidence.action(
        server,
        operation,
        json!({
            "actor": world.net_entity(actor).unwrap().to_string(),
            "target": world.net_entity(hatch).unwrap().to_string(), "position": coordinates(at),
            "input": "Use",
        }),
    );
    inputs.use_on(server, seat, hatch);
}

fn check_recipients(
    server: &TestServer,
    crew: &[usize],
    publications: &[(String, String)],
    text: &str,
) {
    for &seat in crew {
        let user = server.user(seat).as_str();
        assert_eq!(
            publications
                .iter()
                .filter(|(to, message)| to == user && message == text)
                .count(),
            1
        );
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    output: &Path,
    map_version: impl FnOnce(&World) -> String,
) {
    let map_sha = format!(
        "{:x}",
        Sha256::digest(fs::read(output.join("classic.yml")).unwrap())
    );
    let crew: Vec<_> = JOBS
        .iter()
        .enumerate()
        .map(|(index, job)| join(server, &format!("ResponseCrew{index}"), job))
        .collect();
    let captain = crew[0];
    let passenger = crew[5];
    consent_to_hidden_role(server, passenger);
    start(server);
    let first_tick = server.tick().0;
    let round = server.runtime().rounds().round();
    let world = server.runtime().world();
    let roster = server.runtime().rounds().participants();
    assert_eq!(
        roster.len(),
        6,
        "actual StationDynamic ready roster: {roster:?}"
    );
    for (&seat, role) in crew.iter().zip(JOBS) {
        let user = server.user(seat);
        assert!(
            roster.iter().any(|member| &member.player == user
                && member.role == role
                && member.entity == server.session(seat).unwrap().entity()),
            "expected {role} for {user}"
        );
    }
    let captain_body = body(server, captain);
    let passenger_body = body(server, passenger);
    let grid = grid_of(world, captain_body);
    let interior = entity_at(world, "Airlock", INNER_HATCH);
    let exterior = entity_at(world, "Airlock", EXTERIOR_AIRLOCK);
    let captain_start = position(world, captain_body, grid);
    assert!(
        world
            .query::<SpawnPoint>()
            .into_snapshot()
            .into_iter()
            .any(|uid| {
                world
                    .get::<SpawnPoint>(uid)
                    .is_some_and(|point| point.kind == SpawnPointKind::Job)
                    && world.get::<Transform>(uid).is_some_and(|at| {
                        at.parent() == Some(grid)
                            && at.local_position().approx_eq(captain_start, 1e-3)
                    })
            })
    );
    let captain_card = equipped_item(world, captain_body, "id").unwrap();
    let passenger_pda = equipped_item(world, passenger_body, "id").unwrap();
    let passenger_card = equipped_item(world, passenger_pda, "PDA-id").unwrap();
    assert_eq!(prototype(world, captain_card), Some("CaptainIDCard"));
    assert_eq!(prototype(world, passenger_pda), Some("PassengerPDA"));
    assert_eq!(prototype(world, passenger_card), Some("PassengerIDCard"));
    assert!(
        world
            .get::<AccessCredential>(captain_card)
            .unwrap()
            .tags()
            .contains("Engineering")
    );
    let grants_engineering = |item| {
        world
            .get::<AccessCredential>(item)
            .is_some_and(|credential| credential.tags().contains("Engineering"))
    };
    assert!(!grants_engineering(passenger_pda) && !grants_engineering(passenger_card));
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    assert_eq!(world.resource::<SimTime>().unwrap().tick_rate(), 30);
    assert_eq!(dynamic_remaining_budget(world), Some(5));
    assert!(!open(server, interior) && !open(server, exterior));
    let map_version = map_version(world);
    assert_eq!(map_version, format!("classic@{}", &map_sha[..12]));
    let participants: Vec<_> = roster.iter().map(|member| {
        json!({"id": world.net_entity(member.entity.unwrap()).unwrap().to_string(), "role": member.role})
    }).collect();
    assert_eq!(participants.len(), 6);
    let before_breach = engineering_pressure(world, grid);
    let mut evidence = Evidence::default();
    let mut inputs = Inputs::default();
    evidence.action(
        server,
        "ready_and_admit_authored_crew",
        json!({"jobs": JOBS, "seed": SEED}),
    );
    evidence.observe(server, captain_body, interior, "crew_admitted_on_authored_map", "six_ordinary_assignments",
        json!({"participants": participants, "captain_spawn": coordinates(captain_start), "map_version": map_version}));

    server.step(FIRST_PULSE - 1);
    assert!(
        dynamic_launches(server.runtime().world())
            .unwrap()
            .is_empty()
    );
    assert!((engineering_pressure(server.runtime().world(), grid) - before_breach).abs() < 0.05);
    server.step(1);
    let [event] = dynamic_launches(server.runtime().world()).unwrap() else {
        panic!("the ordinary seeded director did not launch exactly one rule at the first pulse");
    };
    assert_eq!(event.invocation.event, BREACH_EVENT);
    assert_eq!(event.invocation.tick.0, first_tick + FIRST_PULSE);
    assert_eq!((event.cost, event.remaining), (2, 3));
    evidence.action(
        server,
        "observe_natural_scheduler_pulse",
        json!({"event": event.invocation.event, "cost": event.cost}),
    );
    let warning = "Pressure breach in engineering. Isolate the affected area.";
    let notices = step_until_announcement(server, warning, 30);
    check_recipients(server, &crew, &notices, warning);
    evidence.observe(server, captain_body, exterior, "seeded_breach_and_warning", "scheduled_rule_and_crew_notice",
        json!({"event": BREACH_EVENT, "phase_tick": first_tick + FIRST_PULSE, "announcements": notices}));
    server.step(90);
    let leaking = engineering_pressure(server.runtime().world(), grid);
    assert!(leaking < before_breach - 0.1);
    evidence.observe(
        server,
        captain_body,
        exterior,
        "measured_engineering_leak",
        "pressure_falls_during_breach",
        json!({"initial_kpa": before_breach, "leaking_kpa": leaking}),
    );

    let passenger_start = position(server.runtime().world(), passenger_body, grid);
    let door_side = Vec2::new(2.5, 8.5);
    inputs.walk(
        server,
        passenger,
        grid,
        &[
            Vec2::new(passenger_start.x, 7.5),
            Vec2::new(2.5, 7.5),
            door_side,
        ],
    );
    operate(
        &mut evidence,
        server,
        &mut inputs,
        passenger,
        interior,
        "passenger_tries_engineering_hatch",
    );
    assert!(!open(server, interior));
    assert!(!open(server, exterior));
    assert!(
        !announcements(server.runtime_mut().world_mut())
            .iter()
            .any(|(_, text)| text.contains("breach isolated"))
    );
    evidence.observe(
        server,
        passenger_body,
        interior,
        "passenger_refused_at_real_hatch",
        "no_access_no_state_change",
        json!({"position": coordinates(position(server.runtime().world(), passenger_body, grid))}),
    );
    inputs.walk(
        server,
        passenger,
        grid,
        &[Vec2::new(2.5, 7.5), Vec2::new(1.5, 7.5)],
    );

    let at_door = inputs.walk(
        server,
        captain,
        grid,
        &[
            Vec2::new(captain_start.x, 7.5),
            Vec2::new(2.5, 7.5),
            door_side,
        ],
    );
    evidence.action(
        server,
        "captain_walks_from_authored_spawn",
        json!({"start": coordinates(captain_start), "reached": coordinates(at_door)}),
    );
    operate(
        &mut evidence,
        server,
        &mut inputs,
        captain,
        interior,
        "captain_opens_inner_hatch",
    );
    assert!(open(server, interior));
    let crossed = inputs.walk(server, captain, grid, &[Vec2::new(2.5, 10.6)]);
    assert!(crossed.y > INNER_HATCH.y + 0.8);
    operate(
        &mut evidence,
        server,
        &mut inputs,
        captain,
        interior,
        "captain_recloses_inner_hatch",
    );
    assert!(!open(server, interior));
    let at_exterior = inputs.walk(
        server,
        captain,
        grid,
        &[Vec2::new(2.5, 11.5), Vec2::new(1.5, 11.5)],
    );
    assert_eq!(
        equipped_item(server.runtime().world(), captain_body, "id"),
        Some(captain_card)
    );
    evidence.observe(server, captain_body, exterior, "captain_reaches_same_live_breach", "walked_and_crossed_with_worn_command_id",
        json!({"starting_at": coordinates(captain_start), "crossed_at": coordinates(crossed), "final_at": coordinates(at_exterior), "card": server.runtime().world().net_entity(captain_card).unwrap().to_string()}));

    operate(
        &mut evidence,
        server,
        &mut inputs,
        captain,
        exterior,
        "captain_opens_leaking_outer_hatch",
    );
    assert!(open(server, exterior));
    operate(
        &mut evidence,
        server,
        &mut inputs,
        captain,
        exterior,
        "captain_seals_leaking_outer_hatch",
    );
    assert!(!open(server, exterior));
    assert!(!open(server, interior));
    assert_eq!(body(server, captain), captain_body);
    let isolated_notice = "Engineering breach isolated.";
    let notices = step_until_announcement(server, isolated_notice, 30);
    check_recipients(server, &crew, &notices, isolated_notice);
    assert_eq!(
        client_field(server, captain, exterior, "StationAirlock", "open"),
        Some(N::Bool(false))
    );
    server.step(6);
    let isolated = engineering_pressure(server.runtime().world(), grid);
    server.step(150);
    let later = engineering_pressure(server.runtime().world(), grid);
    assert!((later - isolated).abs() < 0.05);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_eq!(server.runtime().rounds().round(), round);
    assert!(
        !announcements(server.runtime_mut().world_mut())
            .iter()
            .any(|(_, text)| text.contains("breach isolated"))
    );
    evidence.observe(server, captain_body, exterior, "crew_isolates_and_stabilizes_original_leak", "closed_hatch_stable_pressure_once",
        json!({"initial_leak_kpa": leaking, "isolated_kpa": isolated, "later_kpa": later, "announcements": notices}));

    write(
        output,
        "config.json",
        &[json!({
            "case": CASE, "preset": PRESET, "round": round.to_string(), "seed": SEED.to_string(),
            "tick_rate": 30, "map_sha256": map_sha, "map_source": MAP, "map_version": map_version,
            "participants": participants, "first_tick": first_tick, "observed_tick": server.tick().0,
            "conditions": [
                "The real StationDynamic director waits for its ordinary first pulse with six authored assignments and lobby consent",
                "The incident releases gas through the existing Classic exterior hatch and broadcasts the warning",
                "Passenger and Captain traverse the authored Classic corridor through ordinary movement input",
                "The Captain cycles the same leaking outer hatch with an ordinary worn ID and bound Use"
            ],
        })],
    );
    write(output, "actions.jsonl", &evidence.actions);
    write(output, "observations.jsonl", &evidence.observations);
}
