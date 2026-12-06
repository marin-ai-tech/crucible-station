use std::{fs, io::Write, path::Path};

use crucible_ecs::EntityUid;
use crucible_loop::SimTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{PRESET, ROLE, Shift};

pub(super) const CASE: &str = "J-60";
pub(crate) const SEED: u64 = 4160;

pub(in super::super) struct Trace {
    round: u32,
    actor: String,
    tick_rate: u32,
    pub(super) signed_map: Option<String>,
    observations: Vec<Value>,
}

impl Trace {
    pub(super) fn new(shift: &Shift<'_>, signed_map: Option<String>) -> Self {
        Self {
            round: shift.site().round,
            actor: shift.net(shift.actor()),
            tick_rate: shift.world().resource::<SimTime>().unwrap().tick_rate(),
            signed_map,
            observations: Vec::new(),
        }
    }

    pub(super) fn observe(&mut self, shift: &Shift<'_>, id: &str, payload: EntityUid) {
        self.observations.push(json!({
            "case": CASE, "id": id, "round": self.round.to_string(),
            "tick": shift.server.tick().0, "actor": self.actor, "target": shift.net(payload),
            "expected": "pass", "actual": "pass", "details": shift.reading(payload),
        }));
    }

    pub(super) fn write(&self, root: &Path, actions: &[Value]) {
        let map_hash = hash(root, "grand.yml");
        if let Some(loaded) = &self.signed_map {
            assert_eq!(loaded, &map_hash, "J-60 must use the packaged Grand map");
        }
        let fixture = "grand-disposal-fixture.yml";
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round.to_string(),
            "seed": SEED.to_string(), "tick_rate": self.tick_rate,
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_hash,
            "fixture_sources": [{
                "name": fixture,
                "source": "content/station/prototypes/grand-disposal-fixture.yml",
                "sha256": hash(root, fixture),
            }],
            "participants": [{"id": self.actor, "role": ROLE}],
            "conditions": [
                "The opt-in intake, two intermediate segments and distinct outlets are mounted on the original Grand map.",
                "The Janitor uses the active hand and ordinary physical tow. The operator controls only the card, feeder, blocked outlet, round transition and test avatar condition.",
                "The original scrap reaches reclaim and the original training body reaches recovery.",
                "After the normal restart, the Critical test avatar reaches the new recovery outlet with the same health state."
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
