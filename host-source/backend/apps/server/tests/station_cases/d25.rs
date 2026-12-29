//! D-25 issues the same authenticated panic controls through either Station runtime.

use std::{io::Write, path::Path};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::{GasSample, sample};
use crucible_loop::{SimRng, SimTime};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_RIGHT, MOVE_UP};
use crucible_power_grid::{
    FixedPowerSource, is_load_powered, is_load_powered_with_fixed_feeder, vent_control::PanicAlarm,
};
use crucible_testkit::TestServer;
use serde_json::json;

use super::{
    d22::{self, Crew, ROLES, center, net, position, world},
    map_witness::MapWitness,
    station_exhaust,
};
use station_exhaust::{PRESET, RATE, Site};

#[allow(dead_code)] // read by the server build of D-25, not by every ext-station test crate
pub(crate) const SEED: u64 = d22::SEED;
const CASE: &str = "D-25";
const CIRCUIT_SUPPLY: u64 = 6;

impl Site {
    fn read(&self, server: &TestServer) -> [GasSample; 4] {
        self.cells.map(|cell| sample(world(server), cell))
    }

    fn supply_power(&self, server: &mut TestServer, selected: u64, other: u64) {
        let world = server.runtime_mut().world_mut();
        for (source, available) in [(self.feeder, selected), (self.other_feeder, other)] {
            world.get_mut::<FixedPowerSource>(source).unwrap().available = available;
        }
    }
}

