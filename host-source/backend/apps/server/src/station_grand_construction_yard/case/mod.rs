use std::{collections::BTreeMap, path::Path};

use crucible_access::AccessDoor;
use crucible_ecs::Tick;
use crucible_interaction::DoAfterProgress;
use crucible_items::{Stack, equipment_location, equipped_item, move_to_slot, unequip};
use crucible_loop::RoundPhase;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP, Physics};
use crucible_players::RolePriority;
use crucible_replication::{InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::*;

mod evidence;
use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";

const ROLE: &str = "ChiefEngineer";
pub(crate) const SEED: u64 = 0x157_2026;

pub(super) struct Shift<'server> {
    server: &'server mut TestServer,
    seat: usize,
    sequence: u32,
    actions: Vec<Value>,
}

impl<'server> Shift<'server> {
    pub(super) fn start(server: &'server mut TestServer) -> Self {
        let seat = server.join_lobby("i57-engineer").unwrap();
        let user = server.user(seat).clone();
        let world = server.runtime_mut().world_mut();
        set_preferences(
            world,
            &user,
            BTreeMap::from([(ROLE.into(), RolePriority::High)]),
        );
        let mut shift = Self {
            server,
            seat,
            sequence: 0,
            actions: Vec::new(),
        };
        shift.start_round();
        shift
    }

    fn start_round(&mut self) {
        self.server.set_ready(self.seat, true);
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
        assert_eq!(
            self.world().get::<RoleDocument>(self.card()).unwrap().role,
            ROLE
        );
    }

    pub(super) fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn actor(&self) -> EntityUid {
        self.server.session(self.seat).unwrap().entity().unwrap()
    }

    fn card(&self) -> EntityUid {
        equipped_item(self.world(), self.actor(), "id").unwrap()
    }

