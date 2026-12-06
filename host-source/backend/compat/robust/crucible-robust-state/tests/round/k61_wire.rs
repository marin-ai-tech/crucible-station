//! Grand department radio on the live LV branch and authenticated input.

use super::common::Client;
use super::wire_fixture::*;
use crucible_comms::equipped_radio_channels;
use crucible_ecs::World;
use crucible_items::equipped_item;
use crucible_loop::{SimRng, SimTime};
use crucible_map::Transform;
use crucible_players::RolePriority;
use crucible_power_grid::{PowerRelay, VoltageStep, is_load_powered};
use serde_json::{Value, json};
use std::{io::Write, path::Path};

const CASE: &str = "K-61";
pub(super) const PRESET: &str = "StationGrandGreenshift";
pub(super) const SEED: u64 = 4101;
const NAMES: [&str; 3] = ["Case61Engineer", "Case61Atmos", "Case61Passenger"];
const JOBS: [&str; 3] = ["StationEngineer", "AtmosphericTechnician", "Passenger"];

fn check_radio(client: &Client, line: &str, delivered: bool, tag: &str) {
    if delivered {
        assert_comms_line(client, line, 16, 0, tag);
    } else {
        assert!(
            comms_lines(client, line).is_empty(),
            "unexpected delivery: {line}"
        );
    }
}