fn panic_enabled(server: &TestServer, alarm: EntityUid) -> bool {
    world(server).get::<PanicAlarm>(alarm).unwrap().panic()
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence: Option<&Path>,
    map: impl FnOnce(&World) -> MapWitness,
) {
    let mut crew = Crew::admit(server, PRESET);
    let witness = map(world(crew.server));
    let grid = position(world(crew.server), crew.actors[0])
        .grid_uid()
        .unwrap();
    let circuit = station_exhaust::prepared(crew.server.runtime_mut().world_mut(), grid)
        .expect("active Station prepares the authored panic exhaust circuit");
    let [room, _, receiver, _] = circuit.cells;
    let alarm = circuit.alarm;
    let attached = crew
        .actors
        .map(|actor| position(world(crew.server), actor).teleport_count());
    let baseline = circuit.read(crew.server);
    assert!(baseline[0].pressure_kpa > 0.0);
    assert!(!panic_enabled(crew.server, alarm));
    let round = crew.server.runtime().rounds().round();
    let actors = crew.actors.map(|actor| net(world(crew.server), actor));
    let alarm_net = net(world(crew.server), alarm);
    let receiver_net = net(world(crew.server), circuit.exhaust);
    let mut observations = Vec::new();
    let mut check = |tick: Tick, actor: usize, id: &str, checked: &str, details| {
        observations.push(json!({"case": CASE, "id": id, "expected": checked, "actual": checked,
            "tick": tick.0, "round": round.to_string(), "actor": actors[actor], "target": alarm_net, "details": details}));
    };
    crew.record_action("install_scoped_panic_exhaust", json!({"operator": true, "room": [room.indices.x, room.indices.y], "outlet": [receiver.indices.x, receiver.indices.y], "alarm": alarm_net, "receiver": receiver_net}));
    check(
        crew.server.tick(),
        0,
        "normal_start",
        "plumbed_pressurized_room_panic_off",
        json!({"pressure_kpa": baseline[0].pressure_kpa, "receiver": receiver_net}),
    );

    crew.walk(1, MOVE_RIGHT, |pos| pos.x >= 16.0);
    crew.walk(1, MOVE_UP, |pos| pos.y >= 28.25);
    assert!(
        (position(world(crew.server), crew.actors[1]).local_position() - center(room.indices))
            .length_squared()
            <= 1.5 * 1.5
    );
    crew.use_on(1, alarm, true);
    assert!(!panic_enabled(crew.server, alarm));
    check(
        crew.server.tick(),
        1,
        "wrong_credential",
        "nearby_unqualified_engineer_cannot_start",
        json!({"panic": false}),
    );
    crew.walk(1, MOVE_DOWN, |pos| pos.y <= 27.4);
    crew.walk(0, MOVE_RIGHT, |pos| pos.x >= 16.1);
    crew.use_on(0, alarm, false);
    assert!(!panic_enabled(crew.server, alarm));
    assert_eq!(circuit.read(crew.server), baseline);
    check(
        crew.server.tick(),
        0,
        "unbound_control",
        "unbound_use_cannot_start",
        json!({"panic": false}),
    );

    circuit.supply_power(crew.server, 0, CIRCUIT_SUPPLY);
    crew.record_action(
        "remove_selected_feeder_power",
        json!({"operator": true, "selected": 0, "other": CIRCUIT_SUPPLY}),
    );
    crew.use_on(0, alarm, true);
    assert!(panic_enabled(crew.server, alarm));
    crew.server.step(2);
    assert!(is_load_powered(world(crew.server), circuit.exhaust));
    assert!(!is_load_powered_with_fixed_feeder(
        world(crew.server),
        circuit.exhaust,
        circuit.feeder
    ));
    assert_eq!(circuit.read(crew.server), baseline);
    check(
        crew.server.tick(),
        0,
        "no_matching_feed",
        "panic_armed_without_transfer",
        json!({"panic": true, "matched_power": false}),
    );

    circuit.supply_power(crew.server, CIRCUIT_SUPPLY, 0);
    crew.record_action(
        "restore_selected_feeder",
        json!({"operator": true, "selected": CIRCUIT_SUPPLY, "other": 0}),
    );
    crew.server.step(1);
    assert!(is_load_powered_with_fixed_feeder(
        world(crew.server),
        circuit.exhaust,
        circuit.feeder
    ));
    let pumped = circuit.read(crew.server);
    let gas_removed: u64 = ["Oxygen", "Nitrogen"]
        .into_iter()
        .map(|id| {
            let removed = baseline[0].contents.raw_amount(id) - pumped[0].contents.raw_amount(id);
            assert_eq!(
                pumped[2].contents.raw_amount(id) - baseline[2].contents.raw_amount(id),
                removed
            );
            assert!(removed > 0);
            removed
        })
        .sum();
    assert_eq!(gas_removed, RATE);
    let heat_removed = baseline[0].energy_quanta - pumped[0].energy_quanta;
    assert!(heat_removed > 0);
    assert_eq!(
        pumped[2].energy_quanta - baseline[2].energy_quanta,
        heat_removed
    );
    assert!(pumped[0].pressure_kpa < baseline[0].pressure_kpa);
    assert_eq!([&pumped[1], &pumped[3]], [&baseline[1], &baseline[3]]);
    check(
        crew.server.tick(),
        0,
        "conserved_exhaust",
        "powered_panic_reduces_only_plumbed_room_pressure",
        json!({
            "before_kpa": baseline[0].pressure_kpa, "after_kpa": pumped[0].pressure_kpa,
            "gas_quanta": gas_removed, "heat_quanta": heat_removed, "receiver": receiver_net,
            "clean_reservoir_unchanged": true, "neighbour_unchanged": true
        }),
    );

    circuit.supply_power(crew.server, 0, 0);
    crew.record_action("disconnect_exhaust_power", json!({"operator": true}));
    crew.server.step(2);
    assert_eq!(circuit.read(crew.server), pumped);
    crew.use_on(0, alarm, true);
    assert!(!panic_enabled(crew.server, alarm));
    circuit.supply_power(crew.server, CIRCUIT_SUPPLY, 0);
    crew.record_action(
        "restore_power_after_return_to_normal",
        json!({"operator": true}),
    );
    crew.server.step(2);
    assert_eq!(circuit.read(crew.server), pumped);
    assert_eq!(
        crew.actors
            .map(|actor| position(world(crew.server), actor).teleport_count()),
        attached
    );
    check(
        crew.server.tick(),
        0,
        "stop_and_restore",
        "power_loss_and_normal_mode_prevent_further_exhaust",
        json!({"panic": false, "pressure_kpa": pumped[0].pressure_kpa, "no_teleport": true}),
    );

    if let Some(root) = evidence {
        let open = |name| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(root.join(name))
                .unwrap()
        };
        let current = world(crew.server);
        let participants = [0, 1].map(|i| {
            json!({"id": actors[i], "name": crew.server.user(crew.seats[i]).as_str(), "role": ROLES[i]})
        });
        let config = json!({"case": CASE, "preset": PRESET, "seed": current.resource::<SimRng>().unwrap().seed().to_string(),
            "round": round.to_string(), "tick_rate": current.resource::<SimTime>().unwrap().tick_rate(),
            "map_sha256": witness.sha256, "map_version": witness.version, "map_entities": witness.entities,
            "participants": participants,
            "first_tick": observations.first().unwrap()["tick"], "observed_tick": observations.last().unwrap()["tick"],
            "conditions": ["Two ordinary admitted Grand roles use the opt-in author alarm fixture.",
                "The operator supplies the isolated gas cells and controls the selected and alternate feeder.",
                "Alarm activation and return to normal use ordinary authenticated controls without moving bodies directly."]
        });
        writeln!(open("config.json"), "{config}").unwrap();
        let mut actions = crew.actions;
        for action in &mut actions {
            action["case"] = json!(CASE);
            action["round"] = json!(round);
        }
        for (name, rows) in [
            ("actions.jsonl", actions),
            ("observations.jsonl", observations),
        ] {
            let mut file = std::io::BufWriter::new(open(name));
            for row in rows {
                writeln!(file, "{row}").unwrap();
            }
            file.flush().unwrap();
        }
    }
}
