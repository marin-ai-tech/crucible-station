//! A named Grand engineering branch with a normal feed and an isolated portable backup.

use std::{
    collections::BTreeMap,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};

use crucible_ecs::{EntityUid, World};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, active_hand_item};
use crucible_items::Stack;
use crucible_light::{ExternalLightPower, LightState};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{MapGrid, Transform, Vec2, entities_on_tile};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_RIGHT};
use crucible_players::RolePriority;
use crucible_power_grid::{
    FixedPowerSource, MeteredPowerSource, PowerGridState, PowerRelay, metered_source_connected,
};
use crucible_replication::ButtonState;
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::grand_power_inputs::{command, evidence_file, net};
use super::map_witness::MapWitness;

const CASE: &str = "C-18";
pub(crate) const PRESET: &str = "StationGrandPacman";
pub(crate) const SEED: u64 = 4118;
const ROLE: &str = "ChiefEngineer";
const DEMAND: u64 = 2;
const APC: Vec2 = Vec2::new(17.5, 27.5);
const JUNCTION: Vec2 = Vec2::new(17.5, 26.5);
const DOCK: Vec2 = Vec2::new(17.5, 25.5);
const LAMP: Vec2 = Vec2::new(18.5, 26.5);
const SENTINEL: Vec2 = Vec2::new(16.5, 26.5);

fn local_position(world: &World, entity: EntityUid) -> Vec2 {
    world.get::<Transform>(entity).unwrap().local_position()
}

struct Circuit {
    apc: EntityUid,
    transformers: [EntityUid; 2],
    lamp: EntityUid,
    sentinel: EntityUid,
    main: EntityUid,
    portable: EntityUid,
    screwdriver: EntityUid,
    wrench: EntityUid,
    plasma: EntityUid,
}

impl Circuit {
    fn find(world: &World, grid: EntityUid) -> Self {
        let at = |prototype: &str, point, anchored| {
            let at_point: Vec<_> = entities_on_tile(world, grid, MapGrid::tile_indices(point))
                .into_iter()
                .filter(|&uid| {
                    world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype)
                        && world.get::<Transform>(uid).is_some_and(|pose| {
                            pose.local_position() == point && pose.anchored() == anchored
                        })
                })
                .collect();
            let [entity] = at_point.as_slice() else {
                panic!("expected one {prototype} at {point:?}, found {at_point:?}");
            };
            *entity
        };
        let main_sources = world.query::<FixedPowerSource>().into_snapshot();
        let [main] = main_sources.as_slice() else {
            panic!("expected one mapped Grand source");
        };
        let sentinel = world
            .query::<(ExternalLightPower, Transform)>()
            .into_snapshot()
            .into_iter()
            .find(|&uid| {
                world.get::<Transform>(uid).unwrap().grid_uid() == Some(grid)
                    && local_position(world, uid) == SENTINEL
            })
            .expect("mapped engineering witness lamp");

        Self {
            apc: at("PacmanBranchAPC", APC, true),
            transformers: [
                at("PacmanBranchBackupHVRelay", DOCK, true),
                at("PacmanBranchBackupMVRelay", JUNCTION, true),
            ],
            lamp: at("PacmanBranchLamp", LAMP, true),
            sentinel,
            main: *main,
            portable: at("CruciblePortablePlasmaPacman", DOCK, false),
            screwdriver: at("Screwdriver", Vec2::new(15.5, 28.5), false),
            wrench: at("Wrench", Vec2::new(16.5, 25.5), false),
            plasma: at("CruciblePlasmaSheet", Vec2::new(18.5, 25.5), false),
        }
    }

    fn sample(&self, server: &TestServer) -> Sample {
        let world = server.runtime().world();
        let state = world.resource::<PowerGridState>().unwrap();
        assert_eq!(state.tick(), world.current_tick());
        let allocation = state.allocation().unwrap().unwrap();
        let relay = world.get::<PowerRelay>(self.apc).unwrap();
        assert!(relay.intact);
        let reserves = world.get::<MeteredPowerSource>(self.portable).unwrap();
        Sample {
            main: allocation.drawn_from(self.main).unwrap(),
            apc: allocation.transferred_by(self.apc).unwrap_or(0),
            backup: self
                .transformers
                .map(|uid| allocation.transferred_by(uid).unwrap()),
            portable: allocation.drawn_from(self.portable).unwrap_or(0),
            branch: allocation.delivered_to(self.lamp).unwrap(),
            lit: world.get::<LightState>(self.lamp).unwrap().enabled(),
            sentinel: world.get::<LightState>(self.sentinel).unwrap().enabled(),
            closed: relay.closed,
            connected: metered_source_connected(world, self.portable),
            enabled: reserves.enabled(),
            reserve: reserves.reserve(),
        }
    }

    fn identities(&self, world: &World) -> Value {
        json!({
            "apc": net(world, self.apc), "branch_lamp": net(world, self.lamp),
            "mapped_witness_lamp": net(world, self.sentinel), "mapped_source": net(world, self.main),
            "portable_source": net(world, self.portable), "plasma_stack": net(world, self.plasma),
        })
    }
}