pub(super) fn run(stand: &mut Stand, root: &Path, map_witness: impl FnOnce(&World) -> Value) {
    let [mut a, mut b, mut c] = NAMES.map(|name| stand.join(name));
    let mut clients = [&mut a, &mut b, &mut c];
    let users = NAMES.map(|name| stand.user(name));
    let setup_tick = tick(stand);
    for i in 0..NAMES.len() {
        crucible_roles::set_preferences(
            stand.runtime.world_mut(),
            &users[i],
            [(JOBS[i].to_owned(), RolePriority::High)].into(),
        );
        command(clients[i], "toggleready True");
    }
    assert!(stand.run_until(&mut clients, |state, _| {
        users
            .iter()
            .all(|user| state.runtime.rounds().is_ready(user))
    }));
    let ready_tick = tick(stand);
    start_round(stand, &mut clients);
    assert!(stand.run_until(&mut clients, |_, clients| {
        clients
            .iter()
            .all(|client| has_event(client, "TickerJoinGameEvent"))
    }));
    let bodies = NAMES.map(|name| stand.entity_of(name).unwrap());
    let world = stand.runtime.world();
    let actors = bodies.map(|body| world.net_entity(body).unwrap());
    let round = stand.runtime.rounds().round();
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let relay = world
        .entities()
        .into_iter()
        .find(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype())
                == Some("CrucibleEngineeringRepeater")
        })
        .unwrap();
    let relay_net = world.net_entity(relay).unwrap();
    let relay_transform = world.get::<Transform>(relay).unwrap();
    let relay_grid = relay_transform.grid_uid().unwrap();
    let relay_position = relay_transform.local_position();
    let feeder = world
        .query::<(PowerRelay, Transform)>()
        .into_snapshot()
        .into_iter()
        .find(|&entity| {
            let transform = world.get::<Transform>(entity).unwrap();
            world.get::<PowerRelay>(entity).unwrap().step == VoltageStep::MediumToLow
                && transform.grid_uid() == Some(relay_grid)
                && transform.local_position() == relay_position
        })
        .expect("LV feeder on the engineering repeater tile");
    let feeder_net = world.net_entity(feeder).unwrap();
    let map = map_witness(world);
    let tick_rate = world.resource::<SimTime>().unwrap().tick_rate();
    assert_eq!(world.resource::<SimRng>().unwrap().seed(), SEED);
    let character_info_tick = tick(stand);
    for (client, actor) in clients.iter_mut().zip(actors) {
        character_info_request(client, character_info_tick, actor.raw());
    }
    assert!(stand.run_until(&mut clients, |_, clients| {
        clients
            .iter()
            .all(|client| !character_info_responses(client).is_empty())
    }));
    let world = stand.runtime.world();
    let participants = [0, 1, 2].map(|i| {
        let responses = character_info_responses(clients[i]);
        let response = fields(responses.last().unwrap());
        assert_eq!(
            text(&fields(&fields(&response[1])[0])[0]).as_deref(),
            Some(JOBS[i])
        );
        assert_eq!(zigzag(&response[2]), i64::from(actors[i].raw()));
        let channels = equipped_radio_channels(world, bodies[i], "ears");
        assert_eq!(
            channels
                .iter()
                .any(|(id, tx, rx)| id == "Engineering" && *tx && *rx),
            i != 2
        );
        let headset = equipped_item(world, bodies[i], "ears").unwrap();
        json!({"id": actors[i].to_string(), "name": NAMES[i], "role": JOBS[i],
            "headset": world.net_entity(headset).unwrap().to_string(), "channels": channels})
    });
    let mut actions = Vec::new();
    let mut action = |tick, operation: &str, parameters| {
        actions.push(json!({"case": CASE, "tick": tick, "round": round, "operation": operation, "parameters": parameters}))
    };
    let mut observations = Vec::new();
    let mut check = |tick, actor: usize, id: &str, verified: &str, details| {
        observations.push(json!({
        "case": CASE, "tick": tick, "round": round.to_string(), "actor": actors[actor].to_string(), "target": relay_net.to_string(),
        "id": id, "expected": verified, "actual": verified, "details": details
    }))
    };
    action(
        setup_tick,
        "set_role_preferences_and_send_ready",
        json!({"roles": JOBS}),
    );
    action(
        ready_tick,
        "operator_starts_after_all_ready",
        json!({"ready": NAMES}),
    );
    action(
        character_info_tick,
        "read_character_info",
        json!({"actors": actors.map(|actor| actor.to_string())}),
    );
    check(
        tick(stand),
        0,
        "ordinary_grand_crew",
        "assigned_headset_keys_define_eligible_crew",
        json!(&participants),
    );

    for (closed, label, check_id, expected) in [
        (
            true,
            "K61EngineeringPowered",
            "powered_relay_delivery",
            "one_department_delivery_per_key_holder",
        ),
        (
            false,
            "K61EngineeringOutage",
            "unpowered_relay_control",
            "engineering_silent_common_still_delivers",
        ),
        (
            true,
            "K61EngineeringRestored",
            "restored_relay_delivery",
            "fresh_department_delivery_without_outage_replay",
        ),
    ] {
        let now = tick(stand);
        if label != "K61EngineeringPowered" {
            stand
                .runtime
                .world_mut()
                .get_mut::<PowerRelay>(feeder)
                .unwrap()
                .closed = closed;
            action(
                now,
                "operator_sets_engineering_feeder",
                json!({"feeder": feeder_net.to_string(), "closed": closed}),
            );
            stand.ticks(&mut clients, 3);
        }
        assert_eq!(is_load_powered(stand.runtime.world(), relay), closed);
        action(
            tick(stand),
            "engineer_sends_engineering_radio",
            json!({"line": label, "prefix": ":e"}),
        );
        command(clients[0], &format!("say :e{label}"));
        if !closed {
            action(
                tick(stand),
                "engineer_sends_common_control",
                json!({"line": "K61CommonControl", "prefix": ";"}),
            );
            command(clients[0], "say ;K61CommonControl");
        }
        let positive = if closed { label } else { "K61CommonControl" };
        assert!(stand.run_until(&mut clients, |_, clients| {
            !comms_lines(clients[1], positive).is_empty()
        }));
        stand.ticks(&mut clients, 6);
        for (i, client) in clients.iter().enumerate() {
            check_radio(client, label, closed && i != 2, r"\[Engineering\]");
            if !closed {
                check_radio(client, "K61CommonControl", true, r"\[Common\]");
            }
            if label == "K61EngineeringRestored" {
                assert!(comms_lines(client, "K61EngineeringOutage").is_empty());
            }
        }
        check(
            tick(stand),
            0,
            check_id,
            expected,
            json!({"powered": closed, "line": label,
            "deliveries": clients.iter().map(|client| comms_lines(client, label).len()).collect::<Vec<_>>()}),
        );
        if label == "K61EngineeringPowered" {
            action(
                tick(stand),
                "passenger_attempts_engineering_radio",
                json!({"line": "K61Unkeyed", "prefix": ":e"}),
            );
            command(clients[2], "say :eK61Unkeyed");
            stand.ticks(&mut clients, 8);
            assert!(
                clients
                    .iter()
                    .all(|client| comms_lines(client, "K61Unkeyed").is_empty())
            );
            check(
                tick(stand),
                2,
                "unkeyed_sender_control",
                "no_engineering_delivery_from_unkeyed_passenger",
                json!({"powered": true, "deliveries": [0, 0, 0]}),
            );
        }
    }
    let open = |name| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(name))
            .unwrap()
    };
    let record = json!({
        "case": CASE, "preset": PRESET, "seed": SEED.to_string(), "tick_rate": tick_rate, "round": round.to_string(),
        "map_sha256": map["sha256"], "map_version": map["version"], "map_entities": map["entities"], "participants": participants,
        "first_tick": observations.first().unwrap()["tick"], "observed_tick": observations.last().unwrap()["tick"],
        "conditions": ["Three authenticated virtual Lidgren peers joined via Ready and their normal jobs.",
            "The test operator flips the real engineering LV feeder after the first deliveries.",
            "Radio messages enter as the same client commands used by the configured speech adapter."]
    });
    writeln!(open("config.json"), "{record}").unwrap();
    for (name, rows) in [
        ("actions.jsonl", actions),
        ("observations.jsonl", observations),
    ] {
        let mut output = std::io::BufWriter::new(open(name));
        for row in rows {
            writeln!(output, "{row}").unwrap();
        }
        output.flush().unwrap();
    }
}
