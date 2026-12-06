use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::SpawnExt;
use crucible_interaction::{DoAfterProgress, active_hand_item};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2, Vector2i, anchor, place};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_status::{ActiveStatus, ActiveStatuses};
use crucible_substances::{Mixture, Solution};
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs::OpenOptions, io::Write, path::Path};

const CASE: &str = "J-59";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4159;
fn append(root: &Path, name: &str, value: Value) {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(name))
        .unwrap();
    writeln!(file, "{value}").unwrap();
}
fn net(server: &TestServer, uid: EntityUid) -> String {
    server
        .runtime()
        .world()
        .net_entity(uid)
        .unwrap()
        .to_string()
}
struct Run<'a> {
    server: &'a mut TestServer,
    root: &'a Path,
    sequences: [u32; 2],
    actors: [EntityUid; 2],
    first_action: Option<u32>,
    last_action: Option<u32>,
    first_check: Option<u32>,
}
impl Run<'_> {
    fn action(&mut self, operation: &str, details: Value) {
        let tick = self.server.tick().0;
        self.first_action.get_or_insert(tick);
        self.last_action = Some(tick);
        append(
            self.root,
            "actions.jsonl",
            json!({"case": CASE, "tick": tick,
            "round": self.server.runtime().rounds().round().to_string(), "operation": operation, "parameters": details}),
        );
    }
    fn check(&mut self, id: &str, seat: usize, target: EntityUid, ok: bool, details: Value) {
        assert!(ok, "{CASE}/{id}");
        let tick = self.server.tick().0;
        self.first_check.get_or_insert(tick);
        append(
            self.root,
            "observations.jsonl",
            json!({"case": CASE, "id": id, "expected": "pass", "actual": "pass",
            "tick": tick, "round": self.server.runtime().rounds().round().to_string(),
            "actor": net(self.server, self.actors[seat]), "target": net(self.server, target), "details": details}),
        );
    }
    fn send(&mut self, seat: usize, function: &str, state: ButtonState, target: Option<EntityUid>) {
        self.sequences[seat] += 1;
        let seq = self.sequences[seat];
        let target_net = target.map(|uid| self.server.runtime().world().net_entity(uid).unwrap());
        let command = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: seq,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                target: target_net,
                coordinates: None,
            }),
        };
        self.action("bound_input", json!({"actor": net(self.server, self.actors[seat]), "function": function,
            "state": format!("{state:?}"), "sequence": seq,
            "target": target.map(|uid| net(self.server, uid)), "client_tick": command.client_tick.0}));
        assert_eq!(
            self.server.send_bound_input(seat, command),
            InputReceipt::Queued
        );
        self.server.step(1);
    }
    fn step(&mut self, ticks: u32) {
        self.action("advance", json!({"ticks": ticks}));
        self.server.step(ticks);
    }
    fn position(&self, seat: usize) -> Vec2 {
        self.server
            .runtime()
            .world()
            .get::<Transform>(self.actors[seat])
            .unwrap()
            .local_position()
    }
    fn walk(&mut self, seat: usize, function: &str, axis: usize, threshold: f32, greater: bool) {
        self.send(seat, function, ButtonState::Down, None);
        let mut arrived = false;
        for _ in 0..250 {
            let p = self.position(seat);
            let value = if axis == 0 { p.x } else { p.y };
            if if greater {
                value >= threshold
            } else {
                value <= threshold
            } {
                arrived = true;
                break;
            }
            self.step(1);
        }
        self.send(seat, function, ButtonState::Up, None);
        assert!(
            arrived,
            "bound walk {function} could not reach {threshold}; last {:?}",
            self.position(seat)
        );
        self.step(20);
    }
    fn use_on(&mut self, seat: usize, target: EntityUid) {
        self.send(seat, "Use", ButtonState::Down, Some(target));
    }
}
fn slip(world: &crucible_ecs::World, actor: EntityUid) -> Option<Tick> {
    world.get::<ActiveStatuses>(actor)?.iter().find_map(|uid| {
        let status = world.get::<ActiveStatus>(uid)?;
        (status.definition_id() == "CrucibleJanitorSlip" && status.ends_at() > world.current_tick())
            .then_some(status.started_at())
    })
}

