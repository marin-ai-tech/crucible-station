use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use crucible_loop::SimRng;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::*;

const CASE: &str = "M-85";
const MAP_SOURCE: &str = "backend/extensions/ext-station/src/deathmatch.rs";
pub(crate) const SEED: u64 = 85_001;

#[derive(Default)]
struct Evidence {
    actions: Vec<Value>,
    observations: Vec<Value>,
}

pub(super) fn start(server: &mut TestServer, alpha: usize, bravo: usize) {
    if server.runtime().world().resource::<Evidence>().is_none() {
        return;
    }
    let world = server.runtime().world();
    let arena = arena(server);
    assert_eq!(arena.pads.len(), 15);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let tile = get_tile(world, arena.grid, Vector2i::new(x, y)).unwrap();
            assert!(!tile.is_empty());
        }
    }
    let bodies = [body(server, alpha), body(server, bravo)];
    let seats: Vec<_> = [alpha, bravo]
        .iter()
        .map(|&seat| {
            let player = server.user(seat);
            let entry = &arena.seats[player];
            let point = arena.pads[entry.pad].point;
            assert_eq!(position(server, entry.body), point);
            json!({"player": player.as_str(), "body": uid(server, entry.body).to_string(),
                "pad": [point.x, point.y]})
        })
        .collect();
    let participants = server.runtime().rounds().participants();
    assert_eq!(participants.len(), seats.len());
    assert!(
        participants
            .iter()
            .all(|participant| participant.role == ROLE)
    );
    let parameters = json!({"arena": ARENA, "preset": PRESET,
        "grid": uid(server, arena.grid).to_string(), "dimensions": [WIDTH, HEIGHT],
        "capacity": arena.pads.len(), "seats": seats,
        "source_sha256": format!("{:x}", Sha256::digest(ARENA_SOURCE))});
    action(server, "ready_admission", parameters.clone());
    observe(
        server,
        "authored_arena_admission",
        bodies[0],
        bodies[1],
        parameters,
    );
}

pub(super) fn input(server: &mut TestServer, seat: usize, input: &PlayerInput, bound: bool) {
    if server.runtime().world().resource::<Evidence>().is_none() {
        return;
    }
    let payload = match &input.payload {
        InputPayload::Command(command) => json!({"function": command.function.as_ref(),
            "target": command.target.map(|target| target.to_string())}),
        InputPayload::Event(event) => {
            let kind = match event.value.field("kind") {
                Some(NeutralValue::Str(kind)) => Some(kind.as_ref()),
                _ => None,
            };
            let target = match event.value.field("target") {
                Some(NeutralValue::Entity(target)) => Some(target.to_string()),
                _ => None,
            };
            json!({"event": event.name.as_ref(), "kind": kind, "target": target})
        }
    };
    let parameters = json!({"actor": uid(server, body(server, seat)).to_string(),
        "connection": server.session(seat).unwrap().connection().0,
        "client_tick": input.client_tick.0, "sequence": input.sequence, "payload": payload});
    action(
        server,
        if bound {
            "bound_input"
        } else {
            "unbound_probe"
        },
        parameters,
    );
}

pub(super) fn action(server: &mut TestServer, operation: &str, parameters: Value) {
    let tick = server.tick().0;
    let round = server.runtime().rounds().round().to_string();
    if let Some(evidence) = server.runtime_mut().world_mut().resource_mut::<Evidence>() {
        evidence
            .actions
            .push(json!({"case": CASE, "tick": tick, "round": round,
            "operation": operation, "parameters": parameters}));
    }
}

pub(super) fn observe(
    server: &mut TestServer,
    id: &str,
    actor: EntityUid,
    target: EntityUid,
    details: Value,
) {
    if server.runtime().world().resource::<Evidence>().is_none() {
        return;
    }
    let tick = server.tick().0;
    let round = server.runtime().rounds().round().to_string();
    let actor = uid(server, actor).to_string();
    let target = uid(server, target).to_string();
    let evidence = server
        .runtime_mut()
        .world_mut()
        .resource_mut::<Evidence>()
        .unwrap();
    evidence
        .observations
        .push(json!({"case": CASE, "id": id, "expected": "pass",
        "actual": "pass", "tick": tick, "round": round, "actor": actor, "target": target,
        "details": details}));
}

fn write_rows(root: &Path, name: &str, rows: &[Value]) {
    let mut writer = BufWriter::new(File::create_new(root.join(name)).unwrap());
    for row in rows {
        writeln!(writer, "{row}").unwrap();
    }
    writer.flush().unwrap();
}

pub(super) fn run(server: &mut TestServer, root: &Path, witnessed: impl FnOnce(&World)) {
    assert_eq!(
        fs::read(root.join("arena-layout.rs")).unwrap(),
        ARENA_SOURCE
    );
    let world = server.runtime().world();
    let seed = world.resource::<SimRng>().unwrap().seed();
    let tick_rate = world.resource::<SimTime>().unwrap().tick_rate();
    server
        .runtime_mut()
        .world_mut()
        .insert_resource(Evidence::default());
    play_score_limit(server, witnessed);
    let evidence = server.runtime().world().resource::<Evidence>().unwrap();
    write_rows(root, "actions.jsonl", &evidence.actions);
    write_rows(root, "observations.jsonl", &evidence.observations);
    let admission = &evidence.actions[0]["parameters"];
    let participants: Vec<_> = admission["seats"].as_array().unwrap().iter().map(|seat| {
        json!({"id": seat["body"], "role": ROLE, "user": seat["player"], "pad": seat["pad"]})
    }).collect();
    let first = evidence.observations.first().unwrap();
    let last = evidence.observations.last().unwrap();
    let config = json!({
        "case": CASE, "preset": PRESET, "round": first["round"],
        "seed": seed.to_string(), "tick_rate": tick_rate,
        "map_source": MAP_SOURCE, "map_sha256": admission["source_sha256"],
        "participants": participants, "first_tick": first["tick"], "observed_tick": last["tick"],
        "conditions": [
            "Two synthetic virtual sessions set Ready on the authored Crucible Ring",
            "The test operator starts the round and puts actors at controlled combat positions",
            "The test occupies a pad and disconnects a session to exercise delayed returns",
            "Scoring uses ordinary bound pickup, combat toggle and light attacks",
            "The shared rule ends the round and freezes its scoreboard"
        ]
    });
    write_rows(root, "config.json", &[config]);
}
