//! The L-68 witness starts from authored role positions and never places bodies.

use std::{fs, io::Write, path::Path, sync::Arc};

use crucible_combat::{MeleeKind, melee_profile_of};
use crucible_damage::Damageable;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::active_hand_item;
use crucible_items::equipped_item;
use crucible_loop::RoundEndSource;
use crucible_map::{Vec2, world_position};
use crucible_players::SessionStatus;
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as N,
    PlayerInput,
};
use crucible_roles::{Mind, character_info};
use crucible_rounds::{
    active_preset, console::CALL_EVENT as CONSOLE_CALL_EVENT, evacuation_countdown,
    evacuation_snapshot,
};
use crucible_status::{Actions, ActiveAction, PERFORM_ACTION_EVENT};
use crucible_testkit::TestServer;
use crucible_vitals::{VitalState, Vitals};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::classic_harness::{
    Inputs, body, context, entity_at, grid_of, join, position, start, step_until_announcement,
};
use super::zombie::{
    ZombieCondition, force_grand_zombie_outbreak, zombie_condition, zombie_outbreak,
};

pub(crate) const PRESET: &str = "StationGrandZombieOutbreak";
const GANGWAY: &str = "CrucibleGrandEvacuationGangway";
const ANALYZER: &str = "CrucibleGrandOutbreakAnalyzer";
const REPORT: &str = "station-medical-analyzer-report";

const CASE: &str = "L-68";
pub(crate) const SEED: u64 = 68_053;
const CAPTAIN: usize = 0;
const MEDIC: usize = 1;
const CARRIER: usize = 2;
const JANITOR: usize = 3;
const PATIENT: usize = 4;
const BERTH: Vec2 = Vec2::new(113.25, 71.0);
const EXTRACTION: Vec2 = Vec2::new(144.25, 71.0);
const DOCK: Vec2 = Vec2::new(110.5, 73.5);

#[derive(Default)]
struct Witness {
    actions: Vec<Value>,
    observations: Vec<Value>,
}

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

fn coords(point: Vec2) -> [f32; 2] {
    [point.x, point.y]
}

impl Witness {
    fn record(server: &TestServer, actor: EntityUid, target: EntityUid, details: Value) -> Value {
        let world = server.runtime().world();
        json!({
            "case": CASE,
            "round": server.runtime().rounds().round().to_string(),
            "tick": server.tick().0,
            "actor": net(world, actor),
            "target": net(world, target),
            "details": details,
        })
    }

    fn action(
        &mut self,
        server: &TestServer,
        actor: EntityUid,
        target: EntityUid,
        operation: &str,
        details: Value,
    ) {
        let mut row = Self::record(server, actor, target, details);
        row["operation"] = json!(operation);
        self.actions.push(row);
    }

    fn observed(
        &mut self,
        server: &TestServer,
        actor: EntityUid,
        target: EntityUid,
        check: &str,
        details: Value,
    ) {
        let mut row = Self::record(server, actor, target, details);
        row["id"] = json!(check);
        row["expected"] = json!("pass");
        row["actual"] = json!("pass");
        self.observations.push(row);
    }
}

fn walk(
    server: &mut TestServer,
    inputs: &mut Inputs,
    witness: &mut Witness,
    seat: usize,
    grid: EntityUid,
    route: &[Vec2],
) {
    let actor = body(server, seat);
    let initial = position(server.runtime().world(), actor, grid);
    let reached = inputs.walk(server, seat, grid, route);
    witness.action(
        server,
        actor,
        grid,
        "ordinary_walk",
        json!({
            "from": coords(initial), "reached": coords(reached),
            "waypoints": route.iter().copied().map(coords).collect::<Vec<_>>(),
        }),
    );
}

fn write_rows<'a>(root: &Path, path: &str, rows: impl IntoIterator<Item = &'a Value>) {
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(path))
        .unwrap();
    for row in rows {
        writeln!(output, "{row}").unwrap();
    }
}

