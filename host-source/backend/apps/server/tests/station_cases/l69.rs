//! Witnesses the authored emergency shuttle through ordinary Grand inputs.

use std::{fs, io::Write, path::Path, sync::Arc};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_items::equipped_item;
use crucible_loop::{RoundEndSource, RoundPhase};

use crucible_light::{LightEmitter, illumination_at, is_emitting};
use crucible_map::{MapGrid, ParsedMap, Transform, Vec2, load_grid_into, set_local_position};
use crucible_physics::ecs::{Fixtures, Physics};
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as N,
    PlayerInput,
};
use crucible_rounds::{
    console::CALL_EVENT as CONSOLE_CALL_EVENT, evacuation_countdown, evacuation_snapshot,
};
use crucible_testkit::TestServer;
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::classic_harness::{
    Inputs, body, entity_at, grid_of, join, position, start, step_until_announcement,
};

const CASE: &str = "L-69";
pub(crate) const PRESET: &str = "StationGrandEvacuation";
const GANGWAY: &str = "CrucibleGrandEvacuationGangway";
const SHUTTLE_ASSET: &str = "grand-evacuation-shuttle.yml";
pub(crate) const SEED: u64 = 69_021;
const STANDBY: Vec2 = Vec2::new(137.25, 71.0);
const BERTH: Vec2 = Vec2::new(113.25, 71.0);
const EXTRACTION: Vec2 = Vec2::new(144.25, 71.0);

fn coords(point: Vec2) -> [f32; 2] {
    [point.x, point.y]
}

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

fn pose(world: &World, entity: EntityUid) -> Vec2 {
    world.get::<Transform>(entity).unwrap().world_position()
}

fn shuttle_lights(world: &World, shuttle: EntityUid) -> [EntityUid; 2] {
    let lights = world
        .query::<(LightEmitter, Transform)>()
        .into_snapshot()
        .into_iter()
        .filter(|&entity| world.get::<Transform>(entity).unwrap().parent() == Some(shuttle))
        .collect::<Vec<_>>();
    assert_eq!(lights.len(), 2);
    [Vec2::new(2.5, 2.5), Vec2::new(5.25, 2.5)].map(|at| {
        let (light, transform) = lights
            .iter()
            .copied()
            .map(|light| (light, world.get::<Transform>(light).unwrap()))
            .find(|(_, transform)| transform.local_position() == at)
            .expect("light at the authored cabin or hull position");
        let emitter = world.get::<LightEmitter>(light).unwrap();
        assert_eq!(transform.world_position(), pose(world, shuttle) + at);
        assert!(!transform.anchored());
        assert!(!world.has::<Physics>(light) && !world.has::<Fixtures>(light));
        assert_eq!(emitter.radius(), 3.0);
        assert_eq!(emitter.intensity(), 150);
        assert!(is_emitting(world, light));
        assert!(illumination_at(world, transform.map_id(), transform.world_position()) >= 150);
        light
    })
}

#[derive(Default)]
struct Witness {
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Witness {
    fn action(
        &mut self,
        server: &TestServer,
        actor: EntityUid,
        target: EntityUid,
        operation: &str,
        details: Value,
    ) {
        let world = server.runtime().world();
        self.actions.push(json!({
            "case": CASE, "round": server.runtime().rounds().round().to_string(),
            "tick": server.tick().0, "actor": net(world, actor), "target": net(world, target),
            "operation": operation, "details": details,
        }));
    }

    fn observe(
        &mut self,
        server: &TestServer,
        actor: EntityUid,
        target: EntityUid,
        id: &str,
        details: Value,
    ) {
        let world = server.runtime().world();
        self.observations.push(json!({
            "case": CASE, "round": server.runtime().rounds().round().to_string(),
            "tick": server.tick().0, "actor": net(world, actor), "target": net(world, target),
            "id": id, "expected": "pass", "actual": "pass", "details": details,
        }));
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

fn use_control(server: &mut TestServer, inputs: &mut Inputs, seat: usize, target: EntityUid) {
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

fn call(server: &mut TestServer, inputs: &mut Inputs, seat: usize, console: EntityUid) {
    let actor = body(server, seat);
    let world = server.runtime().world();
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
                N::UInt(server.session(seat).unwrap().connection().0),
            ),
            (
                "round".into(),
                N::UInt(server.runtime().rounds().round().into()),
            ),
            ("source_tick".into(), N::UInt(server.tick().0.into())),
        ]),
    };
    bound(server, inputs, seat, InputPayload::Event(event));
}

fn step_to(server: &mut TestServer, tick: u32) {
    assert!(server.tick().0 <= tick);
    server.step(tick - server.tick().0);
}

fn contains(take: &[(String, String)], expected: &str) -> usize {
    take.iter().filter(|(_, line)| line == expected).count()
}

