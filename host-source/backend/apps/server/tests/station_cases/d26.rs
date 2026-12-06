//! D-26 exercises pressure break, movement, material interruption and repair in either Station host.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use super::map_witness::MapWitness;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::{
    CellKey, GasMixture, GasSample, QUANTA_PER_UNIT, Source, is_open_internal_edge,
    pressure_window::frame_cells as pressure_window_frame_cells, sample, set_source,
};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, active_hand_item};
use crucible_items::{Item, Stack, equipped_item};
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_RIGHT};
use crucible_players::{RolePriority, SessionStatus};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4126;
const CASE: &str = "D-26";

fn new_file(root: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap_or_else(|error| panic!("create {name}: {error}"))
}
fn write(file: &mut File, value: Value) {
    writeln!(file, "{value}").expect("write D-26 evidence");
}
fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("evidence entity network ID")
        .to_string()
}
pub(crate) struct Evidence {
    root: PathBuf,
    actions: File,
    observations: File,
}
impl Evidence {
    fn new(root: PathBuf) -> Self {
        Self {
            actions: new_file(&root, "actions.jsonl"),
            observations: new_file(&root, "observations.jsonl"),
            root,
        }
    }
    fn action(&mut self, server: &TestServer, operation: &str, parameters: Value) {
        write(
            &mut self.actions,
            json!({"case": CASE, "operation": operation,
            "tick": server.runtime().world().current_tick().0,
            "round": server.runtime().rounds().round(), "parameters": parameters}),
        );
    }
    fn check(
        &mut self,
        server: &TestServer,
        actor: EntityUid,
        target: EntityUid,
        id: &str,
        passed: bool,
        details: Value,
    ) {
        let world = server.runtime().world();
        let actual = if passed { "pass" } else { "fail" };
        write(
            &mut self.observations,
            json!({"case": CASE, "id": id, "expected": "pass", "actual": actual,
            "tick": world.current_tick().0, "round": world.resource::<CurrentRoundPhase>().unwrap().round.to_string(),
            "actor": net(world, actor), "target": net(world, target), "details": details}),
        );
        assert_eq!(actual, "pass", "{CASE}/{id}");
    }
}

pub(crate) fn entity(world: &World, prototype: &str) -> EntityUid {
    let mut instances = world
        .entities()
        .into_iter()
        .filter(|&uid| world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype));
    let instance = instances.next().expect("Grand fixture prototype");
    assert!(instances.next().is_none(), "duplicate {prototype}");
    instance
}

pub(crate) fn admit_engineer(
    server: &mut TestServer,
    enable_fixture: impl FnOnce(&mut World),
    mut evidence: Option<&mut Evidence>,
) -> (usize, EntityUid) {
    const ENGINEER: &str = "ChiefEngineer";
    if let Some(record) = evidence.as_deref_mut() {
        record.action(
            server,
            "enable_pressure_fixture",
            json!({"cells": [[15, 28], [16, 28]], "glass_cell": [11, 28],
                "oxygen_moles": [22.0, 2.0], "nitrogen_moles": [82.0, 8.0],
                "volume_litres": 2500.0, "temperature_kelvin": 293.15,
                "flow_coefficient": 0.4, "overload_limit_kpa": 75.0}),
        );
    }
    enable_fixture(server.runtime_mut().world_mut());
    if let Some(record) = evidence.as_deref_mut() {
        record.action(server, "join_lobby", json!({"name": "d26-engineer"}));
    }
    let seat = server.join_lobby("d26-engineer").unwrap();
    let user = server.user(seat).clone();
    if let Some(record) = evidence.as_deref_mut() {
        record.action(
            server,
            "set_preferences",
            json!({"role": ENGINEER, "priority": "High"}),
        );
    }
    set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([(ENGINEER.to_owned(), RolePriority::High)]),
    );
    if let Some(record) = evidence.as_deref_mut() {
        record.action(server, "set_ready", json!({"ready": true}));
    }
    server.set_ready(seat, true);
    if let Some(record) = evidence.as_deref_mut() {
        record.action(server, "request_start", json!({"source": "test operator"}));
    }
    server.runtime_mut().rounds_mut().request_start();
    if let Some(record) = evidence {
        record.action(server, "advance", json!({"ticks": 1}));
    }
    server.step(1);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let session = server.session(seat).unwrap();
    assert_eq!(session.status(), SessionStatus::InGame);
    let world = server.runtime().world();
    let actor = session.entity().unwrap();
    let card = equipped_item(world, actor, "id").unwrap();
    assert_eq!(world.get::<RoleDocument>(card).unwrap().role, ENGINEER);
    let actor_pose = world.get::<Transform>(actor).unwrap();
    assert_eq!(actor_pose.local_position(), Vec2::new(14.5, 28.5));
    (seat, actor)
}

