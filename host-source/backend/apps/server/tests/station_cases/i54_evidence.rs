use std::{fs, io::Write, path::Path};

use crucible_loop::SimTime;
use crucible_roles::{AdmissionContext, character_info};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{MapWitness, OBSERVER, PRESET, ROLE, Shift};

pub(super) const CASE: &str = "I-54";
pub(crate) const SEED: u64 = 4154;

pub(super) struct Trace {
    round: u32,
    actor: String,
    observer: String,
    tick_rate: u32,
    observations: Vec<Value>,
}

impl Trace {
    pub(super) fn new(shift: &Shift<'_>) -> Self {
        let session = shift.server.session(OBSERVER).unwrap();
        let observer = session.entity().unwrap();
        let context =
            AdmissionContext::capture(shift.world(), session.user(), session.connection()).unwrap();
        let character = character_info(shift.world(), &context, observer).unwrap();
        assert_eq!(character.job.as_deref(), Some("Passenger"));
        Self {
            round: shift.site().round,
            actor: shift.net(shift.actor()),
            observer: shift.net(observer),
            tick_rate: shift.world().resource::<SimTime>().unwrap().tick_rate(),
            observations: Vec::new(),
        }
    }

    pub(super) fn observe(&mut self, shift: &Shift<'_>, id: &str, target: &str, details: Value) {
        self.observations.push(json!({
            "case": CASE, "id": id, "round": self.round.to_string(),
            "tick": shift.server.tick().0, "actor": self.actor, "target": target,
            "expected": "pass", "actual": "pass", "details": details,
        }));
    }

    pub(super) fn write(&self, root: &Path, actions: &[Value], map: MapWitness) {
        assert_eq!(map.sha256, hash(root, "grand.yml"));
        assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
        let fixture = "grand-xenoarch-fixture.yml";
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round.to_string(),
            "seed": SEED.to_string(), "tick_rate": self.tick_rate,
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map.sha256,
            "fixture_sources": [{
                "name": fixture,
                "source": "content/station/prototypes/grand-xenoarch-fixture.yml",
                "sha256": hash(root, fixture),
            }],
            "participants": [{"id": self.actor, "role": ROLE}, {"id": self.observer, "role": "Passenger"}],
            "conditions": [
                "The opt-in plate, probe and powered analyzer are mounted on the original Grand map.",
                "The Research Director enters from the normal job spawn and uses bound movement and tools.",
                "The operator supplies a wrong item, removes the worn card and cuts the local feeder only for the negative controls.",
                "The passenger receives no analytical report and the next normal round resets the plate."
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
