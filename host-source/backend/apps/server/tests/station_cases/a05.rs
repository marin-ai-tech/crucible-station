//! Going out onto the Grand deck in a vacuum and returning under the control of the same session.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
};

use super::MapWitness;
use crucible_damage::{DamageAmount, Damageable};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::{
    CellKey, CellSeed, EnvironmentExposure, ExposureCondition, GasMixture, PersonalBreathingSupply,
    configure, sample, sample_entity, set_cell,
};
use crucible_interaction::active_hand_item;
use crucible_items::{equipment_location, equipped_item, move_to_slot};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{
    MapGrid, TileDefinitions, Transform, Vec2, Vector2i, get_tile, set_parent_with,
};
use crucible_physics::{
    InputMover,
    ecs::{MOVE_LEFT, MOVE_RIGHT},
};
use crucible_players::RolePriority;
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as N,
    PlayerInput,
};
use crucible_roles::worn_slots::{COMMIT, PREPARE, PREPARED};
use crucible_testkit::TestServer;
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};

const CASE: &str = "A-05";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4105;
const PROFILE: &str = "StationPersonalProtectionProbe";
const INTERVAL: u32 = 45;
const ROLES: [&str; 2] = ["ChiefEngineer", "StationEngineer"];
const GEAR: [(&str, &str); 5] = [
    ("CrucibleStationPressureSuit", "outerClothing"),
    ("CrucibleStationPressureHelmet", "head"),
    ("CrucibleStationBreathingMask", "mask"),
    ("CrucibleStationBreathingTank", "belt"),
    ("CrucibleStationMagboots", "shoes"),
];

fn evidence_file(root: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap()
}

fn net(world: &World, id: EntityUid) -> String {
    world.net_entity(id).unwrap().to_string()
}

fn xy(position: Vec2) -> [f32; 2] {
    [position.x, position.y]
}

fn cell_xy(cell: CellKey) -> [i32; 2] {
    [cell.indices.x, cell.indices.y]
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

    fn write(&mut self, server: &TestServer, mut row: Value) {
        let tick = server.tick().0;
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        row["case"] = json!(CASE);
        row["tick"] = json!(tick);
        row["round"] = json!(server.runtime().rounds().round().to_string());
        writeln!(self.file, "{row}").unwrap();
    }
}

struct Eva<'a> {
    server: &'a mut TestServer,
    seat: usize,
    witness_seat: usize,
    body: EntityUid,
    witness: EntityUid,
    sequence: u32,
    actions: Journal,
    observations: Journal,
}