pub(crate) fn run_j59(
    server: &mut TestServer,
    root: &Path,
    spawn_spill: impl Fn(&mut World, EntityUid, Vector2i) -> Result<EntityUid, String>,
    disposal: impl FnOnce(&World, EntityUid) -> Option<(EntityUid, u32, Mixture)>,
    map_witness: impl FnOnce(&World) -> (String, String, usize),
) {
    let mut seats = Vec::new();
    for (name, role) in [("j59-janitor", "Janitor"), ("j59-witness", "Botanist")] {
        let seat = server.join_lobby(name).unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(role.to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        seats.push(seat);
    }
    assert_eq!(seats, [0, 1]);
    server.runtime_mut().rounds_mut().request_start();
    server.step(2);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let actors = [
        server.session(0).unwrap().entity().unwrap(),
        server.session(1).unwrap().entity().unwrap(),
    ];
    let mut run = Run {
        server,
        root,
        sequences: [0, 0],
        actors,
        first_action: None,
        last_action: None,
        first_check: None,
    };
    let world = run.server.runtime().world();
    let janitor = actors[0];
    for (actor, role) in [(actors[0], "Janitor"), (actors[1], "Botanist")] {
        let card = crucible_items::equipped_item(world, actor, "id").expect("issued role ID");
        assert_eq!(
            world
                .get::<crucible_roles::RoleDocument>(card)
                .unwrap()
                .role,
            role
        );
    }
    let grid = world.get::<Transform>(janitor).unwrap().grid_uid().unwrap();
    assert_eq!(run.position(0), Vec2::new(105.5, 55.5));
    assert_eq!(run.position(1), Vec2::new(92.5, 55.5));
    let mops: Vec<_> = world
        .entities()
        .into_iter()
        .filter(|&uid| {
            world.entity_meta(uid).and_then(|m| m.prototype()) == Some("MopItem")
                && world.get::<Transform>(uid).is_some_and(|p| {
                    p.parent() == Some(grid) && p.local_position() == Vec2::new(107.5, 58.5)
                })
        })
        .collect();
    assert_eq!(mops.len(), 1);
    let mop = mops[0];
    assert!(world.get::<Solution>(mop).unwrap().contents().is_empty());
    let mop_identity = world.get::<crucible_items::Item>(mop).unwrap().identity();
    run.action(
        "fixture_conditions",
        json!({"mop": net(run.server, mop), "mop_cell": [107, 58],
        "witness_role": "Botanist", "wet_cell": [108,55], "water_raw": 200,
        "bucket_and_drain": "opt-in entities on traversable Grand grid"}),
    );
    run.walk(0, MOVE_RIGHT, 0, 107.2, true);
    run.walk(0, MOVE_UP, 1, 57.4, true);
    run.use_on(0, mop);
    let world = run.server.runtime().world();
    let pickup_ok = active_hand_item(world, janitor) == Ok(Some(mop))
        && world.entity_meta(mop).and_then(|m| m.prototype()) == Some("MopItem")
        && world.get::<crucible_items::Item>(mop).unwrap().identity() == mop_identity;
    run.check("ordinary_mop_and_roles", 0, mop, pickup_ok,
        json!({"mop_identity": mop_identity, "witness": net(run.server, actors[1]), "roles": ["Janitor", "Botanist"]}));
    // The witness reaches the adjacent room through the mapped y=57 passage.
    run.walk(1, MOVE_UP, 1, 57.2, true);
    run.walk(1, MOVE_RIGHT, 0, 103.8, true);
    let witness_user = run.server.user(1).clone();
    let visible = run
        .server
        .runtime()
        .world()
        .resource::<crucible_replication::ReplicationState>()
        .is_some_and(|replication| replication.lock().is_visible(&witness_user, actors[0]));
    run.check(
        "witness_walked_to_site",
        1,
        actors[0],
        run.position(1).x >= 103.8 && visible,
        json!({"position": [run.position(1).x, run.position(1).y]}),
    );
    run.walk(0, MOVE_DOWN, 1, 55.5, false);
    run.walk(0, MOVE_LEFT, 0, 106.5, false);
    let other_cell = Vector2i::new(107, 55);
    let world = run.server.runtime().world();
    let map_uid = world.get::<Transform>(janitor).unwrap().map_uid().unwrap();
    let map_id = world.get::<crucible_map::Map>(map_uid).unwrap().map_id();
    let dry_tile = crucible_map::get_tile(world, grid, other_cell).unwrap();
    assert!(!dry_tile.is_empty());
    let world = run.server.runtime_mut().world_mut();
    let other_grid = crucible_map::create_grid(world, map_id, Vec2::ZERO).unwrap();
    crucible_map::set_tile(world, other_grid, other_cell, dry_tile).unwrap();
    let other_puddle = spawn_spill(world, other_grid, other_cell).unwrap();
    run.action(
        "explicit_other_grid_control",
        json!({"grid": net(run.server, other_grid), "cell": [107,55],
        "puddle": net(run.server, other_puddle)}),
    );
    run.walk(0, MOVE_RIGHT, 0, 107.3, true);
    let dry_other_grid = slip(run.server.runtime().world(), janitor).is_none();
    run.check(
        "dry_and_other_grid_control",
        0,
        other_puddle,
        dry_other_grid,
        json!({"x": run.position(0).x, "control_grid": net(run.server, other_grid)}),
    );
    run.walk(0, MOVE_LEFT, 0, 106.5, false);
    let wet_cell = Vector2i::new(108, 55);
    let world = run.server.runtime_mut().world_mut();
    let puddle = spawn_spill(world, grid, wet_cell).unwrap();
    let original = world.get::<Solution>(puddle).unwrap().contents().clone();
    assert_eq!(original.amount("Water").raw(), 200);
    let bucket = world.spawn_prototype("CrucibleJanitorBucket").unwrap();
    let full = world.spawn_prototype("CrucibleJanitorBucket").unwrap();
    let drain = world.spawn_prototype("CrucibleJanitorFloorDrain").unwrap();
    place(world, bucket, Some(grid), Vec2::new(109.5, 55.5), 0.0).unwrap();
    place(world, full, Some(grid), Vec2::new(109.5, 56.5), 0.0).unwrap();
    place(world, drain, Some(grid), Vec2::new(110.5, 55.5), 0.0).unwrap();
    anchor(world, drain).unwrap();
    let capacity = world.get::<Solution>(full).unwrap().capacity();
    *world.get_mut::<Solution>(full).unwrap() = Solution::new(
        capacity,
        293.15,
        Mixture::try_from_parts([("Water", capacity)]).unwrap(),
    )
    .unwrap();
    run.action(
        "explicit_scene_setup",
        json!({"puddle": net(run.server, puddle), "bucket": net(run.server, bucket),
        "full_bucket": net(run.server, full), "drain": net(run.server, drain)}),
    );
    assert!(slip(run.server.runtime().world(), janitor).is_none());
    run.send(0, MOVE_RIGHT, ButtonState::Down, None);
    for _ in 0..75 {
        if slip(run.server.runtime().world(), janitor).is_some() {
            break;
        }
        run.step(1);
    }
    let first = slip(run.server.runtime().world(), janitor).expect("actual wet entry");
    run.send(0, MOVE_RIGHT, ButtonState::Up, None);
    run.step(5);
    let not_refreshed = slip(run.server.runtime().world(), janitor) == Some(first);
    run.check(
        "wet_entry_and_no_refresh",
        0,
        puddle,
        not_refreshed,
        json!({"status_start_tick": first.0, "ticks_after_release": 5}),
    );
    run.step(20);
    assert!(slip(run.server.runtime().world(), janitor).is_none());
    run.walk(0, MOVE_LEFT, 0, 109.65, false);
    run.use_on(0, puddle);
    assert!(
        run.server
            .runtime()
            .world()
            .get::<DoAfterProgress>(janitor)
            .is_some_and(|p| p.outcome.is_none())
    );
    run.step(92);
    let world = run.server.runtime().world();
    let cleaned =
        !world.exists(puddle) && world.get::<Solution>(mop).unwrap().contents() == &original;
    run.check(
        "mop_conserves_actual_spill",
        0,
        mop,
        cleaned,
        json!({"water_raw": original.amount("Water").raw()}),
    );
    let old_id = run
        .server
        .runtime()
        .world()
        .get::<DoAfterProgress>(janitor)
        .unwrap()
        .id;
    run.use_on(0, full);
    run.step(32);
    let world = run.server.runtime().world();
    let full_rejected = world.get::<Solution>(mop).unwrap().contents() == &original
        && world.get::<DoAfterProgress>(janitor).unwrap().id == old_id;
    run.check(
        "full_bucket_rejected",
        0,
        full,
        full_rejected,
        json!({"mop_water_raw": original.amount("Water").raw()}),
    );
    run.use_on(0, bucket);
    run.send(0, "Drop", ButtonState::Down, None);
    run.step(32);
    let world = run.server.runtime().world();
    let canceled = world.get::<Solution>(mop).unwrap().contents() == &original
        && world.get::<Solution>(bucket).unwrap().contents().is_empty();
    run.check(
        "interrupted_transfer_preserves_liquid",
        0,
        bucket,
        canceled,
        json!({"reason": "ordinary drop"}),
    );
    run.use_on(0, mop);
    run.use_on(0, bucket);
    run.step(32);
    let world = run.server.runtime().world();
    let transfer_ok = world.get::<Solution>(mop).unwrap().contents().is_empty()
        && world.get::<Solution>(bucket).unwrap().contents() == &original;
    run.check(
        "mop_to_bucket_conserves_mixture",
        0,
        bucket,
        transfer_ok,
        json!({"water_raw": original.amount("Water").raw()}),
    );
    run.send(0, "Drop", ButtonState::Down, None);
    run.use_on(0, bucket);
    assert_eq!(
        active_hand_item(run.server.runtime().world(), janitor),
        Ok(Some(bucket))
    );
    let drain_seq = run.sequences[0] + 1;
    run.use_on(0, drain);
    run.step(32);
    let world = run.server.runtime().world();
    let disposed = disposal(world, janitor).is_some_and(|(target, sequence, mixture)| {
        target == drain && sequence == drain_seq && mixture == original
    }) && world.get::<Solution>(bucket).unwrap().contents().is_empty();
    run.check(
        "drain_accounts_exact_mixture",
        0,
        drain,
        disposed,
        json!({"water_raw": original.amount("Water").raw(), "sequence": drain_seq}),
    );
    run.walk(0, MOVE_LEFT, 0, 107.4, false);
    assert!(slip(run.server.runtime().world(), janitor).is_none());
    run.send(0, MOVE_RIGHT, ButtonState::Down, None);
    for _ in 0..65 {
        assert!(
            slip(run.server.runtime().world(), janitor).is_none(),
            "dry crossing slipped"
        );
        if run.position(0).x > 108.6 {
            break;
        }
        run.step(1);
    }
    run.send(0, MOVE_RIGHT, ButtonState::Up, None);
    let dry = run.position(0).x > 108.6 && slip(run.server.runtime().world(), janitor).is_none();
    run.check(
        "dry_repeat_no_slip",
        0,
        drain,
        dry,
        json!({"x": run.position(0).x}),
    );
    let world = run.server.runtime().world();
    let (digest, version, entities) = map_witness(world);
    assert_eq!(version, format!("grand@{}", &digest[..12]));
    let tick = world.current_tick().0;
    let config = json!({"case": CASE, "preset": PRESET, "map_sha256": digest, "map_version": version,
        "map_entities": entities,
        "seed": world.resource::<SimRng>().unwrap().seed().to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "round": run.server.runtime().rounds().round().to_string(), "first_tick": run.first_check.unwrap(), "observed_tick": tick,
        "first_action_tick": run.first_action.unwrap(), "last_action_tick": run.last_action.unwrap(),
        "participants": [{"id": net(run.server, actors[0]), "name": "j59-janitor", "role": "Janitor"},
                         {"id": net(run.server, actors[1]), "name": "j59-witness", "role": "Botanist"}],
        "conditions": ["two virtual players use ordinary Grand role admission and bound inputs",
            "the ordinary pre-existing map MopItem is picked up by the Janitor",
            "operator supplies one Water spill, two buckets and an anchored drain at declared Grand cells, plus a separate-grid spill control",
            "one bucket starts full as a negative control; all other transfers use the same original spill mixture",
            "server-only evidence; no stock-client presentation or default bucket/drain placement claim"]});
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(run.root.join("config.json"))
        .unwrap();
    writeln!(file, "{config}").unwrap();
}
