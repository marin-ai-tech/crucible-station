use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

use crucible_environment::CellKey;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_power_grid::PowerAllocation;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use std::collections::BTreeMap;

use crucible_access::check_worn_access;
use crucible_damage::{DamageAmount, Damageable};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::sample;
use crucible_items::equipped_item;
use crucible_light::is_emitting;
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2, Vector2i, entities_on_tile};
use crucible_players::RolePriority;
use crucible_power_grid::contained_engine::{Mount, Stage, current, mounted};
use crucible_power_grid::{EnergyCell, PowerCable, PowerGridState, VoltageLayer, is_load_powered};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;

pub(crate) const PRESET: &str = "StationGrandSingularity";
const CASE: &str = "C-15";
const ROLE: &str = "StationEngineer";
const CHAMBER: Vector2i = Vector2i::new(54, 31);
pub(crate) const SEED: u64 = 4115;
const SOURCES: [(&str, &str); 3] = [
    (
        "engine-layout.rs",
        "backend/extensions/ext-station/src/grand_singularity/layout.rs",
    ),
    (
        "grand-singularity.yml",
        "content/station/prototypes/grand-singularity.yml",
    ),
    ("plasma.yml", "content/station-singularity/plasma.yml"),
];

fn world(server: &TestServer) -> &World {
    server.runtime().world()
}

fn net(server: &TestServer, entity: EntityUid) -> String {
    world(server).net_entity(entity).unwrap().to_string()
}

fn position(server: &TestServer, seat: usize) -> Vec2 {
    world(server)
        .get::<Transform>(body(server, seat))
        .unwrap()
        .local_position()
}

fn allocation(server: &TestServer) -> &PowerAllocation {
    world(server)
        .resource::<PowerGridState>()
        .unwrap()
        .allocation()
        .unwrap()
        .unwrap()
}

struct Witness {
    actions: File,
    observations: File,
    inputs: [u32; 2],
    first_tick: u32,
}

impl Witness {
    fn new(root: &Path, first_tick: u32) -> Self {
        Self {
            actions: File::create_new(root.join("actions.jsonl")).unwrap(),
            observations: File::create_new(root.join("observations.jsonl")).unwrap(),
            inputs: [0; 2],
            first_tick,
        }
    }

    fn observe(
        &mut self,
        server: &TestServer,
        seat: usize,
        target: EntityUid,
        id: &str,
        result: &str,
        data: Value,
    ) {
        writeln!(self.observations, "{}", json!({
            "case": CASE, "round": server.runtime().rounds().round().to_string(),
            "tick": server.tick().0, "actor": net(server, body(server, seat)),
            "target": net(server, target), "id": id, "expected": result, "actual": result, "observed": data
        })).unwrap();
    }

    fn send(
        &mut self,
        server: &mut TestServer,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<Mount>,
    ) {
        self.inputs[seat] += 1;
        let tick = Tick(server.tick().0 + 1);
        let target = target.map(|mount| world(server).net_entity(mount.entity).unwrap());
        assert_eq!(
            server.send_bound_input(
                seat,
                PlayerInput {
                    client_tick: tick,
                    sub_tick: 0,
                    sequence: self.inputs[seat],
                    payload: InputPayload::Command(InputCommand {
                        function: function.into(),
                        state,
                        target,
                        coordinates: None,
                    }),
                }
            ),
            InputReceipt::Queued
        );
        writeln!(
            self.actions,
            "{}",
            json!({
                "case": CASE, "round": server.runtime().rounds().round().to_string(),
                "tick": server.tick().0, "operation": "bound_input_queued",
                "actor": net(server, body(server, seat)), "client_tick": tick.0,
                "sequence": self.inputs[seat], "function": function, "state": format!("{state:?}"),
                "target": target.map(|entity| entity.to_string())
            })
        )
        .unwrap();
        server.step(1);
    }

    fn walk(&mut self, server: &mut TestServer, seat: usize, goal: Vec2) {
        for (axis, value, forward, backward) in [
            (0, goal.x, MOVE_RIGHT, MOVE_LEFT),
            (1, goal.y, MOVE_UP, MOVE_DOWN),
        ] {
            let component = |v: Vec2| if axis == 0 { v.x } else { v.y };
            let value_at = |server: &TestServer| component(position(server, seat));
            let delta = value - value_at(server);
            if delta.abs() < 0.20 {
                continue;
            }
            let sign = delta.signum();
            let key = if sign > 0.0 { forward } else { backward };
            self.send(server, seat, key, ButtonState::Down, None);
            for _ in 0..700 {
                if (value - value_at(server)) * sign <= 0.10 {
                    break;
                }
                server.step(1);
            }
            self.send(server, seat, key, ButtonState::Up, None);
            assert!(
                (value - value_at(server)).abs() < 0.33,
                "seat {seat} failed {goal:?} on {key}, actual {:?}",
                position(server, seat)
            );
        }
    }

