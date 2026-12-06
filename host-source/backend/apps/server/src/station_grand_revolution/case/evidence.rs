use std::{fs, io::Write, path::Path};

use crucible_items::equipped_item;
use crucible_loop::{SimRng, SimTime};
use crucible_replication::{InputPayload, PlayerInput};
use crucible_roles::RoleDocument;
use crucible_testkit::TestServer;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use super::{CHIEF, PRESET, Shift, Value};

const CASE: &str = "L-67";

pub(super) struct Trace {
    pub(super) scope: &'static str,
    round: String,
    participants: Vec<Json>,
    rows: Vec<Json>,
    actions: Vec<Json>,
}

impl Trace {
    pub(super) fn new(scope: &'static str) -> Self {
        Self {
            scope,
            round: String::new(),
            participants: Vec::new(),
            rows: Vec::new(),
            actions: Vec::new(),
        }
    }

    pub(super) fn admit(&mut self, server: &TestServer, seats: &[usize]) {
        self.round = server.runtime().rounds().round().to_string();
        let world = server.runtime().world();
        self.participants = seats
            .iter()
            .map(|&seat| {
                let actor = server.session(seat).unwrap().entity().unwrap();
                let card = equipped_item(world, actor, "id").unwrap();
                let role = world.get::<RoleDocument>(card).unwrap();
                json!({"id": world.net_entity(actor).unwrap().to_string(), "role": role.role.as_str()})
            })
            .collect();
    }

    pub(super) fn start(&mut self, server: &TestServer) {
        self.actions.push(json!({
            "case": CASE, "scope": self.scope, "round": server.runtime().rounds().round().to_string(),
            "tick": server.tick().0, "kind": "operator_start",
        }));
    }

    pub(super) fn input(
        &mut self,
        server: &TestServer,
        input: &PlayerInput,
        actor: String,
        bound: bool,
    ) {
        let entity_field = |event: &Value, name: &str| match event.field(name) {
            Some(Value::Entity(net)) => Some(net.to_string()),
            _ => None,
        };
        let (function, state, target, weapon) = match &input.payload {
            InputPayload::Command(command) => (
                command.function.as_ref(),
                Some(format!("{:?}", command.state)),
                command.target.map(|net| net.to_string()),
                None,
            ),
            InputPayload::Event(event) => (
                event.name.as_ref(),
                None,
                entity_field(&event.value, "target"),
                entity_field(&event.value, "weapon"),
            ),
        };
        self.actions.push(json!({
            "case": CASE, "scope": self.scope, "round": server.runtime().rounds().round().to_string(),
            "tick": input.client_tick.0, "kind": "input", "actor": actor, "bound": bound,
            "sequence": input.sequence, "function": function, "state": state, "target": target, "weapon": weapon,
        }));
    }

    pub(super) fn observe(
        &mut self,
        server: &TestServer,
        id: &str,
        actor: String,
        target: String,
        details: Json,
    ) {
        self.rows.push(json!({
            "id": id, "case": CASE, "scope": self.scope, "round": self.round,
            "tick": server.tick().0, "actor": actor, "target": target,
            "expected": "pass", "actual": "pass", "details": details,
        }));
    }

    pub(super) fn observe_restart(&mut self, server: &TestServer, id: &str, details: Json) {
        let actor = self.participants[CHIEF]["id"].as_str().unwrap().to_owned();
        let target = details["assistant"].as_str().unwrap().to_owned();
        self.observe(server, id, actor, target, details);
    }
}

pub(super) fn write(root: &Path, revolution: &Shift<'_>, crew: &Shift<'_>) {
    let map_sha = format!(
        "{:x}",
        Sha256::digest(fs::read(root.join("grand.yml")).unwrap())
    );
    let fixtures = ["grand-revolution.yml", "grand-mindshield.yml"].map(|name| {
        let hash = format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
        json!({"name": name, "source": format!("content/station/prototypes/{name}"), "sha256": hash})
    });
    let traces = [&revolution.trace, &crew.trace];
    let mut participants = Vec::new();
    for trace in traces {
        for participant in &trace.participants {
            if !participants.contains(participant) {
                participants.push(participant.clone());
            }
        }
    }
    let seed = revolution.world().resource::<SimRng>().unwrap().seed();
    let rate = revolution
        .world()
        .resource::<SimTime>()
        .unwrap()
        .tick_rate();
    let mut runs = Vec::new();
    for shift in [revolution, crew] {
        let trace = &shift.trace;
        let world = shift.world();
        assert_eq!(world.resource::<SimRng>().unwrap().seed(), seed);
        assert_eq!(world.resource::<SimTime>().unwrap().tick_rate(), rate);
        let map_version = &shift.map_version;
        assert!(map_version.ends_with(&map_sha[..12]));
        runs.push(json!({"scope": trace.scope, "round": trace.round,
                         "participants": trace.participants, "map_version": map_version}));
    }
    let rows: Vec<_> = traces.iter().flat_map(|trace| &trace.rows).collect();
    let config = json!({
        "case": CASE, "preset": PRESET, "round": revolution.trace.round,
        "seed": seed.to_string(), "tick_rate": rate, "participants": participants,
        "first_tick": rows.iter().map(|row| row["tick"].as_u64().unwrap()).min().unwrap(),
        "observed_tick": rows.iter().map(|row| row["tick"].as_u64().unwrap()).max().unwrap(),
        "map_source": "content/station/maps/grand.yml", "map_sha256": map_sha, "runs": runs,
        "fixture_sources": fixtures,
        "conditions": [
            "Two independent simulations use the same authored Grand preset, original map, and seed.",
            "Ordinary lobby admission, movement, interaction, and combat drive each outcome.",
            "The operator starts each simulation and the fresh lobby after the Revolution result.",
        ],
    });
    write_rows(root, "config.json", [&config]);
    write_rows(
        root,
        "actions.jsonl",
        traces.iter().flat_map(|trace| &trace.actions),
    );
    write_rows(root, "observations.jsonl", rows);
}

fn write_rows<'a>(root: &Path, file: &str, rows: impl IntoIterator<Item = &'a Json>) {
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(root.join(file))
        .unwrap();
    for row in rows {
        writeln!(output, "{row}").unwrap();
    }
}