struct Controls<'a> {
    server: &'a mut TestServer,
    seat: usize,
    actor: EntityUid,
    sequence: u32,
    evidence: Option<Evidence>,
}

impl Controls<'_> {
    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn send(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
                coordinates: None,
            }),
        };
        if let Some(record) = &mut self.evidence {
            record.action(self.server, "bound_input", json!({"actor": net(self.server.runtime().world(), self.actor),
                "function": function, "state": format!("{state:?}"), "sequence": self.sequence,
                "client_tick": input.client_tick.0, "target": target.map(|uid| net(self.server.runtime().world(), uid))}));
        }
        assert_eq!(
            self.server.send_bound_input(self.seat, input),
            InputReceipt::Queued
        );
        self.step(1);
    }

    fn step(&mut self, ticks: u32) {
        if let Some(record) = &mut self.evidence {
            record.action(self.server, "advance", json!({"ticks": ticks}));
        }
        self.server.step(ticks);
    }

    fn check(&mut self, target: EntityUid, id: &str, passed: bool, details: Value) {
        if let Some(record) = &mut self.evidence {
            record.check(self.server, self.actor, target, id, passed, details);
        }
        assert!(passed, "{CASE}/{id}");
    }

    fn x(&self) -> f32 {
        self.world()
            .get::<Transform>(self.actor)
            .unwrap()
            .world_position()
            .x
    }

    fn walk_until(&mut self, direction: &str, reached: impl Fn(f32) -> bool) {
        self.send(direction, ButtonState::Down, None);
        for _ in 0..40 {
            if reached(self.x()) {
                break;
            }
            self.step(1);
        }
        self.send(direction, ButtonState::Up, None);
        assert!(reached(self.x()), "{direction} stopped at {}", self.x());
    }

    fn use_on(&mut self, target: EntityUid) {
        self.send("Use", ButtonState::Down, Some(target));
    }

    fn nitrogen_pulse(&mut self, cell: CellKey, moles: f64) {
        if let Some(record) = &mut self.evidence {
            record.action(
                self.server,
                "controlled_nitrogen_pulse",
                json!({"amount_moles": moles,
                "cell": [cell.indices.x, cell.indices.y], "temperature_kelvin": 293.15}),
            );
        }
        set_source(
            self.server.runtime_mut().world_mut(),
            "seal-check",
            cell,
            Some(Source::Supply {
                contents: GasMixture::try_from_moles([("Nitrogen", moles)]).unwrap(),
                temperature_kelvin: 293.15,
            }),
        )
        .unwrap();
        self.step(1);
        if let Some(record) = &mut self.evidence {
            record.action(
                self.server,
                "clear_nitrogen_source",
                json!({"name": "seal-check",
                "cell": [cell.indices.x, cell.indices.y]}),
            );
        }
        set_source(
            self.server.runtime_mut().world_mut(),
            "seal-check",
            cell,
            None,
        )
        .unwrap();
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    enable_fixture: impl FnOnce(&mut World),
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut evidence = root.map(|root| Evidence::new(root.to_owned()));
    let (seat, actor) = admit_engineer(server, enable_fixture, evidence.as_mut());
    let map = verify_map(server.runtime().world());
    assert_eq!(
        crucible_rounds::active_preset(server.runtime().world()),
        Some(PRESET)
    );
    assert_eq!(
        server
            .runtime()
            .world()
            .resource::<SimRng>()
            .unwrap()
            .seed(),
        SEED
    );
    let first_tick = server.tick().0;
    let mut controls = Controls {
        server,
        seat,
        actor,
        sequence: 0,
        evidence,
    };
    let frame = entity(controls.world(), "CrucibleStationPressureWindowFrame");
    let old_pane = entity(controls.world(), "CrucibleStationPressureWindow");
    let original_pane_net = net(controls.world(), old_pane);
    let glass = entity(controls.world(), "CrucibleStationPressureGlass");
    let [a, b] = pressure_window_frame_cells(controls.world(), frame).unwrap();
    let actor_teleports = controls
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .teleport_count();
    let stack_count = |world: &World| world.get::<Stack>(glass).unwrap().count();
    assert_eq!(stack_count(controls.world()), 2);

    if controls.evidence.is_some() {
        let sealed = [sample(controls.world(), a), sample(controls.world(), b)];
        let difference = sealed[0].pressure_kpa - sealed[1].pressure_kpa;
        controls.check(
            frame,
            "initial_pressure",
            difference > 75.0 && !is_open_internal_edge(controls.world(), a, b),
            json!({"left_kpa": sealed[0].pressure_kpa, "right_kpa": sealed[1].pressure_kpa,
                "limit_kpa": 75.0, "pane": net(controls.world(), old_pane)}),
        );
        let mut overload_ticks = 0;
        for _ in 0..8 {
            if !controls.world().exists(old_pane) {
                break;
            }
            assert!(
                sample(controls.world(), a).pressure_kpa - sample(controls.world(), b).pressure_kpa
                    > 75.0
            );
            overload_ticks += 1;
            controls.step(1);
        }
        controls.check(frame, "committed_blowout", !controls.world().exists(old_pane)
            && [sample(controls.world(), a), sample(controls.world(), b)] == sealed
            && pressure_window_frame_cells(controls.world(), frame) == Some([a, b]) && overload_ticks > 0,
            json!({"pane_removed": !controls.world().exists(old_pane), "frame": net(controls.world(), frame),
                "overload_ticks_observed": overload_ticks}));
        controls.step(1);
        let exchanged = [sample(controls.world(), a), sample(controls.world(), b)];
        let oxygen = |sample: &GasSample| sample.contents.raw_amount("Oxygen");
        controls.check(
            frame,
            "pressure_flow_and_oxygen",
            exchanged[0].pressure_kpa < sealed[0].pressure_kpa
                && exchanged[1].pressure_kpa > sealed[1].pressure_kpa
                && exchanged.iter().map(oxygen).sum::<u64>() == 24 * QUANTA_PER_UNIT,
            json!({"left_kpa": exchanged[0].pressure_kpa, "right_kpa": exchanged[1].pressure_kpa,
                "oxygen_raw_total": exchanged.iter().map(oxygen).sum::<u64>()}),
        );
    }

    controls.walk_until(MOVE_LEFT, |x| x <= 13.0);
    controls.use_on(glass);
    assert_eq!(active_hand_item(controls.world(), actor), Ok(Some(glass)));
    assert!(!controls.world().exists(old_pane));
    assert!(is_open_internal_edge(controls.world(), a, b));
    controls.use_on(frame);
    assert!(controls.world().get::<DoAfterProgress>(actor).is_none());
    controls.check(
        frame,
        "out_of_reach_rejected",
        controls.world().get::<DoAfterProgress>(actor).is_none()
            && stack_count(controls.world()) == 2
            && is_open_internal_edge(controls.world(), a, b),
        json!({}),
    );
    controls.walk_until(MOVE_RIGHT, |x| x >= 14.45);
    assert_eq!(
        controls
            .world()
            .get::<Transform>(actor)
            .unwrap()
            .teleport_count(),
        actor_teleports
    );

    // The fixture's environment provides a committed overload while the frame is empty.
    let delta =
        |world: &World| (sample(world, a).pressure_kpa - sample(world, b).pressure_kpa).abs();
    controls.nitrogen_pulse(a, 300.0);
    assert!(delta(controls.world()) > 75.0);
    controls.use_on(frame);
    assert!(controls.world().get::<DoAfterProgress>(actor).is_none());
    assert_eq!(stack_count(controls.world()), 2);
    assert!(is_open_internal_edge(controls.world(), a, b));
    controls.check(
        frame,
        "unsafe_pressure_rejected",
        controls.world().get::<DoAfterProgress>(actor).is_none()
            && stack_count(controls.world()) == 2
            && is_open_internal_edge(controls.world(), a, b)
            && delta(controls.world()) > 75.0,
        json!({"delta_kpa": delta(controls.world()), "limit_kpa": 75.0}),
    );
    controls.step(12);
    assert!(delta(controls.world()) < 75.0);

    controls.use_on(frame);
    let stale = *controls.world().get::<DoAfterProgress>(actor).unwrap();
    assert!(stale.outcome.is_none());
    let before = controls
        .world()
        .get::<Item>(glass)
        .unwrap()
        .location_revision();
    controls.send("Drop", ButtonState::Down, None);
    assert_eq!(active_hand_item(controls.world(), actor), Ok(None));
    controls.use_on(glass);
    assert_eq!(active_hand_item(controls.world(), actor), Ok(Some(glass)));
    assert!(
        controls
            .world()
            .get::<Item>(glass)
            .unwrap()
            .location_revision()
            > before
    );
    controls.step(32);
    let progress = controls.world().get::<DoAfterProgress>(actor).unwrap();
    assert_eq!(progress.id, stale.id);
    assert!(matches!(
        progress.outcome,
        Some((_, DoAfterOutcome::Interrupted(_)))
    ));
    assert_eq!(stack_count(controls.world()), 2);
    assert!(is_open_internal_edge(controls.world(), a, b));
    controls.check(
        frame,
        "stale_material_rejected",
        matches!(
            controls
                .world()
                .get::<DoAfterProgress>(actor)
                .unwrap()
                .outcome,
            Some((_, DoAfterOutcome::Interrupted(_)))
        ) && stack_count(controls.world()) == 2
            && is_open_internal_edge(controls.world(), a, b),
        json!({"glass": net(controls.world(), glass), "revision_before": before,
            "revision_after": controls.world().get::<Item>(glass).unwrap().location_revision()}),
    );

    controls.use_on(frame);
    let repair = *controls.world().get::<DoAfterProgress>(actor).unwrap();
    assert_ne!(repair.id, stale.id);
    assert!(repair.outcome.is_none());
    controls.step(31);
    assert!(matches!(
        controls
            .world()
            .get::<DoAfterProgress>(actor)
            .unwrap()
            .outcome,
        Some((_, DoAfterOutcome::Completed))
    ));
    let pane = entity(controls.world(), "CrucibleStationPressureWindow");
    assert_ne!(pane, old_pane);
    assert_eq!(stack_count(controls.world()), 1);
    assert!(!is_open_internal_edge(controls.world(), a, b));
    assert_eq!(
        pressure_window_frame_cells(controls.world(), frame),
        Some([a, b])
    );
    controls.check(frame, "repair_committed_once", stack_count(controls.world()) == 1
        && pane != old_pane && !is_open_internal_edge(controls.world(), a, b)
        && pressure_window_frame_cells(controls.world(), frame) == Some([a, b]),
        json!({"old_pane": original_pane_net,
            "new_pane": net(controls.world(), pane), "remaining_glass": stack_count(controls.world())}));

    controls.use_on(frame);
    controls.step(31);
    assert_eq!(
        controls.world().get::<DoAfterProgress>(actor).unwrap().id,
        repair.id
    );
    assert_eq!(
        entity(controls.world(), "CrucibleStationPressureWindow"),
        pane
    );
    assert_eq!(stack_count(controls.world()), 1);
    controls.check(frame, "repeat_does_not_consume", entity(controls.world(), "CrucibleStationPressureWindow") == pane
        && stack_count(controls.world()) == 1 && controls.world().get::<DoAfterProgress>(actor).unwrap().id == repair.id,
        json!({"pane": net(controls.world(), pane), "remaining_glass": stack_count(controls.world())}));

    // A small test pulse reintroduces a pressure difference without changing the oxygen budget.
    let right = sample(controls.world(), b);
    controls.nitrogen_pulse(a, 2.0);
    let left = sample(controls.world(), a);
    assert!(left.pressure_kpa > right.pressure_kpa + 1.0);
    controls.step(5);
    assert_eq!(sample(controls.world(), a), left);
    assert_eq!(sample(controls.world(), b), right);
    assert_eq!(
        left.contents.raw_amount("Oxygen") + right.contents.raw_amount("Oxygen"),
        24 * QUANTA_PER_UNIT
    );
    controls.check(frame, "post_repair_isolation", sample(controls.world(), a) == left
        && sample(controls.world(), b) == right
        && left.contents.raw_amount("Oxygen") + right.contents.raw_amount("Oxygen") == 24 * QUANTA_PER_UNIT,
        json!({"left_kpa": left.pressure_kpa, "right_kpa": right.pressure_kpa,
            "oxygen_raw_total": left.contents.raw_amount("Oxygen") + right.contents.raw_amount("Oxygen"),
            "observation_ticks": 5}));
    if let Some(record) = &controls.evidence {
        let world = controls.world();
        write(
            &mut new_file(&record.root, "config.json"),
            json!({"case": CASE, "preset": PRESET,
            "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
            "seed": world.resource::<SimRng>().unwrap().seed().to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "round": controls.server.runtime().rounds().round().to_string(), "first_tick": first_tick,
                "observed_tick": world.current_tick().0, "lobby_seconds": 90,
                "participants": [{"id": net(world, actor), "name": "d26-engineer", "role": "ChiefEngineer"}],
            "conditions": ["one synthetic virtual session with ordinary Grand admission",
                "test operator starts round and enables opt-in authored frame, glass and seeded pressure cells",
                "authored frame at (15,28), neighboring cell (16,28), glass at (11,28)",
                "operator applies temporary nitrogen pulses to exercise unsafe repair and post-repair isolation",
                "virtual server session with the same controls and observations for both Station launch paths"]}),
        );
    }
}
