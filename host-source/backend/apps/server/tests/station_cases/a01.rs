//! U4.1 A-01 on the authored StationGrand map through ordinary role admission.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

use crucible_access::{AccessCredential, AccessDoor, AccessReader, check_access};
use crucible_ecs::{EntityUid, World};
use crucible_items::{
    Item, ItemLocation, StorageContainer, equipped_item, inventory_slots, item_location,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_players::{RolePriority, SessionStatus};
use crucible_roles::{RoleDocument, RoleSpawnPoint, SpawnPoint, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

const CASE: &str = "A-01";
const DOCTOR: &str = "MedicalDoctor";
const DOCTOR_NAME: &str = "a01-medical";
const WITNESS_NAME: &str = "a01-passenger";

fn new_file(directory: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(directory.join(name))
        .unwrap_or_else(|error| panic!("could not create {name}: {error}"))
}

fn write_record(file: &mut File, value: Value) {
    writeln!(file, "{value}").expect("write case evidence");
}

fn action(file: &mut File, server: &TestServer, operation: &str, parameters: Value) {
    let world = server.runtime().world();
    write_record(
        file,
        json!({
            "case": CASE,
            "operation": operation,
            "tick": world.current_tick().0,
            "round": server.runtime().rounds().round(),
            "parameters": parameters,
        }),
    );
}

fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("evidence entity has a network ID")
        .to_string()
}

struct Observation<'a> {
    world: &'a World,
    actor: EntityUid,
    target: EntityUid,
}

impl Observation<'_> {
    fn check(&self, file: &mut File, id: &str, expected: &str, actual: &str, details: Value) {
        let phase = self
            .world
            .resource::<CurrentRoundPhase>()
            .expect("observed round");
        write_record(
            file,
            json!({
                "case": CASE,
                "id": id,
                "expected": expected,
                "actual": actual,
                "tick": self.world.current_tick().0,
                "actor": net(self.world, self.actor),
                "target": net(self.world, self.target),
                "round": phase.round.to_string(),
                "details": details,
            }),
        );
        assert_eq!(actual, expected, "{CASE}/{id}");
    }
}

fn placed_in(world: &World, item: EntityUid, owner: EntityUid) {
    assert_eq!(
        world
            .get::<Transform>(item)
            .expect("equipment transform")
            .parent(),
        Some(owner)
    );
}

fn equipment(world: &World, owner: EntityUid, slot: &str) -> EntityUid {
    let item =
        equipped_item(world, owner, slot).unwrap_or_else(|| panic!("missing equipped {slot}"));
    placed_in(world, item, owner);
    item
}

fn prototype(world: &World, entity: EntityUid) -> &str {
    world
        .entity_meta(entity)
        .and_then(|meta| meta.prototype())
        .expect("evidence entity prototype")
}

fn access_tags(world: &World, card: EntityUid) -> String {
    world
        .get::<AccessCredential>(card)
        .expect("equipped ID credential")
        .tags()
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(",")
}

fn room_entity<C: crucible_ecs::Component>(
    world: &World,
    grid: EntityUid,
    point: Vec2,
) -> EntityUid {
    let mut matches = world
        .query::<(C, Transform)>()
        .into_snapshot()
        .into_iter()
        .filter(|&entity| {
            let transform = world.get::<Transform>(entity).unwrap();
            transform.parent() == Some(grid) && transform.local_position() == point
        });
    let entity = matches.next().expect("mapped fixture at exact position");
    assert!(matches.next().is_none(), "ambiguous mapped fixture");
    entity
}

fn admit(server: &mut TestServer, actions: &mut File, name: &str, role: &str) -> usize {
    action(actions, server, "join_lobby", json!({ "name": name }));
    let seat = server.join_lobby(name).unwrap();
    let user = server.user(seat).clone();
    action(
        actions,
        server,
        "set_preferences",
        json!({ "name": name, "role": role, "priority": "High" }),
    );
    set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([(role.to_owned(), RolePriority::High)]),
    );
    action(
        actions,
        server,
        "set_ready",
        json!({ "name": name, "ready": true }),
    );
    server.set_ready(seat, true);
    seat
}