impl<'a> Eva<'a> {
    fn start(server: &'a mut TestServer, root: &Path) -> Self {
        let seats = ROLES.map(|role| {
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
        let [body, witness] = std::array::from_fn(|index| {
            let seat = seats[index];
            let body = server.session(seat).unwrap().entity().unwrap();
            assert!(round.participants().iter().any(|entry| {
                &entry.player == server.user(seat)
                    && entry.role == ROLES[index]
                    && entry.entity == Some(body)
            }));
            body
        });
        let mut run = Self {
            server,
            seat: seats[0],
            witness_seat: seats[1],
            body,
            witness,
            sequence: 0,
            actions: Journal::open(root, "actions.jsonl"),
            observations: Journal::open(root, "observations.jsonl"),
        };
        run.action(
            "roles_ready_and_round_started",
            json!({
                "roles": ROLES, "crew": [net(run.world(), body), net(run.world(), witness)],
            }),
        );
        run
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn transform(&self, entity: EntityUid) -> &Transform {
        self.world().get::<Transform>(entity).unwrap()
    }

    fn position(&self) -> Vec2 {
        self.transform(self.body).local_position()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        self.actions.write(
            self.server,
            json!({"operation": operation, "parameters": parameters}),
        );
    }

    fn observe(&mut self, id: &str, outcome: &str, details: Value) {
        let actor = net(self.world(), self.body);
        self.observations.write(
            self.server,
            json!({
                "id": id, "expected": outcome, "actual": outcome,
                "actor": actor, "target": actor, "details": details,
            }),
        );
    }

    fn input(&mut self, payload: InputPayload, value: Value, bound: bool) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sequence: self.sequence,
            sub_tick: 0,
            payload,
        };
        let tick = input.client_tick;
        let result = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(result, InputReceipt::Queued);
        self.action(
            "player_input_queued",
            json!({
                "actor": net(self.world(), self.body), "client_tick": tick.0,
                "sequence": self.sequence, "bound": bound, "input": value,
            }),
        );
        self.server.step(1);
    }

    fn command(
        &mut self,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        let target = target.map(|id| self.world().net_entity(id).unwrap());
        self.input(
            InputPayload::Command(InputCommand { function: function.into(), state, coordinates: None, target }),
            json!({
                "function": function, "state": if state == ButtonState::Down { "down" } else { "up" },
                "target": target.map(|id| id.to_string()),
            }),
            bound,
        );
    }

    fn use_worn(&mut self, item: EntityUid, bound: bool) {
        self.command("Use", ButtonState::Down, Some(item), bound);
    }

    fn change_boot_slot(&mut self, boots: EntityUid, wear: bool) {
        let event = |name: &str, value| {
            InputPayload::Event(ClientEvent {
                name: name.into(),
                value,
            })
        };
        let item = self.world().net_entity(boots).unwrap();
        let skip = self.server.client(self.seat).events.len();
        self.input(
            event(
                PREPARE,
                N::Struct(vec![
                    ("item".into(), N::Entity(item)),
                    ("slot".into(), N::str("shoes")),
                    ("wear".into(), N::Bool(wear)),
                ]),
            ),
            json!({"event": PREPARE, "item": item.to_string(), "slot": "shoes", "wear": wear}),
            true,
        );
        let reply = self.server.client(self.seat).events[skip..]
            .iter()
            .find(|message| message.event.name.as_ref() == PREPARED)
            .unwrap();
        assert_eq!(reply.event.value.field("item"), Some(&N::Entity(item)));
        let Some(N::UInt(token)) = reply.event.value.field("token") else {
            panic!("the slot change preparation did not return an identifier");
        };
        let token = *token;
        self.input(
            event(COMMIT, N::UInt(token)),
            json!({"event": COMMIT, "token": token}),
            true,
        );
        if wear {
            assert_eq!(equipped_item(self.world(), self.body, "shoes"), Some(boots));
            assert_eq!(active_hand_item(self.world(), self.body), Ok(None));
        } else {
            assert_eq!(equipped_item(self.world(), self.body, "shoes"), None);
            assert_eq!(active_hand_item(self.world(), self.body), Ok(Some(boots)));
        }
    }

    fn walk_to(&mut self, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.command(direction, ButtonState::Down, None, true);
        for _ in 0..45 {
            if reached(self.position()) {
                self.command(direction, ButtonState::Up, None, true);
                self.settle();
                return;
            }
            self.server.step(1);
        }
        panic!(
            "the bound input {direction} did not reach the target: {:?}",
            self.position()
        );
    }

    fn settle(&mut self) {
        for _ in 0..25 {
            let before = self.position();
            self.server.step(1);
            if (self.position() - before).length() < 0.0005 {
                return;
            }
        }
        panic!("the position did not stabilize after control was released");
    }

    fn blocked_walk(&mut self) -> (Vec2, Vec2) {
        assert!(!self.world().get::<InputMover>(self.body).unwrap().can_move);
        let before = self.position();
        self.command(MOVE_RIGHT, ButtonState::Down, None, true);
        self.server.step(3);
        self.command(MOVE_RIGHT, ButtonState::Up, None, true);
        let after = self.position();
        assert!((after - before).length() < 0.003);
        (before, after)
    }

    fn remaining(&self, tank: EntityUid) -> u32 {
        self.world()
            .get::<PersonalBreathingSupply>(tank)
            .unwrap()
            .remaining_breaths()
    }

    fn check_alive(&self, body: EntityUid) {
        assert_eq!(
            self.world().get::<Vitals>(body).unwrap().state(),
            VitalState::Alive
        );
        assert_eq!(
            self.world().get::<Damageable>(body).unwrap().total(),
            DamageAmount::ZERO
        );
    }
}

fn stage_deck(
    run: &mut Eva,
    grid: EntityUid,
    start: CellKey,
    safe: CellKey,
    vacuum: [CellKey; 2],
) -> [EntityUid; 5] {
    let body = run.body;
    let witness = run.witness;
    let world = run.server.runtime_mut().world_mut();
    let floor = world
        .resource::<TileDefinitions>()
        .unwrap()
        .id("FloorSteel")
        .unwrap();
    for cell in [start, safe, vacuum[0], vacuum[1]] {
        assert_eq!(get_tile(world, grid, cell.indices).unwrap().type_id, floor);
        assert!(sample(world, cell).cell.is_none());
    }
    let air = GasMixture::try_from_moles([("Oxygen", 22.0), ("Nitrogen", 82.0)]).unwrap();
    for cell in [start, safe] {
        set_cell(world, cell, CellSeed::new(2500.0, 293.15, air.clone())).unwrap();
    }
    for cell in vacuum {
        set_cell(
            world,
            cell,
            CellSeed::new(2500.0, 293.15, GasMixture::default()),
        )
        .unwrap();
    }
    for entity in [body, witness] {
        assert!(!world.has::<EnvironmentExposure>(entity));
        let exposure = EnvironmentExposure::from_profile(world, PROFILE).unwrap();
        world.add_component(entity, exposure).unwrap();
    }
    configure(world, INTERVAL).unwrap();
    let markers = vacuum.map(|cell| {
        let marker = run
            .server
            .runtime_mut()
            .spawn("GrandEvaDeckMarker")
            .unwrap();
        let at = Vec2::new(cell.indices.x as f32 + 0.5, cell.indices.y as f32 + 0.5);
        set_parent_with(run.server.runtime_mut().world_mut(), marker, grid, at, 0.0).unwrap();
        marker
    });
    let gear = GEAR.map(|(prototype, slot)| {
        let item = run.server.runtime_mut().spawn(prototype).unwrap();
        let world = run.server.runtime_mut().world_mut();
        // The job comes with duty shoes; the kit replaces them with magnetic boots.
        if slot == "shoes"
            && let Some(shoes) = equipped_item(world, body, slot)
        {
            world.delete(shoes);
        }
        assert_eq!(equipped_item(world, body, slot), None);
        move_to_slot(world, item, None, body, slot).unwrap();
        if world.has::<Transform>(item) {
            set_parent_with(world, item, body, Vec2::ZERO, 0.0).unwrap();
        }
        item
    });
    run.action("operator_fixture_prepares_deck_atmosphere_and_kit", json!({
        "grid": net(run.world(), grid), "air": [cell_xy(start), cell_xy(safe)],
        "vacuum": vacuum.map(cell_xy), "markers": markers.map(|id| net(run.world(), id)),
        "air_moles": {"Oxygen": 22.0, "Nitrogen": 82.0}, "vacuum_moles": 0,
        "cell_volume_liters": 2500.0, "air_temperature_k": 293.15, "profile": PROFILE,
        "environment_step_ticks": INTERVAL, "kit": gear.into_iter().zip(GEAR).map(|(item, (prototype, slot))| {
            json!({"prototype": prototype, "slot": slot, "entity": run.world().net_entity(item).map(|id| id.to_string())})
        }).collect::<Vec<_>>(),
    }));
    gear
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_witness: impl FnOnce(&World) -> MapWitness,
) {
    let mut run = Eva::start(server, root);
    let body = run.body;
    let witness = run.witness;
    let grid = run.transform(body).grid_uid().unwrap();
    let teleport_count = run.transform(body).teleport_count();
    let round = run.server.runtime().rounds().round();
    assert_eq!(run.position(), Vec2::new(14.5, 28.5));
    assert_eq!(run.transform(witness).grid_uid(), Some(grid));
    let start = CellKey::new(grid, Vector2i::new(14, 28));
    let witness_cell = CellKey::new(
        grid,
        MapGrid::tile_indices(run.transform(witness).local_position()),
    );
    let vacuum =
        [Vector2i::new(15, 28), Vector2i::new(16, 28)].map(|cell| CellKey::new(grid, cell));
    assert_ne!(witness_cell, start);
    assert!(!vacuum.contains(&witness_cell));
    let [suit, helmet, mask, tank, boots] = stage_deck(&mut run, grid, start, witness_cell, vacuum);
    assert_eq!(run.remaining(tank), 3);
    for (item, (_, slot)) in [suit, helmet, mask, tank, boots].into_iter().zip(GEAR) {
        let location = equipment_location(run.world(), item).unwrap();
        assert_eq!(location.owner, body);
        assert_eq!(location.slot, slot);
    }
    assert!(sample_entity(run.world(), body).pressure_kpa >= 50.0);
    run.check_alive(body);
    run.check_alive(witness);
    run.observe(
        "air_start_and_eva_kit",
        "air_worn_kit_finite_supply",
        json!({
            "pressure_kpa": sample_entity(run.world(), body).pressure_kpa,
            "reserve_breaths": run.remaining(tank), "boots": net(run.world(), boots),
            "worn_slots": GEAR.map(|(_, slot)| slot),
        }),
    );

    run.use_worn(tank, true);
    run.use_worn(boots, true);
    run.walk_to(MOVE_RIGHT, |p| p.x >= 15.15);
    let outside = sample_entity(run.world(), body);
    assert_eq!(outside.cell, Some(vacuum[0]));
    assert_eq!(outside.pressure_kpa, 0.0);
    assert_eq!(outside.contents.total_moles(), 0.0);
    assert_eq!(run.transform(body).grid_uid(), Some(grid));
    assert_eq!(run.transform(body).teleport_count(), teleport_count);
    let first_vacuum = run.server.tick();
    run.observe(
        "bound_exit_reaches_vacuum",
        "body_walked_to_zero_pressure",
        json!({
            "cell": cell_xy(outside.cell.unwrap()), "pressure_kpa": outside.pressure_kpa,
            "position": xy(run.position()), "teleport_count": teleport_count,
            "grid": net(run.world(), grid),
        }),
    );

    let reserve = run.remaining(tank);
    for _ in 0..=INTERVAL {
        if run.remaining(tank) < reserve {
            break;
        }
        run.server.step(1);
    }
    assert_eq!(run.remaining(tank) + 1, reserve);
    assert!(run.remaining(tank) > 0);
    assert_eq!(sample_entity(run.world(), body).cell, Some(vacuum[0]));
    assert_eq!(
        run.world()
            .get::<EnvironmentExposure>(body)
            .unwrap()
            .condition(),
        ExposureCondition::default()
    );
    run.check_alive(body);
    run.observe("sealed_suit_and_connected_tank_protect_in_vacuum", "one_breath_debited_no_exposure_damage", json!({
        "entered_vacuum_at": first_vacuum.0, "breaths_before": reserve,
        "breaths_after": run.remaining(tank), "ambient_pressure_kpa": 0,
        "asphyxiation_raw": run.world().get::<Damageable>(body).unwrap().damage().amount("Asphyxiation").raw(),
        "blunt_raw": run.world().get::<Damageable>(body).unwrap().damage().amount("Blunt").raw(),
    }));

    run.use_worn(boots, true);
    run.use_worn(boots, false);
    let (before, after) = run.blocked_walk();
    assert_eq!(sample_entity(run.world(), body).cell, Some(vacuum[0]));
    run.observe(
        "magboots_off_or_unbound_toggle_refuses_traction",
        "same_vacuum_cell_no_drive",
        json!({
            "before": xy(before), "after": xy(after), "boots": net(run.world(), boots),
        }),
    );
    run.use_worn(boots, true);
    assert!(run.world().get::<InputMover>(body).unwrap().can_move);
    run.change_boot_slot(boots, false);
    let (held_before, held_after) = run.blocked_walk();
    run.change_boot_slot(boots, true);
    let (worn_before, worn_after) = run.blocked_walk();
    run.observe(
        "removing_boots_retires_previous_attachment",
        "hand_and_reequip_preserve_no_drive",
        json!({
            "boots": net(run.world(), boots),
            "while_held": [xy(held_before), xy(held_after)],
            "worn_without_new_activation": [xy(worn_before), xy(worn_after)],
        }),
    );

    run.use_worn(boots, true);
    let before = run.position();
    run.walk_to(MOVE_RIGHT, |p| p.x >= 16.10);
    assert!((run.position() - before).length() > 0.5);
    assert_eq!(sample_entity(run.world(), body).cell, Some(vacuum[1]));
    run.check_alive(body);
    run.observe(
        "reactivated_magboots_drive_on_exterior_tile",
        "bound_displacement_reaches_second_vacuum_cell",
        json!({
            "boots": net(run.world(), boots), "before": xy(before), "after": xy(run.position()),
            "cell": cell_xy(vacuum[1]), "remaining_breaths": run.remaining(tank),
        }),
    );

    run.walk_to(MOVE_LEFT, |p| p.x < 14.85);
    assert_eq!(sample_entity(run.world(), body).cell, Some(start));
    assert!(sample_entity(run.world(), body).pressure_kpa >= 50.0);
    assert_eq!(run.transform(body).grid_uid(), Some(grid));
    assert_eq!(run.transform(body).teleport_count(), teleport_count);
    assert_eq!(run.server.session(run.seat).unwrap().entity(), Some(body));
    assert_eq!(run.server.runtime().rounds().round(), round);
    assert!(run.remaining(tank) > 0);
    run.use_worn(tank, true);
    run.use_worn(boots, true);
    let remaining = run.remaining(tank);
    run.server.step(INTERVAL + 1);
    assert_eq!(run.remaining(tank), remaining);
    assert_eq!(
        run.world()
            .get::<EnvironmentExposure>(body)
            .unwrap()
            .condition(),
        ExposureCondition::default()
    );
    assert!(run.world().get::<InputMover>(body).unwrap().can_move);
    run.check_alive(body);
    run.check_alive(witness);
    assert_eq!(sample_entity(run.world(), witness).cell, Some(witness_cell));
    run.observe(
        "bound_return_to_air_preserves_original_living_body",
        "same_body_alive_ambient_breathing",
        json!({
            "cell": cell_xy(start), "pressure_kpa": sample_entity(run.world(), body).pressure_kpa,
            "position": xy(run.position()), "reserve_after_disconnecting": remaining,
            "witness": net(run.world(), witness), "teleport_count": teleport_count,
        }),
    );

    let world = run.world();
    let map = map_witness(world);
    assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let seed = world.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    let participants = [(run.seat, body, ROLES[0]), (run.witness_seat, witness, ROLES[1])].map(|(seat, body, role)| {
        json!({"id": net(world, body), "name": run.server.user(seat).as_str(), "role": role})
    });
    let (first_action_tick, last_action_tick) = run.actions.ticks.unwrap();
    let (first_tick, observed_tick) = run.observations.ticks.unwrap();
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(), "round": round.to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
        "participants": participants, "grid": net(world, grid), "profile": PROFILE,
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "Two regular admissions in StationGrand, the chief engineer and an engineer.",
            "The operator places an authored kit and marks two cells of existing floor as the external deck.",
            "The operator sets air in the safe cells and vacuum on the deck, and the environment processes breathing every 45 ticks.",
            "Going out, using the tank and mag boots, changing the slot and returning all go through the bound input of the current session.",
            "The witness keeps the air cell, and the participant body moves on the same grid without teleporting.",
        ],
    });
    writeln!(evidence_file(root, "config.json"), "{config}").unwrap();
}
