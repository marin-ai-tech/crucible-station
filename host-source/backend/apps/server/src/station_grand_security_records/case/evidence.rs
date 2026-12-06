use std::{fs, io::Write, path::Path};

use crucible_loop::SimTime;
use sha2::{Digest, Sha256};

use super::*;

pub(super) const CASE: &str = "H-47";
const FIXTURE: &str = "grand-security-records.yml";

pub(super) struct Trace {
    round: u32,
    officer: String,
    participants: Vec<Value>,
    rows: Vec<Value>,
}

impl Trace {
    pub(super) fn start(shift: &mut Shift<'_>) -> Self {
        shift.actions = Some(Vec::new());
        Self {
            round: shift.records().site.round,
            officer: shift.net(shift.actor(OFFICER)).to_string(),
            participants: PARTY
                .iter()
                .enumerate()
                .map(|(index, (name, role))| {
                    json!({
                        "id": shift.net(shift.actor(index)).to_string(),
                        "name": name,
                        "role": role,
                    })
                })
                .collect(),
            rows: Vec::new(),
        }
    }

    pub(super) fn observe(&mut self, shift: &Shift<'_>, id: &str, extra: Value) {
        let site = shift.records().site;
        self.rows.push(json!({
            "case": CASE, "round": self.round.to_string(), "actor": self.officer,
            "tick": shift.server.tick().0, "id": id, "target": shift.net(site.terminal).to_string(),
            "expected": "pass", "actual": "pass", "details": reading(shift, extra),
        }));
    }

    pub(super) fn write(&self, shift: &Shift<'_>, root: &Path, signed_map: Option<String>) {
        let map_hash = hash(root, "grand.yml");
        if let Some(loaded) = signed_map {
            assert_eq!(loaded, map_hash, "H-47 must use the packaged Grand map");
        }
        let config = json!({
            "case": CASE, "preset": super::PRESET, "round": self.round.to_string(),
            "seed": SEED.to_string(), "tick_rate": shift.world().resource::<SimTime>().unwrap().tick_rate(),
            "participants": self.participants,
            "first_tick": self.rows.first().unwrap()["tick"],
            "observed_tick": self.rows.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_hash,
            "fixture_sources": [{
                "name": FIXTURE, "source": format!("content/station/prototypes/{FIXTURE}"),
                "sha256": hash(root, FIXTURE),
            }],
            "conditions": [
                "StationGrand loads one opt-in authored records terminal. The officer and two passengers take their normal roles and move on foot.",
                "The officer opens the terminal and removes and restores the same worn ID through ordinary inputs.",
                "The harness submits a former control generation and requests full frames and a round restart.",
                "HUD evidence comes from the authorized virtual client's neutral frame. Stock graphics are outside this run.",
            ],
        });
        write(root, "config.json", &[config]);
        write(root, "actions.jsonl", shift.actions.as_deref().unwrap());
        write(root, "observations.jsonl", &self.rows);
    }
}

fn reading(shift: &Shift<'_>, extra: Value) -> Value {
    let world = shift.world();
    let state = shift.records();
    let pose = world.get::<Transform>(state.site.terminal).unwrap();
    let cell = pose.local_position();
    let members: Vec<_> = PARTY.iter().enumerate().map(|(index, _)| {
        let actor = shift.actor(index);
        let client = shift.server.client(shift.seats[index]);
        let officer = shift.net(shift.actor(OFFICER));
        let p = shift.position(index);
        json!({
            "id": shift.net(actor).to_string(), "position": [p.x, p.y],
            "worn": equipped_item(world, actor, "id").map(|item| shift.net(item).to_string()),
            "held": active_hand_item(world, actor).unwrap().map(|item| shift.net(item).to_string()),
            "officer_visible": client.entities.contains_key(&officer),
            "has_records_view": client.entities.values().any(|state| state.component(view::COMPONENT).is_some()),
            "last_full": client.frames.iter().rfind(|frame| frame.is_full()).map(|frame| frame.to_tick.0),
        })
    }).collect();
    let records: Vec<_> = state
        .entries
        .iter()
        .map(|(&id, record)| {
            let (actor, _) = subject(world, state.site, record.mind).unwrap();
            json!({
                "id": id, "actor": shift.net(actor).to_string(),
                "status": record.status.label(), "revision": record.revision,
            })
        })
        .collect();
    let panel = shift.view(OFFICER).and_then(|view| view.field("panel"));
    let panel =
        panel.and_then(|panel| {
            let N::List(rows) = panel.field("rows")? else {
                panic!("invalid records panel");
            };
            let rows: Vec<_> = rows.iter().map(|row| {
            json!({
                "id": uint(row.field("record")), "actor": entity(row.field("actor")),
                "status": string(row.field("status")), "revision": uint(row.field("revision")),
            })
        }).collect();
            Some(json!({
                "window": uint(panel.field("window")), "terminal": entity(panel.field("terminal")),
                "rows": rows,
            }))
        });
    let markers: Vec<_> = shift
        .markers()
        .iter()
        .map(|marker| {
            json!({
                "actor": entity(marker.field("actor")), "icon": string(marker.field("icon")),
                "revision": uint(marker.field("revision")),
            })
        })
        .collect();
    json!({
        "round": state.site.round, "grid": shift.net(state.site.grid).to_string(),
        "cell": [cell.x, cell.y], "anchored": pose.anchored() && pose.parent() == Some(state.site.grid),
        "members": members, "records": records, "panel": panel, "markers": markers, "extra": extra,
    })
}

pub(super) fn input(input: &PlayerInput) -> Value {
    let mut observed = match &input.payload {
        InputPayload::Command(command) => {
            let state = match command.state {
                ButtonState::Down => "Down",
                ButtonState::Up => "Up",
            };
            json!({
                "kind": "command", "name": command.function.as_ref(), "state": state,
                "target": command.target.map(|id| id.to_string()),
            })
        }
        InputPayload::Event(event) if event.name.as_ref() == WRITE_EVENT => json!({
            "kind": "event", "name": WRITE_EVENT, "terminal": entity(event.value.field("terminal")),
            "window": uint(event.value.field("window")), "record": uint(event.value.field("record")),
            "revision": uint(event.value.field("revision")), "status": string(event.value.field("status")),
        }),
        InputPayload::Event(event) => {
            assert_eq!(event.name.as_ref(), STORE_HELD_ITEM);
            json!({"kind": "event", "name": STORE_HELD_ITEM, "slot": string(Some(&event.value))})
        }
    };
    observed["client_tick"] = json!(input.client_tick.0);
    observed["sequence"] = json!(input.sequence);
    observed
}

fn entity(value: Option<&N>) -> String {
    let Some(N::Entity(id)) = value else {
        panic!("missing entity field");
    };
    id.to_string()
}

fn string(value: Option<&N>) -> &str {
    let Some(N::Str(text)) = value else {
        panic!("missing text field");
    };
    text.as_ref()
}

fn hash(root: &Path, file: &str) -> String {
    format!("{:x}", Sha256::digest(fs::read(root.join(file)).unwrap()))
}

fn write(root: &Path, file: &str, rows: &[Value]) {
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(root.join(file))
        .unwrap();
    for row in rows {
        writeln!(output, "{row}").unwrap();
    }
}
