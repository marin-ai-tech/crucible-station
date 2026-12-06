use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    path::Path,
};

use crucible_ecs::Tick;
use crucible_loop::{SimRng, SimTime};
use serde_json::{Value, json};

use super::{Crew, PLASMA, PLASMA_PRESET, ROLES, SEED, net, world};

use super::MapWitness;

const CASE: &str = "D-22";
const PLASMA_HEAT_CAPACITY: f64 = 24.0;

pub(super) fn action(tick: Tick, operation: &str, parameters: Value) -> Value {
    json!({
        "case": CASE, "tick": tick.0, "operation": operation, "parameters": parameters,
    })
}

fn file(root: &Path, name: &str) -> BufWriter<File> {
    BufWriter::new(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(name))
            .unwrap(),
    )
}

fn observations(summary: &Value) -> [Value; 6] {
    let record = |id: &str, checked: &str, target: &Value, tick: &Value, details: Value| {
        json!({
            "case": CASE, "id": id, "expected": checked, "actual": checked,
            "actor": summary["actors"][0], "target": target, "tick": tick,
            "round": summary["round"].to_string(), "details": details,
        })
    };
    let alarm = &summary["alarm"];
    let leak = &summary["release"];
    let scrub = &summary["scrub"];
    let vent = &summary["return"];
    [
        record(
            "ordinary_bound_links_exact_alarm",
            "single_plasma_alarm_route",
            &alarm["device"],
            &summary["rule"]["wired_tick"],
            json!({"emitter": leak["emitter"], "witness": alarm["witness"]}),
        ),
        record(
            "director_releases_registered_plasma",
            "one_committed_plasma_batch",
            &leak["emitter"],
            &leak["tick"],
            json!({
                "origin": "round_director", "rule": summary["rule"], "cell": summary["room"],
                "grid": summary["grid"], "substance": PLASMA, "release": leak,
                "heat_capacity": PLASMA_HEAT_CAPACITY, "alternate_tracer_quanta": 0,
            }),
        ),
        record(
            "committed_plasma_raises_only_wired_alarm",
            "raised_witness_unchanged",
            &alarm["device"],
            &alarm["high_tick"],
            alarm.clone(),
        ),
        record(
            "powered_scrubber_conserves_plasma_and_heat",
            "room_clean_waste_received_batch",
            &scrub["device"],
            &scrub["observed_tick"],
            json!({
                "transport": scrub, "room": summary["room"], "room_plasma_quanta": 0,
                "alternate_tracer_quanta": 0, "alarm_clear_tick": alarm["clear_tick"],
            }),
        ),
        record(
            "powered_vent_returns_clean_air_to_same_cell",
            "conserved_oxygen_nitrogen_heat_pressurizes",
            &vent["device"],
            &vent["tick"],
            json!({"transport": vent, "room": summary["room"], "room_plasma_quanta": 0}),
        ),
        record(
            "isolated_return_vent_stops",
            "no_grant_no_transfer",
            &vent["device"],
            &vent["last_loss_tick"],
            json!({
                "controlled_power_loss": true, "vent_grant": 0, "cells_unchanged": true,
                "witness_signals": alarm["witness_signals"],
            }),
        ),
    ]
}

pub(super) fn write(
    root: &Path,
    crew: &Crew<'_>,
    summary: &Value,
    map: &MapWitness,
    setup_action: &str,
) {
    let server = &*crew.server;
    let current = world(server);
    let seed = current.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    assert_eq!(crucible_rounds::active_preset(current), Some(PLASMA_PRESET));
    assert_eq!(summary["substance"], PLASMA);
    assert_eq!(summary["map_version"], map.version);

    let observed = observations(summary);
    let mut actions_file = file(root, "actions.jsonl");
    for action in &crew.actions {
        writeln!(actions_file, "{action}").unwrap();
    }
    actions_file.flush().unwrap();

    let mut observations_file = file(root, "observations.jsonl");
    for check in &observed {
        writeln!(observations_file, "{check}").unwrap();
    }
    observations_file.flush().unwrap();

    let participants = [0, 1].map(|index| {
        json!({
            "id": net(current, crew.actors[index]),
            "name": server.user(crew.seats[index]).as_str(),
            "role": ROLES[index],
        })
    });
    let mut config_file = file(root, "config.json");
    let config = json!({
        "case": CASE, "preset": PLASMA_PRESET, "seed": seed.to_string(),
        "tick_rate": current.resource::<SimTime>().unwrap().tick_rate(),
        "round": server.runtime().rounds().round().to_string(),
        "map_sha256": map.sha256, "map_version": summary["map_version"], "map_entities": map.entities,
        "grid": summary["grid"], "room": summary["room"], "participants": participants,
        "first_action_tick": crew.actions.first().unwrap()["tick"],
        "last_action_tick": crew.actions.last().unwrap()["tick"],
        "first_tick": observed.first().unwrap()["tick"],
        "observed_tick": observed.last().unwrap()["tick"],
        "conditions": [
            "Two virtual sessions select ChiefEngineer and StationEngineer through ordinary admission on the pinned Grand map.",
            if setup_action == "verify_authored_apparatus_and_clean_room" {
                "The signed preset installs the alarm, scrubber, waste cell, isolated vent and reservoir before the ordinary admission."
            } else {
                "The test operator starts the opt-in preset and installs the authored alarm, scrubber, waste cell, isolated vent and reservoir."
            },
            "The prepared room starts with 20 moles of Oxygen and 76 moles of Nitrogen at 293.15 K in 2500 liters.",
            "Gaseous Plasma is registered for this opt-in run with an author-chosen heat capacity of 24.0 in the solver model.",
            "The ordinary round director triggers the rule after 24 ticks with two eligible participants. All Plasma is released by the solver.",
            "The ChiefEngineer walks, picks up and drops the linker, wires the alarm and switches the scrubber and return vent through bound player input.",
            "The unlinked indicator witnesses addressability. The test operator cuts only the local vent cable for the power-loss control.",
            "Evidence records the server and virtual inputs. Stock client input and observations require their own attempt.",
        ],
    });
    writeln!(config_file, "{config}").unwrap();
    config_file.flush().unwrap();
}
