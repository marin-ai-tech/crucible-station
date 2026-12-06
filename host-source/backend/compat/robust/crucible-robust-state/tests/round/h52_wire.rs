//! Canonical Grand H-52 receipt using two authenticated virtual Lidgren seats.

use super::common::Client;
use super::wire_fixture::*;
use crucible_access::AccessCredential;
use crucible_ecs::World;
use crucible_items::equipped_item;
use crucible_loop::RoundPhase;
use crucible_loop::{CurrentRoundPhase, SimRng, SimTime};
use crucible_map::Transform;
use crucible_players::RolePriority;
use crucible_replication::ReplicationState;
use crucible_robust_net::NetDeliveryMethod;
use crucible_schema::WireValue;
use serde_json::{Value, json};
use std::{io::Write, path::Path};

const CASE: &str = "H-52";
pub(super) const PRESET: &str = "StationGrandGreenshift";
pub(super) const SEED: u64 = 4101;
const NAMES: [&str; 2] = ["Case52Captain", "Case52Passenger"];
const JOBS: [&str; 2] = ["Captain", "Passenger"];
const ORDERED: NetDeliveryMethod = NetDeliveryMethod::ReliableOrdered;

struct Proof {
    round: u32,
    console: u32,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Proof {
    fn action(&mut self, tick: u32, operation: &str, parameters: Value) {
        self.actions
            .push(json!({"case": CASE, "round": self.round, "tick": tick,
            "operation": operation, "parameters": parameters}));
    }

    fn check(&mut self, stand: &Stand, actor: u32, id: &str, result: &str, details: Value) {
        let phase = stand
            .runtime
            .world()
            .resource::<CurrentRoundPhase>()
            .unwrap();
        assert_eq!(phase.round, self.round);
        assert_eq!(phase.phase, RoundPhase::InRound);
        self.observations.push(json!({"case": CASE, "round": self.round.to_string(),
            "tick": tick(stand), "actor": format!("n{actor}"), "target": format!("n{}", self.console),
            "id": id, "expected": result, "actual": result, "details": details}));
    }

    fn write(self, stand: &Stand, root: &Path, participants: [Value; 2], map: Value) {
        let world = stand.runtime.world();
        let config = json!({
            "case": CASE, "preset": PRESET, "seed": world.resource::<SimRng>().unwrap().seed().to_string(),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(), "round": self.round.to_string(),
            "map_sha256": map["sha256"], "map_version": map["version"], "map_entities": map["entities"],
            "participants": participants, "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "conditions": [
                "Two authenticated virtual Lidgren seats on the pinned Grand map.",
                "The harness sets two role preferences. Both seats send Ready and the test operator starts the round.",
                "Both admitted bodies move on Grand via ordinary network input.",
                "The H-52 confirm message uses the observed stock shape. Explicit negative sends are test controls.",
                "Dropdown interaction and the passenger tooltip belong to the separate stock native witness."
            ],
        });
        for (name, rows) in [
            ("actions.jsonl", self.actions),
            ("observations.jsonl", self.observations),
            ("config.json", vec![config]),
        ] {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(root.join(name))
                .unwrap();
            let mut output = std::io::BufWriter::new(file);
            for row in rows {
                writeln!(output, "{row}").unwrap();
            }
            output.flush().unwrap();
        }
    }
}

fn close_panel(client: &mut Client, now: u32, console: u32) {
    client.send(
        shuttle_message(
            "Robust.Shared.GameObjects.CloseBoundInterfaceMessage",
            now,
            console,
        ),
        ORDERED,
    );
}

fn assert_green(captain: &Client, passenger: &Client, station: u32, permitted: bool) {
    let available = permitted.then(|| String::from("Red")).into_iter().collect();
    assert_eq!(
        alert_level(captain, station),
        Some(("Green".into(), available, !permitted))
    );
    assert_eq!(
        alert_level(passenger, station),
        Some(("Green".into(), Vec::new(), true))
    );
    assert!(
        [captain, passenger]
            .iter()
            .all(|seat| comms_lines(seat, LINE).is_empty())
    );
}

