use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

use sha2::{Digest, Sha256};

use super::*;

const SOURCES: [(&str, &str); 5] = [
    (
        "grand-wizard.yml",
        "content/station/prototypes/grand-wizard.yml",
    ),
    (
        "wizard-runtime.rs",
        "backend/extensions/ext-station/src/grand_wizard.rs",
    ),
    (
        "wizard-layout.rs",
        "backend/extensions/ext-station/src/grand_wizard/layout.rs",
    ),
    (
        "wizard-shop.rs",
        "backend/extensions/ext-station/src/grand_wizard/shop.rs",
    ),
    (
        "wizard-forms.rs",
        "backend/extensions/ext-station/src/grand_wizard/forms.rs",
    ),
];

fn rows(root: &Path, name: &str, values: &[Value]) {
    let mut file = File::create_new(root.join(name)).unwrap();
    for value in values {
        writeln!(file, "{value}").unwrap();
    }
}

pub(super) fn write(round: &Round<'_>, root: &Path, version: String) {
    let hash = |name| format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
    let grand = hash("grand.yml");
    let wizard_sources =
        SOURCES.map(|(name, source)| json!({"name": name, "source": source, "sha256": hash(name)}));
    assert_eq!(version, format!("grand@{}", &grand[..12]));
    let seed = round
        .world()
        .resource::<crucible_loop::SimRng>()
        .unwrap()
        .seed();
    assert_eq!(seed, SEED);
    let participants = [(WIZARD, "Passenger"), (CREW, "Janitor")].map(|(seat, role)| {
        let body = round.body(seat);
        assert!(
            round
                .world()
                .query::<Mind>()
                .into_snapshot()
                .into_iter()
                .any(|mind| {
                    round.world().get::<Mind>(mind).is_some_and(|mind| {
                        mind.body() == body
                            && mind.public_role() == Some(role)
                            && mind.user() == round.server.user(seat)
                    })
                })
        );
        json!({"id": round.net(body), "role": role, "session": round.server.user(seat).as_str()})
    });
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(),
        "round": round.server.runtime().rounds().round().to_string(),
        "tick_rate": round.world().resource::<crucible_loop::SimTime>().unwrap().tick_rate(),
        "map_source": "content/station/maps/grand.yml", "map_sha256": grand, "map_version": version,
        "first_tick": round.first_tick, "observed_tick": round.server.tick().0,
        "participants": participants, "wizard_sources": wizard_sources,
        "conditions": [
            "two ordinary virtual sessions with explicit Wizard lobby consent",
            "the originally admitted Wizard spawns in the separate lair by the round rule",
            "players use bound movement controls, physical shops, same-shuttle boarding and spells",
            "the test operator inserts one tagged interaction blocker only for the denied attack and removes it before the real cast",
            "the round ends under its normal timer policy and stores a frozen result"
        ]
    });
    rows(root, "actions.jsonl", &round.actions);
    rows(root, "observations.jsonl", &round.observations);
    rows(root, "config.json", &[config]);
}
