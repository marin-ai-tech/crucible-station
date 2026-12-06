use std::{fs, io::Write, path::Path};

use crucible_items::equipped_item;
use crucible_loop::{SimRng, SimTime};
use crucible_replication::{InputPayload, NeutralValue as N, PlayerInput};
use crucible_roles::RoleDocument;
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{MESSAGE, PRESET, SEED, SELECT_ACTIVE_HAND_EVENT, SEND};

const CASE: &str = "K-64";
const MAP: &str = "grand.yml";
const FIXTURE: &str = "grand-pda.yml";

#[derive(Default)]
pub(super) struct Trace {
    round: String,
    participants: Vec<Value>,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Trace {
    pub(super) fn admit(&mut self, server: &TestServer, seats: [usize; 3]) {
        self.round = server.runtime().rounds().round().to_string();
        let world = server.runtime().world();
        self.participants = seats
            .into_iter()
            .map(|seat| {
                let session = server.session(seat).unwrap();
                let body = session.entity().unwrap();
                let card = equipped_item(world, body, "id").unwrap();
                let role = &world.get::<RoleDocument>(card).unwrap().role;
                json!({"id": world.net_entity(body).unwrap().to_string(),
                       "role": role.as_str(), "name": session.name()})
            })
            .collect();
    }

    pub(super) fn action(&mut self, server: &TestServer, operation: &str) {
        self.actions.push(json!({
            "case": CASE, "tick": server.tick().0, "round": server.runtime().rounds().round(),
            "operation": operation,
        }));
    }

    pub(super) fn input(
        &mut self,
        server: &TestServer,
        seat: usize,
        input: &PlayerInput,
        bound: bool,
    ) {
        let world = server.runtime().world();
        let actor = server.session(seat).unwrap().entity().unwrap();
        let details = match &input.payload {
            InputPayload::Command(command) => json!({
                "function": command.function.as_ref(), "state": format!("{:?}", command.state),
                "target": command.target.map(|entity| entity.to_string()),
            }),
            InputPayload::Event(event) if event.name.as_ref() == SEND => json!({
                "function": SEND, "from": entity(&event.value, "from"), "to": entity(&event.value, "to"),
                "sender": text(&event.value, "sender"), "text": text(&event.value, "text"),
            }),
            InputPayload::Event(event) if event.name.as_ref() == SELECT_ACTIVE_HAND_EVENT => {
                json!({
                    "function": SELECT_ACTIVE_HAND_EVENT, "actor": entity(&event.value, "actor"),
                    "slot": text(&event.value, "slot"),
                })
            }
            _ => panic!("unexpected K-64 scenario input"),
        };
        self.actions.push(json!({
            "case": CASE, "tick": input.client_tick.0, "round": server.runtime().rounds().round(),
            "operation": "input", "actor": world.net_entity(actor).unwrap().to_string(),
            "sequence": input.sequence, "bound": bound, "details": details,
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
            "case": CASE, "round": self.round, "tick": server.tick().0,
            "id": id, "actor": actor, "target": target, "expected": "pass", "actual": "pass",
            "details": details,
        }));
    }

    pub(super) fn write(
        &self,
        server: &TestServer,
        root: &Path,
        map_version: &str,
        installed_map_hash: Option<&str>,
    ) {
        let world = server.runtime().world();
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let map_hash = hash(root, MAP);
        if let Some(installed_map_hash) = installed_map_hash {
            assert_eq!(map_hash, installed_map_hash);
        }
        assert!(map_version.ends_with(&map_hash[..12]));
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round,
            "seed": seed.to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "participants": self.participants, "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_hash,
            "map_version": map_version, "fixture_sources": [{
                "name": FIXTURE, "source": format!("content/station/prototypes/{FIXTURE}"),
                "sha256": hash(root, FIXTURE),
            }],
            "conditions": [
                "Engineer, Technical Assistant, and Chief Engineer join with ordinary preferences.",
                "The opt-in Engineering fixture places both handhelds and cartridges on the authored Grand deck.",
                "The two device holders use bound pickup, hand selection, fitting and private messaging.",
                "The operator ends the shift after the dropped-device control and starts the next normal round.",
            ],
        });
        write_rows(root, "config.json", &[config]);
        write_rows(root, "actions.jsonl", &self.actions);
        write_rows(root, "observations.jsonl", &self.observations);
    }
}

pub(super) fn messages(server: &TestServer, seat: usize) -> Vec<Value> {
    server
        .client(seat)
        .events
        .iter()
        .filter(|outgoing| outgoing.event.name.as_ref() == MESSAGE)
        .map(|outgoing| {
            let value = &outgoing.event.value;
            json!({"tick": outgoing.event.tick.unwrap().0, "from": entity(value, "from"),
                   "to": entity(value, "to"), "sender": text(value, "sender"), "text": text(value, "text")})
        })
        .collect()
}

fn text<'a>(value: &'a N, field: &str) -> &'a str {
    let Some(N::Str(text)) = value.field(field) else {
        panic!("K-64 event omitted {field}");
    };
    text
}

fn entity(value: &N, field: &str) -> String {
    let Some(N::Entity(entity)) = value.field(field) else {
        panic!("K-64 event omitted {field}");
    };
    entity.to_string()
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
