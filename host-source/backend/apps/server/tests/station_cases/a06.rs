//! Ordinary movement across an opt-in vacuum boundary on the Grand deck.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
};

use crucible_damage::{DamageAmount, Damageable};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::{
    CellKey, CellSeed, EnvironmentExposure, ExposureCondition, GasMixture, RangeState, sample,
    sample_entity, set_cell,
};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{MapGrid, TileDefinitions, Transform, Vec2, Vector2i, get_tile};
use crucible_physics::ecs::MOVE_RIGHT;
use crucible_players::RolePriority;
use crucible_replication::{
    ButtonState, InputCommand, InputPayload, InputReceipt, NeutralValue as N, PlayerInput,
};
use crucible_testkit::TestServer;
use crucible_vitals::{VitalState, Vitals};

use serde_json::{Value, json};

use super::MapWitness;

const CASE: &str = "A-06";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4106;
const VOLUME_LITRES: f64 = 2500.0;
const AIR_SEED_KELVIN: f64 = 293.15;
const AIR_OXYGEN_MOLES: f64 = 22.0;
const AIR_NITROGEN_MOLES: f64 = 82.0;
const PROFILE: &str = "StationSurvivalProbeProfile";
const WARNING: &str = "station-survival-exposure-warning";
const ROLES: [&str; 2] = ["ChiefEngineer", "StationEngineer"];

fn evidence_file(root: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap()
}

fn net(world: &World, body: EntityUid) -> String {
    world.net_entity(body).unwrap().to_string()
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

    fn write(&mut self, server: &TestServer, mut value: Value) {
        let tick = server.tick().0;
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        value["case"] = json!(CASE);
        value["tick"] = json!(tick);
        value["round"] = json!(server.runtime().rounds().round().to_string());
        writeln!(self.file, "{value}").unwrap();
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
        actor: EntityUid,
        id: &str,
        outcome: &str,
        details: Value,
    ) {
        let actor = net(world(server), actor);
        self.write(
            server,
            json!({
                "id": id, "expected": outcome, "actual": outcome,
                "actor": actor, "target": actor, "details": details
            }),
        );
    }
}

fn coordinates(cell: CellKey) -> [i32; 2] {
    [cell.indices.x, cell.indices.y]
}

fn bind_move(
    server: &mut TestServer,
    actions: &mut Journal,
    seat: usize,
    sequence: u32,
    state: ButtonState,
) {
    let input = PlayerInput {
        client_tick: Tick(server.tick().0 + 1),
        sub_tick: 0,
        sequence,
        payload: InputPayload::Command(InputCommand {
            function: MOVE_RIGHT.into(),
            state,
            target: None,
            coordinates: None,
        }),
    };
    let client_tick = input.client_tick.0;
    assert_eq!(server.send_bound_input(seat, input), InputReceipt::Queued);
    actions.action(
        server,
        "bound_movement_input_queued",
        json!({
            "function": MOVE_RIGHT, "client_tick": client_tick, "sequence": sequence,
            "actor": net(world(server), server.session(seat).unwrap().entity().unwrap()),
            "state": if state == ButtonState::Down { "down" } else { "up" },
        }),
    );
    server.step(1);
}

fn world(server: &TestServer) -> &World {
    server.runtime().world()
}

fn condition(world: &World, body: EntityUid) -> ExposureCondition {
    world.get::<EnvironmentExposure>(body).unwrap().condition()
}

fn damage(world: &World, body: EntityUid) -> &Damageable {
    world.get::<Damageable>(body).unwrap()
}

