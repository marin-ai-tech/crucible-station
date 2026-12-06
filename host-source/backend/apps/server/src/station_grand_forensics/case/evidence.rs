use std::{fs, io::Write, path::Path};

use crucible_ecs::EntityUid;
use crucible_loop::SimTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Analysis, DETECTIVE, ROLES, SEED, Shift, TracePair, equipped_item};

pub(super) const CASE: &str = "H-48";
const FIXTURE: &str = "grand-forensics.yml";

pub(in super::super) struct Trace {
    round: u32,
    actor: String,
    party: Vec<Value>,
    pub(super) signed_map: Option<String>,
    rows: Vec<Value>,
}

impl Trace {
    pub(super) fn new(shift: &Shift<'_>, signed_map: Option<String>) -> Self {
        Self {
            round: shift.investigation().workbench.round,
            actor: shift.net(shift.actor(DETECTIVE)),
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
        self.rows.push(json!({
            "case": CASE, "round": self.round.to_string(), "actor": self.actor,
            "tick": shift.server.tick().0, "id": id, "target": shift.net(target),
            "expected": "pass", "actual": "pass", "details": reading(shift),
        }));
    }

    pub(crate) fn write(&self, shift: &Shift<'_>, root: &Path) {
        let map_hash = hash(root, "grand.yml");
        if let Some(loaded) = &self.signed_map {
            assert_eq!(loaded, &map_hash, "H-48 must use the packaged Grand map");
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
                "All three players take their normal roles and move on the original Grand deck.",
                "The Warden opens the case. The Research Director provides a separate reference with a shared fibre code.",
                "The Detective collects both traces with one physical kit and receives the analysis privately.",
                "The operator only removes and restores the Detective's credential and requests a normal restart.",
            ],
        });
        write(root, "config.json", &[config]);
        write(root, "actions.jsonl", &shift.actions);
        write(root, "observations.jsonl", &self.rows);
    }
}

fn fingerprint_text(fingerprint: u64) -> String {
    format!("{fingerprint:016x}")
}

fn traces(pair: &TracePair) -> Value {
    json!({"fingerprint": fingerprint_text(pair.fingerprint), "fibre": pair.fibre})
}

fn reading(shift: &Shift<'_>) -> Value {
    let investigation = shift.investigation();
    let bench = investigation.workbench;
    let analysis = investigation
        .analysis
        .as_ref()
        .map(|outcome| match outcome {
            Analysis::Incomplete => json!({"state": "incomplete"}),
            Analysis::NoMatch => json!({"state": "no_match"}),
            Analysis::Ambiguous => json!({"state": "ambiguous"}),
            Analysis::Match(actor) => json!({"state": "match", "id": shift.net(*actor)}),
        });
    let addresses: Vec<_> = ROLES
        .iter()
        .map(|(name, _)| format!("Both traces match {name}."))
        .collect();
    json!({
        "round": bench.round,
        "bench": {
            "grid": shift.net(bench.grid), "case": shift.net(bench.case), "stand": shift.net(bench.stand),
            "analyzer": shift.net(bench.analyzer), "kit": shift.net(bench.kit),
        },
        "party": shift.party(),
        "latent": investigation.latent.as_ref().map(traces),
        "kit_fingerprint": investigation.fingerprint.map(fingerprint_text),
        "kit_fibre": investigation.fibre,
        "held": shift.held(DETECTIVE).map(|item| shift.net(item)),
        "worn_card": equipped_item(shift.world(), shift.actor(DETECTIVE), "id").map(|item| shift.net(item)),
        "references": investigation.references.iter().map(|(actor, reference)| {
            json!({"id": shift.net(*actor), "traces": traces(&reference.traces), "label": reference.label})
        }).collect::<Vec<_>>(),
        "analysis": analysis,
        "matching_messages": (0..ROLES.len()).map(|seat| {
            addresses.iter().map(|message| shift.reports(seat, message)).sum::<usize>()
        }).collect::<Vec<_>>(),
    })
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
