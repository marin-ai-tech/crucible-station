//! Canonical Grand K-62 receipt over the author-owned Robust adapter and two virtual seats.

use super::common::Client;
use super::wire_fixture::*;
use crucible_access::AccessCredential;
use crucible_ecs::World;
use crucible_items::equipped_item;
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimRng, SimTime};
use crucible_map::Transform;
use crucible_players::RolePriority;
use crucible_replication::ReplicationState;
use crucible_robust_net::NetDeliveryMethod;
use serde_json::{Value, json};
use std::{io::Write, path::Path};

const CASE: &str = "K-62";
pub(super) const PRESET: &str = "StationGrandGreenshift";
pub(super) const SEED: u64 = 4101;
const COOLDOWN: u32 = 300;
const NAMES: [&str; 2] = ["Case62Captain", "Case62Passenger"];
const JOBS: [&str; 2] = ["Captain", "Passenger"];
const LINE: &str = "K62 Grand crew muster";
const FOREIGN: &str = "K62 passenger denied";
const STALE: &str = "K62 retired window";
const UNRELIABLE: &str = "K62 wrong delivery";
const DUPLICATE: &str = "K62 second logical submission";
const ORDERED: NetDeliveryMethod = NetDeliveryMethod::ReliableOrdered;

struct Proof {
    round: u32,
    target: String,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Proof {
    fn action(&mut self, tick: u32, operation: &str, parameters: Value) {
        self.actions
            .push(json!({"case": CASE, "tick": tick, "round": self.round,
            "operation": operation, "parameters": parameters}));
    }

    fn check(&mut self, tick: u32, actor: u32, id: &str, verified: &str, details: Value) {
        self.observations.push(
            json!({"case": CASE, "tick": tick, "round": self.round.to_string(),
            "actor": format!("n{actor}"), "target": self.target, "id": id,
            "expected": verified, "actual": verified, "details": details}),
        );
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
                "Two authenticated virtual Lidgren sessions and the exact server adapter on the pinned Grand map.",
                "The scenario seeds role preferences before ordinary Ready and requests one round start as test operator.",
                "Both bodies move into console range with normal network input; no position is assigned by the harness.",
                "The radio and Call packets use the observed bound console shape. Injected negative packets are recorded as controls.",
                "Both occupants stay on Grand through the countdown. The stock graphical witness is a separate attempt."
            ],
        });
        let file = |name| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(root.join(name))
                .unwrap()
        };
        for (name, rows) in [
            ("actions.jsonl", self.actions),
            ("observations.jsonl", self.observations),
        ] {
            let mut output = std::io::BufWriter::new(file(name));
            for row in rows {
                writeln!(output, "{row}").unwrap();
            }
            output.flush().unwrap();
        }
        writeln!(file("config.json"), "{config}").unwrap();
    }
}

fn console_flags(client: &Client, console: u32) -> Option<[u64; 4]> {
    evacuation_ui(client, console).map(|ui| std::array::from_fn(|i| number(&fields(&ui)[i])))
}