fn warning_count(server: &TestServer, seat: usize) -> usize {
    server
        .client(seat)
        .events
        .iter()
        .filter(|entry| entry.event.name.as_ref() == WARNING)
        .count()
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_witness: impl FnOnce(&World) -> MapWitness,
) {
    let mut actions = Journal::open(root, "actions.jsonl");
    let mut observations = Journal::open(root, "observations.jsonl");
    actions.action(
        server,
        "ordinary_lobby_setup",
        json!({"roles": ROLES, "priority": "High", "ready": true, "round_start": "test operator"}),
    );
    let [operator, witness_seat] = ROLES.map(|role| {
        let seat = server.join_lobby(role).unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(role.to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        seat
    });
    server.runtime_mut().rounds_mut().request_start();
    server.step(2);
    let round = server.runtime().rounds();
    assert_eq!(round.phase(), RoundPhase::InRound);
    let round_number = round.round();
    let map = map_witness(world(server));
    let [body, witness] = [(operator, ROLES[0]), (witness_seat, ROLES[1])].map(|(seat, role)| {
        let body = server.session(seat).unwrap().entity().unwrap();
        assert!(round.participants().iter().any(|entry| {
            &entry.player == server.user(seat) && entry.role == role && entry.entity == Some(body)
        }));
        body
    });

    let pose = world(server).get::<Transform>(body).unwrap();
    let grid = pose.grid_uid().unwrap();
    assert_eq!(pose.local_position(), Vec2::new(14.5, 28.5));
    let teleports = pose.teleport_count();
    let witness_pose = world(server).get::<Transform>(witness).unwrap();
    assert_eq!(witness_pose.grid_uid(), Some(grid));
    let witness_cell = CellKey::new(grid, MapGrid::tile_indices(witness_pose.local_position()));
    let start = CellKey::new(grid, Vector2i::new(14, 28));
    let vacuum =
        [Vector2i::new(15, 28), Vector2i::new(16, 28)].map(|point| CellKey::new(grid, point));
    let body_net = world(server).net_entity(body).unwrap();
    let cells = json!({
        "safe_actor": coordinates(start), "safe_witness": coordinates(witness_cell),
        "vacuum": vacuum.map(coordinates),
    });
    actions.action(
        server,
        "operator_seed_scoped_atmosphere_and_exposure_profiles",
        json!({
            "grid": net(world(server), grid), "cells": &cells, "profile": PROFILE,
            "safe_air_oxygen_moles": AIR_OXYGEN_MOLES, "safe_air_nitrogen_moles": AIR_NITROGEN_MOLES,
            "safe_air_seed_kelvin": AIR_SEED_KELVIN, "cell_volume_litres": VOLUME_LITRES,
            "vacuum_moles": 0, "initial_injury": "none",
        }),
    );

    // Controlled environment cells only. Both seats keep their Grand spawns
    // and original equipment. No pressure profile is activated by default.
    let scoped = server.runtime_mut().world_mut();
    let floor = scoped
        .resource::<TileDefinitions>()
        .unwrap()
        .id("FloorSteel")
        .unwrap();
    for cell in [start, witness_cell, vacuum[0], vacuum[1]] {
        assert_eq!(get_tile(scoped, grid, cell.indices).unwrap().type_id, floor);
        assert!(
            sample(scoped, cell).cell.is_none(),
            "fixture would overwrite {cell:?}"
        );
    }
    let air = GasMixture::try_from_moles([
        ("Oxygen", AIR_OXYGEN_MOLES),
        ("Nitrogen", AIR_NITROGEN_MOLES),
    ])
    .unwrap();
    for cell in [start, witness_cell] {
        set_cell(
            scoped,
            cell,
            CellSeed::new(VOLUME_LITRES, AIR_SEED_KELVIN, air.clone()),
        )
        .unwrap();
    }
    for cell in vacuum {
        set_cell(
            scoped,
            cell,
            CellSeed::new(VOLUME_LITRES, AIR_SEED_KELVIN, GasMixture::default()),
        )
        .unwrap();
    }
    for entity in [body, witness] {
        assert!(!scoped.has::<EnvironmentExposure>(entity));
        let exposure = EnvironmentExposure::from_profile(scoped, PROFILE).unwrap();
        scoped.add_component(entity, exposure).unwrap();
    }

    server.step(2);
    for (seat, entity, cell) in [
        (operator, body, start),
        (witness_seat, witness, witness_cell),
    ] {
        assert_eq!(sample_entity(world(server), entity).cell, Some(cell));
        assert_eq!(
            condition(world(server), entity),
            ExposureCondition::default()
        );
        assert_eq!(damage(world(server), entity).total(), DamageAmount::ZERO);
        assert_eq!(
            world(server).get::<Vitals>(entity).unwrap().state(),
            VitalState::Alive
        );
        assert_eq!(warning_count(server, seat), 0);
    }
    assert!(server.client(witness_seat).entities.contains_key(&body_net));
    observations.observe(
        server,
        body,
        "safe_start_keeps_both_actors_normal",
        "both_alive_and_clear",
        json!({
            "control_actor": net(world(server), witness), "damage": [0, 0], "warning_counts": [0, 0],
            "pressure_kpa": [sample_entity(world(server), body).pressure_kpa,
                sample_entity(world(server), witness).pressure_kpa],
        }),
    );

    bind_move(server, &mut actions, operator, 1, ButtonState::Down);
    let entered = (0..30)
        .find_map(|_| {
            let gas = sample_entity(world(server), body);
            if gas.cell.is_some_and(|cell| vacuum.contains(&cell)) {
                assert_eq!(gas.pressure_kpa, 0.0);
                assert_eq!(gas.contents.total_moles(), 0.0);
                assert_eq!(gas.temperature_kelvin, None);
                return Some(server.tick());
            }
            assert_eq!(gas.cell, Some(start));
            server.step(1);
            None
        })
        .expect("bound movement reaches the mapped vacuum cell");
    let gas = sample_entity(world(server), body);
    let entered_pose = world(server).get::<Transform>(body).unwrap();
    assert_eq!(entered_pose.grid_uid(), Some(grid));
    assert_eq!(entered_pose.teleport_count(), teleports);
    observations.observe(
        server,
        body,
        "bound_walk_enters_mapped_vacuum",
        "zero_pressure_on_original_grid",
        json!({
            "cell": coordinates(gas.cell.unwrap()), "pressure_kpa": gas.pressure_kpa,
            "moles": gas.contents.total_moles(), "temperature_kelvin": gas.temperature_kelvin,
            "grid": net(world(server), grid), "teleport_count": entered_pose.teleport_count(),
        }),
    );
    bind_move(server, &mut actions, operator, 2, ButtonState::Up);
    server.step(2);

    let warning = &server
        .client(operator)
        .events
        .iter()
        .find(|entry| entry.event.name.as_ref() == WARNING)
        .expect("the current controller receives a vacuum warning")
        .event;
    let warning_tick = warning.tick.unwrap();
    assert!(warning_tick >= entered && warning_tick <= server.tick());
    assert_eq!(warning.value.field("body"), Some(&N::Entity(body_net)));
    assert_eq!(
        warning.value.field("round"),
        Some(&N::UInt(u64::from(round_number)))
    );
    let generation = server.session(operator).unwrap().control_generation();
    assert_eq!(
        warning.value.field("controlGeneration"),
        Some(&N::UInt(generation))
    );
    assert_eq!(warning.value.field("breathless"), Some(&N::Bool(true)));
    assert_eq!(warning.value.field("pressure"), Some(&N::str("low")));
    assert_eq!(warning.value.field("temperature"), Some(&N::str("normal")));
    let vacuum_condition = ExposureCondition {
        breathless: true,
        pressure: RangeState::Low,
        temperature: RangeState::Normal,
    };
    assert_eq!(condition(world(server), body), vacuum_condition);
    assert_eq!(damage(world(server), body).total(), DamageAmount::ZERO);
    assert_eq!(warning_count(server, operator), 1);
    assert_eq!(warning_count(server, witness_seat), 0);

    observations.observe(
        server,
        body,
        "current_controller_receives_committed_warning",
        "low_pressure_and_breathless",
        json!({
            "event": WARNING, "event_tick": warning_tick.0, "control_generation": generation,
            "pressure": "low", "breathless": true, "damage_before_warning": 0,
        }),
    );

    const MAX_EXPOSURE_TICKS: u32 = 600;
    actions.action(
        server,
        "observe_uninterrupted_vacuum_until_critical",
        json!({"max_ticks": MAX_EXPOSURE_TICKS}),
    );
    let (critical_tick, blunt, asphyxiation) = (0..MAX_EXPOSURE_TICKS)
        .find_map(|_| {
            server.step(1);
            let current = world(server);
            assert_eq!(condition(current, body), vacuum_condition);
            let vitals = current.get::<Vitals>(body).unwrap();
            let damage = damage(current, body);
            assert!(damage.total() < vitals.profile().dead_at());
            if vitals.state() != VitalState::Critical {
                return None;
            }
            let blunt = damage.damage().amount("Blunt");
            let asphyxiation = damage.damage().amount("Asphyxiation");
            assert!(blunt > DamageAmount::ZERO && asphyxiation > DamageAmount::ZERO);
            assert!(damage.total() >= vitals.profile().critical_at());
            assert_eq!(damage.total().raw(), blunt.raw() + asphyxiation.raw());
            Some((server.tick(), blunt.raw(), asphyxiation.raw()))
        })
        .expect("unchanged vacuum eventually produces Critical without pre-injury");

    let current = world(server);
    let pose = current.get::<Transform>(body).unwrap();
    assert_eq!(pose.grid_uid(), Some(grid));
    assert_eq!(pose.teleport_count(), teleports);
    assert!(vacuum.contains(&sample_entity(current, body).cell.unwrap()));
    assert_eq!(condition(current, witness), ExposureCondition::default());
    assert_eq!(damage(current, witness).total(), DamageAmount::ZERO);
    assert_eq!(
        current.get::<Vitals>(witness).unwrap().state(),
        VitalState::Alive
    );
    assert!(server.client(witness_seat).entities.contains_key(&body_net));
    assert_eq!(warning_count(server, operator), 1);
    assert_eq!(warning_count(server, witness_seat), 0);
    let vital_profile = current.get::<Vitals>(body).unwrap().profile();
    observations.observe(
        server,
        body,
        "vacuum_damage_reaches_critical",
        "blunt_and_asphyxiation_critical",
        json!({
            "critical_tick": critical_tick.0, "damage_raw": damage(current, body).total().raw(),
            "Blunt": blunt, "Asphyxiation": asphyxiation,
            "critical_threshold_raw": vital_profile.critical_at().raw(),
            "dead_threshold_raw": vital_profile.dead_at().raw(),
        }),
    );
    observations.observe(
        server,
        witness,
        "warning_stays_private_and_deduplicated",
        "one_owner_warning_zero_witness",
        json!({
            "exposed_actor": net(current, body), "witness_observes_body": true,
            "owner_warnings": warning_count(server, operator),
            "witness_warnings": warning_count(server, witness_seat),
            "witness_damage_raw": damage(current, witness).total().raw(),
        }),
    );

    assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
    assert_eq!(crucible_rounds::active_preset(current), Some(PRESET));
    let seed = current.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    let (first_action_tick, last_action_tick) = actions.ticks.unwrap();
    let (first_tick, observed_tick) = observations.ticks.unwrap();
    let participants = [(operator, body), (witness_seat, witness)].map(|(seat, actor)| {
        json!({"id": net(current, actor), "name": server.user(seat).as_str(),
            "role": if seat == operator { ROLES[0] } else { ROLES[1] }})
    });
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(), "round": round_number.to_string(),
        "tick_rate": current.resource::<SimTime>().unwrap().tick_rate(),
        "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
        "participants": participants, "grid": net(current, grid), "cells": cells, "profile": PROFILE,
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "two ordinary engineering role admissions on the authored Grand deck",
            "the test operator installs the isolated air and vacuum cells and enrolls both bodies in the optional survival profile",
            "the exposed actor keeps the issued role equipment and enters by current bound movement",
            "only committed atmosphere effects advance actual uninjured vitals to Critical",
            "the nearby witness remains on a safe cell and continues to receive the exposed actor in replication",
        ],
    });
    writeln!(evidence_file(root, "config.json"), "{config}").unwrap();
    println!(
        "A-06 entered vacuum at {}, owner warning at {}, Critical at {}, Blunt raw {}, Asphyxiation raw {}",
        entered.0, warning_tick.0, critical_tick.0, blunt, asphyxiation
    );
}
