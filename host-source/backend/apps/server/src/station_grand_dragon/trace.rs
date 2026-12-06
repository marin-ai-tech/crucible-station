use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::*;

const CASE: &str = "M-77";
const SOURCES: [(&str, &str); 2] = [
    (
        "grand-dragon.yml",
        "content/station/prototypes/grand-dragon.yml",
    ),
    (
        "dragon-runtime.rs",
        "backend/extensions/ext-station/src/grand_dragon.rs",
    ),
];

pub(super) struct Trace {
    config: Value,
    pub(super) actions: Vec<Value>,
    pub(super) observations: Vec<Value>,
}

impl Trace {
    pub(super) fn new(
        trial: &Trial<'_>,
        crew: EntityUid,
        observer: EntityUid,
        other: EntityUid,
        map_version: String,
    ) -> Self {
        let world = trial.world();
        let participants = [(CREW_SEAT, crew, "Passenger"), (GUEST_SEAT, observer, "Observer"),
            (OTHER_SEAT, other, "Observer")].map(|(seat, body, role)| json!({
                "id": trial.net(body).to_string(), "role": role, "session": trial.server.user(seat).as_str()
            }));
        let config = json!({
            "case": CASE, "preset": PRESET, "round": trial.run().round.to_string(),
            "seed": world.resource::<crucible_loop::SimRng>().unwrap().seed().to_string(),
            "tick_rate": world.resource::<crucible_loop::SimTime>().unwrap().tick_rate(),
            "map_source": "content/station/maps/grand.yml",
            "map_version": map_version,
            "participants": participants, "first_tick": trial.server.tick().0,
            "conditions": ["ordinary queued Passenger LateJoin and Observer admissions", "bound input on the authored Arrivals deck", "the original dragon and pike use ordinary movement and combat", "the common round rule reaches Results and normal cleanup"]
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
        actor: String,
        target: String,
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
        payload: &PlayerInput,
        bound: bool,
    ) {
        let body = match &payload.payload {
            InputPayload::Command(command) => json!({"function": command.function.as_ref(),
                "state": format!("{:?}", command.state), "target": command.target.map(|uid| uid.to_string())}),
            InputPayload::Event(event) => {
                let entity = |key| match event.value.field(key) {
                    Some(NeutralValue::Entity(entity)) => Some(entity.to_string()),
                    _ => None,
                };
                json!({"event": event.name.as_ref(), "target": entity("target"), "weapon": entity("weapon")})
            }
        };
        self.actions.push(
            json!({"case": CASE, "round": self.config["round"], "tick": tick,
            "input_tick": payload.client_tick.0, "sequence": payload.sequence, "seat": seat,
            "actor": actor.to_string(), "bound": bound, "body": body}),
        );
    }
}

fn write_rows(root: &Path, name: &str, values: &[Value]) {
    let mut file = File::create_new(root.join(name)).unwrap();
    for value in values {
        writeln!(file, "{value}").unwrap();
    }
}

pub(super) fn write(trial: &mut Trial<'_>, root: &Path) {
    let digest = |name| format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
    let mut trace = trial.trace.take().unwrap();
    let grand = digest("grand.yml");
    assert_eq!(
        trace.config["map_version"],
        format!("grand@{}", &grand[..12])
    );
    trace.config["map_sha256"] = json!(grand);
    trace.config["observed_tick"] = json!(trial.server.tick().0);
    trace.config["dragon_sources"] = json!(
        SOURCES
            .map(|(name, source)| json!({"name": name, "source": source, "sha256": digest(name)}))
    );
    write_rows(root, "actions.jsonl", &trace.actions);
    write_rows(root, "observations.jsonl", &trace.observations);
    write_rows(root, "config.json", &[trace.config]);
}