pub(super) fn run(
    stand: &mut Stand,
    root: Option<&Path>,
    map_witness: impl FnOnce(&World) -> Value,
) {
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
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, c| {
        c.iter()
            .all(|client| has_event(client, "TickerJoinGameEvent"))
    }));
    let bodies = NAMES.map(|name| stand.entity_of(name).unwrap());
    let world = stand.runtime.world();
    let phase = world.resource::<CurrentRoundPhase>().unwrap();
    let round = phase.round;
    assert_eq!(phase.phase, RoundPhase::InRound);
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    assert_eq!(world.resource::<SimRng>().unwrap().seed(), SEED);
    let map = map_witness(world);
    let console_body = world
        .entities()
        .into_iter()
        .find(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some("ComputerComms")
        })
        .unwrap();
    let console = world.net_entity(console_body).unwrap().raw();
    let flags = |client: &Client| console_flags(client, console);
    let replica = world.resource::<ReplicationState>().unwrap().clone();
    let actors = bodies.map(|body| world.net_entity(body).unwrap().raw());
    let mut proof = Proof {
        round,
        target: format!("n{console}"),
        actions: Vec::new(),
        observations: Vec::new(),
    };
    proof.action(
        setup_tick,
        "prepare_preferences_and_send_ready",
        json!({"roles": JOBS, "names": NAMES}),
    );
    proof.action(
        ready_tick,
        "request_round_start_after_two_ready_acknowledgements",
        json!({"operator": true}),
    );

    let now = tick(stand);
    character_info_request(&mut a, now, actors[0]);
    character_info_request(&mut b, now, actors[1]);
    proof.action(now, "request_own_character_info", json!({"actors": actors}));
    assert!(
        stand.run_until(&mut [&mut a, &mut b], |_, c| c
            .iter()
            .all(|client| !character_info_responses(client).is_empty()
                && last_machine_component(client, console, net_id("UserInterface"))
                    .is_some()))
    );
    let world = stand.runtime.world();
    let participants = [0, 1].map(|i| {
        let client = [&a, &b][i];
        let responses = character_info_responses(client);
        let response = fields(responses.last().unwrap());
        let role = text(&fields(&fields(&response[1])[0])[0]);
        assert_eq!(role.as_deref(), Some(JOBS[i]));
        assert_eq!(zigzag(&response[2]), i64::from(actors[i]));
        let card = equipped_item(world, bodies[i], "id").unwrap();
        let access = world.get::<AccessCredential>(card).unwrap();
        assert_eq!(access.tags().contains("Command"), i == 0);
        json!({"id": format!("n{}", actors[i]), "name": NAMES[i], "role": JOBS[i],
            "credential": world.net_entity(card).unwrap().to_string(), "command_access": access.tags().contains("Command")})
    });
    proof.check(
        tick(stand),
        actors[0],
        "ordinary_grand_crew",
        "captain_and_passenger_admitted_with_worn_credentials",
        json!(participants),
    );

    let b_move = approach(stand, &mut b, &mut a, bodies[1]);
    proof.action(
        b_move["down_tick"].as_u64().unwrap() as u32,
        "passenger_walks_to_console",
        b_move,
    );
    let a_move = approach(stand, &mut a, &mut b, bodies[0]);
    proof.action(
        a_move["down_tick"].as_u64().unwrap() as u32,
        "captain_walks_to_console",
        a_move,
    );
    let world = stand.runtime.world();
    let target = world.get::<Transform>(console_body).unwrap();
    let distances = bodies.map(|body| {
        let position = world.get::<Transform>(body).unwrap();
        assert_eq!(position.parent(), target.parent());
        let distance = (position.world_position() - target.world_position()).length();
        assert!(
            distance <= 2.0,
            "body too far from the mapped console: {distance}"
        );
        distance
    });

    let now = tick(stand);
    send_move(stand, &mut b, 3, "Use", true, console);
    b.send(console_announcement(now, console, FOREIGN), ORDERED);
    proof.action(
        now,
        "passenger_targeted_use_and_negative_submit",
        json!({"actor": actors[1], "console": console, "use_sequence": 3, "submit": FOREIGN}),
    );
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, c| last_input(c[1]) == 3));
    stand.ticks(&mut [&mut a, &mut b], 5);
    assert!(
        flags(&b).is_none()
            && [&a, &b]
                .iter()
                .all(|client| comms_lines(client, FOREIGN).is_empty())
    );
    assert!(crucible_rounds::evacuation_countdown(stand.runtime.world()).is_none());
    proof.check(tick(stand), actors[1], "in_range_passenger_denied", "acknowledged_use_without_window_or_delivery", json!({"ack": last_input(&b), "distance": distances[1], "window": flags(&b), "deliveries": 0}));

    proof.action(tick(stand), "captain_targeted_use", json!({"actor": actors[0], "console": console, "use_sequence": 3, "distance": distances[0]}));
    send_move(stand, &mut a, 3, "Use", true, console);
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, c| flags(c[0])
        == Some([1, 0, 1, 0])));
    let long = "x".repeat(513);
    let now = tick(stand);
    let due = now + 40;
    a.send(console_announcement(now, console, &long), ORDERED);
    a.send(
        console_announcement(now, console, UNRELIABLE),
        NetDeliveryMethod::Unreliable,
    );
    a.send(
        shuttle_message(
            "Robust.Shared.GameObjects.CloseBoundInterfaceMessage",
            now,
            console,
        ),
        ORDERED,
    );
    a.send(console_announcement(due, console, STALE), ORDERED);
    proof.action(now, "send_invalid_requests_close_and_queue_old_window_request", json!({"actor": actors[0], "console": console, "oversize_bytes": long.len(), "wrong_channel_text": UNRELIABLE, "old_window_text": STALE, "old_window_due": due}));
    assert!(
        stand.run_until_by(&mut [&mut a, &mut b], Stand::pump_only, |_, _| replica
            .lock()
            .inputs()
            .pending(&users[0])
            == 2)
    );
    assert!(stand.run_until(&mut [&mut a, &mut b], |_, c| flags(c[0]).is_none()));
    proof.action(
        tick(stand),
        "reopen_console_before_old_request_executes",
        json!({"actor": actors[0], "console": console, "use_sequence": 4}),
    );
    send_move(stand, &mut a, 4, "Use", true, console);
    assert!(
        stand.run_until(&mut [&mut a, &mut b], |_, c| last_input(c[0]) == 4
            && flags(c[0]) == Some([1, 0, 1, 0]))
    );
    assert!(tick(stand) < due);
    assert!(stand.run_until(&mut [&mut a, &mut b], |state, _| tick(state) > due));
    let denied = [FOREIGN, STALE, UNRELIABLE, long.as_str(), DUPLICATE];
    assert!([&a, &b].iter().all(|client| {
        denied
            .iter()
            .all(|text| comms_lines(client, text).is_empty())
    }));
    assert_eq!(flags(&a), Some([1, 0, 1, 0]));
    assert!(crucible_rounds::evacuation_countdown(stand.runtime.world()).is_none());
    proof.check(
        tick(stand),
        actors[0],
        "stale_and_invalid_submissions",
        "no_delivery_or_countdown_permission_preserved",
        json!({"old_window_due": due, "flags": flags(&a), "observed_rejected_deliveries": 0}),
    );

    let now = tick(stand);
    a.send_with_transport_repeat(console_announcement(now, console, LINE));
    a.send(console_announcement(now, console, DUPLICATE), ORDERED);
    proof.action(
        now,
        "send_captain_radio_with_transport_repeat_and_logical_duplicate",
        json!({"actor": actors[0], "console": console, "text": LINE, "duplicate": DUPLICATE}),
    );
    assert!(
        stand.run_until_by(&mut [&mut a, &mut b], Stand::pump_only, |_, _| replica
            .lock()
            .inputs()
            .pending(&users[0])
            == 2)
    );
    stand.step();
    let published = tick(stand);
    assert!(
        stand.run_until_by(&mut [&mut a, &mut b], Stand::pump_only, |_, c| flags(c[0])
            == Some([0, 0, 1, 0])
            && c.iter().all(|client| comms_lines(client, LINE).len() == 1))
    );
    let messages = [&a, &b].map(|client| {
        assert_comms_line(client, LINE, 16, i64::from(console), "Sent by Case62Captain (Captain)");
        let lines = comms_lines(client, LINE);
        let wire = fields(&lines[0]);
        json!({"channel": number(&wire[2]), "sender": zigzag(&wire[6]), "text": text(&wire[4]), "wrapped": text(&wire[8])})
    });
    assert!(crucible_rounds::evacuation_countdown(stand.runtime.world()).is_none());
    proof.check(
        published,
        actors[0],
        "captain_announces_once",
        "two_attributed_radio_deliveries_from_bound_console",
        json!({"recipients": actors, "messages": messages, "flags_after": flags(&a)}),
    );

    let now = tick(stand);
    a.send(shuttle_call(now, console), ORDERED);
    proof.action(
        now,
        "captain_calls_evacuation",
        json!({"actor": actors[0], "console": console}),
    );
    assert!(stand.run_until(&mut [&mut a, &mut b], |state, c| {
        crucible_rounds::evacuation_countdown(state.runtime.world()).is_some()
            && flags(c[0]) == Some([0, 0, 0, 1])
    }));
    let countdown = crucible_rounds::evacuation_countdown(stand.runtime.world()).unwrap();
    assert_eq!(countdown.round, round);
    assert!(countdown.deadline.0 > published + COOLDOWN);
    let hub = stand
        .runtime
        .world()
        .net_entity(countdown.hub)
        .unwrap()
        .to_string();
    proof.check(tick(stand), actors[0], "same_console_call", "same_round_authoritative_countdown", json!({"deadline": countdown.deadline.0, "countdown_round": countdown.round, "hub": hub, "flags": flags(&a)}));

    let now = tick(stand);
    b.send(console_announcement(now, console, FOREIGN), ORDERED);
    a.send(console_announcement(now, console, DUPLICATE), ORDERED);
    proof.action(
        now,
        "negative_submissions_during_countdown",
        json!({"actors": actors, "console": console, "deadline_before": countdown.deadline.0}),
    );
    assert!(
        stand.run_until(&mut [&mut a, &mut b], |state, _| tick(state)
            == published + COOLDOWN - 1)
    );
    assert_eq!(flags(&a), Some([0, 0, 0, 1]));
    stand.step();
    assert_eq!(tick(stand), published + COOLDOWN);
    assert!(
        stand.run_until_by(&mut [&mut a, &mut b], Stand::pump_only, |_, c| flags(c[0])
            == Some([1, 0, 0, 1]))
    );
    assert_eq!(
        crucible_rounds::evacuation_countdown(stand.runtime.world()),
        Some(countdown)
    );
    for client in [&a, &b] {
        assert_eq!(comms_lines(client, LINE).len(), 1);
        for text in denied {
            assert!(comms_lines(client, text).is_empty());
        }
    }
    proof.check(tick(stand), actors[0], "rejections_preserve_deadline_and_cooldown", "deadline_unchanged_permission_returns_on_time", json!({"deadline": countdown.deadline.0, "reopened_after_ticks": tick(stand) - published, "flags": flags(&a), "rejected_deliveries": 0}));

    proof.action(
        tick(stand),
        "wait_for_authoritative_deadline",
        json!({"deadline": countdown.deadline.0}),
    );
    let remaining = countdown.deadline.0 - tick(stand);
    stand.ticks(&mut [&mut a, &mut b], remaining + 2);
    assert!(
        stand.run_until_by(&mut [&mut a, &mut b], Stand::pump_only, |_, c| c
            .iter()
            .all(|client| has_event(client, "RoundEndMessageEvent")))
    );
    let results = latest_event(&a, "RoundEndMessageEvent").unwrap();
    assert_eq!(
        latest_event(&b, "RoundEndMessageEvent"),
        Some(results.clone())
    );
    let summary = fields(&results);
    assert_eq!(zigzag(&summary[5]), i64::from(round));
    assert_eq!(zigzag(&summary[2]), 2);
    let outcome = text(&summary[4]).unwrap();
    for name in NAMES {
        assert!(outcome.contains(&format!("{name} stayed behind.")));
    }
    proof.check(tick(stand), actors[0], "paired_same_round_results", "both_receive_matching_results_after_deadline", json!({"deadline": countdown.deadline.0, "reported_round": round, "recipients": actors, "outcomes": outcome}));
    if let Some(root) = root {
        proof.write(stand, root, participants, map);
    }
}
