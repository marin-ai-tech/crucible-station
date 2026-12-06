//! One real Grand firelock and one heat-exposed body in an opt-in server round.

use std::{collections::BTreeMap, path::Path};

use crucible_access::AccessDoor;
use crucible_damage::{DamageAmount, DamageChanged, Damageable};
use crucible_device_network::DeviceSignal;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_environment::{
    CellKey, EnvironmentExposure, ExposureCondition, FireCommitted, FireSuppressant,
    FireTransition, QUANTA_PER_UNIT, RangeState, fire_is_burning, is_open_internal_edge,
    last_balance, last_error, request_ignition, sample, sample_entity,
};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::active_hand_item;
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_RIGHT, MOVE_UP, Physics};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;

use serde_json::json;

use super::{map_witness::MapWitness, station_fire};

#[path = "d23/evidence.rs"]
mod evidence;
pub(super) use evidence::Journal;

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4123;
pub(super) const ROLES: [&str; 2] = ["ChiefEngineer", "StationEngineer"];
const REACTION: &str = "GrandFireFixtureCombustion";

#[derive(Default)]
pub(super) struct Probe {
    pub(super) fire: Vec<FireCommitted>,
    pub(super) signals: Vec<(Tick, DeviceSignal)>,
    pub(super) heat: Vec<(Tick, DamageAmount)>,
}

impl Component for Probe {}

struct Observe;

