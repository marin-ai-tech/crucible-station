use std::{fs, io::Write, path::Path};

use crucible_ecs::EntityUid;
use crucible_loop::SimTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::{
    AccessDoor, AccessReader, ISSUE_PROTOTYPE, RACK_SLOT, Transform, equipment_location,
};
use super::{CREW, Physics, SEED, Shift, WARDEN, equipped_item};

pub(super) const CASE: &str = "H-49";
const FIXTURE: &str = "grand-armory.yml";

pub(in super::super) struct Trace {
    round: u32,
    actor: String,
    crew: Vec<Value>,
    pub(super) signed_map: Option<String>,
    rows: Vec<Value>,
}

impl Trace {
    pub(super) fn new(shift: &Shift<'_>, signed_map: Option<String>) -> Self {
        Self {
            round: shift.armory().installation.round,
            actor: shift.net(shift.actor(WARDEN)),
            crew: shift
                .crew()
                .into_iter()
                .map(|person| {
                    json!({
                        "id": person["id"], "role": person["role"],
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
            assert_eq!(loaded, &map_hash, "H-49 must use the packaged Grand map");
        }
        let config = json!({
            "case": CASE, "preset": super::PRESET, "round": self.round.to_string(),
            "seed": SEED.to_string(), "tick_rate": shift.world().resource::<SimTime>().unwrap().tick_rate(),
            "participants": self.crew,
            "first_tick": self.rows.first().unwrap()["tick"],
            "observed_tick": self.rows.last().unwrap()["tick"],
            "map_source": "content/station/maps/grand.yml", "map_sha256": map_hash,
            "fixture_sources": [{
                "name": FIXTURE, "source": format!("content/station/prototypes/{FIXTURE}"),
                "sha256": hash(root, FIXTURE),
            }],
            "conditions": [
                "The Warden and Detective take their existing roles and use the original Grand deck.",
                "The Warden takes the original stocked item, walks through two normal gates and drops it outside for the Detective.",
                "The operator only removes and restores the Warden's credential and requests a normal restart.",
            ],
        });
        write(root, "config.json", &[config]);
        write(root, "actions.jsonl", &shift.actions);
        write(root, "observations.jsonl", &self.rows);
    }
}

fn reading(shift: &Shift<'_>) -> Value {
    let world = shift.world();
    let armory = shift.armory();
    let site = armory.installation;
    let item = world.get::<Transform>(site.item).unwrap();
    let at = item.world_position();
    let gates: Vec<_> = [site.west, site.east, site.north]
        .into_iter()
        .map(|gate| {
            let pose = world.get::<Transform>(gate).unwrap();
            let at = pose.local_position();
            json!({
                "id": shift.net(gate), "local": [at.x, at.y], "anchored": pose.anchored(),
                "grid": pose.parent().map(|parent| shift.net(parent)),
                "allowed": world.get::<AccessReader>(gate).unwrap().alternatives(),
                "open": world.get::<AccessDoor>(gate).unwrap().is_open(),
                "collides": world.get::<Physics>(gate).unwrap().can_collide,
            })
        })
        .collect();
    json!({
        "round": site.round, "grid": shift.net(site.grid), "rack": shift.net(site.rack),
        "crew": shift.crew(),
        "gates": gates,
        "item": {
            "id": shift.net(site.item), "prototype": world.entity_meta(site.item).unwrap().prototype(),
            "parent": item.parent().map(|parent| shift.net(parent)), "at": [at.x, at.y],
            "equipped": equipment_location(world, site.item).map(|location| shift.net(location.owner)),
            "slot": equipment_location(world, site.item).map(|location| location.slot.as_str()),
            "magazine": equipped_item(world, site.item, "gun_magazine").map(|entity| shift.net(entity)),
            "chamber": equipped_item(world, site.item, "gun_chamber").map(|entity| shift.net(entity)),
        },
        "issue_items": world.entities().into_iter().filter(|&entity| {
            !world.terminating_or_deleted(entity)
                && world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(ISSUE_PROTOTYPE)
        }).count(),
        "rack_stock": equipped_item(world, site.rack, RACK_SLOT).map(|entity| shift.net(entity)),
        "issued_to": armory.issued_to.map(|actor| shift.net(actor)),
        "held": (0..CREW.len()).map(|seat| shift.held(seat).map(|entity| shift.net(entity))).collect::<Vec<_>>(),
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
