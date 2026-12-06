use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{DELAY, EntityUid, InputPayload, N, PRESET, PlayerInput, SEED, Tick};
use super::{OFFICER, OFFICER_ROLE, PASSENGER, PASSENGER_ROLE, Shift};

pub(super) const CASE: &str = "H-46";

pub(super) struct Trace {
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Trace {
    pub(super) fn new(round: u32, requested: Tick) -> Self {
        Self {
            actions: vec![json!({
                "case": CASE, "round": round.to_string(), "tick": requested.0,
                "operation": "reproduce_admission",
                "parameters": {"ready": [OFFICER_ROLE, PASSENGER_ROLE]}
            })],
            observations: Vec::new(),
        }
    }

    pub(super) fn action(&mut self, record: Value) {
        self.actions.push(record);
    }

    pub(super) fn observation(&mut self, record: Value) {
        self.observations.push(record);
    }

    pub(super) fn write(&self, root: &Path, shift: &Shift<'_>, observed_map: Option<String>) {
        let map_hash = hash(root, "grand.yml");
        if let Some(observed) = observed_map {
            assert_eq!(
                observed, map_hash,
                "authenticated Grand must match the canonical map"
            );
        }
        let world = shift.world();
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let timer = "grand-brig.yml";
        let config = json!({
            "case": CASE, "preset": PRESET, "round": shift.site.round.to_string(),
            "seed": seed.to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml",
            "map_sha256": map_hash,
            "fixture_sources": [{
                "name": timer, "source": "content/station/prototypes/grand-brig.yml",
                "sha256": hash(root, timer),
            }],
            "participants": [
                {"id": shift.net(shift.bodies[OFFICER]), "role": OFFICER_ROLE},
                {"id": shift.net(shift.bodies[PASSENGER]), "role": PASSENGER_ROLE}
            ],
            "timer_delay_ticks": DELAY.get(),
            "conditions": [
                "Two ordinary virtual roles receive their issued cards on the pinned Grand map.",
                "The operator enables the original Grand brig timer and requests the round start.",
                "All travel, supply pickup, attack, restraint, admission through the door, timer input and exit use ordinary bound input.",
                "The pinned west Brig airlock retains its original access reader and uses the ordinary automatic close before the authorized timer use."
            ],
        });
        write(root, "config.json", &[config]);
        write(root, "actions.jsonl", &self.actions);
        write(root, "observations.jsonl", &self.observations);
    }
}

pub(super) fn input(shift: &Shift<'_>, actor: EntityUid, input: &PlayerInput) -> Value {
    let parameters = match &input.payload {
        InputPayload::Command(command) => json!({
            "function": command.function.as_ref(),
            "state": format!("{:?}", command.state),
            "target": command.target.map(|target| target.to_string()),
        }),
        InputPayload::Event(event) => {
            let entity = |key| match event.value.field(key) {
                Some(N::Entity(uid)) => Some(uid.to_string()),
                _ => None,
            };
            json!({
                "event": event.name.as_ref(),
                "target": entity("target"), "weapon": entity("weapon"), "action": entity("action"),
            })
        }
    };
    json!({
        "case": CASE, "round": shift.site.round.to_string(),
        "tick": shift.server.tick().0, "operation": "bound_input",
        "actor": shift.net(actor),
        "parameters": parameters, "client_tick": input.client_tick.0, "sequence": input.sequence,
    })
}

fn hash(root: &Path, file: &str) -> String {
    format!("{:x}", Sha256::digest(fs::read(root.join(file)).unwrap()))
}

fn write(root: &Path, file: &str, entries: &[Value]) {
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(root.join(file))
        .unwrap();
    for entry in entries {
        writeln!(output, "{entry}").unwrap();
    }
}