impl System for Observe {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Probe, FireCommitted, _>(|world, entity, fire| {
            assert!(fire.is_current(world));
            assert_eq!(fire.observer(), entity);
            world
                .get_mut::<Probe>(entity)
                .unwrap()
                .fire
                .push(fire.clone());
        });
        init.subscribe::<Probe, DeviceSignal, _>(|world, entity, signal| {
            let tick = world.current_tick();
            world
                .get_mut::<Probe>(entity)
                .unwrap()
                .signals
                .push((tick, signal.clone()));
        });
        init.subscribe::<Probe, DamageChanged, _>(|world, entity, damage| {
            let heat = damage.applied().amount("Heat");
            if heat > DamageAmount::ZERO {
                let tick = world.current_tick();
                world
                    .get_mut::<Probe>(entity)
                    .unwrap()
                    .heat
                    .push((tick, heat));
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Probe>::new("GrandFireFixtureProbe"))
        .system(Observe);
}

pub(super) fn world(server: &TestServer) -> &World {
    server.runtime().world()
}

pub(super) fn pose(world: &World, entity: EntityUid) -> &Transform {
    world.get::<Transform>(entity).unwrap()
}

pub(super) fn probe(world: &World, entity: EntityUid) -> &Probe {
    world.get::<Probe>(entity).unwrap()
}

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

fn indices(cell: CellKey) -> [i32; 2] {
    [cell.indices.x, cell.indices.y]
}

pub(super) struct Operator {
    pub(super) seat: usize,
    pub(super) sequence: u32,
    pub(super) journal: Journal,
}

impl Operator {
    pub(super) fn input(
        &mut self,
        server: &mut TestServer,
        command: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence += 1;
        let client_tick = Tick(server.tick().0 + 1);
        let target = target.map(|entity| world(server).net_entity(entity).unwrap());
        let action = PlayerInput {
            client_tick,
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: command.into(),
                state,
                target,
                coordinates: None,
            }),
        };
        let receipt = if bound {
            server.send_bound_input(self.seat, action)
        } else {
            server.send_input(self.seat, action)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        let actor = server.session(self.seat).unwrap().entity().unwrap();
        self.journal.action(server, "queue_player_input", json!({
            "actor": net(world(server), actor), "user": server.user(self.seat).as_str(),
            "function": command, "state": format!("{state:?}"),
            "target": target.map(|net| net.to_string()), "bound": bound,
            "client_tick": client_tick.0, "sub_tick": 0, "sequence": self.sequence, "receipt": "queued",
        }));
        server.step(1);
    }

    pub(super) fn walk(
        &mut self,
        server: &mut TestServer,
        direction: &str,
        reached: impl Fn(Vec2) -> bool,
    ) {
        let body = server.session(self.seat).unwrap().entity().unwrap();
        self.input(server, direction, ButtonState::Down, None, true);
        for _ in 0..60 {
            if reached(pose(world(server), body).local_position()) {
                self.input(server, direction, ButtonState::Up, None, true);
                server.step(2);
                return;
            }
            server.step(1);
        }
        panic!("ordinary engineer movement did not reach the fire chamber");
    }
}

fn door_open(world: &World, door: EntityUid) -> bool {
    let open = world.get::<AccessDoor>(door).unwrap().is_open();
    assert_eq!(world.get::<Physics>(door).unwrap().can_collide, !open);
    open
}

pub(super) fn charges(world: &World, tool: EntityUid) -> u32 {
    world.get::<FireSuppressant>(tool).unwrap().remaining_uses()
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence: Option<&Path>,
    map: impl FnOnce(&World) -> MapWitness,
) {
    let mut journal = Journal::default();
    let seats = ROLES.map(|role| {
        let seat = server.join_lobby(role).unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(role.to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        journal.action(
            server,
            "join_set_high_role_and_ready",
            json!({"user": user.as_str(), "role": role}),
        );
        seat
    });
    server.runtime_mut().rounds_mut().request_start();
    journal.action(
        server,
        "request_round_start",
        json!({"origin": "test_operator"}),
    );
    server.step(2);
    let round = server.runtime().rounds();
    assert_eq!(round.phase(), RoundPhase::InRound);
    let bodies = [0, 1].map(|index| {
        let body = server.session(seats[index]).unwrap().entity().unwrap();
        assert!(round.participants().iter().any(|entry| {
            entry.entity == Some(body)
                && &entry.player == server.user(seats[index])
                && entry.role == ROLES[index]
        }));
        body
    });
    let [engineer, witness] = bodies;
    let initial = world(server);
    let grid = pose(initial, engineer).grid_uid().unwrap();
    let teleports = bodies.map(|body| pose(initial, body).teleport_count());
    let map = map(initial);
    assert_eq!(pose(initial, witness).grid_uid(), Some(grid));
    let station_fire::Site {
        chamber,
        neighbor,
        protected,
        control,
        door,
        other_door,
        barrier,
        tool,
        igniter,
        observer,
        neighbor_observer,
        protected_observer,
        scope,
    } = station_fire::install(server.runtime_mut().world_mut(), grid, bodies)
        .expect("active Station prepares the authored engineering fire response");
    for entity in [
        door,
        other_door,
        barrier,
        observer,
        neighbor_observer,
        protected_observer,
        engineer,
        witness,
    ] {
        server
            .runtime_mut()
            .world_mut()
            .add_component(entity, Probe::default())
            .unwrap();
    }
    let current = world(server);
    journal.action(
        server,
        "prepare_opt_in_fire_apparatus",
        json!({
            "origin": "test_operator", "grid": net(current, grid), "room": indices(chamber),
            "open_neighbor": indices(neighbor), "sealed_neighbor": indices(protected),
            "witness_cell": indices(control), "prepared_reaction": REACTION,
            "igniter": net(current, igniter), "fire_observer": net(current, observer),
            "open_observer": net(current, neighbor_observer), "sealed_observer": net(current, protected_observer),
            "linked_firelock": net(current, door), "linked_firelock_initially_open": true,
            "witness_firelock": net(current, other_door), "witness_firelock_initially_open": true,
            "protected_firelock": net(current, barrier), "protected_firelock_initially_open": false,
            "edge_permeability": 0.00001, "cell_volume_liters": 2500, "initial_temperature_kelvin": 293.15,
            "oxygen_moles_each_cell": 22, "nitrogen_moles_each_cell": 60, "fictional_fuel_moles_each_eligible_cell": 10,
            "extinguisher": net(current, tool), "start_doses": charges(current, tool),
            "heat_limit_quanta_per_dose": 2_000_000_000_000u64, "minimum_temperature_kelvin": 270.0,
        }),
    );
    let mut operator = Operator {
        seat: seats[0],
        sequence: 0,
        journal,
    };
    server.step(1);
    operator.input(server, "Use", ButtonState::Down, Some(tool), true);
    assert_eq!(active_hand_item(world(server), engineer), Ok(Some(tool)));
    let pickup = server.tick();
    operator.walk(server, MOVE_RIGHT, |at| at.x >= 16.15);
    operator.walk(server, MOVE_UP, |at| at.y >= 29.15);
    let current = world(server);
    assert_eq!(sample_entity(current, engineer).cell, Some(chamber));
    assert_eq!(sample_entity(current, witness).cell, Some(control));
    for body in bodies {
        let damage = current.get::<Damageable>(body).unwrap();
        assert_eq!(damage.total(), DamageAmount::ZERO);
    }
    assert!(door_open(current, door) && door_open(current, other_door));
    assert!(!door_open(current, barrier));
    assert!(is_open_internal_edge(current, chamber, neighbor));
    assert!(!is_open_internal_edge(current, chamber, protected));
    assert!(probe(current, observer).fire.is_empty());
    let protected_before = sample(current, protected);
    assert_eq!(active_hand_item(current, engineer), Ok(Some(tool)));
    operator.journal.observe(
        server,
        [engineer, tool],
        "chief_engineer_enters_with_held_extinguisher",
        "normal_bound_pickup_and_walk",
        json!({"pickup_tick": pickup.0, "room": indices(chamber), "doses": charges(current, tool)}),
    );

    let initial_temperature = sample(current, chamber).temperature_kelvin.unwrap();
    request_ignition(server.runtime_mut().world_mut(), scope, igniter).unwrap();
    operator.journal.action(
        server, "queue_one_authored_ignition",
        json!({"origin": "test_operator", "source": net(world(server), igniter), "cell": indices(chamber)}),
    );
    server.step(1);
    let current = world(server);
    let start = server.tick();
    assert!(fire_is_burning(current, chamber));
    let [fire] = probe(current, observer).fire.as_slice() else {
        panic!("one committed start for the chamber");
    };
    assert_eq!(fire.tick(), start);
    assert_eq!(fire.cell(), chamber);
    assert_eq!(
        fire.transition(),
        &FireTransition::Started {
            rule: REACTION.into(),
            batches: 1,
        }
    );
    let burning = sample(current, chamber);
    assert_eq!(
        burning.contents.raw_amount("GrandFireResidue"),
        2 * QUANTA_PER_UNIT
    );
    assert!(burning.temperature_kelvin.unwrap() > initial_temperature);
    assert!(door_open(current, door) && door_open(current, other_door));
    assert!(!fire_is_burning(current, neighbor));
    let reaction = &last_balance(current).unwrap().reactions[REACTION];
    assert_eq!(reaction.batches, 1);
    assert_eq!(
        reaction.consumed.substance_quanta("GrandFireAlpha"),
        u128::from(QUANTA_PER_UNIT)
    );
    assert_eq!(
        reaction.consumed.substance_quanta("GrandFireBeta"),
        u128::from(QUANTA_PER_UNIT)
    );
    operator.journal.observe(
        server, [engineer, observer], "one_prepared_ignition_commits_fire", "combustion_work_and_heat_committed",
        json!({
            "source": net(current, igniter), "cell": indices(chamber), "rule": REACTION,
            "committed_batches": reaction.batches, "produced_residue_quanta": burning.contents.raw_amount("GrandFireResidue"),
            "consumed_alpha_quanta": reaction.consumed.substance_quanta("GrandFireAlpha"),
            "consumed_beta_quanta": reaction.consumed.substance_quanta("GrandFireBeta"),
            "before_kelvin": initial_temperature, "after_kelvin": burning.temperature_kelvin.unwrap(),
        }),
    );

    server.step(1);
    let current = world(server);
    assert!(!door_open(current, door));
    assert!(door_open(current, other_door));
    assert!(fire_is_burning(current, neighbor));
    assert!(!fire_is_burning(current, protected));
    let [neighbor_fire] = probe(current, neighbor_observer).fire.as_slice() else {
        panic!("one committed start at the reachable adjacent cell");
    };
    assert_eq!(neighbor_fire.tick(), server.tick());
    assert_eq!(
        probe(current, door).signals,
        [(
            server.tick(),
            DeviceSignal {
                source: observer,
                port: "close".into(),
                payload: vec![1]
            },
        )]
    );
    assert!(probe(current, other_door).signals.is_empty());
    operator.journal.observe(
        server,
        [engineer, door],
        "firelock_closes_only_linked_door",
        "linked_collision_on_witness_open",
        json!({
            "source": net(current, observer), "input": "close", "linked_collision": true,
            "unlinked_door": net(current, other_door), "unlinked_open": true, "unlinked_signals": 0,
        }),
    );
    operator.journal.observe(
        server,
        [engineer, neighbor_observer],
        "fire_spreads_only_along_open_edge",
        "open_neighbor_lit_sealed_neighbor_clear",
        json!({
            "room": indices(chamber), "open_cell": indices(neighbor),
            "sealed_cell": indices(protected), "seal_owner": net(current, barrier),
            "sealed_burning": false, "neighbor_start_tick": neighbor_fire.tick().0,
        }),
    );
    server.step(1);
    let current = world(server);
    assert!(fire_is_burning(current, chamber));
    assert!(last_error(current).is_none());
    let &[(burn_tick, heat)] = probe(current, engineer).heat.as_slice() else {
        panic!("one real Heat injury from the committed fire");
    };
    assert_eq!(burn_tick, server.tick());
    assert!(heat > DamageAmount::ZERO);
    assert_eq!(current.get::<Damageable>(engineer).unwrap().total(), heat);
    assert_eq!(
        current
            .get::<EnvironmentExposure>(engineer)
            .unwrap()
            .condition(),
        ExposureCondition {
            temperature: RangeState::High,
            ..ExposureCondition::default()
        }
    );
    assert!(probe(current, witness).heat.is_empty());
    assert_eq!(
        current.get::<Damageable>(witness).unwrap().total(),
        DamageAmount::ZERO
    );
    assert_eq!(
        bodies.map(|body| pose(current, body).teleport_count()),
        teleports
    );
    assert_eq!(charges(current, tool), 2);
    operator.journal.observe(
        server,
        [engineer, engineer],
        "fire_injures_only_exposed_body",
        "heat_damage_witness_uninjured",
        json!({"type": "Heat", "amount_raw": heat.raw(), "cell": indices(chamber),
            "witness": net(current, witness), "witness_total_raw": 0, "teleports_unchanged": true}),
    );

    // The same request without bound input cannot spend a dose.
    operator.input(server, "Use", ButtonState::Down, Some(observer), false);
    assert_eq!(charges(world(server), tool), 2);
    assert!(fire_is_burning(world(server), chamber));
    operator.journal.observe(
        server,
        [engineer, tool],
        "unbound_suppression_refused",
        "doses_unchanged_fire_continues",
        json!({"target": net(world(server), observer), "doses": 2, "still_burning": true}),
    );

    let mut discharges = Vec::new();
    for (cell, target, remaining) in [(chamber, observer, 1), (neighbor, neighbor_observer, 0)] {
        operator.input(server, "Use", ButtonState::Down, Some(target), true);
        let current = world(server);
        assert_eq!(charges(current, tool), remaining + 1);
        let heat_events = probe(current, engineer).heat.len();
        server.step(1);
        let current = world(server);
        assert_eq!(charges(current, tool), remaining);
        assert!(!fire_is_burning(current, cell));
        assert_eq!(probe(current, engineer).heat.len(), heat_events);
        let ended = probe(current, target).fire.last().unwrap();
        assert_eq!(ended.tick(), server.tick());
        assert_eq!(ended.transition(), &FireTransition::Ended);
        let balance = last_balance(current).unwrap();
        assert_eq!(balance.tick, server.tick());
        assert!(balance.fire_cooling.energy_quanta() > 0);
        assert!(sample(current, cell).contents.raw_amount("GrandFireAlpha") >= QUANTA_PER_UNIT);
        discharges.push(json!({
            "target": net(current, target), "cell": indices(cell), "committed_tick": ended.tick().0,
            "remaining_doses": charges(current, tool), "withdrawn_heat_quanta": balance.fire_cooling.energy_quanta(),
            "remaining_fuel_quanta": sample(current, cell).contents.raw_amount("GrandFireAlpha"),
            "new_heat_injuries_on_commit": probe(current, engineer).heat.len() - heat_events,
        }));
    }

    let current = world(server);
    let extinguished = probe(current, engineer).heat.len();
    assert!(!door_open(current, door));
    assert!(door_open(current, other_door));
    assert!(!door_open(current, barrier));
    assert_eq!(sample(current, protected), protected_before);
    assert!(probe(current, protected_observer).fire.is_empty());
    operator.journal.observe(
        server,
        [engineer, tool],
        "held_extinguisher_stops_both_fires",
        "two_doses_committed_heat_removed",
        json!({"discharges": discharges, "sealed_cell_unchanged": true, "sealed_events": 0}),
    );
    operator.input(server, "Drop", ButtonState::Down, None, true);
    assert_eq!(active_hand_item(world(server), engineer), Ok(None));
    operator.input(server, "Use", ButtonState::Down, Some(door), true);
    server.step(2);
    let current = world(server);
    assert!(door_open(current, door));
    assert_eq!(probe(current, door).signals.len(), 1);
    assert_eq!(probe(current, engineer).heat.len(), extinguished);
    assert_eq!(sample_entity(current, engineer).cell, Some(chamber));
    assert!(probe(current, witness).heat.is_empty());
    assert!(last_error(current).is_none());
    operator.journal.observe(
        server, [engineer, door], "firelock_reopens_with_no_further_burns", "bound_ordinary_recovery",
        json!({
            "open": true, "collision": false, "close_signals": probe(current, door).signals.len(),
            "engineer_cell": indices(chamber), "total_heat_events": extinguished, "new_heat_events": 0,
        }),
    );
    if let Some(path) = evidence {
        operator
            .journal
            .write(path, server, seats, bodies, grid, &map);
    }
    println!(
        "D-23 Grand: commit {}, one firelock at {}, Heat {} at {}, two doses spent, spread stopped behind seal, passage recovered at {}",
        start.0,
        start.0 + 1,
        heat.raw(),
        burn_tick.0,
        server.tick().0,
    );
}
