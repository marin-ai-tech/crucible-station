//! Canonical solar tracking, storage and isolation on the authored Grand deck.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_items::equipped_item;
use crucible_light::LightState;
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2, Vector2i, entities_on_tile};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_power_grid::{
    EnergyCell, FixedPowerSource, PowerCable, PowerGridState, Side, SolarMount, SolarSun,
    VoltageLayer, map_sun_state,
};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;

use super::map_witness::MapWitness;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const CASE: &str = "C-17";
pub(crate) const PRESET: &str = "StationGrandSolar";
pub(crate) const SEED: u64 = 4117;
const ROLE: &str = "StationEngineer";

// Authored 9effd603 solar coordinates on the existing Grand deck.
const PANELS: [Vector2i; 2] = [Vector2i::new(64, 31), Vector2i::new(65, 31)];
const SMES: Vector2i = Vector2i::new(68, 31);
const LAMP: Vector2i = Vector2i::new(69, 31);
const CONSOLE: Vector2i = Vector2i::new(64, 27);
const TRACKER: Vector2i = Vector2i::new(67, 27);
const OCCLUDER: Vector2i = Vector2i::new(64, 33);
const BREAKPOINT: Vector2i = Vector2i::new(66, 31);

fn evidence_file(root: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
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
    fn open(root: &Path, name: &str) -> Self {
        Self {
            file: evidence_file(root, name),
            ticks: None,
        }
    }

    fn write(&mut self, server: &TestServer, mut record: Value) {
        let tick = server.tick().0;
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        record["case"] = json!(CASE);
        record["round"] = json!(server.runtime().rounds().round().to_string());
        record["tick"] = json!(tick);
        writeln!(self.file, "{record}").unwrap();
    }

    fn action(&mut self, server: &TestServer, operation: &str, parameters: Value) {
        self.write(
            server,
            json!({"operation": operation, "parameters": parameters}),
        );
    }

    fn observe(
        &mut self,
        server: &TestServer,
        entities: [EntityUid; 2],
        id: &str,
        outcome: &str,
        details: Value,
    ) {
        let [actor, target] = entities.map(|uid| net(world(server), uid));
        self.write(
            server,
            json!({
                "id": id, "expected": outcome, "actual": outcome,
                "actor": actor, "target": target, "details": details
            }),
        );
    }
}

fn world(server: &TestServer) -> &World {
    server.runtime().world()
}

fn pose(world: &World, entity: EntityUid) -> &Transform {
    world.get::<Transform>(entity).unwrap()
}

fn center(tile: Vector2i) -> Vec2 {
    Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5)
}

fn command(
    server: &mut TestServer,
    actions: &mut Journal,
    seat: usize,
    sequence: &mut u32,
    function: &str,
    state: ButtonState,
    target: Option<EntityUid>,
) {
    *sequence += 1;
    let target = target.map(|entity| world(server).net_entity(entity).unwrap());
    let input = PlayerInput {
        client_tick: Tick(server.tick().0 + 1),
        sub_tick: 0,
        sequence: *sequence,
        payload: InputPayload::Command(InputCommand {
            function: function.into(),
            state,
            target,
            coordinates: None,
        }),
    };
    let client_tick = input.client_tick.0;
    assert_eq!(server.send_bound_input(seat, input), InputReceipt::Queued);
    actions.action(
        server,
        "bound_input_queued",
        json!({
            "actor": net(world(server), server.session(seat).unwrap().entity().unwrap()),
            "function": function, "client_tick": client_tick, "sequence": *sequence,
            "state": if state == ButtonState::Down { "down" } else { "up" },
            "target": target.map(|entity| entity.to_string()),
        }),
    );
    server.step(1);
}

