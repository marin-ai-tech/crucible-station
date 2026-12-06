use std::{fs, io::Write, path::Path};

use crucible_loop::SimTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{MapWitness, PRESET, ROLE, Scientist};

pub(super) const CASE: &str = "I-53";
pub(crate) const SEED: u64 = 4153;

pub(super) struct Trace {
    round: u32,
    actor: String,
    tick_rate: u32,
    observations: Vec<Value>,
}

impl Trace {
    pub(super) fn new(researcher: &Scientist<'_>) -> Self {
        Self {
            round: researcher.lab().round,
            actor: researcher.net(researcher.actor()),
            tick_rate: researcher
                .world()
                .resource::<SimTime>()
                .unwrap()
                .tick_rate(),
            observations: Vec::new(),
        }
    }

    pub(super) fn observe(
        &mut self,
        researcher: &Scientist<'_>,
        id: &str,
        target: &str,
        details: Value,
    ) {
        self.observations.push(json!({
            "case": CASE, "id": id, "round": self.round.to_string(),
            "tick": researcher.server.tick().0, "actor": self.actor, "target": target,
            "expected": "pass", "actual": "pass", "details": details,
        }));
    }

    pub(super) fn write(&self, root: &Path, actions: &[Value], map: MapWitness) {
        assert_eq!(map.sha256, hash(root, "grand.yml"));
        assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
        let recipe_fixture = "grand-research-fixture.yml";
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round.to_string(),
            "seed": SEED.to_string(), "tick_rate": self.tick_rate,
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map.sha256,
            "fixture_sources": [{
                "name": recipe_fixture,
                "source": "content/station/prototypes/grand-research-fixture.yml",
                "sha256": hash(root, recipe_fixture),
            }],
            "participants": [{"id": self.actor, "role": ROLE}],
            "conditions": [
                "The opt-in research workbench was installed on Grand before ordinary role admission.",
                "The admitted Research Director used bound input to load steel and order the exact unlocked recipe.",
                "The operator removed the worn card and cut the isolated feeder only for the negative controls.",
                "The same round produced one held calibration tile before the next round reset research."
            ],
        });
        write(root, "config.json", &[config]);
        write(root, "actions.jsonl", actions);
        write(root, "observations.jsonl", &self.observations);
    }
}

fn hash(root: &Path, file: &str) -> String {
    format!("{:x}", Sha256::digest(fs::read(root.join(file)).unwrap()))
}

fn write(root: &Path, file: &str, records: &[Value]) {
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(root.join(file))
        .unwrap();
    for record in records {
        writeln!(output, "{record}").unwrap();
    }
}
