use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crucible_roles::{AdmissionContext, character_info};

use super::{MapWitness, PRESET, SEED, TestServer};

const CASE: &str = "B-11";
const FIXTURES: [&str; 2] = ["grand-silicon-airlock.yml", "grand-round.yml"];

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
                let context = AdmissionContext::capture(world, session.user(), session.connection()).unwrap();
                let role = character_info(world, &context, body).unwrap().job.unwrap();
                json!({"id": world.net_entity(body).unwrap().to_string(), "role": role, "name": session.name()})
            })
            .collect();
    }

    pub(super) fn action(
        &mut self,
        server: &TestServer,
        tick: u32,
        operation: &str,
        details: Value,
    ) {
        self.actions.push(json!({
            "case": CASE, "round": server.runtime().rounds().round(), "tick": tick,
            "operation": operation, "details": details,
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
        let fixture_sources: Vec<_> = FIXTURES
            .iter()
            .map(|fixture| {
                json!({
                    "name": fixture, "source": format!("content/station/prototypes/{fixture}"),
                    "sha256": hash(root, fixture),
                })
            })
            .collect();
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round, "seed": seed.to_string(),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "participants": self.participants, "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"], "map_version": map.version,
            "map_source": "content/station/maps/grand.yml", "map_sha256": map.sha256, "map_entities": map.entities,
            "fixture_sources": fixture_sources,
            "conditions": [
                "The Station AI and Medical Doctor enter Grand through ordinary lobby preferences.",
                "The authored core and camera use existing LV power and the exact mapped Medbay airlock.",
                "Actual DeviceNetwork delivery authorizes remote operations. Player-bound inputs drive core commands and medical movement.",
                "Controlled link removal, camera power removal and report expiration exercise refusal.",
                "The operator ends the round and starts the next normal round.",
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
