use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};
use crucible_replication::{InputPayload, PlayerInput};
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{CREW, PRESET, SEED};

const CASE: &str = "L-71";
const MAP: &str = "grand.yml";
const FIXTURE: &str = "grand-guest-role.yml";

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
            .zip(CREW)
            .map(|(seat, (name, role))| {
                let entity = server.session(seat).unwrap().entity().unwrap();
                let id = world.net_entity(entity).unwrap().to_string();
                json!({"id": id, "name": name, "role": role})
            })
            .collect();
    }

    pub(super) fn action(&mut self, server: &TestServer, kind: &str, details: Value) {
        self.actions.push(json!({
            "case": CASE, "tick": server.tick().0, "round": server.runtime().rounds().round(),
            "kind": kind, "details": details,
        }));
    }

    pub(super) fn input(
        &mut self,
        server: &TestServer,
        seat: usize,
        input: &PlayerInput,
        bound: bool,
    ) {
        let InputPayload::Command(command) = &input.payload else {
            panic!("L-71 uses only ordinary input commands");
        };
        let session = server.session(seat).unwrap();
        let world = server.runtime().world();
        let actor = world.net_entity(session.entity().unwrap()).unwrap();
        self.actions.push(json!({
            "case": CASE, "tick": input.client_tick.0, "round": server.runtime().rounds().round(),
            "kind": "input", "actor": actor.to_string(), "bound": bound, "sequence": input.sequence,
            "function": command.function.as_ref(), "state": format!("{:?}", command.state),
            "target": command.target.map(|entity| entity.to_string()),
        }));
    }

    pub(super) fn observe(
        &mut self,
        server: &TestServer,
        id: &str,
        actor: &str,
        target: &str,
        details: Value,
    ) {
        self.observations.push(json!({
            "case": CASE, "round": self.round, "tick": server.tick().0, "id": id,
            "actor": actor, "target": target, "expected": "pass", "actual": "pass",
            "details": details,
        }));
    }

    pub(super) fn write(&self, server: &TestServer, root: &Path, map_version: &str) {
        let world = server.runtime().world();
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let map_hash = hash(root, MAP);
        assert!(map_version.ends_with(&map_hash[..12]));
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round,
            "seed": seed.to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "participants": self.participants,
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_hash,
            "map_version": map_version, "fixture_sources": [{
                "name": FIXTURE, "source": format!("content/station/prototypes/{FIXTURE}"),
                "sha256": hash(root, FIXTURE),
            }],
            "conditions": [
                "Two crew members join on normal preferences. A third seat joins as a permanent observer.",
                "The operator starts and ends the round and uses the existing Vitals death stimulus on the crew.",
                "The site is opted in. Guest claims and movement use the ordinary bound input path.",
                "The same Testkit identity disconnects and reconnects before normal round restart.",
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
