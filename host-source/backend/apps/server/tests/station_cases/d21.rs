use std::{collections::BTreeMap, fs::OpenOptions, io::Write, path::Path};

use crucible_damage::DamageAmount;
use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_environment::{
    GasSample, is_open_internal_edge, last_balance, last_error, owns_edge_seal,
    pressure_window::frame_cells, sample,
};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, active_hand_item};
use crucible_items::{Stack, equipped_item};
use crucible_loop::{RoundPhase, SimTime};
use crucible_map::{Transform, Vec2, Vector2i, entities_on_tile};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_power_grid::{
    FixedPowerSource, PowerGridState,
    breach_site::{FLIGHT, Flight, Site, WARNING},
    vent_control::ReturnVent,
};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::map_witness::MapWitness;

const CASE: &str = "D-21";
pub(crate) const PRESET: &str = "StationGrandBreachRecovery";
const ROLE: &str = "ChiefEngineer";
pub(crate) const SEED: u64 = 4121;
const FORECAST: u32 = 120;

struct Engineer<'a> {
    server: &'a mut TestServer,
    seat: usize,
    actor: EntityUid,
    sequence: u32,
    main: EntityUid,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl<'a> Engineer<'a> {
    fn enter(server: &'a mut TestServer) -> Self {
        let seat = server.join_lobby("d21-engineer").unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(ROLE.into(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        let tick = server.tick().0;
        server.runtime_mut().rounds_mut().request_start();
        server.step(1);
        let actor = server.session(seat).unwrap().entity().unwrap();
        let world = server.runtime().world();
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        let card = equipped_item(world, actor, "id").unwrap();
        assert_eq!(
            world
                .get::<crucible_roles::RoleDocument>(card)
                .unwrap()
                .role,
            ROLE
        );
        let site = world
            .resource::<Site>()
            .expect("the signed preset has an authored site");
        let main: Vec<_> = world
            .query::<FixedPowerSource>()
            .into_snapshot()
            .into_iter()
            .filter(|&uid| uid != site.feeder)
            .collect();
        let [main] = main.as_slice() else {
            panic!("one original Grand feeder")
        };
        Self {
            server,
            seat,
            actor,
            sequence: 0,
            main: *main,
            actions: vec![
                json!({"case": CASE, "tick": tick, "operation": "join_ready_and_start",
                "parameters": {"role": ROLE, "preset": PRESET, "seed": SEED, "start": "test_operator"}}),
            ],
            observations: Vec::new(),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn tick(&self) -> u32 {
        self.server.tick().0
    }

    fn net(&self, uid: EntityUid) -> String {
        self.world().net_entity(uid).unwrap().to_string()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        self.actions.push(json!({"case": CASE, "tick": self.tick(), "operation": operation, "parameters": parameters}));
    }

    fn observe(&mut self, id: &str, target: EntityUid, details: Value) {
        self.observations.push(json!({
            "case": CASE, "id": id, "tick": self.tick(),
            "round": self.server.runtime().rounds().round().to_string(),
            "actor": self.net(self.actor), "target": self.net(target),
            "expected": "pass", "actual": "pass", "details": details,
        }));
    }

    fn site(&mut self) -> Site {
        self.action(
            "verify_prepared_site",
            json!({"contact_enabled": true, "footprint": layout()}),
        );
        *self
            .world()
            .resource::<Site>()
            .expect("prepared pressure-breach site")
    }

    fn send(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>) {
        self.sequence += 1;
        let tick = self.tick() + 1;
        let net = target.map(|entity| self.net(entity));
        self.action(
            "bound_input",
            json!({"client_tick": tick, "function": function,
            "state": format!("{state:?}"), "target": net, "sequence": self.sequence}),
        );
        let input = PlayerInput {
            client_tick: Tick(tick),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
        };
        assert_eq!(
            self.server.send_bound_input(self.seat, input),
            InputReceipt::Queued
        );
        self.server.step(1);
    }

    fn use_on(&mut self, target: EntityUid) {
        self.send("Use", ButtonState::Down, Some(target));
    }

    fn position(&self) -> Vec2 {
        self.world()
            .get::<Transform>(self.actor)
            .unwrap()
            .local_position()
    }

    fn walk_axis(&mut self, goal: f32, horizontal: bool) {
        let position = |engineer: &Self| {
            let point = engineer.position();
            if horizontal { point.x } else { point.y }
        };
        let delta = goal - position(self);
        if delta.abs() < 0.08 {
            return;
        }
        let function = match (horizontal, delta > 0.0) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.send(function, ButtonState::Down, None);
        for _ in 0..90 {
            if (goal - position(self)) * delta.signum() < 0.08 {
                self.send(function, ButtonState::Up, None);
                return;
            }
            self.server.step(1);
        }
        panic!("D-21 motion blocked at {:?}", self.position());
    }

    fn pressure(&self, site: Site) -> [GasSample; 3] {
        site.cells.map(|cell| sample(self.world(), cell))
    }

    fn hits(&self) -> Flight {
        self.world().resource::<Site>().unwrap().flight
    }

    fn glass(&self, site: Site) -> u32 {
        self.world().get::<Stack>(site.glass).unwrap().count()
    }

    fn power(&self, site: Site) -> (u64, u64, u64) {
        let state = self.world().resource::<PowerGridState>().unwrap();
        assert_eq!(state.tick(), self.server.tick());
        let allocation = state.allocation().unwrap().unwrap();
        (
            allocation.delivered_to(site.vent).unwrap_or(0),
            allocation.drawn_from(site.feeder).unwrap_or(0),
            allocation.drawn_from(self.main).unwrap_or(0),
        )
    }
}

fn gas(sample: &GasSample) -> Value {
    json!({"cell": sample.cell.map(|cell| [cell.indices.x, cell.indices.y]),
        "pressure_kpa": sample.pressure_kpa, "oxygen_raw": sample.contents.raw_amount("Oxygen"),
        "nitrogen_raw": sample.contents.raw_amount("Nitrogen"), "energy_raw": sample.energy_quanta})
}

fn total(samples: &[GasSample]) -> [u64; 3] {
    samples
        .iter()
        .fold([0; 3], |[oxygen, nitrogen, energy], sample| {
            [
                oxygen + sample.contents.raw_amount("Oxygen"),
                nitrogen + sample.contents.raw_amount("Nitrogen"),
                energy + sample.energy_quanta,
            ]
        })
}

fn await_contact(
    engineer: &mut Engineer<'_>,
    start: u32,
) -> (EntityUid, NetEntity, Tick, DamageAmount) {
    while engineer.tick() < start + FORECAST + WARNING + FLIGHT {
        if let Flight::Hit {
            fragment,
            network_id,
            tick,
            damage,
        } = engineer.hits()
        {
            return (fragment, network_id, tick, damage);
        }
        engineer.server.step(1);
    }
    panic!("no D-21 physics contact: {:?}", engineer.hits());
}

fn replay(server: &mut TestServer) -> (Engineer<'_>, Site) {
    let mut engineer = Engineer::enter(server);
    let site = engineer.site();
    let start = engineer
        .server
        .runtime()
        .rounds()
        .round_started_at()
        .unwrap()
        .0;
    let [room, buffer, _] = site.cells;
    let authored = layout();
    assert_eq!(engineer.position(), center(tile(&authored["spawn"])));
    let teleports = engineer
        .world()
        .get::<Transform>(engineer.actor)
        .unwrap()
        .teleport_count();
    let sealed = engineer.pressure(site);
    let old_pane = engineer.net(site.pane);
    assert!(owns_edge_seal(engineer.world(), site.pane, room, buffer));
    assert!(sealed[0].pressure_kpa - sealed[1].pressure_kpa < 75.0);
    engineer.observe(
        "sealed_before_event",
        site.frame,
        json!({"pane": old_pane, "gas": sealed.each_ref().map(gas)}),
    );

    let glass = center(tile(&authored["glass"]));
    engineer.walk_axis(glass.x, true);
    engineer.walk_axis(glass.y, false);
    engineer.use_on(site.glass);
    assert_eq!(
        active_hand_item(engineer.world(), engineer.actor),
        Ok(Some(site.glass))
    );
    let approach = center(tile(&authored["approach"]));
    engineer.walk_axis(approach.y, false);
    engineer.walk_axis(approach.x, true);
    assert_eq!(
        engineer
            .world()
            .get::<Transform>(engineer.actor)
            .unwrap()
            .teleport_count(),
        teleports
    );
    assert!(engineer.tick() < start + FORECAST);
    assert_eq!(engineer.pressure(site), sealed);

    let (fragment, fragment_net, hit, damage) = await_contact(&mut engineer, start);
    assert_eq!(damage.raw(), 2000);
    let warning = engineer
        .world()
        .resource::<Site>()
        .unwrap()
        .warning_tick
        .unwrap();
    assert_eq!(warning.0, start + FORECAST);
    assert!(hit.0 > warning.0 + WARNING && hit.0 < warning.0 + WARNING + FLIGHT);
    for _ in 0..4 {
        if !engineer.world().exists(site.pane)
            && is_open_internal_edge(engineer.world(), room, buffer)
        {
            break;
        }
        engineer.server.step(1);
    }
    assert!(!engineer.world().exists(site.pane));
    assert!(!engineer.world().exists(fragment));
    assert_eq!(
        frame_cells(engineer.world(), site.frame),
        Some([room, buffer])
    );
    assert!(is_open_internal_edge(engineer.world(), room, buffer));
    engineer.observe(
        "scheduled_physics_contact",
        site.frame,
        json!({"forecast": warning.0, "contact": hit.0, "fragment": fragment_net.to_string(),
            "old_pane": old_pane, "damage_raw": damage.raw(), "pane_retired": true}),
    );
    engineer.server.step(4);
    let breached = engineer.pressure(site);
    assert!(breached[0].pressure_kpa < sealed[0].pressure_kpa);
    assert!(breached[1].pressure_kpa > sealed[1].pressure_kpa);
    assert_eq!(total(&breached), total(&sealed));
    engineer.observe(
        "compartment_lost_pressure",
        site.frame,
        json!({"gas": breached.each_ref().map(gas)}),
    );

    engineer.use_on(site.frame);
    let stale = engineer
        .world()
        .get::<DoAfterProgress>(engineer.actor)
        .unwrap()
        .id;
    engineer.send("Drop", ButtonState::Down, None);
    engineer.use_on(site.glass);
    engineer.server.step(31);
    let progress = engineer
        .world()
        .get::<DoAfterProgress>(engineer.actor)
        .unwrap();
    assert_eq!(progress.id, stale);
    assert!(matches!(
        progress.outcome,
        Some((_, DoAfterOutcome::Interrupted(_)))
    ));
    assert_eq!(engineer.glass(site), 2);
    assert!(is_open_internal_edge(engineer.world(), room, buffer));
    engineer.observe(
        "interrupted_repair_preserves_material",
        site.frame,
        json!({"glass": 2}),
    );

    engineer.use_on(site.frame);
    engineer.server.step(31);
    let repair = engineer
        .world()
        .get::<DoAfterProgress>(engineer.actor)
        .unwrap();
    assert!(matches!(
        repair.outcome,
        Some((_, DoAfterOutcome::Completed))
    ));
    let repaired_action = repair.id;
    let pane = entities_on_tile(engineer.world(), site.grid, room.indices)
        .into_iter()
        .find(|&entity| owns_edge_seal(engineer.world(), entity, room, buffer))
        .unwrap();
    assert_ne!(pane, site.pane);
    assert_eq!(engineer.glass(site), 1);
    assert!(!is_open_internal_edge(engineer.world(), room, buffer));
    engineer.use_on(site.frame);
    engineer.server.step(31);
    assert_eq!(
        engineer
            .world()
            .get::<DoAfterProgress>(engineer.actor)
            .unwrap()
            .id,
        repaired_action
    );
    assert_eq!(engineer.glass(site), 1);
    assert!(owns_edge_seal(engineer.world(), pane, room, buffer));
    engineer.observe(
        "same_edge_repair_committed_once",
        site.frame,
        json!({"old_pane": old_pane, "new_pane": engineer.net(pane), "glass": 1}),
    );

    let prior = engineer.pressure(site);
    engineer.send("Drop", ButtonState::Down, None);
    assert_eq!(active_hand_item(engineer.world(), engineer.actor), Ok(None));
    engineer.use_on(site.vent);
    assert!(
        engineer
            .world()
            .get::<ReturnVent>(site.vent)
            .unwrap()
            .enabled()
    );
    let mut first = engineer.pressure(site);
    for _ in 0..3 {
        if first[0] != prior[0] {
            break;
        }
        engineer.server.step(1);
        first = engineer.pressure(site);
    }
    assert!(first[0].pressure_kpa > prior[0].pressure_kpa);
    assert_eq!(first[1], prior[1]);
    let at = |samples: &[GasSample; 3], index: usize| total(&samples[index..index + 1]);
    for index in 0..3 {
        assert_eq!(
            at(&first, 0)[index] - at(&prior, 0)[index],
            at(&prior, 2)[index] - at(&first, 2)[index],
        );
    }
    assert_eq!(
        last_balance(engineer.world()).unwrap().tick.0,
        engineer.tick()
    );
    engineer.observe(
        "first_distribution_commit",
        site.vent,
        json!({"before": prior.each_ref().map(gas), "after": first.each_ref().map(gas)}),
    );
    for _ in 0..45 {
        if engineer.pressure(site)[0].pressure_kpa >= sealed[0].pressure_kpa {
            break;
        }
        engineer.server.step(1);
    }
    let restored = engineer.pressure(site);
    let power = engineer.power(site);
    assert_eq!([power.0, power.1], [2, 2]);
    assert!(power.2 > 0);
    assert!(restored[0].pressure_kpa >= sealed[0].pressure_kpa);
    assert!(restored[2].pressure_kpa < prior[2].pressure_kpa);
    assert_eq!(restored[1], prior[1]);
    assert_ne!(total(&restored[..1]), total(&prior[..1]));
    assert_eq!(total(&restored), total(&prior));
    assert_eq!(
        last_balance(engineer.world()).unwrap().tick.0,
        engineer.tick()
    );
    assert!(last_error(engineer.world()).is_none());
    assert!(owns_edge_seal(engineer.world(), pane, room, buffer));
    engineer.observe("powered_distribution_restores_same_cell", site.vent,
        json!({"before": prior.each_ref().map(gas), "after": restored.each_ref().map(gas), "power": power}));

    engineer.action(
        "cut_local_feeder_control",
        json!({"feeder": engineer.net(site.feeder)}),
    );
    engineer
        .server
        .runtime_mut()
        .world_mut()
        .get_mut::<FixedPowerSource>(site.feeder)
        .unwrap()
        .available = 0;
    engineer.server.step(2);
    assert_eq!(engineer.pressure(site), restored);
    let power = engineer.power(site);
    assert_eq!([power.0, power.1], [0, 0]);
    assert!(power.2 > 0);
    engineer.observe(
        "local_power_loss_preserves_inventories",
        site.vent,
        json!({"power": power}),
    );
    (engineer, site)
}

#[cfg(test)]
pub(crate) fn unmatched_meteor_expires_without_opening_the_pane(server: &mut TestServer) {
    use crucible_physics::ecs::Fixtures;
    use crucible_power_grid::breach_site::IMPACT;

    let mut engineer = Engineer::enter(server);
    let site = engineer.site();
    let world = engineer.server.runtime_mut().world_mut();
    let fixtures = world.get_mut::<Fixtures>(site.pane).unwrap();
    let before = fixtures.fixtures.len();
    fixtures.fixtures.retain(|(id, _)| id.as_str() != IMPACT);
    assert_eq!(fixtures.fixtures.len() + 1, before);
    world.dirty::<Fixtures>(site.pane);
    let sealed = engineer.pressure(site);
    let start = engineer
        .server
        .runtime()
        .rounds()
        .round_started_at()
        .unwrap()
        .0;
    while engineer.tick() <= start + FORECAST + WARNING + FLIGHT {
        engineer.server.step(1);
    }
    assert!(matches!(engineer.hits(), Flight::Miss));
    assert_eq!(
        engineer.world().resource::<Site>().unwrap().warning_tick,
        Some(Tick(start + FORECAST))
    );
    assert!(owns_edge_seal(
        engineer.world(),
        site.pane,
        site.cells[0],
        site.cells[1]
    ));
    assert_eq!(engineer.pressure(site), sealed);
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    witness: impl FnOnce(&World) -> MapWitness,
) {
    let (engineer, site) = replay(server);
    let Some(root) = root else { return };
    let world = engineer.world();
    let map = witness(world);
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": SEED.to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "round": site.round.to_string(),
        "map_sha256": map.sha256, "map_version": map.version,
        "map_entities": map.entities,
        "grid": engineer.net(site.grid), "room": "engineering",
        "participants": [{"id": engineer.net(engineer.actor), "name": "d21-engineer", "role": ROLE}],
        "first_action_tick": engineer.actions.first().unwrap()["tick"],
        "last_action_tick": engineer.actions.last().unwrap()["tick"],
        "first_tick": engineer.observations.first().unwrap()["tick"],
        "observed_tick": engineer.observations.last().unwrap()["tick"],
        "conditions": [
            "The opt-in preset prepared its authored pressure site on the pinned Grand map before admission.",
            "The Chief Engineer started at the original spawn and used ordinary bound movement and actions.",
            "A matching physical contact damaged the pane. The standard solver and held-glass repair owned the edge.",
            "The configured distribution vent restored the same cell from its finite mounted supply.",
            "The test operator removed the dedicated feeder grant for the negative power control."
        ],
    });
    write(root, "config.json", [config]);
    write(root, "actions.jsonl", engineer.actions);
    write(root, "observations.jsonl", engineer.observations);
}

fn write(root: &Path, name: &str, records: impl IntoIterator<Item = Value>) {
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap();
    for record in records {
        writeln!(out, "{record}").unwrap();
    }
}

fn tile(value: &Value) -> Vector2i {
    let coord =
        |i: usize| i32::try_from(value[i].as_i64().expect("authored D-21 coordinate")).unwrap();
    Vector2i::new(coord(0), coord(1))
}

fn center(tile: Vector2i) -> Vec2 {
    Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5)
}

fn layout() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../tools/station-grand/breach-recovery/site.json"
    ))
    .expect("authored D-21 scenario layout")
}