fn bound(server: &mut TestServer, inputs: &mut Inputs, seat: usize, payload: InputPayload) {
    let sequence = inputs.0.entry(seat).or_insert(0);
    *sequence += 1;
    let input = PlayerInput {
        client_tick: Tick(server.tick().0 + 1),
        sub_tick: 0,
        sequence: *sequence,
        payload,
    };
    assert_eq!(server.send_bound_input(seat, input), InputReceipt::Queued);
    server.step(1);
}

pub(crate) fn use_on(server: &mut TestServer, inputs: &mut Inputs, seat: usize, target: EntityUid) {
    let target = server.runtime().world().net_entity(target).unwrap();
    bound(
        server,
        inputs,
        seat,
        InputPayload::Command(InputCommand {
            function: Arc::from("Use"),
            state: ButtonState::Down,
            coordinates: None,
            target: Some(target),
        }),
    );
}

pub(crate) fn toggle(server: &mut TestServer, inputs: &mut Inputs, seat: usize) {
    let actor = body(server, seat);
    let world = server.runtime().world();
    let action = world
        .get::<Actions>(actor)
        .unwrap()
        .iter()
        .find(|&action| {
            world
                .get::<ActiveAction>(action)
                .is_some_and(|action| action.definition_id() == "StationToggleCombat")
        })
        .unwrap();
    let event = ClientEvent {
        name: PERFORM_ACTION_EVENT.into(),
        value: N::Struct(vec![
            ("actor".into(), N::Entity(world.net_entity(actor).unwrap())),
            (
                "action".into(),
                N::Entity(world.net_entity(action).unwrap()),
            ),
            (
                "connection".into(),
                N::UInt(server.session(seat).unwrap().connection().0),
            ),
            ("target".into(), N::Null),
        ]),
    };
    bound(server, inputs, seat, InputPayload::Event(event));
}

pub(crate) fn captain_call(server: &mut TestServer, inputs: &mut Inputs, console: EntityUid) {
    use_on(server, inputs, 0, console);
    let world = server.runtime().world();
    let actor = body(server, 0);
    let event = ClientEvent {
        name: CONSOLE_CALL_EVENT.into(),
        value: N::Struct(vec![
            ("actor".into(), N::Entity(world.net_entity(actor).unwrap())),
            (
                "console".into(),
                N::Entity(world.net_entity(console).unwrap()),
            ),
            (
                "connection".into(),
                N::UInt(server.session(0).unwrap().connection().0),
            ),
            (
                "round".into(),
                N::UInt(server.runtime().rounds().round().into()),
            ),
            ("source_tick".into(), N::UInt(server.tick().0.into())),
        ]),
    };
    bound(server, inputs, 0, InputPayload::Event(event));
}

