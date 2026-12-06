//! Scheduled breaker loss and ordinary engineering restoration.

use std::{collections::BTreeMap, io::Write, path::Path};

use crucible_ecs::{EntityUid, World};
use crucible_interaction::active_hand_item;
use crucible_light::{ExternalLightPower, LightState};
use crucible_loop::{SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_power_grid::{PowerGridState, PowerLoad, PowerRelay};
use crucible_replication::ButtonState;
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::grand_power_inputs::{
    IssuedInput, command, complete_service, evidence_file, net, position, walk_to,
};
use super::map_witness::MapWitness;

const CASE: &str = "C-19";
pub(crate) const PRESET: &str = "StationGrandExtended";
pub(crate) const SEED: u64 = 4119;

fn check_lighting(world: &World, mut expected: impl FnMut(EntityUid) -> bool) {
    let power = world.resource::<PowerGridState>().unwrap();
    assert_eq!(power.tick(), world.current_tick());
    let mut lights = world.query::<(ExternalLightPower, LightState)>();
    let mut seen = 0;
    while let Some(light) = lights.next(world) {
        assert!(world.has::<PowerLoad>(light));
        assert_eq!(
            world.get::<LightState>(light).unwrap().enabled(),
            expected(light)
        );
        seen += 1;
    }
    assert!(seen >= 267, "loaded only {seen} mapped lamps");
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence: Option<&Path>,
    witness: impl FnOnce(&World) -> MapWitness,
) {
    let preset = PRESET;
    let engineer = server.join_lobby("extended-power-engineer").unwrap();
    let user = server.user(engineer).clone();
    let lobby_tick = server.tick().0;
    crucible_roles::set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([("StationEngineer".to_owned(), RolePriority::High)]),
    );
    server.set_ready(engineer, true);
    for index in 1..15 {
        let seat = server
            .join_lobby(&format!("extended-power-passenger-{index}"))
            .unwrap();
        server.set_ready(seat, true);
    }
    server.step(2);
    assert_eq!(server.runtime().rounds().participants().len(), 15);
    assert_eq!(
        crucible_rounds::active_preset(server.runtime().world()),
        Some(preset)
    );
    let actor = server.session(engineer).unwrap().entity().unwrap();
    let round = server.runtime().rounds().round().to_string();
    let first_tick = server.tick().0;
    let world = server.runtime().world();
    let panel = world
        .query::<(PowerRelay, Transform)>()
        .into_snapshot()
        .into_iter()
        .find(|&uid| position(world, uid) == Vec2::new(12.5, 27.5))
        .unwrap();
    let screwdriver = world
        .entities()
        .into_iter()
        .find(|&uid| {
            world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Screwdriver")
                && position(world, uid) == Vec2::new(16.5, 30.5)
        })
        .unwrap();
    assert!(world.get::<PowerRelay>(panel).unwrap().closed);
    check_lighting(world, |_| true);

    let actor_net = net(world, actor);
    let panel_net = net(world, panel);
    let tool_net = net(world, screwdriver);
    let participants: Vec<_> = server.runtime().rounds().participants().iter().map(|entry| {
        json!({ "id": net(world, entry.entity.unwrap()), "name": entry.player.as_str(), "role": entry.role })
    }).collect();
    let role = participants
        .iter()
        .find(|entry| entry["id"] == actor_net)
        .unwrap();
    assert_eq!(role["role"], "StationEngineer");
    let mut actions: Vec<_> = participants
        .iter()
        .map(|participant| {
            json!({
                "case": CASE, "round": round, "tick": lobby_tick, "operation": "join_and_ready",
                "parameters": participant,
            })
        })
        .collect();
    let mut observations = Vec::new();
    let mut observe = |tick: u32, id: &str, result: &str, details: Value| {
        observations.push(json!({
            "case": CASE, "round": round, "tick": tick, "id": id,
            "actual": result, "expected": result, "actor": actor_net,
            "target": panel_net, "details": details,
        }));
    };
    observe(
        first_tick,
        "eligible_engineer_admission",
        "StationEngineer@15",
        json!({
            "admitted": participants.len(), "role": role["role"], "initial_relay_closed": true,
        }),
    );

    actions.push(json!({
        "case": CASE, "round": round, "tick": first_tick, "operation": "wait_for_regular_round_rule",
        "parameters": {"preset": preset, "event": "BreakerFlip", "scheduled_round_tick": 1800},
    }));
    server.step(1700);
    let last_powered_tick = server.tick().0;
    assert!(
        server
            .runtime()
            .world()
            .get::<PowerRelay>(panel)
            .unwrap()
            .closed
    );
    server.step(110);
    let world = server.runtime().world();
    assert!(!world.get::<PowerRelay>(panel).unwrap().closed);
    check_lighting(world, |light| {
        !(22.0..36.0).contains(&position(world, light).y)
    });
    observe(
        server.tick().0,
        "scheduled_breaker_loss",
        "engineering_lights_off",
        json!({
            "event": "BreakerFlip", "last_powered_tick": last_powered_tick,
            "relay_closed": false, "other_sectors_powered": true,
        }),
    );

    let mut sequence = 0;
    let mut record_input =
        |input: IssuedInput, operation: &str, state: &str, target: Option<&str>| {
            actions.push(json!({
                "case": CASE, "round": round, "tick": input.client_tick, "operation": operation,
                "parameters": {"actor": actor_net, "sequence": input.sequence, "state": state,
                               "target": target, "bound": true},
            }));
        };
    type MoveStep = (&'static str, fn(Vec2) -> bool);
    let approach_tool: [MoveStep; 2] = [(MOVE_UP, |p| p.y >= 30.2), (MOVE_RIGHT, |p| p.x >= 15.8)];
    for (direction, reached) in approach_tool {
        let [down, up] = walk_to(server, engineer, actor, &mut sequence, direction, reached);
        record_input(down, direction, "down", None);
        record_input(up, direction, "up", None);
    }
    let pickup = command(
        server,
        engineer,
        &mut sequence,
        "Use",
        ButtonState::Down,
        Some(screwdriver),
    );
    record_input(pickup, "Use", "down", Some(&tool_net));
    assert_eq!(
        active_hand_item(server.runtime().world(), actor),
        Ok(Some(screwdriver))
    );
    let approach_panel: [MoveStep; 2] =
        [(MOVE_LEFT, |p| p.x <= 13.2), (MOVE_DOWN, |p| p.y <= 27.7)];
    for (direction, reached) in approach_panel {
        let [down, up] = walk_to(server, engineer, actor, &mut sequence, direction, reached);
        record_input(down, direction, "down", None);
        record_input(up, direction, "up", None);
    }
    let cover = command(
        server,
        engineer,
        &mut sequence,
        "Use",
        ButtonState::Down,
        Some(panel),
    );
    record_input(cover, "Use", "down", Some(&panel_net));
    complete_service(server, actor, panel);
    observe(
        server.tick().0,
        "engineer_panel_service",
        "mapped_panel_serviced",
        json!({
            "tool": tool_net, "ordinary_service_completed": true,
        }),
    );
    let drop_tool = command(
        server,
        engineer,
        &mut sequence,
        "Drop",
        ButtonState::Down,
        None,
    );
    record_input(drop_tool, "Drop", "down", None);
    assert_eq!(active_hand_item(server.runtime().world(), actor), Ok(None));
    let close_breaker = command(
        server,
        engineer,
        &mut sequence,
        "Use",
        ButtonState::Down,
        Some(panel),
    );
    record_input(close_breaker, "Use", "down", Some(&panel_net));
    complete_service(server, actor, panel);
    assert!(
        server
            .runtime()
            .world()
            .get::<PowerRelay>(panel)
            .unwrap()
            .closed
    );
    server.step(1);
    check_lighting(server.runtime().world(), |_| true);
    observe(
        server.tick().0,
        "engineering_lighting_restored",
        "engineering_lights_on",
        json!({
            "relay_closed": true, "same_panel": panel_net, "other_sectors_powered": true,
        }),
    );

    if let Some(root) = evidence {
        let world = server.runtime().world();
        let map = witness(world);
        let source_name = "grand-round.yml";
        let source = std::fs::read(root.join(source_name)).unwrap();
        let round_sources = [json!({
            "name": source_name,
            "source": "content/station/prototypes/grand-round.yml",
            "sha256": format!("{:x}", Sha256::digest(source)),
        })];
        let configuration = json!({
            "case": CASE, "preset": preset, "map_sha256": map.sha256, "map_version": map.version,
            "map_source": "content/station/maps/grand.yml", "round_sources": round_sources,
            "map_entities": map.entities, "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "seed": world.resource::<SimRng>().unwrap().seed().to_string(), "round": round,
            "first_action_tick": lobby_tick, "first_tick": first_tick, "observed_tick": server.tick().0,
            "participants": participants, "panel": panel_net,
            "lobby_seconds": 0, "breaker_after_round_ticks": 1800,
            "conditions": ["15 virtual clients admitted by Ready on authored Grand Extended",
                "normal BreakerFlip rule at 1800 round ticks, no external trigger",
                "ordinary bound movement, screwdriver service and breaker reset"],
        });
        writeln!(evidence_file(root, "config.json"), "{configuration}").unwrap();
        let mut file = evidence_file(root, "actions.jsonl");
        for action in actions {
            writeln!(file, "{action}").unwrap();
        }
        let mut file = evidence_file(root, "observations.jsonl");
        for observation in observations {
            writeln!(file, "{observation}").unwrap();
        }
    }
}
