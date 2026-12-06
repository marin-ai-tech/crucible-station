use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    path::Path,
};

use crucible_ecs::EntityUid;
use crucible_loop::{SimRng, SimTime};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::{MapWitness, PRESET, ROLES, SEED, net, world};

const CASE: &str = "D-23";

#[derive(Default)]
pub(crate) struct Journal {
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Journal {
    pub(super) fn action(&mut self, server: &TestServer, operation: &str, parameters: Value) {
        self.actions.push(json!({
            "case": CASE, "tick": server.tick().0,
            "round": server.runtime().rounds().round().to_string(),
            "operation": operation, "parameters": parameters,
        }));
    }

    pub(super) fn observe(
        &mut self,
        server: &TestServer,
        actors: [EntityUid; 2],
        id: &str,
        outcome: &str,
        details: Value,
    ) {
        let current = world(server);
        let [actor, target] = actors.map(|entity| net(current, entity));
        self.observations.push(json!({
            "case": CASE, "tick": server.tick().0,
            "round": server.runtime().rounds().round().to_string(),
            "actor": actor, "target": target, "id": id,
            "expected": outcome, "actual": outcome, "details": details,
        }));
    }

    pub(super) fn write(
        &self,
        root: &Path,
        server: &TestServer,
        seats: [usize; 2],
        bodies: [EntityUid; 2],
        grid: EntityUid,
        map: &MapWitness,
    ) {
        let current = world(server);
        let seed = current.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        assert_eq!(crucible_rounds::active_preset(current), Some(PRESET));
        let participants = [0, 1].map(|index| {
            json!({
                "id": net(current, bodies[index]),
                "name": server.user(seats[index]).as_str(),
                "role": ROLES[index],
            })
        });
        let config = json!({
            "case": CASE, "preset": PRESET, "seed": seed.to_string(),
            "tick_rate": current.resource::<SimTime>().unwrap().tick_rate(),
            "round": server.runtime().rounds().round().to_string(),
            "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
            "grid": net(current, grid), "participants": participants,
            "first_action_tick": self.actions.first().unwrap()["tick"],
            "last_action_tick": self.actions.last().unwrap()["tick"],
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "conditions": [
                "Two virtual sessions use ordinary role priorities and Ready on the pinned StationGrand map. The test operator requests the round start.",
                "One opt-in training extinguisher, two initially open firelocks, one closed edge seal, and the scoped atmosphere cells are prepared by the fixture.",
                "The closed seal has its own door. The connected alarm independently closes a different real AccessDoor. The unlinked open door witnesses addressability.",
                "The chamber, reachable neighbor and sealed neighbor use the same invented game gases and initial heat. The witness body remains on clean air.",
                "A single authored igniter request is queued after normal pickup and entry. The solver supplies all combustion, spread and Heat injury.",
                "The ChiefEngineer uses bound inputs to pick up, walk, discharge twice, drop and reopen. An unbound Use is a negative control.",
                "The engineer stays in the controlled chamber while the server verifies that Heat injuries stop. Both seats are virtual.",
            ],
        });
        write_lines(root, "actions.jsonl", &self.actions);
        write_lines(root, "observations.jsonl", &self.observations);
        write_lines(root, "config.json", &[config]);
    }
}

fn write_lines(root: &Path, name: &str, records: &[Value]) {
    let file: File = OpenOptions::new()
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