struct Sample {
    main: u64,
    apc: u64,
    backup: [u64; 2],
    portable: u64,
    branch: u64,
    lit: bool,
    sentinel: bool,
    closed: bool,
    connected: bool,
    enabled: bool,
    reserve: u64,
}

impl Sample {
    fn expect(&self, closed: bool, main_feed: u64, backup: u64) {
        assert!(
            self.sentinel,
            "mapped engineering witness must stay powered"
        );
        assert_eq!(self.closed, closed);
        assert_eq!(self.apc, main_feed);
        assert_eq!(self.backup, [backup; 2]);
        assert_eq!(self.portable, backup);
        assert_eq!(self.branch, main_feed + backup);
        assert_eq!(self.lit, self.branch > 0);
    }

    fn details(&self) -> Value {
        json!({
            "main_source_draw": self.main, "apc_closed": self.closed,
            "apc_flow": self.apc, "backup_transformer_flows": self.backup,
            "portable_draw": self.portable, "branch_delivery": self.branch,
            "branch_lit": self.lit, "mapped_witness_lit": self.sentinel,
            "portable_connected": self.connected, "portable_enabled": self.enabled,
            "plasma_credits_remaining": self.reserve,
        })
    }
}

struct Run<'a> {
    server: &'a mut TestServer,
    seat: usize,
    actor: EntityUid,
    sequence: u32,
    evidence: Option<Evidence>,
}

