//! Canonical B-09: normal Grand admission and input, controlled APC outage.
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

use super::map_witness::MapWitness;
use crucible_access::AccessDoor;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, active_hand_item};
use crucible_items::equipped_item;
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP, Physics};
use crucible_players::{RolePriority, SessionStatus};
use crucible_power_grid::{PowerRelay, VoltageStep, is_load_powered};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

const CASE: &str = "B-09";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4101;

fn file(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .unwrap_or_else(|error| panic!("create {name}: {error}"))
}
fn write(file: &mut File, value: Value) {
    writeln!(file, "{value}").expect("write B-09 evidence");
}
fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("networked entity")
        .to_string()
}
fn position(world: &World, uid: EntityUid) -> Vec2 {
    world
        .get::<Transform>(uid)
        .expect("mapped transform")
        .world_position()
}
struct Case<'a> {
    server: &'a mut TestServer,
    seat: usize,
    actor: EntityUid,
    seq: u32,
    actions: File,
    observations: File,
}
impl Case<'_> {
    fn world(&self) -> &World {
        self.server.runtime().world()
    }
    fn action(&mut self, operation: &str, parameters: Value) {
        let tick = self.world().current_tick().0;
        let round = self.server.runtime().rounds().round();
        write(
            &mut self.actions,
            json!({"case": CASE, "operation": operation,
            "tick": tick, "round": round, "parameters": parameters}),
        );
    }
    fn check(&mut self, id: &str, target: EntityUid, passed: bool, details: Value) {
        let world = self.world();
        let tick = world.current_tick().0;
        let round = world
            .resource::<CurrentRoundPhase>()
            .unwrap()
            .round
            .to_string();
        let actor = net(world, self.actor);
        let target = net(world, target);
        let actual = if passed { "pass" } else { "fail" };
        write(
            &mut self.observations,
            json!({"case": CASE, "id": id, "expected": "pass",
            "actual": actual, "tick": tick, "round": round, "actor": actor,
            "target": target, "details": details}),
        );
        assert_eq!(actual, "pass", "{CASE}/{id}");
    }
    fn step(&mut self, ticks: u32) {
        self.action("advance", json!({"ticks": ticks}));
        self.server.step(ticks);
    }
    fn command(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>) {
        self.seq += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.seq,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|uid| self.world().net_entity(uid).unwrap()),
            }),
        };
        self.action("bound_input", json!({"actor": net(self.world(), self.actor),
            "function": function, "state": format!("{state:?}"), "sequence": self.seq,
            "client_tick": input.client_tick.0, "target": target.map(|uid| net(self.world(), uid))}));
        assert_eq!(
            self.server.send_bound_input(self.seat, input),
            InputReceipt::Queued
        );
        self.step(1);
    }
    fn walk(&mut self, direction: &str, reached: impl Fn(Vec2) -> bool) {
        if reached(position(self.world(), self.actor)) {
            return;
        }
        self.command(direction, ButtonState::Down, None);
        for _ in 0..300 {
            if reached(position(self.world(), self.actor)) {
                break;
            }
            self.step(1);
        }
        self.command(direction, ButtonState::Up, None);
        let point = position(self.world(), self.actor);
        assert!(
            reached(point),
            "cannot reach waypoint using {direction}: {point:?}"
        );
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    duration: Option<u64>,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut actions = file(root, "actions.jsonl");
    let observations = file(root, "observations.jsonl");
    let initial_tick = server.tick().0;
    write(
        &mut actions,
        json!({"case": CASE, "operation": "join_lobby", "tick": initial_tick,
        "round": server.runtime().rounds().round(), "parameters": {"name": "b09-engineer"}}),
    );
    let seat = server.join_lobby("b09-engineer").unwrap();
    let user = server.user(seat).clone();
    write(
        &mut actions,
        json!({"case": CASE, "operation": "set_preferences", "tick": server.tick().0,
        "round": server.runtime().rounds().round(), "parameters": {"name": "b09-engineer", "role": "StationEngineer", "priority": "High"}}),
    );
    set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([("StationEngineer".to_owned(), RolePriority::High)]),
    );
    write(
        &mut actions,
        json!({"case": CASE, "operation": "set_ready", "tick": server.tick().0,
        "round": server.runtime().rounds().round(), "parameters": {"name": "b09-engineer", "ready": true}}),
    );
    server.set_ready(seat, true);
    write(
        &mut actions,
        json!({"case": CASE, "operation": "request_start", "tick": server.tick().0,
        "round": server.runtime().rounds().round(), "parameters": {"source": "test operator"}}),
    );
    server.runtime_mut().rounds_mut().request_start();
    write(
        &mut actions,
        json!({"case": CASE, "operation": "advance", "tick": server.tick().0,
        "round": server.runtime().rounds().round(), "parameters": {"ticks": 2}}),
    );
    server.step(2);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let session = server.session(seat).unwrap();
    assert_eq!(session.status(), SessionStatus::InGame);
    let actor = session.entity().unwrap();
    let world = server.runtime().world();
    let card = equipped_item(world, actor, "id").unwrap();
    assert_eq!(
        world.get::<RoleDocument>(card).unwrap().role,
        "StationEngineer"
    );
    let map = verify_map(world);
    let first_tick = world.current_tick().0;
    let find_at = |prototype: &str, expected: Vec2| {
        let found: Vec<_> = world
            .entities()
            .into_iter()
            .filter(|&uid| {
                world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype)
                    && world
                        .get::<Transform>(uid)
                        .is_some_and(|_| position(world, uid) == expected)
            })
            .collect();
        assert_eq!(
            found.len(),
            1,
            "expected unique {prototype} at {expected:?}"
        );
        found[0]
    };
    let crowbar = find_at("Crowbar", Vec2::new(16.5, 52.5));
    let door = world
        .query::<AccessDoor>()
        .into_snapshot()
        .into_iter()
        .find(|&uid| position(world, uid) == Vec2::new(14.5, 50.5))
        .unwrap();
    let apc = world
        .query::<(PowerRelay, Transform)>()
        .into_snapshot()
        .into_iter()
        .find(|&uid| {
            world.get::<PowerRelay>(uid).unwrap().step == VoltageStep::MediumToLow
                && position(world, uid).y >= 50.0
        })
        .unwrap();
    assert!(is_load_powered(world, door));
    let mut case = Case {
        server,
        seat,
        actor,
        seq: 0,
        actions,
        observations,
    };
    let start = position(case.world(), actor);
    case.check(
        "engineer_admitted",
        actor,
        case.server.session(seat).is_some_and(|session| {
            session.status() == SessionStatus::InGame && session.entity() == Some(actor)
        }) && case
            .world()
            .get::<RoleDocument>(card)
            .is_some_and(|document| document.role == "StationEngineer"),
        json!({"role": "StationEngineer", "start": [start.x, start.y]}),
    );
    let teleports = case
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .teleport_count();

    // Cross the east side of medbay via the unlocked chemistry/cargo route.
    case.walk(MOVE_UP, |p| p.y >= 29.3);
    case.walk(MOVE_RIGHT, |p| p.x >= 27.3);
    case.walk(MOVE_UP, |p| p.y >= 57.3);
    case.walk(MOVE_LEFT, |p| p.x <= 16.8);
    case.walk(MOVE_DOWN, |p| p.y <= 53.1);
    case.command("Use", ButtonState::Down, Some(crowbar));
    case.check(
        "crowbar_acquired",
        crowbar,
        active_hand_item(case.world(), actor) == Ok(Some(crowbar)),
        json!({"position": [16.5, 52.5]}),
    );
    case.walk(MOVE_LEFT, |p| p.x <= 14.8);
    case.walk(MOVE_DOWN, |p| p.y <= 51.7);
    case.check(
        "walked_without_teleport",
        door,
        case.world()
            .get::<Transform>(actor)
            .unwrap()
            .teleport_count()
            == teleports,
        json!({"door": [14.5, 50.5], "teleports": teleports}),
    );

    case.command("Use", ButtonState::Down, Some(door));
    case.check(
        "powered_rejects_pry",
        door,
        is_load_powered(case.world(), door)
            && !case.world().get::<AccessDoor>(door).unwrap().is_open()
            && case
                .world()
                .get::<DoAfterProgress>(actor)
                .is_none_or(|job| job.outcome.is_some()),
        json!({"tool": net(case.world(), crowbar)}),
    );

    case.action(
        "controlled_apc_outage",
        json!({"apc": net(case.world(), apc), "closed": false}),
    );
    case.server
        .runtime_mut()
        .world_mut()
        .get_mut::<PowerRelay>(apc)
        .unwrap()
        .closed = false;
    case.step(1);
    case.check(
        "door_unpowered",
        door,
        !is_load_powered(case.world(), door)
            && !case.world().get::<AccessDoor>(door).unwrap().is_open(),
        json!({"apc": net(case.world(), apc)}),
    );
    case.command("Use", ButtonState::Down, Some(door));
    let progress = *case
        .world()
        .get::<DoAfterProgress>(actor)
        .expect("pry started");
    case.check(
        "pry_in_progress",
        door,
        progress.request.target == door
            && progress.outcome.is_none()
            && !case.world().get::<AccessDoor>(door).unwrap().is_open(),
        json!({"deadline": progress.deadline.0}),
    );
    let remaining = progress.deadline.0 - case.server.tick().0;
    case.step(remaining);
    let completed = *case.world().get::<DoAfterProgress>(actor).unwrap();
    case.check(
        "pry_completed",
        door,
        completed.id == progress.id
            && completed.outcome == Some((progress.deadline, DoAfterOutcome::Completed))
            && case.world().get::<AccessDoor>(door).unwrap().is_open()
            && !case.world().get::<Physics>(door).unwrap().can_collide,
        json!({"deadline": progress.deadline.0, "tool": net(case.world(), crowbar)}),
    );

    let world = case.world();
    write(
        &mut file(root, "config.json"),
        json!({"case": CASE, "preset": PRESET,
        "map_sha256": map.sha256, "map_version": map.version,
        "map_entities": map.entities,
        "seed": world.resource::<SimRng>().unwrap().seed().to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "round": case.server.runtime().rounds().round().to_string(), "first_tick": first_tick,
        "observed_tick": world.current_tick().0, "lobby_seconds": 90, "round_seconds": duration,
        "participants": [{"id": net(world, actor), "name": "b09-engineer", "role": "StationEngineer"}],
        "conditions": ["one synthetic virtual session with ordinary Grand role admission",
            "test operator starts the round", "test operator directly opens mapped APC relay to stage power loss",
            "bound input and natural movement to mapped crowbar and mapped door",
            "server-only candidate; no stock-client or normal-outage claim"]}),
    );
}
