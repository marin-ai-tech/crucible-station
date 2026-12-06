//! A committed pressure difference closes one opt-in firelock on the Grand deck.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
};

use super::grand_pressure_alarm_probe::Observations;
use super::grand_pressure_fixture::pressure_window_frame_cells;
use super::map_witness::MapWitness;
use crucible_access::{AccessDoor, DoorTransition, open_door_from_rule};
use crucible_device_network::{DeviceSignal, install_door_close_sink, install_pressure_alarm};
use crucible_ecs::{EntityUid, World};
use crucible_environment::{CellKey, CellSeed, GasMixture, owns_edge_seal, set_cell};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{MapGrid, Transform, Vec2, anchor, get_tile, set_parent_with};
use crucible_physics::ecs::Physics;
use crucible_players::RolePriority;
use crucible_testkit::TestServer;

use serde_json::{Value, json};

const CASE: &str = "B-12";
pub(crate) const PRESET: &str = "StationGrand";
const ROLE: &str = "ChiefEngineer";
pub(crate) const SEED: u64 = 4112;
const ALARM_LIMIT_KPA: f64 = 20.0;
const PANE_LIMIT_KPA: f64 = 75.0;
const QUIET_OXYGEN_MOLES: f64 = 2.0;
const ALARM_OXYGEN_MOLES: f64 = 42.0;
const NITROGEN_MOLES: f64 = 8.0;
const VOLUME_LITRES: f64 = 2500.0;
const TEMPERATURE_KELVIN: f64 = 293.15;

fn evidence_file(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .unwrap()
}

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

struct Journal {
    file: File,
    ticks: Option<(u32, u32)>,
}

impl Journal {
    fn open(dir: &Path, name: &str) -> Self {
        Self {
            file: evidence_file(dir, name),
            ticks: None,
        }
    }

    fn record(&mut self, server: &TestServer, record: Value) {
        let tick = server.tick().0;
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        let mut record = record;
        record["case"] = json!(CASE);
        record["round"] = json!(server.runtime().rounds().round().to_string());
        record["tick"] = json!(tick);
        writeln!(self.file, "{record}").unwrap();
    }

    fn action(&mut self, server: &TestServer, operation: &str, parameters: Value) {
        self.record(
            server,
            json!({"operation": operation, "parameters": parameters}),
        );
    }

    fn observe(
        &mut self,
        server: &TestServer,
        actors: [EntityUid; 2],
        id: &str,
        outcome: &str,
        details: Value,
    ) {
        let world = server.runtime().world();
        let [actor, target] = actors.map(|entity| net(world, entity));
        self.record(
            server,
            json!({
                "id": id, "expected": outcome, "actual": outcome,
                "actor": actor, "target": target, "details": details
            }),
        );
    }
}

fn entity(world: &World, prototype: &str) -> EntityUid {
    let mut entities = world
        .entities()
        .into_iter()
        .filter(|&uid| world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype));
    let entity = entities.next().expect("fixture prototype present");
    assert!(entities.next().is_none(), "duplicate {prototype}");
    entity
}

fn seed(world: &mut World, cell: CellKey, oxygen: f64) {
    let gas =
        GasMixture::try_from_moles([("Oxygen", oxygen), ("Nitrogen", NITROGEN_MOLES)]).unwrap();
    set_cell(
        world,
        cell,
        CellSeed::new(VOLUME_LITRES, TEMPERATURE_KELVIN, gas),
    )
    .unwrap();
}

fn open_fixture_door(server: &mut TestServer, grid: EntityUid, position: Vec2) -> EntityUid {
    let door = server
        .runtime_mut()
        .spawn("GrandWiringEvidenceDoor")
        .unwrap();
    let world = server.runtime_mut().world_mut();
    assert!(
        !get_tile(world, grid, MapGrid::tile_indices(position))
            .unwrap()
            .is_empty()
    );
    set_parent_with(world, door, grid, position, 0.0).unwrap();
    anchor(world, door).unwrap();
    install_door_close_sink(world, door).unwrap();
    world.add_component(door, Observations::default()).unwrap();
    assert_eq!(
        open_door_from_rule(world, door),
        Ok(DoorTransition::Changed)
    );
    door
}

