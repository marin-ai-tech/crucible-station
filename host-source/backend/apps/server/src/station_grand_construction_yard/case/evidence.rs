use std::{fs, io::Write, path::Path};

use crucible_ecs::EntityUid;
use crucible_loop::SimTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ROLE, SEED, Shift};

pub(super) const CASE: &str = "I-57";
const FIXTURE: &str = "grand-construction-yard.yml";

pub(in super::super) struct Trace {
    round: u32,
    actor: String,
    pub(super) signed_map: Option<String>,
    rows: Vec<Value>,
}

impl Trace {
    pub(super) fn new(shift: &Shift<'_>, signed_map: Option<String>) -> Self {
        Self {
            round: shift.yard().round,
            actor: shift.net(shift.actor()),
            signed_map,
            rows: Vec::new(),
        }
    }

    pub(super) fn observe(
        &mut self,
        shift: &Shift<'_>,
        id: &str,
        target: EntityUid,
        details: Value,
    ) {
        self.rows.push(json!({
            "case": CASE, "id": id, "round": self.round.to_string(),
            "tick": shift.server.tick().0, "actor": self.actor, "target": shift.net(target),
            "expected": "pass", "actual": "pass", "details": details,
        }));
    }

    pub(crate) fn write(&self, shift: &Shift<'_>, root: &Path) {
        let map_hash = hash(root, "grand.yml");
        if let Some(loaded) = &self.signed_map {
            assert_eq!(loaded, &map_hash, "I-57 must use the packaged Grand map");
        }
        let config = json!({
            "case": CASE, "preset": super::PRESET, "round": self.round.to_string(),
            "seed": SEED.to_string(), "tick_rate": shift.world().resource::<SimTime>().unwrap().tick_rate(),
            "first_tick": self.rows.first().unwrap()["tick"],
            "observed_tick": self.rows.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_hash,
            "fixture_sources": [{
                "name": FIXTURE, "source": format!("content/station/prototypes/{FIXTURE}"),
                "sha256": hash(root, FIXTURE),
            }],
            "participants": [{"id": self.actor, "role": ROLE}],
            "conditions": [
                "The Chief Engineer takes the four production workpieces on the original Grand deck.",
                "Ordinary bound Use, movement and Drop drive the route. Operator controls change the worn card and end the round.",
                "The observed wall, window, credentialed airlock and reversible rapid wall use original on-deck materials and structures.",
            ],
        });
        write(root, "config.json", &[config]);
        write(root, "actions.jsonl", &shift.actions);
        write(root, "observations.jsonl", &self.rows);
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