fn walk(
    server: &mut TestServer,
    actions: &mut Journal,
    seat: usize,
    actor: EntityUid,
    sequence: &mut u32,
    direction: &str,
    reached: impl Fn(Vec2) -> bool,
) {
    command(
        server,
        actions,
        seat,
        sequence,
        direction,
        ButtonState::Down,
        None,
    );
    for _ in 0..650 {
        if reached(pose(world(server), actor).local_position()) {
            command(
                server,
                actions,
                seat,
                sequence,
                direction,
                ButtonState::Up,
                None,
            );
            return;
        }
        server.step(1);
    }
    panic!("ordinary engineer movement did not reach the solar console via {direction}");
}

struct Island {
    sun: EntityUid,
    panels: [EntityUid; 2],
    tracker: EntityUid,
    occluder: EntityUid,
    console: EntityUid,
    smes: EntityUid,
    cell: EntityUid,
    lamp: EntityUid,
    break_cable: EntityUid,
    main: EntityUid,
}

#[derive(Debug)]
struct PowerReading {
    charge: u64,
    charged_this_tick: u64,
    discharged_this_tick: u64,
    solar_draw: u64,
    main_draw: u64,
    lamp_delivery: u64,
    lamp_on: bool,
}

impl Island {
    fn find(world: &World, map: EntityUid, grid: EntityUid) -> Self {
        let suns: Vec<_> = world
            .query::<SolarSun>()
            .into_snapshot()
            .into_iter()
            .filter(|&entity| pose(world, entity).map_uid() == Some(map))
            .collect();
        let [sun] = suns.as_slice() else {
            panic!("expected one authored sun on the loaded map");
        };
        assert_eq!(
            map_sun_state(world, map, world.current_tick()),
            Some(Some(Side::East))
        );
        let at = |tile: Vector2i, prototype: &str| {
            let entities: Vec<_> = entities_on_tile(world, grid, tile)
                .into_iter()
                .filter(|&entity| {
                    world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(prototype)
                })
                .collect();
            let [entity] = entities.as_slice() else {
                panic!("missing or duplicate authored {prototype} at {tile:?}");
            };
            assert!(pose(world, *entity).anchored());
            *entity
        };
        let smes = at(SMES, "CrucibleSolarSmes");
        let cell =
            equipped_item(world, smes, "cell").expect("the mapped SMES creates its authored cell");
        let break_cable = at(BREAKPOINT, "CrucibleGrandSolarHvLine");
        let break_segment = world.get::<PowerCable>(break_cable).unwrap();
        assert_eq!(break_segment.layer, VoltageLayer::High);
        assert!(break_segment.intact);
        let main = world.query::<FixedPowerSource>().into_snapshot();
        let [main] = main.as_slice() else {
            panic!("expected the loaded Grand fixed feeder");
        };
        Self {
            sun: *sun,
            panels: PANELS.map(|tile| at(tile, "CrucibleGrandSolarPanel")),
            tracker: at(TRACKER, "CrucibleSolarTracker"),
            occluder: at(OCCLUDER, "CrucibleSolarOccluder"),
            console: at(CONSOLE, "CrucibleSolarConsole"),
            smes,
            cell,
            lamp: at(LAMP, "CrucibleGrandSolarLamp"),
            break_cable,
            main: *main,
        }
    }

    fn identities(&self, world: &World) -> Value {
        json!({
            "sun": net(world, self.sun), "panels": self.panels.map(|panel| net(world, panel)),
            "tracker": net(world, self.tracker), "occluder": net(world, self.occluder),
            "console": net(world, self.console), "smes": net(world, self.smes),
            "smes_cell": net(world, self.cell), "lamp": net(world, self.lamp),
            "local_hv_breakpoint": net(world, self.break_cable), "fixed_feeder": net(world, self.main),
        })
    }

    fn facing(&self, world: &World) -> [Side; 2] {
        self.panels
            .map(|uid| world.get::<SolarMount>(uid).unwrap().facing())
    }

