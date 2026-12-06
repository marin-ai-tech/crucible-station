use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

use sha2::{Digest, Sha256};

use super::*;

const CASE: &str = "M-78";
const SOURCES: [(&str, &str); 3] = [
    (
        "grand-revenant.yml",
        "content/station/prototypes/grand-revenant.yml",
    ),
    (
        "revenant-runtime.rs",
        "backend/extensions/ext-station/src/grand_revenant.rs",
    ),
    (
        "damage-transaction.rs",
        "backend/crates/crucible-damage/src/operation.rs",
    ),
];

pub(super) struct Trace {
    config: Value,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl Trace {
    pub(super) fn new(
        witness: &Witness<'_>,
        crew: EntityUid,
        observer: EntityUid,
        map_version: String,
    ) -> Self {
        let world = witness.world();
        let participants = [(CREW, crew, "Passenger"), (GUEST, observer, "Observer")].map(|(seat, body, role)| json!({
            "id": witness.net(body).to_string(), "role": role, "session": witness.server.user(seat).as_str()
        }));
        let config = json!({
            "case": CASE, "preset": PRESET, "round": witness.run().round.to_string(),
            "seed": world.resource::<crucible_loop::SimRng>().unwrap().seed().to_string(),
            "tick_rate": world.resource::<crucible_loop::SimTime>().unwrap().tick_rate(),
            "map_source": "content/station/maps/grand.yml",
            "map_version": map_version,
            "participants": participants, "first_tick": witness.server.tick().0,
            "conditions": ["ordinary Passenger LateJoin and Observe server admissions", "bound movement and Use on the authored Arrivals deck", "direct Blunt damage negative control", "the original staff uses ordinary bound Holy combat, Results and cleanup"]
        });
        Self {
            config,
            actions: Vec::new(),
            observations: Vec::new(),
        }
    }

    pub(super) fn observe(
        &mut self,
        tick: u32,
        id: &str,
        expected: &str,
        actor: &str,
        target: &str,
        details: Value,
    ) {
        self.observations.push(json!({"case": CASE, "round": self.config["round"], "tick": tick,
            "id": id, "expected": expected, "actual": expected, "actor": actor, "target": target, "details": details}));
    }

    pub(super) fn input(
        &mut self,
        tick: u32,
        seat: usize,
        actor: NetEntity,
        input: &PlayerInput,
        bound: bool,
    ) {
        let body = match &input.payload {
            InputPayload::Command(command) => json!({"function": command.function.as_ref(),
                "state": format!("{:?}", command.state), "target": command.target.map(|uid| uid.to_string())}),
            InputPayload::Event(event) => {
                let entity = |key| match event.value.field(key) {
                    Some(NeutralValue::Entity(uid)) => Some(uid.to_string()),
                    _ => None,
                };
                json!({"event": event.name.as_ref(), "target": entity("target"), "weapon": entity("weapon")})
            }
        };
        self.actions.push(
            json!({"case": CASE, "round": self.config["round"], "tick": tick,
            "input_tick": input.client_tick.0, "sequence": input.sequence, "seat": seat,
            "actor": actor.to_string(), "bound": bound, "body": body}),
        );
    }
}

fn write_rows(root: &Path, name: &str, values: &[Value]) {
    let mut output = File::create_new(root.join(name)).unwrap();
    for value in values {
        writeln!(output, "{value}").unwrap();
    }
}

pub(super) fn write(witness: &mut Witness<'_>, root: &Path) {
    let digest = |name| format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
    let mut trace = witness.trace.take().unwrap();
    let grand = digest("grand.yml");
    assert_eq!(
        trace.config["map_version"],
        format!("grand@{}", &grand[..12])
    );
    trace.config["map_sha256"] = json!(grand);
    trace.config["observed_tick"] = json!(witness.server.tick().0);
    trace.config["revenant_sources"] = json!(
        SOURCES
            .map(|(name, source)| json!({"name": name, "source": source, "sha256": digest(name)}))
    );
    write_rows(root, "actions.jsonl", &trace.actions);
    write_rows(root, "observations.jsonl", &trace.observations);
    write_rows(root, "config.json", &[trace.config]);
}
