use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

use super::{GardenRun, PRESET, ROUND_SEED, Value, json};

fn write(root: &Path, name: &str, entries: &[Value]) {
    let mut output = BufWriter::new(File::create_new(root.join(name)).unwrap());
    for entry in entries {
        writeln!(output, "{entry}").unwrap();
    }
    output.flush().unwrap();
}

pub(super) fn write_case(root: &Path, run: GardenRun, conditions: &[&str]) {
    assert_eq!(run.seed, ROUND_SEED);
    let config = json!({
        "case": run.case, "preset": PRESET, "round": run.round, "seed": run.seed.to_string(),
        "tick_rate": run.tick_rate, "map_sha256": run.map.sha256, "map_version": run.map.version,
        "map_source": "content/station/maps/grand.yml",
        "participants": [{"id": run.actor, "role": run.role}],
        "first_tick": run.actions.first().unwrap()["tick"],
        "observed_tick": run.observations.last().unwrap()["tick"],
        "conditions": conditions
    });
    write(root, "config.json", &[config]);
    write(root, "actions.jsonl", &run.actions);
    write(root, "observations.jsonl", &run.observations);
}