    fn read(&self, world: &World) -> PowerReading {
        assert_eq!(equipped_item(world, self.smes, "cell"), Some(self.cell));
        let state = world.resource::<PowerGridState>().unwrap();
        assert_eq!(state.tick(), world.current_tick());
        let allocation = state.allocation().unwrap().unwrap();
        let (charged_this_tick, discharged_this_tick) = allocation.storage_flow(self.smes).unwrap();
        PowerReading {
            charge: world.get::<EnergyCell>(self.cell).unwrap().stored(),
            charged_this_tick,
            discharged_this_tick,
            solar_draw: self
                .panels
                .iter()
                .map(|&panel| allocation.drawn_from(panel).unwrap_or(0))
                .sum(),
            main_draw: allocation.drawn_from(self.main).unwrap_or(0),
            lamp_delivery: allocation.delivered_to(self.lamp).unwrap_or(0),
            lamp_on: world.get::<LightState>(self.lamp).unwrap().enabled(),
        }
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    witness: impl FnOnce(&World) -> MapWitness,
) {
    let mut actions = Journal::open(root, "actions.jsonl");
    let mut observations = Journal::open(root, "observations.jsonl");
    actions.action(
        server,
        "ordinary_lobby_setup",
        json!({"role": ROLE, "priority": "High", "ready": true, "round_start": "test operator"}),
    );
    let seat = server.join_lobby("c17-solar-engineer").unwrap();
    let user = server.user(seat).clone();
    crucible_roles::set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([(ROLE.to_owned(), RolePriority::High)]),
    );
    server.set_ready(seat, true);
    server.runtime_mut().rounds_mut().request_start();
    server.step(2);

    let round = server.runtime().rounds();
    assert_eq!(round.phase(), RoundPhase::InRound);
    let actor = server.session(seat).unwrap().entity().unwrap();
    assert!(round.participants().iter().any(|entry| {
        entry.player == user && entry.role == ROLE && entry.entity == Some(actor)
    }));
    let actor_pose = pose(world(server), actor);
    let map = actor_pose.map_uid().unwrap();
    let grid = actor_pose.grid_uid().unwrap();
    let teleports = actor_pose.teleport_count();
    let loaded = witness(world(server));
    assert_eq!(actor_pose.local_position().x, 14.5);
    actions.action(
        server,
        "authored_solar_island_verified",
        json!({
            "source_layout": "9effd603", "grid": net(world(server), grid),
            "panel_tiles": PANELS.map(|tile| [tile.x, tile.y]),
            "tracker_tile": [TRACKER.x, TRACKER.y], "console_tile": [CONSOLE.x, CONSOLE.y],
            "smes_tile": [SMES.x, SMES.y], "lamp_tile": [LAMP.x, LAMP.y],
            "occluder_tile": [OCCLUDER.x, OCCLUDER.y], "row_y": SMES.y,
            "hv_range_x": [PANELS[0].x, SMES.x], "mv_range_x": [SMES.x, LAMP.x],
            "initial_panel_facing": "north",
        }),
    );
    let island = Island::find(world(server), map, grid);
    let apparatus = island.identities(world(server));
    server.step(2);

    let mut sequence = 0;
    command(
        server,
        &mut actions,
        seat,
        &mut sequence,
        "Use",
        ButtonState::Down,
        Some(island.console),
    );
    server.step(2);
    let refused = island.read(world(server));
    assert_eq!(island.facing(world(server)), [Side::North; 2]);
    assert!(refused.main_draw > 0 && !refused.lamp_on);
    assert_eq!(
        (refused.charge, refused.solar_draw, refused.lamp_delivery),
        (0, 0, 0)
    );