impl Run<'_> {
    fn command(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>) {
        let world = self.server.runtime().world();
        let parameters = json!({
            "function": function, "state": match state { ButtonState::Down => "down", ButtonState::Up => "up" },
            "sequence": self.sequence + 1, "client_tick": self.server.tick().0 + 1,
            "target": target.map(|uid| net(world, uid)),
        });
        self.action("bound_input", parameters);
        command(
            self.server,
            self.seat,
            &mut self.sequence,
            function,
            state,
            target,
        );
    }

    fn use_target(&mut self, target: EntityUid) {
        self.command("Use", ButtonState::Down, Some(target));
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.server.runtime().world(), self.actor).unwrap()
    }

    fn pickup(&mut self, target: EntityUid) {
        assert_eq!(self.hand(), None);
        self.use_target(target);
        assert_eq!(self.hand(), Some(target));
    }

    fn drop(&mut self) {
        self.command("Drop", ButtonState::Down, None);
        assert_eq!(self.hand(), None);
    }

    fn walk(&mut self, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.command(direction, ButtonState::Down, None);
        for _ in 0..60 {
            if reached(local_position(self.server.runtime().world(), self.actor)) {
                self.command(direction, ButtonState::Up, None);
                return;
            }
            self.server.step(1);
        }
        panic!("engineer did not reach a service position while moving {direction}");
    }

    fn service(&mut self, apc: EntityUid) {
        self.use_target(apc);
        let action = *self
            .server
            .runtime()
            .world()
            .get::<DoAfterProgress>(self.actor)
            .unwrap();
        assert_eq!(action.request.target, apc);
        assert_eq!(action.outcome, None);
        self.server.step(action.deadline.0 - self.server.tick().0);
        let progress = self
            .server
            .runtime()
            .world()
            .get::<DoAfterProgress>(self.actor)
            .unwrap();
        assert_eq!(progress.id, action.id);
        assert_eq!(
            progress.outcome,
            Some((action.deadline, DoAfterOutcome::Completed))
        );
        self.action(
            "apc_service_completed",
            json!({
                "target": net(self.server.runtime().world(), apc),
                "deadline_tick": action.deadline.0,
            }),
        );
        self.server.step(1);
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        if let Some(evidence) = &mut self.evidence {
            let tick = self.server.tick().0;
            let round = self.server.runtime().rounds().round().to_string();
            evidence.actions.write(
                tick,
                json!({
                    "case": CASE, "operation": operation, "parameters": parameters,
                    "tick": tick, "round": round,
                }),
            );
        }
    }

    fn observe(&mut self, id: &str, expected: &str, target: EntityUid, details: Value) {
        if let Some(evidence) = &mut self.evidence {
            let world = self.server.runtime().world();
            let tick = world.current_tick().0;
            evidence.observations.write(tick, json!({
                "case": CASE, "id": id, "actual": expected, "expected": expected, "tick": tick,
                "round": self.server.runtime().rounds().round().to_string(),
                "actor": net(world, self.actor), "target": net(world, target), "details": details,
            }));
        }
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    witness: impl FnOnce(&World) -> MapWitness,
) {
    let seat = server.join_lobby("pacman-engineer").unwrap();
    let user = server.user(seat).clone();
    crucible_roles::set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([(ROLE.to_owned(), RolePriority::High)]),
    );
    server.set_ready(seat, true);
    server.runtime_mut().rounds_mut().request_start();
    server.step(2);
    let actor = server.session(seat).unwrap().entity().unwrap();
    let evidence = root.map(Evidence::open);
    let mut run = Run {
        server,
        seat,
        actor,
        sequence: 0,
        evidence,
    };
    let round = run.server.runtime().rounds();
    assert_eq!(round.phase(), RoundPhase::InRound);
    assert!(round.participants().iter().any(|entry| {
        &entry.player == run.server.user(seat) && entry.role == ROLE && entry.entity == Some(actor)
    }));
    let world = run.server.runtime().world();
    let transform = world.get::<Transform>(actor).unwrap();
    let grid = transform.grid_uid().unwrap();
    let teleports = transform.teleport_count();
    assert_eq!(transform.local_position(), Vec2::new(14.5, 28.5));
    run.action("admitted", json!({"role": ROLE, "spawn": [14.5, 28.5]}));

    let circuit = Circuit::find(run.server.runtime().world(), grid);
    let identities = circuit.identities(run.server.runtime().world());
    run.action("authored_emergency_branch_verified", identities.clone());
    run.server.step(1);
    let normal = circuit.sample(run.server);
    normal.expect(true, DEMAND, 0);
    assert!(!normal.connected && !normal.enabled);
    assert_eq!(normal.reserve, 0);
    run.observe("normal_branch_feed", "lit", circuit.lamp, normal.details());

    run.pickup(circuit.screwdriver);
    run.walk(MOVE_RIGHT, |p| p.x >= 17.35);
    run.service(circuit.apc);
    run.drop();
    run.service(circuit.apc);
    let outage = circuit.sample(run.server);
    outage.expect(false, 0, 0);
    assert!(outage.main > 0);
    assert_eq!(normal.main, outage.main + DEMAND);
    run.observe("main_apc_isolated", "dark", circuit.apc, outage.details());

    run.walk(MOVE_DOWN, |p| p.y <= 26.4);
    run.pickup(circuit.wrench);
    run.use_target(circuit.portable);
    let attached = circuit.sample(run.server);
    attached.expect(false, 0, 0);
    assert!(attached.connected && !attached.enabled);
    assert_eq!(attached.reserve, 0);
    run.observe(
        "portable_attached",
        "connected-off",
        circuit.portable,
        attached.details(),
    );
    run.drop();

    run.pickup(circuit.plasma);
    assert_eq!(
        run.server
            .runtime()
            .world()
            .get::<Stack>(circuit.plasma)
            .unwrap()
            .count(),
        1
    );
    run.use_target(circuit.portable);
    assert_eq!(
        run.server
            .runtime()
            .world()
            .get::<Stack>(circuit.plasma)
            .unwrap()
            .count(),
        0
    );
    let fueled = circuit.sample(run.server);
    fueled.expect(false, 0, 0);
    assert!(!fueled.enabled);
    assert_eq!(fueled.reserve, 8);
    run.observe(
        "plasma_loaded",
        "reserved-off",
        circuit.portable,
        fueled.details(),
    );
    run.drop();

    run.use_target(circuit.portable);
    // Bound input is dispatched after the power solver in this preset.
    let switch_on_tick = run.server.tick().0;
    let enabling = circuit.sample(run.server);
    enabling.expect(false, 0, 0);
    assert!(enabling.connected && enabling.enabled);
    assert_eq!(enabling.reserve, fueled.reserve);
    assert_eq!(enabling.main, outage.main);
    run.server.step(1);
    let backup_start = circuit.sample(run.server);
    backup_start.expect(false, 0, DEMAND);
    assert!(backup_start.connected && backup_start.enabled);
    assert_eq!(backup_start.main, outage.main);
    assert_eq!(backup_start.reserve + backup_start.portable, fueled.reserve);
    let first_backup_tick = run.server.tick().0;
    run.server.step(1);
    let backup = circuit.sample(run.server);
    backup.expect(false, 0, DEMAND);
    assert!(backup.connected && backup.enabled);
    assert_eq!(backup.main, outage.main);
    assert_eq!(backup.reserve + backup.portable, backup_start.reserve);
    let mut details = backup.details();
    details["switch_on_tick"] = json!(switch_on_tick);
    details["first_backup_tick"] = json!(first_backup_tick);
    details["first_backup_sample"] = backup_start.details();
    run.observe(
        "backup_powers_only_branch",
        "isolated-lit",
        circuit.lamp,
        details,
    );

    run.use_target(circuit.portable);
    let switch_off_tick = run.server.tick().0;
    let last_live_frame = circuit.sample(run.server);
    last_live_frame.expect(false, 0, DEMAND);
    assert!(last_live_frame.connected && !last_live_frame.enabled);
    assert_eq!(
        last_live_frame.reserve + last_live_frame.portable,
        backup.reserve
    );
    assert_eq!(last_live_frame.main, outage.main);
    run.server.step(1);
    let stopped = circuit.sample(run.server);
    stopped.expect(false, 0, 0);
    assert!(stopped.connected && !stopped.enabled);
    assert_eq!(stopped.reserve, last_live_frame.reserve);
    assert_eq!(stopped.main, outage.main);
    let mut details = stopped.details();
    details["switch_off_tick"] = json!(switch_off_tick);
    details["last_live_allocation"] = last_live_frame.details();
    run.observe("backup_switch_off", "dark", circuit.portable, details);

    run.service(circuit.apc);
    let restored = circuit.sample(run.server);
    restored.expect(true, DEMAND, 0);
    assert_eq!(restored.main, normal.main);
    assert_eq!(restored.reserve, stopped.reserve);
    let transform = run
        .server
        .runtime()
        .world()
        .get::<Transform>(actor)
        .unwrap();
    assert_eq!(transform.grid_uid(), Some(grid));
    assert_eq!(transform.teleport_count(), teleports);
    run.observe("main_apc_restored", "lit", circuit.apc, restored.details());

    if let Some(evidence) = run.evidence {
        let map = witness(run.server.runtime().world());
        evidence.finish(run.server, grid, identities, map);
    }
}

