//! Receipts from the authored A-04 kitchen scenario.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_items::Item;
use crucible_loop::{SimRng, SimTime};
use crucible_map::Transform;
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::{MapWitness, PRESET};

const CASE: &str = "A-04";

pub(super) struct Subject {
    pub(super) actor: EntityUid,
    food: NetEntity,
    identity: u64,
}

impl Subject {
    pub(super) fn new(world: &World, actor: EntityUid, food: EntityUid) -> Self {
        Self {
            actor,
            food: world.net_entity(food).unwrap(),
            identity: world.get::<Item>(food).unwrap().identity(),
        }
    }
}

#[derive(Default)]
struct Ticks(Option<(u32, u32)>);

impl Ticks {
    fn record(&mut self, tick: u32) {
        let ticks = self.0.get_or_insert((tick, tick));
        assert!(tick >= ticks.1);
        ticks.1 = tick;
    }

    fn bounds(self) -> (u32, u32) {
        self.0.expect("recorded evidence ticks")
    }
}

pub(super) struct Evidence {
    dir: PathBuf,
    actions: File,
    observations: File,
    action_ticks: Ticks,
    observation_ticks: Ticks,
}

fn create(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .unwrap()
}

pub(super) fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("network identity")
        .to_string()
}

impl Evidence {
    pub(super) fn open(dir: &Path) -> Self {
        Self {
            actions: create(dir, "actions.jsonl"),
            observations: create(dir, "observations.jsonl"),
            dir: dir.into(),
            action_ticks: Ticks::default(),
            observation_ticks: Ticks::default(),
        }
    }

    pub(super) fn action(&mut self, server: &TestServer, operation: &str, parameters: Value) {
        let tick = server.tick().0;
        self.action_ticks.record(tick);
        writeln!(
            self.actions,
            "{}",
            json!({
                "case": CASE, "operation": operation, "parameters": parameters, "tick": tick,
                "round": server.runtime().rounds().round().to_string(),
            })
        )
        .unwrap();
    }

    pub(super) fn observation(
        &mut self,
        server: &TestServer,
        subject: &Subject,
        id: &str,
        expected: &str,
        actual: &str,
        details: Value,
    ) {
        let world = server.runtime().world();
        let tick = world.current_tick().0;
        self.observation_ticks.record(tick);
        writeln!(
            self.observations,
            "{}",
            json!({
                "case": CASE, "id": id, "expected": expected, "actual": actual, "tick": tick,
                "round": server.runtime().rounds().round().to_string(),
                "actor": net(world, subject.actor), "target": subject.food.to_string(),
                "details": details, "item_identity": subject.identity.to_string(),
            })
        )
        .unwrap();
    }

    pub(super) fn finish(self, server: &TestServer, subject: &Subject, map: MapWitness) {
        let world = server.runtime().world();
        assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
        let participants: Vec<_> = server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .map(|entry| {
                json!({
                    "id": net(world, entry.entity.expect("admitted body")),
                    "name": entry.player.as_str(), "role": entry.role,
                })
            })
            .collect();
        let (first_action_tick, last_action_tick) = self.action_ticks.bounds();
        let (first_tick, observed_tick) = self.observation_ticks.bounds();
        let grid = world
            .get::<Transform>(subject.actor)
            .unwrap()
            .grid_uid()
            .unwrap();
        writeln!(create(&self.dir, "config.json"), "{}", json!({
            "case": CASE, "preset": PRESET, "map_sha256": map.sha256, "map_version": map.version,
            "map_entities": map.entities, "grid": net(world, grid),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "seed": world.resource::<SimRng>().unwrap().seed().to_string(),
            "round": server.runtime().rounds().round().to_string(),
            "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
            "first_tick": first_tick, "observed_tick": observed_tick,
            "participants": participants, "item": subject.food.to_string(),
            "item_identity": subject.identity.to_string(),
            "conditions": ["ordinary Chef admission on the authored Grand map",
                "opt-in Grand kitchen places one authored bread portion",
                "survival profile drains satiety in simulation without a state override",
                "bound player commands for movement, pickup and eating; unbound negative probe"],
        })).unwrap();
    }
}