    observations.observe(
        server,
        [actor, island.console],
        "far_console_leaves_tracker_inactive",
        "panels_north_charge_zero",
        json!({
            "smes_cell": net(world(server), island.cell), "charge": refused.charge,
            "solar_draw": refused.solar_draw, "lamp_delivery": refused.lamp_delivery,
            "panel_facing": ["north", "north"], "fixed_draw": refused.main_draw,
        }),
    );
    walk(
        server,
        &mut actions,
        seat,
        actor,
        &mut sequence,
        MOVE_UP,
        |pos| pos.y >= 29.2,
    );
    walk(
        server,
        &mut actions,
        seat,
        actor,
        &mut sequence,
        MOVE_RIGHT,
        |pos| pos.x >= 63.7,
    );
    walk(
        server,
        &mut actions,
        seat,
        actor,
        &mut sequence,
        MOVE_DOWN,
        |pos| pos.y <= 28.4,
    );
    let current = world(server);
    let at_console = pose(current, actor);
    assert_eq!(at_console.grid_uid(), Some(grid));
    assert_eq!(at_console.teleport_count(), teleports);
    let dx = at_console.local_position().x - center(CONSOLE).x;
    let dy = at_console.local_position().y - center(CONSOLE).y;
    assert!(dx * dx + dy * dy <= 1.5 * 1.5);
    assert_eq!(island.facing(current), [Side::North; 2]);
    assert_eq!(island.read(current).charge, 0);
    assert_eq!(
        map_sun_state(current, map, server.tick()),
        Some(Some(Side::East))
    );

    observations.observe(
        server,
        [actor, island.console],
        "bound_walk_reaches_solar_console",
        "in_range_on_original_grid",
        json!({
            "grid": net(current, grid), "position": [at_console.local_position().x, at_console.local_position().y],
            "distance_squared": dx * dx + dy * dy, "teleport_count": at_console.teleport_count(),
            "charge_before_activation": island.read(current).charge,
        }),
    );
    let activate_tick = server.tick();
    command(
        server,
        &mut actions,
        seat,
        &mut sequence,
        "Use",
        ButtonState::Down,
        Some(island.console),
    );
    let mut first_charge = None;
    let (lamp_tick, powered) = (0..100)
        .find_map(|_| {
            let readings = island.read(world(server));
            // SMES does not charge on the same tick it discharges.
            if readings.charged_this_tick > 0 {
                assert_eq!(island.facing(world(server)), [Side::East; 2]);
                assert_eq!(readings.charged_this_tick, readings.solar_draw);
                assert_eq!(readings.discharged_this_tick, 0);
                assert!(readings.charge > 0);
                if first_charge.is_none() {
                    first_charge = Some((server.tick(), readings.charge));
                    observations.observe(
                        server,
                        [actor, island.smes],
                        "tracked_panels_charge_owned_smes_cell",
                        "east_aligned_solar_charge",
                        json!({
                            "panels": island.panels.map(|panel| net(world(server), panel)),
                            "smes_cell": net(world(server), island.cell), "tracked_facing": ["east", "east"],
                            "stored": readings.charge, "charged": readings.charged_this_tick,
                            "solar_draw": readings.solar_draw, "discharged": readings.discharged_this_tick,
                        }),
                    );
                }
            }
            if readings.lamp_on && readings.charge > 0 {
                return Some((server.tick(), readings));
            }
            server.step(1);
            None
        })
        .expect("bound tracker aligns panels, charges the original SMES cell and powers its lamp");
    let (charged_tick, charged) = first_charge.expect("SMES must charge from the panels");
    assert!(charged_tick < lamp_tick);
    assert_eq!(island.facing(world(server)), [Side::East; 2]);
    assert_eq!(powered.lamp_delivery, 1);
    assert_eq!(powered.discharged_this_tick, 1);
    assert!(powered.main_draw > 0);

    observations.observe(
        server,
        [actor, island.lamp],
        "charged_smes_powers_isolated_lamp",
        "lit_from_smes",
        json!({
            "smes": net(world(server), island.smes), "smes_cell": net(world(server), island.cell),
            "charged_tick": charged_tick.0, "remaining": powered.charge,
            "lamp_delivery": powered.lamp_delivery, "smes_discharge": powered.discharged_this_tick,
            "lamp_on": powered.lamp_on,
        }),
    );