pub(crate) fn step_to(server: &mut TestServer, tick: Tick) {
    assert!(server.tick() <= tick);
    server.step(tick.0 - server.tick().0);
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    verify_map: impl FnOnce(&World) -> String,
) {
    let roles = [
        "Captain",
        "MedicalDoctor",
        "MedicalIntern",
        "Janitor",
        "MedicalDoctor",
    ];
    for seat in 0..30 {
        join(
            server,
            &format!("ordinary outbreak seat {seat}"),
            roles.get(seat).copied().unwrap_or("Passenger"),
        );
    }
    start(server);
    let first_tick = server.tick().0;
    server.step(36);
    let round = server.runtime().rounds().round();
    let [captain, medic, carrier, janitor, patient] =
        [CAPTAIN, MEDIC, CARRIER, JANITOR, PATIENT].map(|seat| body(server, seat));
    let world = server.runtime().world();
    assert_eq!(active_preset(world), Some(PRESET));
    let grand = grid_of(world, captain);
    let console = entity_at(world, "ComputerComms", Vec2::new(12.5, 14.5));
    let analyzer = entity_at(world, ANALYZER, Vec2::new(13.5, 42.5));
    let station_control = entity_at(world, GANGWAY, Vec2::new(111.5, 73.5));
    let cabin_control = entity_at(world, GANGWAY, Vec2::new(1.5, 2.5));
    let shuttle = grid_of(world, cabin_control);
    assert_ne!(grand, shuttle);
    let backpack = equipped_item(world, patient, "back").expect("MedicalDoctor issued backpack");
    assert_eq!(
        world
            .entity_meta(backpack)
            .and_then(|meta| meta.prototype()),
        Some("ClothingBackpack")
    );
    let patient_generation = server.session(PATIENT).unwrap().control_generation();
    let patient_mind = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .find(|&mind| world.get::<Mind>(mind).unwrap().body() == patient)
        .unwrap();
    let participants: Vec<_> = (0..30).map(|seat| {
        assert_eq!(server.session(seat).unwrap().status(), SessionStatus::InGame);
        let entity = body(server, seat);
        let info = character_info(world, &context(server, seat), entity).unwrap();
        let role = info.job.unwrap();
        assert_eq!(role.as_str(), roles.get(seat).copied().unwrap_or("Passenger"));
        json!({"id": net(world, entity), "role": role, "spawn": coords(position(world, entity, grand))})
    }).collect();
    assert_eq!(position(world, carrier, grand), Vec2::new(14.5, 44.5));
    assert_eq!(position(world, janitor, grand), Vec2::new(105.5, 55.5));
    assert!(
        zombie_outbreak(world).is_none(),
        "the natural 40-seat event is unavailable"
    );
    let mut witness = Witness::default();
    let mut input = Inputs::default();

    let outbreak = force_grand_zombie_outbreak(server.runtime_mut().world_mut(), round).unwrap();
    assert_eq!(
        outbreak.first, carrier,
        "the pinned seed chooses the authored Medical Intern"
    );
    assert!(outbreak.threshold_bypassed);
    assert_eq!(outbreak.population, 30);
    assert!(force_grand_zombie_outbreak(server.runtime_mut().world_mut(), round).is_none());
    witness.action(
        server,
        carrier,
        grand,
        "force_outbreak_at_thirty_seats",
        json!({"threshold": 40, "population": 30, "bypassed": true}),
    );
    witness.observed(
        server,
        carrier,
        grand,
        "forced_event_respects_ordinary_admission",
        json!({"threshold": 40, "population": 30, "bypassed": true, "duplicate_denied": true}),
    );

    let medic_spawn = position(server.runtime().world(), medic, grand);
    assert!(matches!(medic_spawn.y, 40.5 | 41.5));
    walk(
        server,
        &mut input,
        &mut witness,
        MEDIC,
        grand,
        &[Vec2::new(13.5, medic_spawn.y), Vec2::new(13.5, 42.5)],
    );
    use_on(server, &mut input, MEDIC, analyzer);
    assert_eq!(
        active_hand_item(server.runtime().world(), medic),
        Ok(Some(analyzer))
    );
    witness.action(
        server,
        medic,
        analyzer,
        "take_real_medbay_analyzer",
        json!({"input": "Use"}),
    );
    walk(
        server,
        &mut input,
        &mut witness,
        CARRIER,
        grand,
        &[Vec2::new(15.5, 44.5), Vec2::new(15.5, 42.5)],
    );
    use_on(server, &mut input, CARRIER, patient);
    assert!(zombie_condition(server.runtime().world(), patient).is_none());
    toggle(server, &mut input, CARRIER);
    use_on(server, &mut input, CARRIER, patient);
    assert!(
        zombie_condition(server.runtime().world(), patient).is_none(),
        "distance exceeds the bite range"
    );
    server.step(20);
    walk(
        server,
        &mut input,
        &mut witness,
        PATIENT,
        grand,
        &[Vec2::new(14.5, 42.5)],
    );
    use_on(server, &mut input, CARRIER, patient);
    let condition =
        zombie_condition(server.runtime().world(), patient).expect("ordinary bite wound");
    let ZombieCondition::Incubating { source, due_at } = condition else {
        panic!("expected incubation");
    };
    assert_eq!(source, carrier);
    assert_eq!(due_at.0, server.tick().0 + 90);
    let damage = server
        .runtime()
        .world()
        .get::<Damageable>(patient)
        .unwrap()
        .total()
        .raw();
    assert!(damage > 0);
    witness.action(
        server,
        carrier,
        patient,
        "bound_combat_toggle_and_empty_hand_use",
        json!({"input": "Use", "positive_damage": damage}),
    );
    witness.observed(server, carrier, patient, "actual_bite_starts_single_incubation", json!({"damage": damage, "incubation_deadline": due_at.0, "combat_off_and_range_controls_denied": true}));

    let previous = server.client(MEDIC).events.len();
    use_on(server, &mut input, MEDIC, patient);
    let report = server.client(MEDIC).events[previous..]
        .iter()
        .find(|event| event.event.name.as_ref() == REPORT)
        .unwrap();
    assert_eq!(
        report.event.value.field("zombieCondition"),
        Some(&N::str("incubating"))
    );
    assert!(
        server
            .client(PATIENT)
            .events
            .iter()
            .all(|event| event.event.name.as_ref() != REPORT)
    );
    assert!(
        server
            .client(JANITOR)
            .events
            .iter()
            .all(|event| event.event.name.as_ref() != REPORT)
    );
    witness.action(
        server,
        medic,
        patient,
        "bound_use_of_original_analyzer",
        json!({"analyzer": net(server.runtime().world(), analyzer)}),
    );
    witness.observed(
        server,
        medic,
        patient,
        "physical_scan_privately_reports_incubation",
        json!({"state": "incubating", "patient_and_survivor_received_no_report": true}),
    );
    step_to(server, Tick(due_at.0 - 1));
    assert_eq!(
        zombie_condition(server.runtime().world(), patient),
        Some(condition)
    );
    server.step(1);
    let world = server.runtime().world();
    assert_eq!(
        zombie_condition(world, patient),
        Some(ZombieCondition::Turned {
            source: Some(carrier),
            at: due_at
        })
    );
    assert_eq!(
        world.get::<Mind>(patient_mind).unwrap().body(),
        body(server, PATIENT)
    );
    assert_eq!(equipped_item(world, patient, "back"), Some(backpack));
    assert_eq!(
        server.session(PATIENT).unwrap().control_generation(),
        patient_generation
    );
    assert!(melee_profile_of(world, patient, MeleeKind::Light).is_some());
    witness.observed(server, patient, carrier, "same_player_body_turns_on_deadline", json!({"backpack": net(world, backpack), "control_generation": patient_generation, "same_mind": true, "bite_available": true}));

    walk(
        server,
        &mut input,
        &mut witness,
        PATIENT,
        grand,
        &[Vec2::new(14.5, 73.5), Vec2::new(108.5, 73.5)],
    );
    walk(
        server,
        &mut input,
        &mut witness,
        JANITOR,
        grand,
        &[Vec2::new(105.5, 62.5), Vec2::new(105.5, 73.5), DOCK],
    );
    use_on(server, &mut input, JANITOR, station_control);
    assert_eq!(grid_of(server.runtime().world(), janitor), grand);
    walk(
        server,
        &mut input,
        &mut witness,
        CAPTAIN,
        grand,
        &[Vec2::new(14.5, 14.5), Vec2::new(13.5, 14.5)],
    );
    captain_call(server, &mut input, console);
    let countdown = evacuation_countdown(server.runtime().world()).expect("ordinary Captain Call");
    witness.action(
        server,
        captain,
        console,
        "authorised_stock_communications_call",
        json!({"event": CONSOLE_CALL_EVENT, "deadline": countdown.deadline.0}),
    );
    let dock_notice = "The emergency shuttle has docked. Use the Evacuation Dock gangway.";
    assert!(!step_until_announcement(server, dock_notice, 180).is_empty());
    assert_eq!(
        world_position(server.runtime().world(), shuttle),
        Some(BERTH)
    );
    use_on(server, &mut input, JANITOR, station_control);
    assert_eq!(grid_of(server.runtime().world(), janitor), shuttle);
    walk(
        server,
        &mut input,
        &mut witness,
        JANITOR,
        shuttle,
        &[Vec2::new(3.5, 2.5)],
    );
    walk(server, &mut input, &mut witness, PATIENT, grand, &[DOCK]);
    use_on(server, &mut input, PATIENT, station_control);
    assert_eq!(grid_of(server.runtime().world(), patient), shuttle);
    witness.action(
        server,
        patient,
        station_control,
        "ordinary_gangway_crossing",
        json!({"input": "Use", "janitor_already_aboard": true}),
    );
    witness.observed(server, janitor, shuttle, "original_survivor_and_turned_body_board", json!({"at_berth": coords(BERTH), "before_dock_denied": true, "turned": net(server.runtime().world(), body(server, PATIENT))}));

    step_to(server, countdown.deadline);
    let world = server.runtime().world();
    assert_eq!(world_position(world, shuttle), Some(EXTRACTION));
    assert_eq!(grid_of(world, janitor), shuttle);
    assert_eq!(grid_of(world, patient), shuttle);
    assert_eq!(
        world.get::<Vitals>(janitor).unwrap().state(),
        VitalState::Alive
    );
    assert_eq!(
        world.get::<Vitals>(patient).unwrap().state(),
        VitalState::Alive
    );
    let snapshot = evacuation_snapshot(world).unwrap();
    assert_eq!(snapshot.round, round);
    assert_eq!(snapshot.tick, countdown.deadline);
    assert_eq!(snapshot.outcomes.len(), 30);
    assert!(
        snapshot
            .outcomes
            .iter()
            .all(|row| row.evacuated == (row.body == janitor))
    );
    server.step(3);
    let result = server
        .runtime()
        .rounds()
        .last_summary()
        .expect("ordinary round Results")
        .clone();
    assert_eq!(result.end_reason.source, RoundEndSource::Rule);
    let credited = result
        .objectives
        .iter()
        .filter(|row| row.objective == "evacuated")
        .collect::<Vec<_>>();
    assert_eq!(credited.len(), 30);
    assert!(
        credited
            .iter()
            .all(|row| row.completed == (row.player.as_ref() == Some(server.user(JANITOR))))
    );
    witness.observed(server, janitor, shuttle, "checked_extraction_credits_only_living_clear_survivor", json!({"at_extraction": coords(EXTRACTION), "survivor": net(server.runtime().world(), janitor), "aboard_turned_denied": net(server.runtime().world(), patient), "snapshotted_seats": 30}));

    if let Some(root) = root {
        let digest = |name| format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
        let map_sha = digest("grand.yml");
        let map_version = verify_map(server.runtime().world());
        assert_eq!(map_version, format!("grand@{}", &map_sha[..12]));
        let fixtures = [
            (
                "grand-zombie.yml",
                "content/station/prototypes/grand-zombie.yml",
            ),
            (
                "grand-evacuation.yml",
                "content/station/prototypes/grand-evacuation.yml",
            ),
            (
                "grand-evacuation-shuttle.yml",
                "content/station/maps/grand-evacuation-shuttle.yml",
            ),
        ]
        .map(|(name, source)| json!({"name": name, "source": source, "sha256": digest(name)}));
        let config = json!({
            "case": CASE, "round": round.to_string(), "preset": PRESET, "tick_rate": 30,
            "seed": SEED.to_string(), "participants": participants, "first_tick": first_tick,
            "observed_tick": server.tick().0, "map_version": map_version,
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_sha,
            "fixture_sources": fixtures,
            "conditions": ["Thirty ordinarily admitted virtual clients. The 40-seat threshold was explicitly bypassed by the trusted server witness.",
                "Ordinary movement from authored spawns, bound bite and held scan input, and no body placement fixtures.",
                "The checked emergency shuttle follows the original authored route. Authorised Captain input starts evacuation."],
        });
        write_rows(root, "config.json", [&config]);
        write_rows(root, "actions.jsonl", &witness.actions);
        write_rows(root, "observations.jsonl", &witness.observations);
    }
}