    fn held(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actor()).unwrap()
    }

    fn yard(&self) -> Yard {
        *self.world().resource::<Yard>().unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn action(&mut self, operation: &str, details: Value) {
        self.actions.push(json!({
            "case": CASE, "operation": operation, "tick": self.server.tick().0,
            "round": self.server.runtime().rounds().round().to_string(), "details": details,
        }));
    }

    fn workpiece(&self, entity: EntityUid) -> Value {
        let pose = self.world().get::<Transform>(entity).unwrap();
        let position = pose.local_position();
        json!({
            "uid": self.net(entity), "prototype": prototype(self.world(), entity),
            "node": self.world().get::<ConstructionSite>(entity).unwrap().node(),
            "grid": pose.parent().map(|parent| self.net(parent)), "local": [position.x, position.y],
            "anchored": pose.anchored(),
            "hard": self.world().get::<Fixtures>(entity)
                .is_some_and(|shapes| shapes.fixtures.iter().any(|(_, shape)| shape.hard)),
            "collides": self.world().get::<Physics>(entity).is_some_and(|body| body.can_collide),
        })
    }

    fn stack(&self, entity: EntityUid) -> Value {
        json!({
            "uid": self.net(entity), "prototype": prototype(self.world(), entity),
            "count": self.world().get::<Stack>(entity).unwrap().count(),
            "held": self.held() == Some(entity),
        })
    }

    fn credential(&self) -> Option<String> {
        equipped_item(self.world(), self.actor(), "id").map(|id| self.net(id))
    }

    fn at(&self, cell: Vector2i, name: &str) -> EntityUid {
        entities_on_tile(self.world(), self.yard().grid, cell)
            .into_iter()
            .find(|&entity| prototype(self.world(), entity) == Some(name))
            .unwrap_or_else(|| panic!("missing {name} at {cell:?}"))
    }

    fn send(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>, bound: bool) {
        self.sequence += 1;
        self.action("input", json!({
            "actor": self.net(self.actor()), "function": function, "state": format!("{state:?}"),
            "bound": bound, "target": target.map(|entity| self.net(entity)),
            "client_tick": self.server.tick().0 + 1, "sequence": self.sequence,
        }));
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
        };
        let received = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(received, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_on(&mut self, target: EntityUid) {
        self.send("Use", ButtonState::Down, Some(target), true);
    }

    fn walk(&mut self, horizontal: bool, goal: f32) {
        let coordinate = |shift: &Self| {
            let position = shift
                .world()
                .get::<Transform>(shift.actor())
                .unwrap()
                .world_position();
            if horizontal { position.x } else { position.y }
        };
        let increasing = coordinate(self) < goal;
        let function = match (horizontal, increasing) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.send(function, ButtonState::Down, None, true);
        for _ in 0..80 {
            if if increasing {
                coordinate(self) >= goal
            } else {
                coordinate(self) <= goal
            } {
                self.send(function, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "Engineering movement stopped at {} before {goal}",
            coordinate(self)
        );
    }

    fn moving_job(&self, site: EntityUid) -> bool {
        self.world()
            .get::<DoAfterProgress>(self.actor())
            .is_some_and(|job| job.request.target == site && job.outcome.is_none())
    }

    fn assert_structure(&self, entity: EntityUid, cell: Vector2i) {
        assert!(fixed(self.world(), self.yard(), entity, cell));
        assert!(
            self.world()
                .get::<Fixtures>(entity)
                .is_some_and(|shapes| shapes.fixtures.iter().any(|(_, shape)| shape.hard))
        );
        assert!(self.world().get::<Physics>(entity).unwrap().can_collide);
    }
}

pub(super) fn construction_route<'server>(
    server: &'server mut TestServer,
    mut signed_witness: Option<&mut dyn FnMut(&World) -> String>,
) -> (Shift<'server>, Trace) {
    let mut shift = Shift::start(server);
    let signed_map = signed_witness
        .as_mut()
        .map(|witness| witness(shift.world()));
    let mut trace = Trace::new(&shift, signed_map);
    let old_yard = shift.yard();
    let actor = shift.actor();
    let card = shift.card();
    let slot = equipment_location(shift.world(), card).unwrap().clone();
    assert!(
        (shift
            .world()
            .get::<Transform>(actor)
            .unwrap()
            .world_position()
            .y
            - 28.5)
            .abs()
            < 0.1
    );
    let wall_frame = shift.at(WALL_CELL, WALL_FRAME);
    let glass_frame = shift.at(WINDOW_CELL, WINDOW_FRAME);
    let airlock_frame = shift.at(AIRLOCK_CELL, DOOR_FRAME);
    let pad = shift.at(RAPID_CELL, RAPID_PAD);
    let steel = shift.at(LAYOUT[4].1, STEEL);
    let steel_id = shift.net(steel);
    let card_id = shift.net(card);
    let wall_frame_initial = shift.workpiece(wall_frame);
    let glass_frame_initial = shift.workpiece(glass_frame);
    let airlock_frame_initial = shift.workpiece(airlock_frame);
    let pad_initial = shift.workpiece(pad);
    trace.observe(
        &shift,
        "engineering_yard_admitted",
        actor,
        json!({
            "role": shift.world().get::<RoleDocument>(card).unwrap().role,
            "credential": shift.credential(),
            "wall": wall_frame_initial, "window": glass_frame_initial,
            "airlock": airlock_frame_initial, "pad": pad_initial,
        }),
    );
    shift.use_on(steel);
    assert_eq!(shift.held(), Some(steel));

    shift.use_on(glass_frame);
    assert!(!shift.moving_job(glass_frame));
    shift.send("Use", ButtonState::Down, Some(wall_frame), false);
    assert!(!shift.moving_job(wall_frame));
    trace.observe(
        &shift,
        "unsupported_and_unbound_uses_preserve_frames",
        wall_frame,
        json!({
            "wall": shift.workpiece(wall_frame), "window": shift.workpiece(glass_frame),
            "steel": shift.stack(steel), "wall_pending": shift.moving_job(wall_frame),
            "window_pending": shift.moving_job(glass_frame),
        }),
    );
    shift.use_on(wall_frame);
    assert!(shift.moving_job(wall_frame));
    shift.walk(false, 28.95);
    shift.server.step(30);
    assert_eq!(shift.at(WALL_CELL, WALL_FRAME), wall_frame);
    assert_eq!(shift.world().get::<Stack>(steel).unwrap().count(), 1);
    trace.observe(
        &shift,
        "ordinary_movement_cancels_wall_without_cost",
        wall_frame,
        json!({
            "wall": shift.workpiece(wall_frame), "steel": shift.stack(steel),
            "pending": shift.moving_job(wall_frame), "credential": shift.credential(),
        }),
    );
    shift.walk(false, 28.5);
    shift.use_on(wall_frame);
    assert!(shift.moving_job(wall_frame));
    unequip(shift.world_mut(), card, &slot).unwrap();
    shift.action(
        "operator_credential",
        json!({"item": card_id, "worn": shift.credential()}),
    );
    shift.server.step(30);
    assert_eq!(shift.at(WALL_CELL, WALL_FRAME), wall_frame);
    assert_eq!(shift.world().get::<Stack>(steel).unwrap().count(), 1);
    trace.observe(
        &shift,
        "credential_loss_cancels_wall_without_cost",
        wall_frame,
        json!({
            "wall": shift.workpiece(wall_frame), "steel": shift.stack(steel),
            "pending": shift.moving_job(wall_frame), "credential": shift.credential(),
        }),
    );
    move_to_slot(shift.world_mut(), card, None, actor, "id").unwrap();
    shift.action(
        "operator_credential",
        json!({"item": card_id, "worn": shift.credential()}),
    );
    shift.use_on(wall_frame);
    assert!(shift.moving_job(wall_frame));
    shift.server.step(30);
    assert!(shift.world().terminating_or_deleted(wall_frame));
    assert!(shift.world().terminating_or_deleted(steel));
    assert_eq!(shift.held(), None);
    let wall = shift.at(WALL_CELL, WALL);
    shift.assert_structure(wall, WALL_CELL);
    trace.observe(
        &shift,
        "steel_commits_physical_wall",
        wall,
        json!({
            "before": wall_frame_initial, "after": shift.workpiece(wall),
            "steel": steel_id, "steel_spent": shift.world().terminating_or_deleted(steel),
            "old_frame_removed": shift.world().terminating_or_deleted(wall_frame),
        }),
    );

    let glass = shift.at(LAYOUT[5].1, GLASS);
    shift.use_on(glass);
    assert_eq!(shift.held(), Some(glass));
    let glass_initial = shift.stack(glass);
    shift.use_on(glass_frame);
    assert!(shift.moving_job(glass_frame));
    shift.server.step(30);
    assert_eq!(shift.world().get::<Stack>(glass).unwrap().count(), 1);
    let window = shift.at(WINDOW_CELL, WINDOW);
    shift.assert_structure(window, WINDOW_CELL);
    trace.observe(
        &shift,
        "one_glass_sheet_commits_physical_window",
        window,
        json!({
            "before": glass_frame_initial, "after": shift.workpiece(window),
            "glass_before": glass_initial, "glass_after": shift.stack(glass),
            "old_frame_removed": shift.world().terminating_or_deleted(glass_frame),
        }),
    );
    shift.send("Drop", ButtonState::Down, None, true);
    assert_eq!(shift.held(), None);

    shift.walk(false, 29.65);
    let screwdriver = shift.at(Vector2i::new(16, 30), "Screwdriver");
    shift.walk(true, 15.3);
    shift.use_on(screwdriver);
    assert_eq!(shift.held(), Some(screwdriver));
    shift.walk(true, 14.5);
    shift.use_on(pad);
    assert!(!shift.moving_job(pad));
    shift.server.step(14);
    assert_eq!(shift.at(RAPID_CELL, RAPID_PAD), pad);
    trace.observe(&shift, "rapid_pad_rejects_ordinary_screwdriver", pad, json!({
        "pad": shift.workpiece(pad), "pending": shift.moving_job(pad), "tool": shift.net(screwdriver),
        "held": shift.held().map(|entity| shift.net(entity)),
        "tool_prototype": prototype(shift.world(), screwdriver), "credential": shift.credential(),
    }));
    shift.send("Drop", ButtonState::Down, None, true);
    assert_eq!(shift.held(), None);
    let board = shift.at(LAYOUT[6].1, BOARD);
    shift.use_on(board);
    assert_eq!(shift.held(), Some(board));
    let board_initial = shift.stack(board);
    shift.use_on(airlock_frame);
    assert!(shift.moving_job(airlock_frame));
    shift.server.step(32);
    assert!(shift.world().terminating_or_deleted(board));
    assert_eq!(shift.held(), None);
    let airlock = shift.at(AIRLOCK_CELL, AIRLOCK);
    shift.assert_structure(airlock, AIRLOCK_CELL);
    unequip(shift.world_mut(), card, &slot).unwrap();
    shift.action(
        "operator_credential",
        json!({"item": card_id, "worn": shift.credential()}),
    );
    shift.use_on(airlock);
    assert!(!shift.world().get::<AccessDoor>(airlock).unwrap().is_open());
    trace.observe(&shift, "spent_electronics_airlock_denies_no_credential", airlock, json!({
        "before": airlock_frame_initial, "after": shift.workpiece(airlock), "board_before": board_initial,
        "board_spent": shift.world().terminating_or_deleted(board),
        "old_frame_removed": shift.world().terminating_or_deleted(airlock_frame),
        "credential": shift.credential(), "open": shift.world().get::<AccessDoor>(airlock).unwrap().is_open(),
    }));
    move_to_slot(shift.world_mut(), card, None, actor, "id").unwrap();
    shift.action(
        "operator_credential",
        json!({"item": card_id, "worn": shift.credential()}),
    );
    shift.use_on(airlock);
    assert!(shift.world().get::<AccessDoor>(airlock).unwrap().is_open());
    trace.observe(
        &shift,
        "same_airlock_opens_for_engineering_credential",
        airlock,
        json!({
            "after": shift.workpiece(airlock), "credential": shift.credential(),
            "open": shift.world().get::<AccessDoor>(airlock).unwrap().is_open(),
        }),
    );

    let rcd = shift.at(LAYOUT[7].1, RCD);
    let pad = shift.at(RAPID_CELL, RAPID_PAD);
    shift.use_on(rcd);
    assert_eq!(shift.held(), Some(rcd));
    shift.use_on(pad);
    assert!(shift.moving_job(pad));
    shift.server.step(14);
    assert!(shift.world().terminating_or_deleted(pad));
    let rapid_wall = shift.at(RAPID_CELL, RAPID_WALL);
    shift.assert_structure(rapid_wall, RAPID_CELL);
    let rapid_wall_built = shift.workpiece(rapid_wall);
    trace.observe(
        &shift,
        "same_rcd_builds_collision_wall",
        rapid_wall,
        json!({
            "before": pad_initial, "after": rapid_wall_built, "tool": shift.net(rcd),
            "held": shift.held().map(|entity| shift.net(entity)),
            "tool_prototype": prototype(shift.world(), rcd),
        }),
    );
    shift.use_on(rapid_wall);
    assert!(shift.moving_job(rapid_wall));
    shift.server.step(14);
    assert!(shift.world().terminating_or_deleted(rapid_wall));
    let restored = shift.at(RAPID_CELL, RAPID_PAD);
    assert!(fixed(shift.world(), old_yard, restored, RAPID_CELL));
    assert!(!shift.world().has::<Fixtures>(restored));
    assert_eq!(shift.held(), Some(rcd));
    trace.observe(
        &shift,
        "same_rcd_restores_original_pad_cell",
        restored,
        json!({
            "before": rapid_wall_built, "after": shift.workpiece(restored), "tool": shift.net(rcd),
            "held": shift.held().map(|entity| shift.net(entity)),
            "old_wall_removed": shift.world().terminating_or_deleted(rapid_wall),
        }),
    );
    eprintln!(
        "I-57 round={} tick={} engineer={actor:?} wall={wall:?} window={window:?} airlock={airlock:?} rcd={rcd:?} restored={restored:?}",
        old_yard.round,
        shift.server.tick().0
    );

    let old_grid = shift.net(old_yard.grid);
    shift.action("operator_restart", json!({"grid": old_grid}));
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("I-57 restart control");
    for _ in 0..100 {
        shift.server.step(1);
        if shift.server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
    }
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Yard>().is_none());
    shift.start_round();
    if let Some(witness) = signed_witness {
        assert_eq!(
            trace.signed_map.as_deref(),
            Some(witness(shift.world()).as_str())
        );
    }
    assert_ne!(shift.yard().round, old_yard.round);
    let new_wall_frame = shift.at(WALL_CELL, WALL_FRAME);
    let new_pad = shift.at(RAPID_CELL, RAPID_PAD);
    assert_ne!(new_wall_frame, wall_frame);
    assert_ne!(new_pad, restored);
    trace.observe(
        &shift,
        "restart_mounts_fresh_yard",
        new_pad,
        json!({
            "next_round": shift.yard().round, "old_grid": old_grid,
            "next_grid": shift.net(shift.yard().grid), "next_engineer": shift.net(shift.actor()),
            "next_wall": shift.workpiece(new_wall_frame), "next_pad": shift.workpiece(new_pad),
            "old_wall_removed": shift.world().terminating_or_deleted(wall),
            "old_rapid_pad_removed": shift.world().terminating_or_deleted(restored),
        }),
    );
    (shift, trace)
}

#[allow(dead_code)] // Built-in tests write the original evidence without a signed-map witness.
pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    mut signed_witness: impl FnMut(&World) -> String,
) {
    let (shift, trace) = construction_route(server, Some(&mut signed_witness));
    trace.write(&shift, root);
}
