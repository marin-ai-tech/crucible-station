use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};
use sha2::{Digest, Sha256};

use super::*;

pub(super) const CASE: &str = "G-43";
const SOURCES: [(&str, &str); 2] = [
    (
        "grand-salvage-derelict.yml",
        "content/station/maps/grand-salvage-derelict.yml",
    ),
    (
        "grand-salvage.yml",
        "content/station/prototypes/grand-salvage.yml",
    ),
];

#[derive(Default)]
pub(super) struct Trace {
    pub(super) actions: Vec<Value>,
    pub(super) observations: Vec<Value>,
}

impl Trace {
    pub(super) fn finish(self, shift: &Shift<'_>, root: &Path, map_sha: &str, map_version: &str) {
        let sha = |name: &str| hash(&root.join(name));
        assert_eq!(sha("grand.yml"), map_sha);
        assert_eq!(map_version, format!("grand@{}", &map_sha[..12]));
        let authored = format!(
            "{:x}",
            sha2::digest::Output::<Sha256>::from(shift.site.derelict_sha256)
        );
        assert_eq!(authored, sha("grand-salvage-derelict.yml"));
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
            "map_sha256": map_sha, "map_version": map_version, "map_source": "content/station/maps/grand.yml",
            "salvage_sources": SOURCES.map(|(name, source)| json!({"name": name, "source": source, "sha256": sha(name)})),
            "participants": participants, "first_tick": self.actions.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "conditions": [
                "Ordinary Grand admission of one Salvage Specialist with the opt-in recovery layout and issued pressure gear",
                "Original derelict and vein travel together by the checked magnet; accepted arrival deploys the only exterior walkway",
                "The scenario uses authored isolated atmosphere cells and toggles finite personal air at the hatch",
                "Walking and normal bound input drive both grid changes, extraction, pickup, intake and recipe",
                "The operator of the disposable fixture cuts the processor feeder to zero and restores that same feeder to two",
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

pub(super) fn hash(path: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
}
