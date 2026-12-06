//! Canonical receipt for the same Grand chemistry run.

use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use crucible_ecs::{EntityUid, World};
use crucible_loop::{SimRng, SimTime};
use serde_json::{Value, json};

use super::{MapWitness, PRESET, Round, SEED};

const CASE: &str = "E-28";

pub(super) struct Evidence {
    root: PathBuf,
    actions: Vec<Value>,
    checks: Vec<Value>,
}

pub(super) fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

fn output(root: &Path, name: &str) -> BufWriter<fs::File> {
    BufWriter::new(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(name))
            .unwrap(),
    )
}

fn journal(root: &Path, name: &str, entries: &[Value]) -> (u64, u64) {
    let tick = |entry: &Value| entry["tick"].as_u64().unwrap();
    assert!(
        entries
            .windows(2)
            .all(|rows| tick(&rows[0]) <= tick(&rows[1]))
    );
    let mut stream = output(root, name);
    for entry in entries {
        writeln!(stream, "{entry}").unwrap();
    }
    stream.flush().unwrap();
    (
        tick(entries.first().unwrap()),
        tick(entries.last().unwrap()),
    )
}

impl Evidence {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            actions: Vec::new(),
            checks: Vec::new(),
        }
    }

    pub(super) fn action(&mut self, round: String, tick: u32, operation: &str, parameters: Value) {
        self.actions.push(json!({
            "case": CASE, "round": round, "tick": tick,
            "operation": operation, "parameters": parameters,
        }));
    }

    pub(super) fn observe(
        &mut self,
        round: String,
        tick: u32,
        scope: (String, String),
        check: (&str, &str),
        details: Value,
    ) {
        let (actor, target) = scope;
        let (id, value) = check;
        self.checks.push(json!({
            "case": CASE, "round": round, "tick": tick, "actor": actor, "target": target,
            "id": id, "expected": value, "actual": value, "details": details,
        }));
    }

    pub(super) fn finish(&self, round: &Round<'_>, map: MapWitness) {
        let world = round.world();
        let (first_action_tick, last_action_tick) =
            journal(&self.root, "actions.jsonl", &self.actions);
        let (first_tick, observed_tick) = journal(&self.root, "observations.jsonl", &self.checks);
        assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
        let roster: Vec<_> = round.server.runtime().rounds().participants().iter()
            .map(|p| json!({"id": net(world, p.entity.unwrap()), "name": p.player.as_str(), "role": p.role}))
            .collect();
        assert_eq!(roster.len(), 2);
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let config = json!({
            "case": CASE, "preset": PRESET, "round": round.round_id(),
            "seed": seed.to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities, "participants": roster,
            "first_tick": first_tick, "observed_tick": observed_tick,
            "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
            "conditions": [
                "two virtual players admitted as Chemist and MedicalDoctor; the Chemist uses the regular role spawn and is also the patient",
                "an opt-in lab mounts the two dispenser outlets, ChemMaster dock, beaker, syringe and real isolated feeder on the existing medbay deck",
                "the test positions the doctor beside the lab, applies 800 raw Blunt damage to the Chemist and controls power loss and restoration for one feeder",
                "all custody changes, dispensing, mixing, metering and administration use ordinary commands; all substances and quanta are fictional game data",
            ],
        });
        let mut stream = output(&self.root, "config.json");
        writeln!(stream, "{config}").unwrap();
        stream.flush().unwrap();
    }
}
