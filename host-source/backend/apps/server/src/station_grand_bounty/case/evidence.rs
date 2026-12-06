use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};
use sha2::{Digest, Sha256};

use super::*;

pub(super) const CASE: &str = "G-42";
pub(crate) const SEED: u64 = 42;

#[derive(Default)]
pub(super) struct Trace {
    pub(super) actions: Vec<Value>,
    pub(super) observations: Vec<Value>,
}

impl Trace {
    pub(super) fn finish(self, shift: &Shift<'_>, root: &Path, map_sha: &str, map_version: &str) {
        assert_eq!(hash(&root.join("grand.yml")), map_sha);
        assert_eq!(map_version, format!("grand@{}", &map_sha[..12]));
        let world = shift.world();
        let route = grand_freight_route(world, shift.site().map).unwrap();
        let freight_map_sha256 = route.source_digests.map(|digest| {
            let digest = digest.expect("authored freight grid has a source digest");
            format!("{:x}", sha2::digest::Output::<Sha256>::from(digest))
        });
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let rounds = shift.server.runtime().rounds();
        let participants: Vec<_> = rounds.participants().iter().map(|participant| {
            json!({"id": shift.net(participant.entity.unwrap()), "role": participant.role})
        }).collect();
        let config = json!({
            "case": CASE, "preset": PRESET, "round": rounds.round().to_string(),
            "seed": seed.to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "map_sha256": map_sha, "map_version": map_version, "freight_map_sha256": freight_map_sha256,
            "map_source": "content/station/maps/grand.yml", "participants": participants,
            "first_tick": self.actions.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "conditions": [
                "Disposable ordinary StationGrand round with the original opt-in bounty and freight apparatus",
                "Cargo Technician, Quartermaster and Passenger join and ready normally. Cargo and Quartermaster use admitted bodies with their issued credentials",
                "Bound movement and Use print, pick up and pack the original paper, mapped steel stack of ten and mapped wrench. Only the bound Quartermaster launches the original crate",
                "The fixture packs the receiving store with twelve Wrenches before arrival and removes those same blockers after the observed capacity refusal",
                "After settlement, a controlled duplicate arrival calls the ordinary transport authority and is stale. Repeated bound console use also leaves one payment",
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
