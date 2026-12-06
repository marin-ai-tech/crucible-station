use std::{
    fs::OpenOptions,
    io::{BufWriter, Write},
    path::Path,
};

use crucible_loop::{SimRng, SimTime};
use serde_json::{Value, json};

use super::{
    ButtonState, CellKey, Engineer, EntityUid, GasSample, MapWitness, Route, TRACER, world,
};

const CASE: &str = "D-24";
const MAP_SOURCE: &str = "content/station/maps/grand.yml";

#[derive(Default)]
pub(super) struct Journal {
    actions: Vec<Value>,
    observations: Vec<Value>,
}

pub(super) fn net(engineer: &Engineer, entity: EntityUid) -> String {
    world(engineer.server)
        .net_entity(entity)
        .unwrap()
        .to_string()
}

pub(super) fn cell(engineer: &Engineer, cell: CellKey) -> Value {
    json!({"grid": net(engineer, cell.grid), "tile": [cell.indices.x, cell.indices.y]})
}

pub(super) fn inventory(sample: &GasSample) -> Value {
    json!({
        "tracer_quanta": sample.contents.raw_amount(TRACER),
        "oxygen_quanta": sample.contents.raw_amount("Oxygen"),
        "nitrogen_quanta": sample.contents.raw_amount("Nitrogen"),
        "energy_quanta": sample.energy_quanta,
        "pressure_kpa": sample.pressure_kpa,
    })
}

impl Journal {
    pub(super) fn action(&mut self, engineer: &Engineer, operation: &str, parameters: Value) {
        self.record_action(engineer, engineer.server.tick().0, operation, parameters);
    }

    fn record_action(
        &mut self,
        engineer: &Engineer,
        tick: u32,
        operation: &str,
        parameters: Value,
    ) {
        self.actions.push(json!({
            "case": CASE, "tick": tick, "round": engineer.server.runtime().rounds().round().to_string(),
            "operation": operation, "parameters": parameters,
        }));
    }

    pub(super) fn input(
        &mut self,
        engineer: &mut Engineer,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
    ) {
        let tick = engineer.server.tick().0;
        let session = engineer.server.session(engineer.seat).unwrap();
        assert_eq!(session.entity(), Some(engineer.actor));
        let generation = session.control_generation();
        engineer.command(function, state, target, true);
        assert_eq!(engineer.server.tick().0, tick + 1);
        self.record_action(engineer, tick, "queue_player_input", json!({
            "actor": net(engineer, engineer.actor), "user": engineer.server.user(engineer.seat).as_str(),
            "target": target.map(|entity| net(engineer, entity)), "function": function,
            "state": format!("{state:?}"), "bound": true, "generation": generation,
            "sequence": engineer.sequence, "client_tick": tick + 1, "sub_tick": 0, "receipt": "queued",
        }));
    }

    pub(super) fn power(&mut self, engineer: &mut Engineer, route: &Route, connected: bool) {
        route.room.switch_power(engineer.server, connected);
        self.action(
            engineer,
            "set_fixture_hv_connection",
            json!({
                "feeder": net(engineer, route.room.feeder), "connected": connected,
                "branch_cell": cell(engineer, route.room.inlet),
            }),
        );
    }

    pub(super) fn observe(
        &mut self,
        engineer: &Engineer,
        target: EntityUid,
        id: &str,
        outcome: &str,
        details: Value,
    ) {
        self.observations.push(json!({
            "case": CASE, "tick": engineer.server.tick().0,
            "round": engineer.server.runtime().rounds().round().to_string(),
            "actor": net(engineer, engineer.actor), "target": net(engineer, target),
            "id": id, "expected": outcome, "actual": outcome, "details": details,
        }));
    }

    pub(super) fn write(&self, root: &Path, engineer: &Engineer, route: &Route, map: &MapWitness) {
        let current = world(engineer.server);
        let seed = current.resource::<SimRng>().unwrap().seed();
        let preset = crucible_rounds::active_preset(current).unwrap();
        assert_eq!(preset, super::PRESET);
        assert_eq!(seed, super::SEED);
        let config = json!({
            "case": CASE, "preset": preset, "seed": seed.to_string(),
            "tick_rate": current.resource::<SimTime>().unwrap().tick_rate(),
            "round": engineer.server.runtime().rounds().round().to_string(),
            "map_source": MAP_SOURCE, "map_sha256": map.sha256, "map_version": map.version,
            "map_entities": map.entities, "grid": net(engineer, route.mixing.grid),
            "participants": [{
                "id": net(engineer, engineer.actor),
                "name": engineer.server.user(engineer.seat).as_str(), "role": "ChiefEngineer",
            }],
            "first_action_tick": self.actions.first().unwrap()["tick"],
            "last_action_tick": self.actions.last().unwrap()["tick"],
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "conditions": [
                "One virtual seat uses ordinary ChiefEngineer preferences and Ready on the pinned Grand map. The test operator requests the round start.",
                "The opt-in fixture places the filter, mixer, powered coupler, pump, grounded canister, and HV branch in the existing engineering corridor.",
                "Only the initial cells are seeded. The inlet contains one game unit of tracer and three of oxygen; the second mixer feed starts with one unit of nitrogen.",
                "The filter is preset to the fictional tracer. All device switches, walking, pickup, and drop use the active bound player session.",
                "The test fixture disconnects and restores its HV branch for controlled power-loss checks.",
                "The closed portable inventory keeps its gas and energy through pickup, drop, and redocking. A new Use is required to restart the pump.",
            ],
        });
        write_lines(root, "actions.jsonl", &self.actions);
        write_lines(root, "observations.jsonl", &self.observations);
        write_lines(root, "config.json", &[config]);
    }
}

fn write_lines(root: &Path, name: &str, records: &[Value]) {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap();
    let mut output = BufWriter::new(file);
    for record in records {
        writeln!(output, "{record}").unwrap();
    }
    output.flush().unwrap();
}