fn assert_station_link(client: &Client, station: u32, grid: u32) {
    let member = last_machine_component(client, grid, net_id("StationMember")).unwrap();
    assert_eq!(zigzag(&fields(&member)[0]), i64::from(station));
    let data = last_machine_component(client, station, net_id("StationData")).unwrap();
    let WireValue::Tagged(_, set) = &fields(&data)[0] else {
        panic!("expected station grid set");
    };
    let WireValue::Tagged(_, grids) = set.as_ref() else {
        panic!("expected station grid list");
    };
    assert_eq!(
        seq(grids).iter().map(zigzag).collect::<Vec<_>>(),
        vec![i64::from(grid)]
    );
}

pub(super) fn run(stand: &mut Stand, root: &Path, witness: impl FnOnce(&World) -> Value) {
    let mut a = stand.join(NAMES[0]);
    let mut b = stand.join(NAMES[1]);
    let users = NAMES.map(|name| stand.user(name));
    let setup_tick = tick(stand);
    for (user, role) in users.iter().zip(JOBS) {
        crucible_roles::set_preferences(
            stand.runtime.world_mut(),
            user,
            [(role.to_owned(), RolePriority::High)].into(),
        );
    }
    command(&mut a, "toggleready True");
    command(&mut b, "toggleready True");
    assert!(stand.run_until(&mut [&mut a, &mut b], |state, _| {
        users
            .iter()
            .all(|user| state.runtime.rounds().is_ready(user))
    }));
    let ready_tick = tick(stand);
    start_round(stand, &mut [&mut a, &mut b]);
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, clients| {
        clients
            .iter()
            .all(|client| has_event(client, "TickerJoinGameEvent"))
    }));

    let bodies = NAMES.map(|name| stand.entity_of(name).unwrap());
    let world = stand.runtime.world();
    let round = world.resource::<CurrentRoundPhase>().unwrap().round;
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    assert_eq!(world.resource::<SimRng>().unwrap().seed(), SEED);
    let map = witness(world);
    let console_uid = world
        .entities()
        .into_iter()
        .find(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some("ComputerComms")
        })
        .unwrap();
    let pose = world.get::<Transform>(console_uid).unwrap();
    let grid_uid = pose.grid_uid().unwrap();
    let station_uid = pose.map_uid().unwrap();
    let grid = world.net_entity(grid_uid).unwrap().raw();
    let station = world.net_entity(station_uid).unwrap().raw();
    let console = world.net_entity(console_uid).unwrap().raw();
    let actors = bodies.map(|body| world.net_entity(body).unwrap().raw());
    let replica = world.resource::<ReplicationState>().unwrap().clone();
    let mut proof = Proof {
        round,
        console,
        actions: Vec::new(),
        observations: Vec::new(),
    };
    proof.action(
        setup_tick,
        "set_preferences_and_send_ready",
        json!({"roles": JOBS, "names": NAMES}),
    );
    proof.action(
        ready_tick,
        "operator_starts_after_both_ready",
        json!({"operator": true}),
    );

    let now = tick(stand);
    character_info_request(&mut a, now, actors[0]);
    character_info_request(&mut b, now, actors[1]);
    proof.action(now, "request_own_character_info", json!({"actors": actors}));
    assert!(
        stand.run_until(&mut [&mut a, &mut b], |_, clients| clients.iter().all(
            |client| {
                !character_info_responses(client).is_empty()
                    && last_machine_component(client, console, net_id("UserInterface")).is_some()
                    && last_machine_component(client, grid, net_id("StationMember")).is_some()
                    && last_machine_component(client, station, net_id("StationData")).is_some()
                    && alert_level(client, station).is_some()
            }
        ))
    );
    let world = stand.runtime.world();
    let participants = [0, 1].map(|i| {
        let client = [&a, &b][i];
        assert_station_link(client, station, grid);
        let reports = character_info_responses(client);
        let payload = fields(reports.last().unwrap());
        let role = text(&fields(&fields(&payload[1])[0])[0]).unwrap();
        assert_eq!(role, JOBS[i]);
        assert_eq!(zigzag(&payload[2]), i64::from(actors[i]));
        let card = equipped_item(world, bodies[i], "id").unwrap();
        let command_access = world.get::<AccessCredential>(card).unwrap().tags().contains("Command");
        assert_eq!(command_access, i == 0);
        json!({"id": format!("n{}", actors[i]), "name": NAMES[i], "role": role,
            "credential": world.net_entity(card).unwrap().to_string(), "command_access": command_access})
    });
    assert_green(&a, &b, station, false);

    let passenger_walk = approach(stand, &mut b, &mut a, bodies[1]);
    proof.action(
        passenger_walk["down_tick"].as_u64().unwrap() as u32,
        "passenger_walks_to_computer",
        passenger_walk,
    );
    let captain_walk = approach(stand, &mut a, &mut b, bodies[0]);
    proof.action(
        captain_walk["down_tick"].as_u64().unwrap() as u32,
        "captain_walks_to_computer",
        captain_walk,
    );
    let world = stand.runtime.world();
    let target = world.get::<Transform>(console_uid).unwrap();
    let distances = bodies.map(|body| {
        let pose = world.get::<Transform>(body).unwrap();
        assert_eq!(pose.grid_uid(), Some(grid_uid));
        assert_eq!(pose.map_uid(), Some(station_uid));
        let distance = (pose.world_position() - target.world_position()).length();
        assert!(distance <= 2.0, "outside console use range: {distance}");
        distance
    });
    proof.check(
        stand,
        actors[0],
        "ordinary_crew_at_grand_computer",
        "same_mapped_console_and_station_grid",
        json!({"participants": participants, "console": console, "station": station, "grid": grid,
            "distances": distances, "initial_alert": alert_level(&a, station)}),
    );

    let now = tick(stand);
    a.send(alert_confirmation(now, console, "Red"), ORDERED);
    proof.action(
        now,
        "unbound_captain_confirm_control",
        json!({"actor": actors[0], "console": console}),
    );
    stand.ticks(&mut [&mut a, &mut b], 5);
    assert_green(&a, &b, station, false);

    let now = tick(stand);
    send_move(stand, &mut b, 3, "Use", true, console);
    proof.action(
        now,
        "passenger_uses_same_console",
        json!({"actor": actors[1], "console": console, "sequence": 3}),
    );
    assert!(
        stand.run_until(&mut [&mut a, &mut b], |_, clients| last_input(clients[1])
            == 3)
    );
    assert!(evacuation_ui(&b, console).is_none());
    assert_green(&a, &b, station, false);
    let now = tick(stand);
    send_move(stand, &mut a, 3, "Use", true, console);
    proof.action(
        now,
        "captain_uses_same_console",
        json!({"actor": actors[0], "console": console, "sequence": 3}),
    );
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, clients| {
        last_input(clients[0]) == 3
            && evacuation_ui(clients[0], console).is_some()
            && alert_level(clients[0], station) == Some(("Green".into(), vec!["Red".into()], false))
    }));
    assert_green(&a, &b, station, true);
    proof.check(stand, actors[0], "green_and_scoped_window", "passenger_denied_and_captain_offered_only_red",
        json!({"captain_ack": last_input(&a), "passenger_ack": last_input(&b), "passenger_window": evacuation_ui(&b, console).is_some(),
            "captain_alert": alert_level(&a, station), "passenger_alert": alert_level(&b, station)}));

    let now = tick(stand);
    let due = now + 40;
    b.send(alert_confirmation(now, console, "Red"), ORDERED);
    a.send(alert_confirmation(now, console, "Green"), ORDERED);
    a.send(
        alert_confirmation(now, console, "Red"),
        NetDeliveryMethod::Unreliable,
    );
    close_panel(&mut a, now, console);
    a.send(alert_confirmation(due, console, "Red"), ORDERED);
    proof.action(
        now,
        "send_negative_confirmations_then_close",
        json!({"passenger_level": "Red", "captain_wrong_level": "Green",
        "captain_wrong_delivery": "Unreliable", "previous_window_due": due}),
    );
    assert!(
        stand.run_until_by(&mut [&mut a, &mut b], Stand::pump_only, |_, _| {
            replica.lock().inputs().pending(&users[0]) == 2
        })
    );
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, clients| {
        evacuation_ui(clients[0], console).is_none()
    }));
    let now = tick(stand);
    send_move(stand, &mut a, 4, "Use", true, console);
    proof.action(
        now,
        "captain_reopens_before_old_input_due",
        json!({"actor": actors[0], "console": console, "sequence": 4}),
    );
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, clients| {
        last_input(clients[0]) == 4 && evacuation_ui(clients[0], console).is_some()
    }));
    let reopened = tick(stand);
    assert!(reopened < due);
    assert!(stand.run_until(&mut [&mut a, &mut b], |state, _| tick(state) > due));
    assert_green(&a, &b, station, true);
    proof.check(stand, actors[0], "invalid_confirmations_leave_green", "unbound_foreign_wrong_level_and_stale_requests_do_not_declare",
        json!({"reopened": reopened, "old_window_due": due, "captain_alert": alert_level(&a, station),
            "passenger_alert": alert_level(&b, station), "deliveries": [comms_lines(&a, LINE).len(), comms_lines(&b, LINE).len()]}));

    let now = tick(stand);
    a.send_with_transport_repeat(alert_confirmation(now, console, "Red"));
    proof.action(
        now,
        "captain_confirms_red_with_same_transport_repeat",
        json!({"actor": actors[0], "console": console,
        "root": 221, "inner": 2603, "level": "Red", "delivery": "ReliableOrdered"}),
    );
    let red =
        |client: &Client| alert_level(client, station) == Some(("Red".into(), Vec::new(), true));
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, clients| {
        clients
            .iter()
            .all(|seat| red(seat) && comms_lines(seat, LINE).len() == 1)
    }));
    let channels = [&a, &b].map(|seat| {
        assert_comms_line(seat, LINE, 16, 0, LINE);
        number(&fields(&comms_lines(seat, LINE)[0])[2])
    });
    assert!(crucible_rounds::evacuation_countdown(stand.runtime.world()).is_none());
    proof.check(stand, actors[0], "red_confirmation_publishes_once", "both_crew_receive_red_and_one_station_announcement",
        json!({"recipients": actors, "station": station, "captain_alert": alert_level(&a, station), "passenger_alert": alert_level(&b, station),
            "channels": channels, "deliveries": [comms_lines(&a, LINE).len(), comms_lines(&b, LINE).len()], "message": LINE}));

    let now = tick(stand);
    close_panel(&mut a, now, console);
    proof.action(
        now,
        "captain_closes_red_window",
        json!({"actor": actors[0], "console": console}),
    );
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, clients| {
        evacuation_ui(clients[0], console).is_none()
    }));
    let now = tick(stand);
    send_move(stand, &mut a, 5, "Use", true, console);
    proof.action(
        now,
        "captain_reopens_same_red_console",
        json!({"actor": actors[0], "console": console, "sequence": 5}),
    );
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, clients| {
        last_input(clients[0]) == 5
            && evacuation_ui(clients[0], console).is_some()
            && clients.iter().all(|seat| red(seat))
    }));
    let now = tick(stand);
    a.send(alert_confirmation(now, console, "Red"), ORDERED);
    b.send(alert_confirmation(now, console, "Red"), ORDERED);
    proof.action(
        now,
        "send_logical_red_replay_and_foreign_confirmation",
        json!({"actors": actors, "console": console, "level": "Red"}),
    );
    stand.ticks(&mut [&mut a, &mut b], 5);
    let counts = [&a, &b].map(|seat| {
        assert!(red(seat));
        comms_lines(seat, LINE).len()
    });
    assert_eq!(counts, [1, 1]);
    assert!(crucible_rounds::evacuation_countdown(stand.runtime.world()).is_none());
    proof.check(stand, actors[0], "reopened_red_is_locked", "red_preserved_and_replayed_confirmations_do_not_republish",
        json!({"captain_ack": last_input(&a), "captain_alert": alert_level(&a, station),
            "passenger_alert": alert_level(&b, station), "deliveries": counts, "evacuation_countdown": false}));
    proof.write(stand, root, participants, map);
}