fn assert_open(world: &World, door: EntityUid) {
    assert!(world.get::<AccessDoor>(door).unwrap().is_open());
    assert!(!world.get::<Physics>(door).unwrap().can_collide);
    assert!(world.get::<Observations>(door).unwrap().signals.is_empty());
}

pub(crate) fn run(
    server: &mut TestServer,
    dir: &Path,
    enable_fixture: impl FnOnce(&mut World),
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut actions = Journal::open(dir, "actions.jsonl");
    let mut observations = Journal::open(dir, "observations.jsonl");
    actions.action(server, "enable_grand_pressure_fixture", json!({}));
    enable_fixture(server.runtime_mut().world_mut());
    actions.action(
        server,
        "ordinary_lobby_setup",
        json!({"role": ROLE, "priority": "High", "ready": true, "round_start": "test operator"}),
    );
    let seat = server.join_lobby("b12-engineer").unwrap();
    let user = server.user(seat).clone();
    crucible_roles::set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([(ROLE.to_owned(), RolePriority::High)]),
    );
    server.set_ready(seat, true);
    server.runtime_mut().rounds_mut().request_start();
    server.step(1);

    let world = server.runtime().world();
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let verified_map = verify_map(world);
    let engineer = server.session(seat).unwrap().entity().unwrap();
    assert!(
        server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .any(|entry| {
                entry.player == user && entry.entity == Some(engineer) && entry.role == ROLE
            })
    );
    let grid = world
        .get::<Transform>(engineer)
        .unwrap()
        .grid_uid()
        .unwrap();
    let frame = entity(world, "CrucibleStationPressureWindowFrame");
    let pane = entity(world, "CrucibleStationPressureWindow");
    let [left, right] = pressure_window_frame_cells(world, frame).unwrap();
    assert_eq!(left.grid, grid);
    assert!(owns_edge_seal(world, pane, left, right));

    let linked_position = Vec2::new(17.5, 28.5);
    let witness_position = Vec2::new(18.5, 29.5);
    let door = open_fixture_door(server, grid, linked_position);
    let witness = open_fixture_door(server, grid, witness_position);
    let cell_indices = [left, right].map(|cell| [cell.indices.x, cell.indices.y]);
    let world = server.runtime().world();
    let apparatus = json!({
        "frame": net(world, frame), "pane": net(world, pane), "cells": cell_indices,
        "linked_door": net(world, door), "linked_door_position": [linked_position.x, linked_position.y],
        "witness_door": net(world, witness), "witness_door_position": [witness_position.x, witness_position.y],
    });
    actions.action(
        server,
        "operator_prepare_isolated_pressure_route",
        json!({
            "apparatus": &apparatus, "route": "one pane pressure output to one close input",
            "doors_initially_open": true, "oxygen_moles_each_cell": QUIET_OXYGEN_MOLES,
            "nitrogen_moles_each_cell": NITROGEN_MOLES, "volume_litres_each_cell": VOLUME_LITRES,
            "temperature_kelvin": TEMPERATURE_KELVIN, "alarm_limit_kpa": ALARM_LIMIT_KPA,
        }),
    );
    let world = server.runtime_mut().world_mut();
    // D-26 starts above the pane's own break limit. Establish a quiet control
    // on the same fixture cells before allowing another atmosphere tick.
    for cell in [left, right] {
        seed(world, cell, QUIET_OXYGEN_MOLES);
    }
    world.add_component(pane, Observations::default()).unwrap();
    install_pressure_alarm(world, pane, [left, right], door, ALARM_LIMIT_KPA).unwrap();

    server.step(2);
    let world = server.runtime().world();
    let (quiet_tick, quiet_delta) = world.get::<Observations>(pane).unwrap().pressure.unwrap();
    assert!(quiet_delta <= ALARM_LIMIT_KPA);
    for open in [door, witness] {
        assert_open(world, open);
    }

    observations.observe(
        server,
        [engineer, door],
        "safe_pressure_keeps_doors_open",
        "both_open",
        json!({"sample_tick": quiet_tick.0, "difference_kpa": quiet_delta,
            "linked_signals": 0, "witness_signals": 0}),
    );

    actions.action(
        server,
        "operator_reseed_left_fixture_cell",
        json!({"cell": cell_indices[0], "oxygen_moles": ALARM_OXYGEN_MOLES}),
    );
    seed(server.runtime_mut().world_mut(), left, ALARM_OXYGEN_MOLES);
    server.step(1);
    let world = server.runtime().world();
    let (alarm_tick, alarm_delta) = world.get::<Observations>(pane).unwrap().pressure.unwrap();
    assert_eq!(alarm_tick, server.tick());
    assert!(alarm_tick > quiet_tick);
    assert!(alarm_delta > ALARM_LIMIT_KPA && alarm_delta < PANE_LIMIT_KPA);
    assert_open(world, door);
    assert!(owns_edge_seal(world, pane, left, right));
    observations.observe(
        server,
        [engineer, pane],
        "committed_pressure_crosses_alarm_threshold",
        "unsafe_committed_pressure",
        json!({"sample_tick": alarm_tick.0, "difference_kpa": alarm_delta,
            "alarm_limit_kpa": ALARM_LIMIT_KPA, "pane_limit_kpa": PANE_LIMIT_KPA,
            "pane_still_seals_cells": true, "linked_door_still_open": true}),
    );

    actions.action(server, "advance_for_queued_delivery", json!({"ticks": 1}));
    server.step(1);
    let world = server.runtime().world();
    assert_eq!(server.tick().0, alarm_tick.0 + 1);
    assert_eq!(
        world.get::<Observations>(door).unwrap().signals.as_slice(),
        [DeviceSignal {
            source: pane,
            port: "close".to_owned(),
            payload: vec![1],
        }]
    );
    assert!(!world.get::<AccessDoor>(door).unwrap().is_open());
    assert!(world.get::<Physics>(door).unwrap().can_collide);
    assert_open(world, witness);
    assert!(owns_edge_seal(world, pane, left, right));
    observations.observe(
        server,
        [engineer, door],
        "linked_door_closes_on_delivery",
        "closed_and_collidable",
        json!({"source": net(world, pane), "commit_tick": alarm_tick.0, "deliveries": 1,
            "input": "close", "payload": [1], "collidable": true}),
    );
    observations.observe(
        server,
        [engineer, witness],
        "unlinked_witness_receives_no_close",
        "open_without_delivery",
        json!({"linked_door": net(world, door), "deliveries": 0, "collidable": false}),
    );

    let seed = world.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let (first_action_tick, last_action_tick) = actions.ticks.unwrap();
    let (first_tick, observed_tick) = observations.ticks.unwrap();
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "round": server.runtime().rounds().round().to_string(),
        "map_sha256": verified_map.sha256, "map_version": verified_map.version, "map_entities": verified_map.entities,
        "grid": net(world, grid), "apparatus": apparatus,
        "participants": [{"id": net(world, engineer), "name": user.as_str(), "role": ROLE}],
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "ordinary ChiefEngineer admission on the authored Grand map",
            "opt-in interior frame and pane with the two D-26 environment cells",
            "the test operator opens two original server-fixture doors and installs one guarded close route",
            "controlled reseeding of the two fixture cells establishes equal pressure, followed by a differential on one cell",
            "closure comes from a committed atmosphere sample and next-tick device delivery",
        ],
    });
    writeln!(evidence_file(dir, "config.json"), "{config}").unwrap();
    println!(
        "B-12 Grand pressure quiet tick {} ({quiet_delta:.2} kPa), commit tick {} ({alarm_delta:.2} kPa), close tick {}",
        quiet_tick.0,
        alarm_tick.0,
        server.tick().0
    );
}