    // Deliberate test-operator isolation of just the island's new HV cable.
    let sever_tick = server.tick();
    actions.action(
        server,
        "operator_open_local_hv_segment",
        json!({
            "cable": net(world(server), island.break_cable), "point": [BREAKPOINT.x, BREAKPOINT.y],
            "layer": "hv", "test_control": true,
        }),
    );
    server
        .runtime_mut()
        .world_mut()
        .get_mut::<PowerCable>(island.break_cable)
        .unwrap()
        .intact = false;
    let (drained_tick, drained) = (0..130)
        .find_map(|_| {
            server.step(1);
            let readings = island.read(world(server));
            assert_eq!((readings.charged_this_tick, readings.solar_draw), (0, 0));
            assert!(readings.main_draw > 0, "fixed feeder remains online");
            (readings.charge == 0 && !readings.lamp_on).then_some((server.tick(), readings))
        })
        .expect("the isolated branch drains without backfeed");
    assert_eq!(drained.lamp_delivery, 0);
    assert_eq!(pose(world(server), actor).teleport_count(), teleports);
    let current = world(server);
    observations.observe(
        server,
        [actor, island.smes],
        "severed_solar_input_drains_without_backfeed",
        "smes_empty_lamp_off_main_powered",
        json!({
            "break_tick": sever_tick.0, "smes_cell": net(current, island.cell), "stored": drained.charge,
            "solar_draw": drained.solar_draw, "smes_input": drained.charged_this_tick,
            "lamp": net(current, island.lamp), "lamp_on": drained.lamp_on, "lamp_delivery": drained.lamp_delivery,
            "fixed_feeder": net(current, island.main), "fixed_draw": drained.main_draw,
        }),
    );
    assert_eq!(crucible_rounds::active_preset(current), Some(PRESET));
    let seed = current.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    let (first_action_tick, last_action_tick) = actions.ticks.unwrap();
    let (first_tick, observed_tick) = observations.ticks.unwrap();
    let solar_sources: Vec<_> = [
        "grand-solar-power.yml",
        "solar-environment.yml",
        "solar-smes.yml",
        "power-generation.yml",
    ]
    .into_iter()
    .map(|name| {
        let bytes = std::fs::read(root.join(name)).unwrap();
        json!({
            "name": name,
            "source": format!("content/station/prototypes/{name}"),
            "sha256": format!("{:x}", Sha256::digest(bytes)),
        })
    })
    .collect();
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(),
        "tick_rate": current.resource::<SimTime>().unwrap().tick_rate(),
        "round": server.runtime().rounds().round().to_string(),
        "map_source": "content/station/maps/grand.yml",
        "map_sha256": loaded.sha256, "map_version": loaded.version, "map_entities": loaded.entities,
        "solar_sources": solar_sources,
        "grid": net(current, grid), "apparatus": apparatus,
        "participants": [{"id": net(current, actor), "name": user.as_str(), "role": ROLE}],
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "ordinary StationEngineer admission on the authored Grand deck",
            "the solar preset mounts the validated original island on the loaded grid before admission",
            "the engineer walks to and uses the solar console through ordinary bound input",
            "the authored sun and actual power allocation charge the SMES cell and power the MV lamp",
            "the test operator opens only the local HV segment to demonstrate that the fixed feeder cannot backfeed the island",
        ],
    });
    writeln!(evidence_file(root, "config.json"), "{config}").unwrap();
    println!(
        "C-17 bound activation after {}, actual SMES charge {} at {}, MV lamp at {}, operator isolation after {}, drained at {} with fixed draw {}",
        activate_tick.0,
        charged,
        charged_tick.0,
        lamp_tick.0,
        sever_tick.0,
        drained_tick.0,
        drained.main_draw
    );
}
