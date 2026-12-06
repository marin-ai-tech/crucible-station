use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ADDRESSEE, COURIER, MapWitness, PRESET, Shift};

pub(super) const CASE: &str = "G-44";
pub(crate) const SEED: u64 = 7;
const FIXTURE_NAME: &str = "grand-parcel.yml";
const FIXTURE_PATH: &str = "content/station/prototypes/grand-parcel.yml";

#[derive(Default)]
pub(super) struct Trace {
    pub(super) actions: Vec<Value>,
    pub(super) observations: Vec<Value>,
}

impl Trace {
    pub(super) fn write(self, shift: &Shift<'_>, root: &Path, map: MapWitness) {
        let sha = |name: &str| format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
        let map_sha = sha("grand.yml");
        let world = shift.world();
        assert_eq!(map.sha256, map_sha);
        assert_eq!(map.version, format!("grand@{}", &map_sha[..12]));
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let config = json!({
            "case": CASE, "preset": PRESET,
            "round": shift.server.runtime().rounds().round().to_string(),
            "seed": seed.to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "first_tick": self.actions.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_sha,
            "map_version": map.version,
            "fixture_sources": [{
                "name": FIXTURE_NAME, "source": FIXTURE_PATH, "sha256": sha(FIXTURE_NAME),
            }],
            "participants": [
                {"id": shift.net(shift.actor(COURIER)), "role": "CargoTechnician"},
                {"id": shift.net(shift.actor(ADDRESSEE)), "role": "Quartermaster"},
            ],
            "conditions": [
                "Two virtual players entered the authored Grand round through ordinary role admission.",
                "The opt-in teleporter inlet already held one physical parcel with one physical packet. RoundStarted scheduled the release, with no courier command.",
                "The courier moved, picked up and dropped the original parcel. The addressee picked up that same entity.",
                "The negative controls temporarily granted a viewer and AlwaysVisible, presented a substitute ID and occupied the second hand. All are recorded separately from ordinary input.",
                "Opening used bound in-hand activation with the original ID, released the physical packet into the free other hand and sent one private event."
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