fn admission(server: &TestServer, seat: usize) -> (EntityUid, &str) {
    let session = server.session(seat).expect("admitted session");
    assert_eq!(session.status(), SessionStatus::InGame);
    let actor = session.entity().expect("controlled participant body");
    let participant = server
        .runtime()
        .rounds()
        .participants()
        .iter()
        .find(|entry| &entry.player == server.user(seat))
        .expect("participant recorded in round");
    assert_eq!(participant.entity, Some(actor));
    (actor, &participant.role)
}

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4101;

use super::MapWitness;

pub(crate) fn run(
    server: &mut TestServer,
    directory: &Path,
    round_duration: Option<u64>,
    loaded_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut actions = new_file(directory, "actions.jsonl");
    let mut checks = new_file(directory, "observations.jsonl");
    let doctor = admit(server, &mut actions, DOCTOR_NAME, DOCTOR);
    let passenger = admit(server, &mut actions, WITNESS_NAME, "Passenger");
    action(
        &mut actions,
        server,
        "request_start",
        json!({ "source": "test operator" }),
    );
    server.runtime_mut().rounds_mut().request_start();
    action(&mut actions, server, "advance", json!({ "ticks": 1 }));
    server.step(1);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_eq!(server.runtime().rounds().participants().len(), 2);

    let (actor, role) = admission(server, doctor);
    let (control, control_role) = admission(server, passenger);
    let world = server.runtime().world();
    let transform = world
        .get::<Transform>(actor)
        .expect("admitted player transform");
    let grid = transform
        .grid_uid()
        .expect("player admitted to a StationGrand grid");
    assert_eq!(transform.parent(), Some(grid));
    assert_eq!(
        world.get::<Transform>(control).unwrap().grid_uid(),
        Some(grid)
    );
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let loaded = loaded_map(world);
    assert_eq!(loaded.version, format!("grand@{}", &loaded.sha256[..12]));
    write_record(
        &mut new_file(directory, "config.json"),
        json!({
            "case": CASE,
            "preset": crucible_rounds::active_preset(world).expect("active preset"),
            "map_sha256": loaded.sha256,
            "map_version": loaded.version,
            "map_entities": loaded.entities,
            "grid": net(world, grid),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "seed": world.resource::<SimRng>().unwrap().seed().to_string(),
            "round": server.runtime().rounds().round().to_string(),
            "observed_tick": world.current_tick().0,
            "lobby_seconds": 90,
            "round_seconds": round_duration,
            "participants": [
                { "id": net(world, actor), "name": DOCTOR_NAME, "role": role },
                { "id": net(world, control), "name": WITNESS_NAME, "role": control_role },
            ],
        }),
    );

    Observation {
        world,
        actor,
        target: actor,
    }
    .check(
        &mut checks,
        "job_admission",
        DOCTOR,
        role,
        json!({ "name": DOCTOR_NAME, "session_status": "InGame" }),
    );
    let spawn = room_entity::<RoleSpawnPoint>(world, grid, Vec2::new(14.5, 41.5));
    let marker = world
        .get::<SpawnPoint>(spawn)
        .expect("Grand job spawn marker");
    assert_eq!(marker.job.as_deref(), Some(DOCTOR));
    let position = transform.local_position();
    Observation {
        world,
        actor,
        target: spawn,
    }
    .check(
        &mut checks,
        "job_spawn",
        "MobHuman@14.5,41.5",
        &format!("{}@{},{}", prototype(world, actor), position.x, position.y),
        json!({ "grid": net(world, grid) }),
    );

    let bag = equipment(world, actor, "back");
    let headset = equipment(world, actor, "ears");
    Observation {
        world,
        actor,
        target: bag,
    }
    .check(
        &mut checks,
        "equipped_kit",
        "back=ClothingBackpack;ears=ClothingHeadsetMedical",
        &format!(
            "back={};ears={}",
            prototype(world, bag),
            prototype(world, headset)
        ),
        json!({ "back": net(world, bag), "ears": net(world, headset) }),
    );

    let mut keys = inventory_slots(world, headset)
        .filter_map(|slot| equipped_item(world, headset, slot))
        .collect::<Vec<_>>();
    keys.sort_unstable_by_key(|&key| (prototype(world, key), key));
    keys.iter().for_each(|&key| placed_in(world, key, headset));
    let key_names = keys
        .iter()
        .map(|&key| prototype(world, key))
        .collect::<Vec<_>>();
    Observation {
        world,
        actor,
        target: headset,
    }
    .check(
        &mut checks,
        "headset_keys",
        "EncryptionKeyCommon,EncryptionKeyMedical",
        &key_names.join(","),
        json!({ "keys": keys.into_iter().map(|key| net(world, key)).collect::<Vec<_>>() }),
    );

    assert!(world.has::<StorageContainer>(bag));
    let mut supplies = world.query::<Item>().into_snapshot().into_iter().filter(|&item| {
        matches!(item_location(world, item), Some(ItemLocation::Storage(location)) if location.owner == bag)
    }).collect::<Vec<_>>();
    supplies.sort_unstable_by_key(|&item| (prototype(world, item), item));
    supplies
        .iter()
        .for_each(|&item| placed_in(world, item, bag));
    let supply_names = supplies
        .iter()
        .map(|&item| prototype(world, item))
        .collect::<Vec<_>>();
    Observation { world, actor, target: bag }.check(&mut checks, "backpack_contents", "Brutepack1", &supply_names.join(","),
        json!({ "supplies": supplies.into_iter().map(|item| net(world, item)).collect::<Vec<_>>() }));

    let card = equipment(world, actor, "id");
    let document = world
        .get::<RoleDocument>(card)
        .expect("worn ID role document");
    let identity = format!(
        "{}|{}|{}|{}|{}",
        prototype(world, card),
        document.role,
        document.department,
        document.holder.as_deref().unwrap_or(""),
        access_tags(world, card)
    );
    Observation {
        world,
        actor,
        target: card,
    }
    .check(
        &mut checks,
        "worn_id",
        "MedicalIDCard|MedicalDoctor|Medical|a01-medical|Common,Medical",
        &identity,
        json!({ "slot": "id" }),
    );

    let control_card = equipment(world, control, "id");
    let control_identity = format!(
        "{}|{}|{}",
        control_role,
        prototype(world, control_card),
        access_tags(world, control_card)
    );
    Observation {
        world,
        actor: control,
        target: control_card,
    }
    .check(
        &mut checks,
        "passenger_control_id",
        "Passenger|PassengerIDCard|Common",
        &control_identity,
        json!({ "slot": "id" }),
    );
    let reader = room_entity::<AccessDoor>(world, grid, Vec2::new(21.5, 43.5));
    let required = [BTreeSet::from(["Medical".to_owned()])];
    assert_eq!(
        world
            .get::<AccessReader>(reader)
            .expect("mapped medical access reader")
            .alternatives(),
        required.as_slice()
    );

    let world = server.runtime_mut().world_mut();
    for (subject, id, credential, expected) in [
        (actor, "medical_access", card, "allow"),
        (control, "passenger_access", control_card, "deny"),
    ] {
        let actual = if check_access(world, subject, reader) {
            "allow"
        } else {
            "deny"
        };
        Observation { world, actor: subject, target: reader }.check(&mut checks, id, expected, actual,
            json!({ "credential": net(world, credential), "alternatives": &required, "position": [21.5, 43.5] }));
    }
}
