use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};
use sha2::{Digest, Sha256};

use super::*;

pub(super) const CASE: &str = "F-37";
pub(crate) const SEED: u64 = 4437;

pub(super) struct Trace {
    pub(super) actions: Vec<Value>,
    pub(super) observations: Vec<Value>,
}

impl Trace {
    pub(super) fn finish(self, shift: &Shift<'_>, root: &Path, map: MapWitness) {
        let map_sha = format!(
            "{:x}",
            Sha256::digest(fs::read(root.join("grand.yml")).unwrap())
        );
        assert_eq!(map.sha256, map_sha);
        assert_eq!(map.version, format!("grand@{}", &map_sha[..12]));
        let world = shift.world();
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let rounds = shift.server.runtime().rounds();
        let participants: Vec<_> = rounds.participants().iter().map(|participant| {
            json!({"id": shift.net(participant.entity.unwrap()), "role": participant.role})
        }).collect();
        let config = json!({
            "case": CASE, "preset": PRESET, "round": rounds.round().to_string(),
            "seed": seed.to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "map_sha256": map_sha, "map_version": map.version, "map_source": "content/station/maps/grand.yml",
            "participants": participants, "first_tick": self.actions.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "conditions": [
                "One virtual Chef is admitted from the ordinary Grand lobby and receives the usual worn Kitchen credential",
                "The disposable round opts into the authored hook and one fictional Butcherable subject on the original Grand deck",
                "Movement, pickup, mounting, removing and processing use normal player input; unbound and distant inputs are controls",
                "One mounted unit is committed through DoAfter, with ordinary output pickup and no second portion",
            ],
        });
        for (name, records) in [
            ("config.json", vec![config]),
            ("actions.jsonl", self.actions),
            ("observations.jsonl", self.observations),
        ] {
            let mut file = fs::File::create_new(root.join(name)).unwrap();
            for record in records {
                writeln!(file, "{record}").unwrap();
            }
        }
    }
}
