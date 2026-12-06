use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};
use crucible_roles::RoleDocument;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{InputCommand, MapWitness, PRESET, SEED, TestServer, equipped_item};

const CASE: &str = "E-32";
const FIXTURE: &str = "grand-cloning.yml";

#[derive(Default)]
pub(super) struct Trace {
    round: String,
    participants: Vec<Value>,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Trace {
    pub(super) fn admit(&mut self, server: &TestServer, seats: [usize; 2]) {
        self.round = server.runtime().rounds().round().to_string();
        let world = server.runtime().world();
        self.participants = seats
            .into_iter()
            .map(|seat| {
                let session = server.session(seat).unwrap();
                let body = session.entity().unwrap();
                let card = equipped_item(world, body, "id").unwrap();
                let role = &world.get::<RoleDocument>(card).unwrap().role;
                json!({"id": world.net_entity(body).unwrap().to_string(), "role": role.as_str(), "name": session.name()})
            })
            .collect();
    }

    pub(super) fn action(&mut self, server: &TestServer, operation: &str) {
        self.actions.push(json!({
            "case": CASE, "round": server.runtime().rounds().round(),
            "tick": server.tick().0, "operation": operation,
        }));
    }

    pub(super) fn input(
        &mut self,
        server: &TestServer,
        seat: usize,
        tick: u32,
        sequence: u32,
        command: &InputCommand,
        bound: bool,
    ) {
        let actor = server.session(seat).unwrap().entity().unwrap();
        let actor = server.runtime().world().net_entity(actor).unwrap();
        self.actions.push(json!({
            "case": CASE, "round": server.runtime().rounds().round(), "tick": tick,
            "operation": "input", "actor": actor.to_string(), "sequence": sequence, "bound": bound,
            "function": command.function.as_ref(), "state": format!("{:?}", command.state),
            "target": command.target.map(|entity| entity.to_string()),
        }));
    }

    pub(super) fn observe(&mut self, server: &TestServer, id: &str, target: &str, details: Value) {
        self.observations.push(json!({
            "case": CASE, "round": self.round, "tick": server.tick().0, "id": id,
            "actor": self.participants[0]["id"], "target": target,
            "expected": "pass", "actual": "pass", "details": details,
        }));
    }

    pub(super) fn write(&self, server: &TestServer, root: &Path, map: MapWitness) {
        let world = server.runtime().world();
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round, "seed": seed.to_string(),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "participants": self.participants, "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"], "map_version": map.version,
            "map_source": "content/station/maps/grand.yml", "map_sha256": map.sha256,
            "fixture_sources": [{
                "name": FIXTURE, "source": format!("content/station/prototypes/{FIXTURE}"),
                "sha256": hash(root, FIXTURE),
            }],
            "conditions": [
                "The Doctor and Intern enter Grand through ordinary lobby preferences.",
                "The opt-in station loads DeviceNetwork and mounts the four authored Medbay fixtures.",
                "Bound movement and Use exercise the real scan, inventory and incarnation paths.",
                "The harness supplies controlled Vitals damage, credential removal and actual device link changes.",
                "The operator ends the round normally and admits the same crew to the next round.",
            ],
        });
        write_rows(root, "config.json", &[config]);
        write_rows(root, "actions.jsonl", &self.actions);
        write_rows(root, "observations.jsonl", &self.observations);
    }
}

fn hash(root: &Path, name: &str) -> String {
    format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()))
}

fn write_rows(root: &Path, name: &str, rows: &[Value]) {
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(root.join(name))
        .unwrap();
    for row in rows {
        writeln!(output, "{row}").unwrap();
    }
}