fn write_rows<'a>(root: &Path, name: &str, rows: impl IntoIterator<Item = &'a Value>) {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap();
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    obstruction_grid: Option<&str>,
    verify_map: impl FnOnce(&World) -> String,
) {
    let mut evidence = Witness::default();
    let block_departure = obstruction_grid.is_some();
    let captain = join(server, "Shuttle command", "Captain");
    let janitor = join(server, "Evacuating crew", "Janitor");
    start(server);
    let first_tick = server.tick().0;
    let captain_body = body(server, captain);
    let crew_body = body(server, janitor);
    let world = server.runtime().world();
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let station = grid_of(world, captain_body);
    let station_control = entity_at(world, GANGWAY, Vec2::new(111.5, 73.5));
    let shuttle_control = entity_at(world, GANGWAY, Vec2::new(1.5, 2.5));
    let shuttle = grid_of(world, shuttle_control);
    let console = entity_at(world, "ComputerComms", Vec2::new(12.5, 14.5));
    let crew_start = position(world, crew_body, station);
    let captain_start = position(world, captain_body, station);
    assert_eq!(captain_start, Vec2::new(14.5, 13.5));
    assert_eq!(crew_start, Vec2::new(105.5, 55.5));
    assert_ne!(station, shuttle);
    assert!(world.has::<MapGrid>(shuttle));
    assert_eq!(pose(world, shuttle), STANDBY);
    let lights = shuttle_lights(world, shuttle);
    let crew_kit = equipped_item(world, crew_body, "back").unwrap();
    let participants = [
        json!({"id": net(world, captain_body), "role": "Captain"}),
        json!({"id": net(world, crew_body), "role": "Janitor"}),
    ];
    let map_version = verify_map(world);

    let mut inputs = Inputs::default();
    let gangway = Vec2::new(110.5, 73.5);
    inputs.walk(
        server,
        janitor,
        station,
        &[Vec2::new(105.5, 62.5), Vec2::new(105.5, 73.5), gangway],
    );
    evidence.action(
        server,
        crew_body,
        station_control,
        "ordinary_walk_and_early_use",
        json!({
            "start": coords(crew_start), "reached": coords(gangway), "input": "Use",
        }),
    );
    use_control(server, &mut inputs, janitor, station_control);
    assert_eq!(grid_of(server.runtime().world(), crew_body), station);
    assert!(evacuation_countdown(server.runtime().world()).is_none());
    evidence.observe(
        server,
        crew_body,
        station_control,
        "gangway_closed_before_docking",
        json!({
            "station": net(server.runtime().world(), station), "shuttle_pose": coords(STANDBY),
        }),
    );

    inputs.walk(
        server,
        captain,
        station,
        &[Vec2::new(14.5, 14.5), Vec2::new(13.5, 14.5)],
    );
    use_control(server, &mut inputs, captain, console);
    evidence.action(
        server,
        captain_body,
        console,
        "standard_communications_call",
        json!({
            "start": coords(captain_start), "event": CONSOLE_CALL_EVENT,
        }),
    );
    call(server, &mut inputs, captain, console);
    let countdown = evacuation_countdown(server.runtime().world()).expect("bound Captain call");
    call(server, &mut inputs, captain, console);
    assert_eq!(
        evacuation_countdown(server.runtime().world()),
        Some(countdown)
    );
    evidence.observe(
        server,
        captain_body,
        console,
        "authorized_call_is_idempotent",
        json!({
            "requested_at": countdown.requested_at.0, "deadline": countdown.deadline.0,
        }),
    );
    server.step(10);
    let moving = pose(server.runtime().world(), shuttle);
    assert!(moving.x < STANDBY.x && moving.x > BERTH.x);
    use_control(server, &mut inputs, janitor, station_control);
    assert_eq!(grid_of(server.runtime().world(), crew_body), station);
    let dock_text = "The emergency shuttle has docked. Use the Evacuation Dock gangway.";
    let dock_notices = step_until_announcement(server, dock_text, 180);
    assert_eq!(contains(&dock_notices, dock_text), 2);
    assert_eq!(pose(server.runtime().world(), shuttle), BERTH);
    assert_eq!(shuttle_lights(server.runtime().world(), shuttle), lights);
    evidence.observe(
        server,
        crew_body,
        shuttle,
        "same_shuttle_approaches_and_docks",
        json!({
            "staging": coords(STANDBY), "en_route": coords(moving),
            "at_berth": coords(BERTH), "notices": dock_notices,
        }),
    );

    inputs.use_on(server, janitor, station_control);
    assert_eq!(grid_of(server.runtime().world(), crew_body), station);
    evidence.action(
        server,
        crew_body,
        station_control,
        "board_by_gangway",
        json!({
            "input": "Use", "at_berth": coords(BERTH), "unbound_attempt_was_denied": true,
        }),
    );
    use_control(server, &mut inputs, janitor, station_control);
    let world = server.runtime().world();
    assert_eq!(body(server, janitor), crew_body);
    assert_eq!(grid_of(world, crew_body), shuttle);
    assert_eq!(equipped_item(world, crew_body, "back"), Some(crew_kit));
    assert_eq!(grid_of(world, captain_body), station);
    let seat_at = position(world, crew_body, shuttle);
    let body_at_berth = pose(world, crew_body);
    evidence.observe(
        server,
        crew_body,
        shuttle,
        "same_body_and_kit_on_shuttle",
        json!({
            "body": net(world, crew_body), "kit": net(world, crew_kit), "local": coords(seat_at),
        }),
    );

    if let Some(barrier) = obstruction_grid {
        let world = server.runtime_mut().world_mut();
        let map = world.get::<Transform>(shuttle).unwrap().map_id();
        let parsed = ParsedMap::parse("test obstruction", barrier).unwrap();
        let obstruction = load_grid_into(world, &parsed, map).unwrap();
        set_local_position(world, obstruction.grid, Vec2::new(128.25, 71.0)).unwrap();
    }
    let departure_tick = countdown.deadline.0 - 180;
    step_to(server, departure_tick + 4);
    let departing = pose(server.runtime().world(), shuttle);
    assert!(departing.x > BERTH.x && departing.x < EXTRACTION.x);
    use_control(server, &mut inputs, janitor, shuttle_control);
    assert_eq!(grid_of(server.runtime().world(), crew_body), shuttle);
    let world = server.runtime().world();
    assert_eq!(shuttle_lights(world, shuttle), lights);
    let new_body_pose = pose(world, crew_body);
    assert!((new_body_pose - body_at_berth).approx_eq(pose(world, shuttle) - BERTH, 0.08));
    if !block_departure {
        evidence.observe(
            server,
            crew_body,
            shuttle,
            "departure_carries_crew_and_locks_gangway",
            json!({
                "departure_tick": departure_tick, "en_route": coords(departing),
                "body_at_dock": coords(body_at_berth), "body_en_route": coords(new_body_pose),
            }),
        );
    }
    step_to(server, countdown.deadline.0);
    let world = server.runtime().world();
    let final_shuttle = pose(world, shuttle);
    assert_eq!(shuttle_lights(world, shuttle), lights);
    if block_departure {
        assert!(
            final_shuttle.x < 128.25,
            "blocked grid must stop short of the route obstacle"
        );
    } else {
        assert_eq!(final_shuttle, EXTRACTION);
    }
    assert_eq!(grid_of(world, crew_body), shuttle);
    assert!(position(world, crew_body, shuttle).approx_eq(seat_at, 0.08));
    assert_eq!(
        world.get::<Vitals>(crew_body).unwrap().state(),
        VitalState::Alive
    );
    assert_eq!(equipped_item(world, crew_body, "back"), Some(crew_kit));
    let snapshot = evacuation_snapshot(world).expect("standard rounds evacuation snapshot");
    assert_eq!(snapshot.tick, countdown.deadline);
    assert_eq!(snapshot.outcomes.len(), 2);
    let evacuated = |actor| {
        snapshot
            .outcomes
            .iter()
            .find(|row| row.body == actor)
            .unwrap()
            .evacuated
    };
    assert_eq!(evacuated(crew_body), !block_departure);
    assert!(!evacuated(captain_body));
    for _ in 0..5 {
        if server.runtime().rounds().phase() == RoundPhase::PostRound {
            break;
        }
        server.step(1);
    }
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::PostRound);
    let result = server.runtime().rounds().last_summary().unwrap();
    assert_eq!(result.end_reason.source, RoundEndSource::Rule);
    let objectives = |seat| {
        result
            .objectives
            .iter()
            .find(|row| {
                row.objective == "evacuated" && row.player.as_ref() == Some(server.user(seat))
            })
            .unwrap()
            .completed
    };
    assert_eq!(objectives(janitor), !block_departure);
    assert!(!objectives(captain));

    if !block_departure {
        evidence.observe(
            server,
            crew_body,
            shuttle,
            "extraction_counts_exact_crew_in_results",
            json!({
                "arrival": coords(final_shuttle), "cutoff": countdown.deadline.0,
                "evacuated": objectives(janitor), "captain_evacuated": objectives(captain),
            }),
        );
        if let Some(root) = root {
            let digest = |name| format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
            let map_sha = digest("grand.yml");
            assert_eq!(map_version, format!("grand@{}", &map_sha[..12]));
            let fixtures = [
                (
                    SHUTTLE_ASSET,
                    "content/station/maps/grand-evacuation-shuttle.yml",
                ),
                (
                    "grand-evacuation.yml",
                    "content/station/prototypes/grand-evacuation.yml",
                ),
            ]
            .map(|(name, source)| json!({"name": name, "source": source, "sha256": digest(name)}));
            let config = json!({
                "case": CASE, "round": result.round.to_string(), "preset": PRESET, "tick_rate": 30,
                "seed": SEED.to_string(), "participants": participants, "first_tick": first_tick,
                "observed_tick": server.tick().0, "map_version": map_version,
                "map_source": "content/station/maps/grand.yml", "map_sha256": map_sha,
                "fixture_sources": fixtures,
                "conditions": [
                    "The Captain uses the mapped Communications console and remains on the station.",
                    "The original Janitor walks from the author-owned Grand spawn through the east station corridor.",
                    "Ordinary bound gangway input carries the same body and kit after the checked berth arrival.",
                    "The round uses standard Results and the completed extraction gate.",
                ],
            });
            write_rows(root, "config.json", [&config]);
            write_rows(root, "actions.jsonl", &evidence.actions);
            write_rows(root, "observations.jsonl", &evidence.observations);
        }
    }
}
