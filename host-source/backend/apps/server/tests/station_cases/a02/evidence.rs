//! Runtime evidence for the canonical authored A-02 server attempt.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crucible_ecs::{EntityUid, World};
use crucible_interaction::active_hand_item;
use crucible_items::{Item, ItemLocation, StorageContainer, equipped_item, item_location};
use crucible_loop::{CurrentRoundPhase, SimRng, SimTime};
use crucible_map::{MapGrid, Transform, get_tile};
use crucible_replication::{InputPayload, NeutralValue as N, PlayerInput};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::{EARS, Fixture, MapWitness};

const CASE: &str = "A-02";

pub(super) struct CaseEvidence {
    dir: PathBuf,
    actions: File,
    observations: File,
    first_action_tick: Option<u32>,
}

fn create(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .unwrap()
}

fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("network identity for evidence")
        .to_string()
}

fn parameter(value: &N) -> Value {
    match value {
        N::Entity(entity) => json!(entity.to_string()),
        N::Str(value) => json!(value.as_ref()),
        N::Bool(value) => json!(value),
        N::UInt(value) => json!(value),
        N::Struct(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, value)| (name.to_string(), parameter(value)))
                .collect(),
        ),
        _ => panic!("unexpected neutral value in A-02 input"),
    }
}

impl CaseEvidence {
    pub(super) fn open(dir: &Path) -> Self {
        Self {
            actions: create(dir, "actions.jsonl"),
            observations: create(dir, "observations.jsonl"),
            dir: dir.into(),
            first_action_tick: None,
        }
    }

    pub(super) fn action(&mut self, server: &TestServer, operation: &str, parameters: Value) {
        let tick = server.tick().0;
        self.first_action_tick.get_or_insert(tick);
        writeln!(
            self.actions,
            "{}",
            json!({
                "case": CASE, "operation": operation, "tick": tick,
                "round": server.runtime().rounds().round().to_string(), "parameters": parameters,
            })
        )
        .unwrap();
    }

    pub(super) fn input(
        &mut self,
        server: &TestServer,
        seat: usize,
        input: &PlayerInput,
        bound: bool,
    ) {
        assert!(bound, "A-02 uses bound input for every in-round action");
        let (action, data) = match &input.payload {
            InputPayload::Command(command) => (
                command.function.as_ref(),
                json!({
                    "target": command.target.map(|target| target.to_string()),
                    "state": format!("{:?}", command.state),
                }),
            ),
            InputPayload::Event(event) => (event.name.as_ref(), parameter(&event.value)),
        };
        let actor = server.session(seat).unwrap().entity().unwrap();
        self.action(
            server,
            action,
            json!({
                "seat": seat, "actor": net(server.runtime().world(), actor), "bound": bound,
                "sequence": input.sequence, "client_tick": input.client_tick.0, "payload": data,
            }),
        );
    }

    pub(super) fn observe(
        &mut self,
        world: &World,
        actor: EntityUid,
        item: EntityUid,
        bag: EntityUid,
        id: &str,
        expected: &str,
    ) {
        let pose = world.get::<Transform>(item).unwrap();
        let hand = active_hand_item(world, actor).unwrap();
        let storage = world.get::<StorageContainer>(bag).unwrap();
        let (actual, custody) = match item_location(world, item) {
            Some(ItemLocation::Equipment(place))
                if place.owner == actor
                    && pose.parent() == Some(actor)
                    && equipped_item(world, actor, &place.slot) == Some(item) =>
            {
                let state = if place.slot == EARS && hand.is_none() {
                    "ears"
                } else if hand == Some(item) {
                    "held"
                } else {
                    "unexpected"
                };
                (
                    state,
                    json!({"kind": "equipment", "owner": net(world, actor), "slot": place.slot}),
                )
            }
            Some(ItemLocation::Storage(place))
                if place.owner == bag
                    && pose.parent() == Some(bag)
                    && hand.is_none()
                    && equipped_item(world, actor, "back") == Some(bag)
                    && storage
                        .grid()
                        .get(item)
                        .is_some_and(|stored| stored.position == place.position) =>
            {
                (
                    "stored",
                    json!({"kind": "storage", "owner": net(world, bag),
                    "position": [place.position.x, place.position.y]}),
                )
            }
            None if hand.is_none()
                && pose.parent().is_some_and(|grid| {
                    world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(grid)
                        && get_tile(world, grid, MapGrid::tile_indices(pose.local_position()))
                            .is_some_and(|tile| !tile.is_empty())
                }) =>
            {
                ("floor", json!({"kind": "ground"}))
            }
            _ => ("unexpected", Value::Null),
        };
        let data = world.get::<Item>(item).unwrap();
        let local = pose.local_position();
        let phase = world.resource::<CurrentRoundPhase>().unwrap();
        writeln!(self.observations, "{}", json!({
            "case": CASE, "id": id, "expected": expected, "actual": actual,
            "tick": world.current_tick().0, "round": phase.round.to_string(),
            "actor": net(world, actor), "target": net(world, item),
            "details": {"prototype": world.entity_meta(item).unwrap().prototype(),
                "item_identity": data.identity().to_string(), "location_revision": data.location_revision(),
                "parent": pose.parent().map(|parent| net(world, parent)),
                "local_position": [local.x, local.y], "custody": custody,
                "worn_backpack": net(world, bag), "backpack_open_for_actor": storage.viewer() == Some(actor)},
        })).unwrap();
        assert_eq!(actual, expected, "{CASE}/{id}");
    }

    pub(super) fn finish(
        self,
        fixture: &Fixture<'_>,
        grid: EntityUid,
        first_tick: u32,
        map: MapWitness,
    ) {
        let server = &*fixture.server;
        let world = server.runtime().world();
        assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
        let participants: Vec<_> = server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .map(|entry| {
                json!({
                    "id": net(world, entry.entity.expect("admitted participant body")),
                    "name": entry.player.as_str(), "role": entry.role,
                })
            })
            .collect();
        writeln!(create(&self.dir, "config.json"), "{}", json!({
            "case": CASE, "preset": "StationGrand", "map_sha256": map.sha256, "map_version": map.version,
            "map_entities": map.entities, "grid": net(world, grid),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "seed": world.resource::<SimRng>().unwrap().seed().to_string(),
            "round": server.runtime().rounds().round().to_string(),
            "first_action_tick": self.first_action_tick.unwrap(), "first_tick": first_tick,
            "observed_tick": server.tick().0, "item": fixture.headset_net.to_string(),
            "item_identity": fixture.identity.to_string(), "participants": participants,
            "conditions": ["two virtual Testkit sessions with ordinary role admission",
                "medical headset issued by the MedicalDoctor kit",
                "bound protocol-neutral events and commands for all in-round actions"],
        })).unwrap();
    }
}