struct Journal {
    file: File,
    ticks: Option<(u32, u32)>,
}

impl Journal {
    fn new(root: &Path, name: &str) -> Self {
        Self {
            file: evidence_file(root, name),
            ticks: None,
        }
    }

    fn write(&mut self, tick: u32, entry: Value) {
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(bounds.1 <= tick);
        bounds.1 = tick;
        writeln!(self.file, "{entry}").unwrap();
    }
}

struct Evidence {
    root: PathBuf,
    actions: Journal,
    observations: Journal,
}

impl Evidence {
    fn open(root: &Path) -> Self {
        Self {
            actions: Journal::new(root, "actions.jsonl"),
            observations: Journal::new(root, "observations.jsonl"),
            root: root.to_owned(),
        }
    }

    fn finish(self, server: &TestServer, grid: EntityUid, identities: Value, map: MapWitness) {
        let world = server.runtime().world();
        assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
        let seed = world.resource::<SimRng>().unwrap().seed();
        assert_eq!(seed, SEED);
        let participants: Vec<_> = server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .map(|entry| {
                json!({
                    "id": net(world, entry.entity.expect("admitted body")),
                    "name": entry.player.as_str(), "role": entry.role,
                })
            })
            .collect();
        let (first_action_tick, last_action_tick) = self.actions.ticks.unwrap();
        let (first_tick, observed_tick) = self.observations.ticks.unwrap();
        let backup_sources: Vec<_> = ["grand-pacman-power.yml", "power-generation.yml"]
            .into_iter()
            .map(|name| {
                let bytes = std::fs::read(self.root.join(name)).unwrap();
                json!({
                    "name": name,
                    "source": format!("content/station/prototypes/{name}"),
                    "sha256": format!("{:x}", Sha256::digest(bytes)),
                })
            })
            .collect();
        let config = json!({
            "case": CASE, "preset": PRESET, "seed": seed.to_string(),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
            "round": server.runtime().rounds().round().to_string(),
            "map_source": "content/station/maps/grand.yml",
            "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
            "backup_sources": backup_sources,
            "participants": participants, "grid": net(world, grid), "apparatus": identities,
            "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
            "first_tick": first_tick, "observed_tick": observed_tick,
            "conditions": [
                "ordinary ChiefEngineer admission; test operator starts the seeded Grand round",
                "opt-in authored emergency branch and one real lamp on the engineering deck",
                "normal feed from Grand's mapped main source and existing MV trunk",
                "portable plasma generator starts loose at the socket; player transport is outside scope",
                "ordinary bound panel service isolates the normal feed before backup enable",
                "ordinary bound input for movement, pickup, attachment, plasma fueling, switch and restoration",
            ],
        });
        writeln!(evidence_file(&self.root, "config.json"), "{config}").unwrap();
    }
}
