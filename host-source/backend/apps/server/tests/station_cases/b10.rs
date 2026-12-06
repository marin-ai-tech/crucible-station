//! Canonical B-10: bound use of a mapped Grand airlock and its authored tools.
use crucible_access::AccessDoor;
use crucible_damage::Damageable;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, active_hand_item};
use crucible_loop::{CurrentRoundPhase, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_power_grid::is_load_powered;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::Path;

use super::map_witness::MapWitness;

const CASE: &str = "B-10";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4110;
const NAME: &str = "grand-wiring-passenger";

struct Scenario<'a> {
    server: &'a mut TestServer,
    seat: usize,
    actor: EntityUid,
    door: EntityUid,
    grid: EntityUid,
    sequence: u32,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl<'a> Scenario<'a> {
    fn start(server: &'a mut TestServer) -> Self {
        let seat = server.join_lobby(NAME).unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([("Passenger".to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        let actor = server.session(seat).unwrap().entity().unwrap();
        let world = server.runtime().world();
        let grid = world.get::<Transform>(actor).unwrap().grid_uid().unwrap();
        let door = mapped_item(world, grid, "Airlock", Vec2::new(21.5, 43.5));
        assert!(world.get::<Transform>(door).unwrap().anchored());
        Self {
            server,
            seat,
            actor,
            door,
            grid,
            sequence: 0,
            actions: Vec::new(),
            observations: Vec::new(),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn round(&self) -> String {
        self.world()
            .resource::<CurrentRoundPhase>()
            .unwrap()
            .round
            .to_string()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn position(&self) -> Vec2 {
        let pose = self.world().get::<Transform>(self.actor).unwrap();
        assert_eq!(pose.grid_uid(), Some(self.grid));
        pose.local_position()
    }

    fn shock(&self) -> i32 {
        self.world()
            .get::<Damageable>(self.actor)
            .unwrap()
            .damage()
            .amount("Shock")
            .raw()
    }

    fn locked(&self) -> bool {
        self.world()
            .get::<AccessDoor>(self.door)
            .unwrap()
            .is_locked()
    }

    fn input(&mut self, function: &'static str, state: ButtonState, target: Option<EntityUid>) {
        self.sequence += 1;
        let round = self.round();
        let tick = self.server.tick().0 + 1;
        let target = target.map(|uid| self.world().net_entity(uid).unwrap());
        let input = PlayerInput {
            client_tick: Tick(tick),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target,
            }),
        };
        assert_eq!(
            self.server.send_bound_input(self.seat, input),
            InputReceipt::Queued
        );
        self.actions.push(json!({
            "case": CASE, "round": round, "tick": tick, "operation": "bound_player_input",
            "parameters": {"actor": self.net(self.actor), "target": target.map(|id| id.to_string()),
                "function": function, "state": if state == ButtonState::Down { "down" } else { "up" },
                "sequence": self.sequence},
        }));
        self.server.step(1);
    }

    fn walk(&mut self, horizontal: bool, goal: f32) {
        let coordinate = |point: Vec2| if horizontal { point.x } else { point.y };
        let start = coordinate(self.position());
        let positive = start < goal;
        let function = match (horizontal, positive) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.input(function, ButtonState::Down, None);
        for _ in 0..400 {
            let current = coordinate(self.position());
            if (positive && current >= goal) || (!positive && current <= goal) {
                break;
            }
            self.server.step(1);
        }
        self.input(function, ButtonState::Up, None);
        self.server.step(1);
        let position = self.position();
        assert!(
            (coordinate(position) - goal).abs() < 0.43,
            "wiring route missed waypoint {goal} at {position:?}"
        );
    }

    fn door_use(&mut self) {
        self.input("Use", ButtonState::Down, Some(self.door));
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actor).unwrap()
    }

    fn pick(&mut self, tool: EntityUid) {
        assert_eq!(self.hand(), None);
        self.input("Use", ButtonState::Down, Some(tool));
        assert_eq!(self.hand(), Some(tool));
    }

    fn drop(&mut self, tool: EntityUid) {
        self.input("Drop", ButtonState::Down, None);
        assert_eq!(self.hand(), None);
        assert_eq!(
            self.world().get::<Transform>(tool).unwrap().grid_uid(),
            Some(self.grid)
        );
    }

    fn wire_change(&mut self, bolted: bool, injury: i32) {
        self.server.step(1);
        assert!(is_load_powered(self.world(), self.door));
        let before = self.shock();
        self.door_use();
        finish(self.server, self.actor);
        assert_eq!(self.locked(), bolted);
        assert_eq!(self.shock(), before + injury);
    }

    fn observe(&mut self, key: &str, result: &str, details: Value) {
        self.observations.push(json!({
            "case": CASE, "round": self.round(), "tick": self.server.tick().0,
            "actor": self.net(self.actor), "target": self.net(self.door),
            "id": key, "expected": result, "actual": result, "details": details,
        }));
    }

    fn finish(self, root: &Path, verify_map: impl FnOnce(&World) -> MapWitness) {
        let roster = self.server.runtime().rounds().participants();
        assert_eq!(roster.len(), 1);
        assert_eq!(roster[0].entity, Some(self.actor));
        assert_eq!(roster[0].role, "Passenger");
        assert_eq!(crucible_rounds::active_preset(self.world()), Some(PRESET));
        let map = verify_map(self.world());
        let config = json!({
            "case": CASE, "preset": PRESET, "round": self.round(),
            "seed": SEED.to_string(), "tick_rate": self.world().resource::<SimTime>().unwrap().tick_rate(),
            "map_source": "content/station/maps/grand.yml", "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
            "participants": [{"id": self.net(self.actor), "name": NAME, "role": roster[0].role}],
            "first_tick": self.observations.first().unwrap()["tick"],
            "observed_tick": self.observations.last().unwrap()["tick"],
            "conditions": [
                "one virtual Passenger seat admits through the usual lobby role and receives the ordinary start kit",
                "explicit fixture attaches the authored panel to the existing powered medical airlock and places three tools beside it",
                "the operator requests round start; movement, pickup, drop and all airlock actions use ordinary bound input",
            ],
        });
        journal(root, "actions.jsonl", &self.actions);
        journal(root, "observations.jsonl", &self.observations);
        journal(root, "config.json", &[config]);
    }
}

fn finish(server: &mut TestServer, actor: EntityUid) {
    let progress = *server
        .runtime()
        .world()
        .get::<DoAfterProgress>(actor)
        .unwrap();
    assert_eq!(progress.outcome, None);
    server.step(progress.deadline.0 - server.tick().0);
    assert_eq!(
        server
            .runtime()
            .world()
            .get::<DoAfterProgress>(actor)
            .unwrap()
            .outcome,
        Some((progress.deadline, DoAfterOutcome::Completed))
    );
}
fn mapped_item(world: &World, grid: EntityUid, prototype: &str, position: Vec2) -> EntityUid {
    world
        .entities()
        .into_iter()
        .find(|&uid| {
            world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype)
                && world.get::<Transform>(uid).is_some_and(|pose| {
                    pose.parent() == Some(grid) && pose.local_position() == position
                })
        })
        .unwrap_or_else(|| panic!("missing mapped {prototype} at {position:?}"))
}

fn journal(root: &Path, name: &str, rows: &[Value]) {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap();
    let mut file = BufWriter::new(file);
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
    file.flush().unwrap();
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut case = Scenario::start(server);
    let start = case.position();
    assert_eq!(start, Vec2::new(14.5, 15.5));
    let screwdriver = mapped_item(
        case.world(),
        case.grid,
        "Screwdriver",
        Vec2::new(22.5, 42.5),
    );
    let cutter = mapped_item(
        case.world(),
        case.grid,
        "DoorWiringTestCutter",
        Vec2::new(22.5, 43.5),
    );
    let pulser = mapped_item(
        case.world(),
        case.grid,
        "DoorWiringTestPulser",
        Vec2::new(22.5, 44.5),
    );

    case.walk(false, 29.45);
    case.walk(true, 27.43);
    case.walk(false, 43.45);
    case.walk(true, 22.62);
    assert!(is_load_powered(case.world(), case.door));
    case.door_use();
    assert!(!case.world().get::<AccessDoor>(case.door).unwrap().is_open());
    let arrived = case.position();
    case.observe(
        "outsider_walks_to_live_mapped_airlock",
        "arrived_without_door_admission",
        json!({"start": [start.x, start.y], "arrived": [arrived.x, arrived.y], "grid": case.net(case.grid)}),
    );

    case.pick(cutter);
    case.door_use();
    assert!(case.world().get::<DoAfterProgress>(case.actor).is_none());
    case.drop(cutter);

    case.pick(screwdriver);
    let baseline = case.shock();
    case.wire_change(false, 0);
    case.observe(
        "ordinary_screwdriver_opens_panel",
        "opened_without_shock",
        json!({
            "tool": case.net(screwdriver), "before": baseline, "after": case.shock(),
        }),
    );
    case.drop(screwdriver);

    case.pick(cutter);
    case.wire_change(true, 120);
    case.observe(
        "cut_changes_bolts_and_shocks",
        "powered_bolted_shocked",
        json!({
            "tool": case.net(cutter), "shock": case.shock(), "locked": case.locked(),
        }),
    );
    case.drop(cutter);

    case.pick(pulser);
    let completed = case.world().get::<DoAfterProgress>(case.actor).unwrap().id;
    case.door_use();
    assert_eq!(
        case.world().get::<DoAfterProgress>(case.actor).unwrap().id,
        completed
    );
    assert!(case.locked());
    assert_eq!(case.shock(), baseline + 120);
    case.observe(
        "pulse_while_wire_is_cut",
        "refused_without_state_change",
        json!({
            "tool": case.net(pulser), "shock": case.shock(), "locked": case.locked(),
        }),
    );
    case.drop(pulser);

    case.pick(cutter);
    case.wire_change(false, 120);
    case.observe(
        "restore_releases_bolts",
        "powered_restored_unbolted",
        json!({
            "tool": case.net(cutter), "shock": case.shock(), "locked": case.locked(),
        }),
    );
    case.drop(cutter);

    case.pick(pulser);
    case.wire_change(true, 120);
    case.observe(
        "intact_wire_pulses_bolts",
        "powered_bolted_shocked",
        json!({
            "tool": case.net(pulser), "shock": case.shock(), "locked": case.locked(),
        }),
    );
    case.wire_change(false, 120);
    case.drop(pulser);
    case.door_use();
    assert!(!case.world().get::<AccessDoor>(case.door).unwrap().is_open());
    assert_eq!(case.shock(), baseline + 480);
    case.observe(
        "repeat_pulse_releases_bolts",
        "unbolted_without_door_admission",
        json!({
            "tool": case.net(pulser), "shock": case.shock(), "locked": case.locked(),
        }),
    );

    case.finish(root, verify_map);
}
