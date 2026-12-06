use std::{fs, io::Write, path::Path};

use crucible_ecs::EntityUid;
use crucible_loop::SimTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{HEAD, SEED, Shift};

pub(super) const CASE: &str = "H-50";
const FIXTURE: &str = "grand-mindshield.yml";

pub(in super::super) struct Trace {
    round: u32,
    actor: String,
    applicator: String,
    party: Vec<Value>,
    pub(super) signed_map: Option<String>,
    rows: Vec<Value>,
}

impl Trace {
    pub(super) fn new(shift: &Shift<'_>, signed_map: Option<String>) -> Self {
        Self {
            round: shift.site().round,
            actor: shift.net(shift.actor(HEAD)),
            applicator: shift.net(shift.site().applicator),
            party: shift
                .party()
                .into_iter()
                .map(|member| {
                    json!({
                        "id": member["id"], "role": member["role"],
                    })
                })
                .collect(),
            signed_map,
            rows: Vec::new(),
        }
    }

    pub(super) fn observe(&mut self, shift: &Shift<'_>, id: &str, target: EntityUid) {
        let site = shift.site();
        let world = shift.world();
        let spent = world.terminating_or_deleted(site.applicator);
        let applicator = if spent {
            self.applicator.clone()
        } else {
            shift.net(site.applicator)
        };
        self.rows.push(json!({
            "case": CASE, "round": self.round.to_string(), "actor": self.actor,
            "tick": shift.server.tick().0, "id": id, "target": shift.net(target),
            "expected": "pass", "actual": "pass",
            "details": {
                "round": site.round, "grid": shift.net(site.grid),
                "applicator": applicator, "applicator_spent": spent, "flash": shift.net(site.flash),
                "registered_chief": site.chief.map(|entity| shift.net(entity)),
                "registered_recruiter": site.recruiter.map(|entity| shift.net(entity)),
                "party": shift.party(),
            },
        }));
    }

    pub(crate) fn write(&self, shift: &Shift<'_>, root: &Path) {
        let map_hash = hash(root, "grand.yml");
        if let Some(loaded) = &self.signed_map {
            assert_eq!(loaded, &map_hash, "H-50 must use the packaged Grand map");
        }
        let config = json!({
            "case": CASE, "preset": super::PRESET, "round": self.round.to_string(),
            "seed": SEED.to_string(), "tick_rate": shift.world().resource::<SimTime>().unwrap().tick_rate(),
            "participants": self.party,
            "first_tick": self.rows.first().unwrap()["tick"],
            "observed_tick": self.rows.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_hash,
            "fixture_sources": [{
                "name": FIXTURE, "source": format!("content/station/prototypes/{FIXTURE}"),
                "sha256": hash(root, FIXTURE),
            }],
            "conditions": [
                "The four existing Grand jobs are assigned through the ordinary lobby.",
                "The medic reaches the chief through the original medical passage and uses the original applicator.",
                "One physical flash is used against both the protected chief and the unprotected assistant.",
                "Only the scenario operator removes and restores the medic's credential and requests the round restart.",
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
