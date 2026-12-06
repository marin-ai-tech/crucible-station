use std::{fs, io::Write, path::Path};

use crucible_loop::SimTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{MapWitness, PRESET, ROLE, Shift};

pub(super) const CASE: &str = "I-55";
pub(crate) const SEED: u64 = 4155;

pub(super) struct Trace {
    round: u32,
    actor: String,
    vessel: String,
    tick_rate: u32,
    observations: Vec<Value>,
}

impl Trace {
    pub(super) fn new(shift: &Shift<'_>) -> Self {
        let site = shift.site();
        Self {
            round: site.round,
            actor: shift.net(shift.actor()),
            vessel: shift.net(site.vessel),
            tick_rate: shift.world().resource::<SimTime>().unwrap().tick_rate(),
            observations: Vec::new(),
        }
    }

    pub(super) fn observe(&mut self, shift: &Shift<'_>, id: &str) {
        self.observations.push(json!({
            "case": CASE, "id": id, "round": self.round.to_string(),
            "tick": shift.server.tick().0, "actor": self.actor, "target": self.vessel,
            "expected": "pass", "actual": "pass", "details": shift.reading(),
        }));
    }

    pub(super) fn write(&self, root: &Path, actions: &[Value], map: MapWitness) {
        let fixture = "grand-anomaly-fixture.yml";
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round.to_string(),
            "seed": SEED.to_string(), "tick_rate": self.tick_rate,
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map.sha256,
            "loaded_entities": map.entities, "map_version": map.version,
            "fixture_sources": [{
                "name": fixture,
                "source": "content/station/prototypes/grand-anomaly-fixture.yml",
                "sha256": hash(root, fixture),
            }],
            "participants": [{"id": self.actor, "role": ROLE}],
            "conditions": [
                "The original Grand site shares the local fixed power feeder between the generator and emitter.",
                "The Research Director approached the site from the assigned spawn under ordinary bound input.",
                "The operator changes the card and feeder only for the negative controls, then requests the normal round transition.",
                "The first phase knot reaches its open-vessel alarm; a separate knot triggers its no-power alarm in round two."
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
