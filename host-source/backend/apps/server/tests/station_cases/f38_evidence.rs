use std::{fs, io::Write, path::Path};

use crucible_loop::{SimRng, SimTime};

use super::{MapWitness, PRESET, SEED, Shift, Value, json};

pub(super) const CASE: &str = "F-38";

pub(super) struct Trace {
    pub(super) actions: Vec<Value>,
    pub(super) observations: Vec<Value>,
}

impl Trace {
    pub(super) fn finish(self, shift: &Shift<'_>, root: &Path, map: MapWitness) {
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
            "map_sha256": map.sha256, "map_version": map.version, "map_source": "content/station/maps/grand.yml",
            "participants": participants, "first_tick": self.actions.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "conditions": [
                "Bartender and Passenger use the ordinary Grand lobby and admission. The Bartender wears their issued Service credential",
                "A disposable round enables the original bar fixture on the authored deck with two finite doses and one glass",
                "Normal bound pickup, movement, drop, dispenser use and sip drive the serving. Invalid dispense and sip inputs are recorded controls",
                "The test configures the Passenger's existing needs profile and a separate queued dose before the sip to verify mixture and needs preservation",
                "The trace observes the server status and normal expiry. No stock client or stock presentation is part of this fixture",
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