    fn use_device(&mut self, server: &mut TestServer, seat: usize, mount: Mount) {
        self.send(server, seat, "Use", ButtonState::Down, Some(mount));
    }
}

fn reserved(server: &TestServer, plasma: CellKey) -> u64 {
    sample(world(server), plasma).contents.raw_amount("Plasma")
}

fn body(server: &TestServer, seat: usize) -> EntityUid {
    server.session(seat).unwrap().entity().unwrap()
}

fn site(server: &TestServer) -> &crucible_power_grid::contained_engine::Site {
    current(world(server)).expect("live authored engine site")
}

fn charge(server: &TestServer, cell: EntityUid) -> u64 {
    world(server).get::<EnergyCell>(cell).unwrap().stored()
}

fn dose(server: &TestServer, actor: EntityUid) -> DamageAmount {
    world(server)
        .get::<Damageable>(actor)
        .unwrap()
        .damage()
        .amount("Radiation")
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_witness: impl FnOnce(&World) -> super::map_witness::MapWitness,
) {
    let digest = format!(
        "{:x}",
        Sha256::digest(fs::read(root.join("grand.yml")).unwrap())
    );
    let engine_sources = SOURCES.map(|(name, source)| {
        json!({
            "name": name, "source": source,
            "sha256": format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap())),
        })
    });
    for seat in 0..2 {
        assert_eq!(
            server.join_lobby(&format!("c15-engineer-{seat}")).unwrap(),
            seat
        );
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(ROLE.to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
    }
    server.runtime_mut().rounds_mut().request_start();
    server.step(3);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let witness_map = map_witness(world(server));
    assert_eq!(witness_map.sha256, digest);
    assert_eq!(witness_map.version, format!("grand@{}", &digest[..12]));
    assert!(witness_map.entities > 0);
    let mut witness = Witness::new(root, server.tick().0);
    let spawned = [body(server, 0), body(server, 1)];
    let origins = [position(server, 0), position(server, 1)];
    let original = site(server);
    let (pa, [west, east], [left, right], bank, lamp, grid) = (
        original.accelerator,
        original.emitters,
        original.collectors,
        original.bank,
        original.lamp,
        original.grid,
    );
    let plasma = original.feeds[0].feeds[0].cell;
    let waste = original.feeds.map(|feed| feed.outlet);
    let cell = equipped_item(world(server), bank.entity, "cell").unwrap();
    let initial_plasma = reserved(server, plasma);
    let teleports = spawned.map(|actor| {
        world(server)
            .get::<Transform>(actor)
            .unwrap()
            .teleport_count()
    });
    assert_ne!(origins[0], origins[1]);
    for seat in 0..2 {
        assert!(
            server
                .runtime()
                .rounds()
                .participants()
                .iter()
                .any(|entry| {
                    entry.player == *server.user(seat)
                        && entry.role == ROLE
                        && entry.entity == Some(spawned[seat])
                })
        );
        assert_eq!(origins[seat].x, 14.5);
        assert!([26.5, 27.5].contains(&origins[seat].y));
    }
    assert!(initial_plasma > 0 && charge(server, cell) == 0);
    for mount in [pa, west, east, left, right, bank, lamp] {
        assert!(mounted(world(server), site(server), mount));
    }
    let terminals = [
        (pa, VoltageLayer::High),
        (west, VoltageLayer::Low),
        (east, VoltageLayer::Low),
        (left, VoltageLayer::High),
        (right, VoltageLayer::High),
        (bank, VoltageLayer::High),
        (bank, VoltageLayer::Medium),
        (lamp, VoltageLayer::Medium),
    ]
    .map(|(mount, layer)| {
        let cable = entities_on_tile(world(server), grid, mount.cell)
            .into_iter()
            .find(|&uid| {
                world(server)
                    .get::<PowerCable>(uid)
                    .is_some_and(|cable| cable.intact && cable.layer == layer)
            })
            .expect("the mounted device has an intact terminal of the declared voltage");
        net(server, cable)
    });
    assert!(
        spawned
            .iter()
            .all(|&actor| check_worn_access(world(server), actor, pa.entity))
    );
    assert!(is_load_powered(world(server), pa.entity));
    assert!(
        [west, east]
            .iter()
            .all(|mount| is_load_powered(world(server), mount.entity))
    );
    witness.use_device(server, 0, west);
    assert_eq!(site(server).switches, [false, false]);
    for (seat, x) in [(0, 52.0), (1, 55.75)] {
        witness.walk(server, seat, Vec2::new(14.5, 29.5));
        witness.walk(server, seat, Vec2::new(x, 29.5));
        witness.walk(server, seat, Vec2::new(x, 30.75));
    }
    let near = [0, 1].map(|seat| {
        let point = position(server, seat);
        [point.x, point.y]
    });
    witness.observe(
        server,
        0,
        west.entity,
        "ordinary_engineering_approach",
        "original_spawns_bound_path",
        json!({
            "engineers": spawned.map(|actor| net(server, actor)),
            "origins": origins.map(|point| [point.x, point.y]), "grid": net(server, grid),
            "near": near,
            "distant_use_refused": true, "initial_smes_charge": charge(server, cell),
            "terminals": terminals
        }),
    );
    witness.use_device(server, 0, west);
    witness.walk(server, 0, Vec2::new(52.0, 29.5));
    witness.use_device(server, 0, pa);
    assert_eq!(site(server).switches, [true, false]);
    assert!(site(server).field.is_none() && site(server).stage == Stage::Idle);
    assert_eq!(reserved(server, plasma), initial_plasma);
    witness.observe(server, 0, pa.entity, "incomplete_field_refuses_accelerator", "no_pulse_no_plasma_spent", json!({
        "emitters": [net(server, west.entity), net(server, east.entity)], "switches": [true, false],
        "plasma": initial_plasma, "charge": 0
    }));
    witness.use_device(server, 1, east);
    let field = site(server).field.unwrap();
    assert!(mounted(
        world(server),
        site(server),
        Mount {
            entity: field,
            cell: CHAMBER
        }
    ));
    witness.use_device(server, 0, pa);
    for _ in 0..6 {
        if matches!(site(server).stage, Stage::Flight(_)) {
            break;
        }
        server.step(1);
    }
    let Stage::Flight(pulse) = site(server).stage else {
        panic!("bound PA input did not launch")
    };
    let launch_at = server.tick();
    let initial_pulse = world(server)
        .get::<Transform>(pulse)
        .unwrap()
        .local_position();
    server.step(1);
    assert_ne!(
        world(server)
            .get::<Transform>(pulse)
            .unwrap()
            .local_position(),
        initial_pulse
    );
    let pulse_id = net(server, pulse);
    let core = (0..40)
        .find_map(|_| {
            if let Stage::Running(core) = site(server).stage {
                return Some(core);
            }
            server.step(1);
            None
        })
        .expect("physical pulse reached the chamber");
    assert!(
        server.tick() > launch_at
            && mounted(
                world(server),
                site(server),
                Mount {
                    entity: core,
                    cell: CHAMBER
                }
            )
    );
    witness.observe(
        server,
        0,
        core,
        "powered_field_captures_real_accelerator_pulse",
        "pulse_motion_then_confined_core",
        json!({
            "accelerator": net(server, pa.entity), "pulse": pulse_id,
            "field": net(server, field), "launch_tick": launch_at.0,
            "chamber": net(server, site(server).chamber().entity)
        }),
    );
    for _ in 0..6 {
        if charge(server, cell) > 0 && dose(server, spawned[1]) > DamageAmount::ZERO {
            break;
        }
        server.step(1);
    }
    let paid = site(server).charged_batches;
    let stored = charge(server, cell);
    let remaining = reserved(server, plasma);
    let output = allocation(server);
    let draws = [left, right].map(|mount| output.drawn_from(mount.entity).unwrap());
    assert!(draws.iter().all(|&draw| draw > 0) && paid.iter().all(|&count| count > 0));
    assert!(remaining > 0 && remaining < initial_plasma && stored > 0);
    let exhaust = waste.map(|cell| reserved(server, cell));
    assert!(exhaust.iter().all(|&amount| amount > 0));
    assert_eq!(exhaust.iter().sum::<u64>() + remaining, initial_plasma);
    assert!(dose(server, spawned[1]) > DamageAmount::ZERO);
    assert_eq!(dose(server, spawned[0]), DamageAmount::ZERO);
    assert!(output.storage_flow(bank.entity).unwrap().0 > 0);
    assert_eq!(
        equipped_item(world(server), bank.entity, "cell"),
        Some(cell)
    );
    witness.observe(
        server,
        1,
        bank.entity,
        "spatial_radiation_and_two_physical_collectors_charge_smes",
        "finite_plasma_two_draws_same_cell",
        json!({
            "core": net(server, core), "near_engineer_dose": dose(server, spawned[1]).raw(),
            "remote_engineer_dose": 0, "plasma_remaining": remaining, "plasma_exhaust": exhaust,
            "collectors": [net(server, left.entity), net(server, right.entity)], "draws": draws,
            "batches": paid, "cell": net(server, cell), "stored": stored
        }),
    );
    let current_dose = dose(server, spawned[1]);
    witness.use_device(server, 1, east);
    assert!(site(server).field.is_none() && site(server).stage == Stage::Idle);
    assert!(world(server).terminating_or_deleted(core));
    assert_eq!(reserved(server, plasma), remaining);
    assert_eq!(site(server).charged_batches, paid);
    let stored_after_shutdown = charge(server, cell);
    witness.observe(server, 1, east.entity, "authoritative_link_shutdown_stops_engine_with_fuel", "core_removed_no_new_generation", json!({
        "east_emitter": net(server, east.entity), "plasma_remaining": remaining, "batches": paid,
        "stored_after_shutdown": stored_after_shutdown
    }));
    witness.walk(server, 1, Vec2::new(56.5, 30.75));
    witness.walk(server, 1, Vec2::new(56.5, 33.75));
    assert!(!is_emitting(world(server), lamp.entity));
    assert_eq!(
        equipped_item(world(server), bank.entity, "cell"),
        Some(cell)
    );
    let stored_before = charge(server, cell);
    assert_eq!(stored_before, stored_after_shutdown);
    witness.use_device(server, 1, lamp);
    let mut drained = 0;
    for tick in 0..3 {
        if tick > 0 {
            server.step(1);
        }
        let output = allocation(server);
        let (charged, discharged) = output.storage_flow(bank.entity).unwrap();
        assert_eq!(charged, 0);
        assert_eq!(output.delivered_to(lamp.entity), Some(discharged));
        for collector in [left, right] {
            assert_eq!(output.drawn_from(collector.entity).unwrap_or(0), 0);
        }
        drained += discharged;
    }
    assert!(is_emitting(world(server), lamp.entity));
    assert_eq!(allocation(server).storage_flow(bank.entity), Some((0, 1)));
    assert_eq!(allocation(server).delivered_to(lamp.entity), Some(1));
    assert_eq!(
        equipped_item(world(server), bank.entity, "cell"),
        Some(cell)
    );
    assert!(drained > 0);
    assert_eq!(
        Some(charge(server, cell)),
        stored_before.checked_sub(drained)
    );
    assert_eq!(site(server).charged_batches, paid);
    assert_eq!(dose(server, spawned[1]), current_dose);
    for (actor, original_count) in spawned.into_iter().zip(teleports) {
        let pose = world(server).get::<Transform>(actor).unwrap();
        assert_eq!(pose.grid_uid(), Some(grid));
        assert_eq!(pose.teleport_count(), original_count);
    }
    witness.observe(
        server,
        1,
        lamp.entity,
        "isolated_mv_lamp_uses_the_original_stored_energy",
        "same_smes_cell_discharge_without_generation",
        json!({
            "cell": net(server, cell), "stored_before": stored_before,
            "stored_after": charge(server, cell), "drained": drained,
            "delivered": 1, "plasma_remaining": reserved(server, plasma), "batches": paid
        }),
    );
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": SEED.to_string(),
        "tick_rate": world(server).resource::<crucible_loop::SimTime>().unwrap().tick_rate(),
        "round": server.runtime().rounds().round().to_string(),
        "map_source": "content/station/maps/grand.yml", "map_sha256": digest,
        "map_version": witness_map.version,
        "first_tick": witness.first_tick, "observed_tick": server.tick().0,
        "engine_sources": engine_sources,
        "participants": (0..2).map(|seat| json!({
            "id": net(server, spawned[seat]), "role": ROLE, "session": server.user(seat).as_str()
        })).collect::<Vec<_>>(),
        "conditions": [
            "two ordinary StationEngineer admissions on the authored opt-in Grand map",
            "the documented singularity apparatus is preassembled by the selected preset",
            "both actors approach controls using bound ordinary movement and use inputs",
            "engine generation uses the original plasma cells, field, collectors and SMES"
        ]
    });
    writeln!(
        File::create_new(root.join("config.json")).unwrap(),
        "{config}"
    )
    .unwrap();
}
