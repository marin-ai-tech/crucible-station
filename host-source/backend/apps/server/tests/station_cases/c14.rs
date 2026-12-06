//! Installing a new HV to MV branch with regular bound input on Grand.

use super::grand_power_inputs::{evidence_file, net, position, walk_to};
use std::{collections::BTreeMap, fs::File, io::Write, path::Path};

use super::map_witness::MapWitness;
use crucible_access::check_worn_access;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, active_hand_item};
use crucible_items::{Stack, equipment_location, equipped_item, move_to_slot};
use crucible_light::{ExternalLightPower, LightState};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{
    MapGrid, Transform, Vec2, anchor, anchored_entities, get_tile, place, set_local_position,
    set_parent_with,
};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_RIGHT};
use crucible_players::RolePriority;
use crucible_power_grid::{
    FixedPowerSource, PowerCable, PowerGridState, PowerRelay, VoltageLayer, VoltageStep,
};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

const CASE: &str = "C-14";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4114;
const ROLES: [&str; 2] = ["ChiefEngineer", "Passenger"];
const ENGINEER: usize = 0;
const PASSENGER: usize = 1;
const FEEDER: Vec2 = Vec2::new(16.5, 26.5);
const SITE: Vec2 = Vec2::new(17.5, 26.5);
const LOAD: Vec2 = Vec2::new(18.5, 26.5);
const HV_COIL: &str = "CrucibleHvCableCoil";
const MV_COIL: &str = "CrucibleMvCableCoil";
const SUBSTATION_KIT: &str = "CrucibleSubstationKit";
const HV_OUTPUT: &str = "CrucibleBuiltHvCable";
const MV_OUTPUT: &str = "CrucibleBuiltMvCable";
const SUBSTATION_OUTPUT: &str = "CrucibleBuiltSubstation";

struct Branch {
    grid: EntityUid,
    feeder: EntityUid,
    load: EntityUid,
    main: EntityUid,
    sentinel: EntityUid,
    hv: EntityUid,
    duplicate: EntityUid,
    mv: EntityUid,
    substation: EntityUid,
    coils: [EntityUid; 2],
    kit: EntityUid,
    passenger_coil: EntityUid,
}

#[derive(Debug, PartialEq, Eq)]
struct Reading {
    topology: u64,
    feeder: u64,
    main: u64,
    load: u64,
    lit: bool,
    sentinel: bool,
}

impl Reading {
    fn details(&self) -> Value {
        json!({
            "topology_revision": self.topology, "local_hv_source_drawn": self.feeder,
            "grand_source_drawn": self.main, "new_mv_load_delivered": self.load,
            "new_lamp_on": self.lit, "mapped_witness_lamp_on": self.sentinel,
        })
    }

    fn isolated(&self, grand_draw: u64) {
        assert_eq!(self.feeder, 0);
        assert_eq!(self.load, 0);
        assert!(!self.lit);
        assert!(self.sentinel);
        assert_eq!(self.main, grand_draw);
    }
}

impl Branch {
    fn place(server: &mut TestServer, grid: EntityUid) -> Self {
        let world = server.runtime().world();
        let [main] = world
            .query::<FixedPowerSource>()
            .into_snapshot()
            .try_into()
            .expect("one original trunk source");
        let sentinel = world
            .query::<(ExternalLightPower, Transform)>()
            .into_snapshot()
            .into_iter()
            .find(|&uid| position(world, uid) == FEEDER)
            .expect("the lamp of the original branch");
        assert!(world.get::<LightState>(sentinel).unwrap().enabled());
        for point in [FEEDER, SITE, LOAD] {
            let cell = MapGrid::tile_indices(point);
            assert!(!get_tile(world, grid, cell).unwrap().is_empty());
            assert!(anchored_entities(world, grid, cell).into_iter().all(|id| {
                !world.has::<PowerRelay>(id)
                    && world
                        .get::<PowerCable>(id)
                        .is_none_or(|cable| cable.layer == VoltageLayer::Low)
            }));
        }
        let mut spawn = |name, at, anchored| {
            let entity = server.runtime_mut().spawn(name).unwrap();
            let world = server.runtime_mut().world_mut();
            if world.has::<Transform>(entity) {
                set_parent_with(world, entity, grid, at, 0.0).unwrap();
            } else {
                place(world, entity, Some(grid), at, 0.0).unwrap();
            }
            if anchored {
                anchor(world, entity).unwrap();
            }
            entity
        };
        Self {
            grid,
            feeder: spawn("GrandGridBuildFeeder", FEEDER, true),
            load: spawn("GrandGridBuildLamp", LOAD, true),
            hv: spawn("CrucibleHvConstructionSite", SITE, true),
            duplicate: spawn("CrucibleHvConstructionSite", SITE, true),
            mv: spawn("CrucibleMvConstructionSite", SITE, true),
            substation: spawn("CrucibleSubstationConstructionSite", SITE, true),
            coils: [
                spawn(HV_COIL, Vec2::new(15.5, 28.5), false),
                spawn(MV_COIL, Vec2::new(17.5, 27.5), false),
            ],
            kit: spawn(SUBSTATION_KIT, Vec2::new(18.5, 25.5), false),
            passenger_coil: spawn(HV_COIL, Vec2::new(18.5, 26.5), false),
            main,
            sentinel,
        }
    }

    fn read(&self, world: &World) -> Reading {
        let state = world.resource::<PowerGridState>().unwrap();
        assert_eq!(state.tick(), world.current_tick());
        let allocation = state.allocation().unwrap().unwrap();
        Reading {
            topology: state.topology_revision(),
            feeder: allocation.drawn_from(self.feeder).unwrap(),
            main: allocation.drawn_from(self.main).unwrap(),
            load: allocation.delivered_to(self.load).unwrap(),
            lit: world.get::<LightState>(self.load).unwrap().enabled(),
            sentinel: world.get::<LightState>(self.sentinel).unwrap().enabled(),
        }
    }

    fn products(&self, world: &World) -> Vec<EntityUid> {
        anchored_entities(world, self.grid, MapGrid::tile_indices(SITE))
            .into_iter()
            .filter(|&uid| {
                !world.terminating_or_deleted(uid)
                    && (world.has::<PowerCable>(uid) || world.has::<PowerRelay>(uid))
            })
            .collect()
    }

    fn product(&self, world: &World, expected: &str) -> EntityUid {
        let mut found = self.products(world).into_iter().filter(|&uid| {
            world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(expected)
        });
        let result = found
            .next()
            .unwrap_or_else(|| panic!("{expected} is missing"));
        assert!(found.next().is_none());
        assert_eq!(position(world, result), SITE);
        result
    }
}

struct CaseState<'a> {
    server: &'a mut TestServer,
    seats: [usize; 2],
    actors: [EntityUid; 2],
    sequences: [u32; 2],
    actions: File,
    observations: File,
    bounds: Option<(u32, u32)>,
}

impl CaseState<'_> {
    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn record(&mut self, operation: &str, details: Value) {
        writeln!(self.actions, "{}", json!({
            "case": CASE, "tick": self.server.tick().0, "round": self.server.runtime().rounds().round().to_string(),
            "operation": operation, "parameters": details,
        })).unwrap();
    }

    fn observe(&mut self, seat: usize, target: EntityUid, id: &str, result: &str, details: Value) {
        let world = self.world();
        let tick = world.current_tick().0;
        let entry = json!({
            "case": CASE, "id": id, "expected": result, "actual": result, "tick": tick,
            "actor": net(world, self.actors[seat]), "target": net(world, target),
            "round": self.server.runtime().rounds().round().to_string(), "details": details,
        });
        let bounds = self.bounds.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        writeln!(self.observations, "{entry}").unwrap();
    }

    fn command(&mut self, seat: usize, function: &str, target: Option<EntityUid>, bound: bool) {
        self.sequences[seat] += 1;
        let client_tick = Tick(self.server.tick().0 + 1);
        let target = target.map(|uid| self.world().net_entity(uid).unwrap());
        let input = PlayerInput {
            client_tick,
            sub_tick: 0,
            sequence: self.sequences[seat],
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state: ButtonState::Down,
                coordinates: None,
                target,
            }),
        };
        let queued = if bound {
            self.server.send_bound_input(self.seats[seat], input)
        } else {
            self.server.send_input(self.seats[seat], input)
        };
        assert_eq!(queued, InputReceipt::Queued);
        self.record(
            "player_command",
            json!({
                "actor": net(self.world(), self.actors[seat]), "client_tick": client_tick.0,
                "sequence": self.sequences[seat], "function": function, "bound": bound,
                "target": target.map(|uid| uid.to_string()),
            }),
        );
        self.server.step(1);
    }

    fn walk(&mut self, direction: &str, reached: impl Fn(Vec2) -> bool) {
        let actor = self.actors[ENGINEER];
        let before = position(self.world(), actor);
        let [down, up] = walk_to(
            self.server,
            self.seats[ENGINEER],
            actor,
            &mut self.sequences[ENGINEER],
            direction,
            reached,
        );
        let after = position(self.world(), actor);
        self.record(
            "bound_walk",
            json!({
                "actor": net(self.world(), actor), "function": direction,
                "before": [before.x, before.y], "after": [after.x, after.y],
                "down": [down.sequence, down.client_tick], "up": [up.sequence, up.client_tick],
            }),
        );
    }

    fn hand(&self, seat: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actors[seat]).unwrap()
    }

    fn pickup(&mut self, seat: usize, item: EntityUid) {
        assert_eq!(self.hand(seat), None);
        self.command(seat, "Use", Some(item), true);
        assert_eq!(self.hand(seat), Some(item));
    }

    fn quantity(&self, item: EntityUid) -> u32 {
        self.world().get::<Stack>(item).unwrap().count()
    }

    fn progress(&self) -> DoAfterProgress {
        *self
            .world()
            .get::<DoAfterProgress>(self.actors[ENGINEER])
            .unwrap()
    }

    fn start_build(&mut self, site: EntityUid) -> DoAfterProgress {
        self.command(ENGINEER, "Use", Some(site), true);
        let progress = self.progress();
        assert_eq!(progress.request.target, site);
        assert_eq!(progress.outcome, None);
        progress
    }

    fn await_build(&mut self, progress: DoAfterProgress) -> DoAfterOutcome {
        self.server
            .step(progress.deadline.0 - self.server.tick().0 + 1);
        let observed = self.progress();
        assert_eq!(observed.id, progress.id);
        observed.outcome.unwrap().1
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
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
    let round = server.runtime().rounds().round();
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let actors = std::array::from_fn(|index| {
        let seat = seats[index];
        let body = server.session(seat).unwrap().entity().unwrap();
        assert!(
            server
                .runtime()
                .rounds()
                .participants()
                .iter()
                .any(|entry| {
                    &entry.player == server.user(seat)
                        && entry.role == ROLES[index]
                        && entry.entity == Some(body)
                })
        );
        body
    });
    let [engineer, passenger] = actors;
    let world = server.runtime().world();
    assert_eq!(position(world, engineer), Vec2::new(14.5, 28.5));
    let pose = world.get::<Transform>(engineer).unwrap();
    let grid = pose.grid_uid().unwrap();
    let teleports = pose.teleport_count();
    let branch = Branch::place(server, grid);
    let world = server.runtime_mut().world_mut();
    assert_eq!(
        world.get::<Transform>(passenger).unwrap().grid_uid(),
        Some(grid)
    );
    set_local_position(world, passenger, Vec2::new(18.2, 26.0)).unwrap();
    server.step(1);
    let mut case = CaseState {
        server,
        seats,
        actors,
        sequences: [0; 2],
        actions: evidence_file(root, "actions.jsonl"),
        observations: evidence_file(root, "observations.jsonl"),
        bounds: None,
    };
    case.record(
        "ordinary_admission_and_controlled_endpoints",
        json!({
            "roles": ROLES, "passenger_control_position": [18.2, 26.0],
            "feed_and_receiver_at": [[FEEDER.x, FEEDER.y], [LOAD.x, LOAD.y]],
            "prepared_site_at": [SITE.x, SITE.y], "main": net(case.world(), branch.main),
        }),
    );
    assert!(branch.products(case.world()).is_empty());
    let normal = branch.read(case.world());
    normal.isolated(normal.main);
    case.observe(
        ENGINEER,
        branch.load,
        "initial_endpoints_without_built_links",
        "isolated_new_load_mapped_grid_powered",
        normal.details(),
    );

    case.pickup(PASSENGER, branch.passenger_coil);
    assert!(!check_worn_access(case.world(), passenger, branch.hv));
    case.command(PASSENGER, "Use", Some(branch.hv), true);
    assert!(!case.world().has::<DoAfterProgress>(passenger));
    assert_eq!(case.quantity(branch.passenger_coil), 2);
    case.pickup(ENGINEER, branch.coils[0]);
    case.command(ENGINEER, "Use", Some(branch.hv), true);
    assert!(!case.world().has::<DoAfterProgress>(engineer));
    case.walk(MOVE_RIGHT, |p| p.x >= 17.1);
    case.walk(MOVE_DOWN, |p| p.y <= 26.9);
    assert!(check_worn_access(case.world(), engineer, branch.hv));
    case.command(ENGINEER, "Use", Some(branch.hv), false);
    assert!(!case.world().has::<DoAfterProgress>(engineer));
    assert!(branch.products(case.world()).is_empty());
    assert_eq!(case.quantity(branch.coils[0]), 2);
    case.observe(ENGINEER, branch.hv, "untrusted_out_of_reach_and_passenger_refused",
                 "no_output_and_both_coils_preserved", json!({
        "passenger": net(case.world(), passenger), "engineer_coil": case.quantity(branch.coils[0]),
        "passenger_coil": case.quantity(branch.passenger_coil),
    }));

    let interrupted = case.start_build(branch.hv);
    let world = case.server.runtime_mut().world_mut();
    let id = equipped_item(world, engineer, "id").unwrap();
    let worn = equipment_location(world, id).unwrap().clone();
    move_to_slot(world, id, Some(&worn), engineer, "pocket1").unwrap();
    case.record(
        "controlled_credential_loss_during_active_build",
        json!({
            "actor": net(case.world(), engineer), "action": interrupted.id.raw(),
            "credential": net(case.world(), id), "new_slot": "pocket1",
        }),
    );
    assert!(!check_worn_access(case.world(), engineer, branch.hv));
    assert!(matches!(
        case.await_build(interrupted),
        DoAfterOutcome::Interrupted(_)
    ));
    assert_eq!(case.quantity(branch.coils[0]), 2);
    assert!(branch.products(case.world()).is_empty());
    assert_eq!(branch.read(case.world()), normal);
    case.observe(
        ENGINEER,
        branch.hv,
        "credential_change_cancels_construction",
        "no_spend_and_no_hv_output",
        json!({"action": interrupted.id.raw(), "remaining": 2}),
    );
    let world = case.server.runtime_mut().world_mut();
    let carried = equipment_location(world, id).unwrap().clone();
    move_to_slot(world, id, Some(&carried), engineer, "id").unwrap();
    case.record(
        "restore_control_credential",
        json!({"credential": net(case.world(), id), "slot": "id"}),
    );

    let high = case.start_build(branch.hv);
    assert_eq!(case.await_build(high), DoAfterOutcome::Completed);
    let hv = branch.product(case.world(), HV_OUTPUT);
    assert_eq!(
        case.world().get::<PowerCable>(hv).unwrap().layer,
        VoltageLayer::High
    );
    assert_eq!(case.quantity(branch.coils[0]), 1);
    let high_reading = branch.read(case.world());
    high_reading.isolated(normal.main);
    assert!(high_reading.topology > normal.topology);
    case.command(ENGINEER, "Use", Some(branch.duplicate), true);
    assert_eq!(case.progress().id, high.id);
    assert_eq!(case.quantity(branch.coils[0]), 1);
    assert_eq!(branch.products(case.world()), [hv]);
    case.observe(
        ENGINEER,
        hv,
        "bound_hv_construction_and_duplicate_refusal",
        "one_hv_cable_and_one_spent",
        json!({"action": high.id.raw(), "remaining": 1, "allocation": high_reading.details()}),
    );

    case.command(ENGINEER, "Drop", None, true);
    case.pickup(ENGINEER, branch.coils[1]);
    let medium = case.start_build(branch.mv);
    assert_eq!(case.await_build(medium), DoAfterOutcome::Completed);
    let mv = branch.product(case.world(), MV_OUTPUT);
    assert_eq!(
        case.world().get::<PowerCable>(mv).unwrap().layer,
        VoltageLayer::Medium
    );
    assert!(!case.world().exists(branch.coils[1]));
    let medium_reading = branch.read(case.world());
    medium_reading.isolated(normal.main);
    assert!(medium_reading.topology > high_reading.topology);
    case.observe(ENGINEER, mv, "bound_mv_construction_leaves_layers_isolated",
                 "mv_cable_present_without_transfer", json!({
        "action": medium.id.raw(), "mv_coil_consumed": true, "allocation": medium_reading.details(),
    }));

    case.pickup(ENGINEER, branch.kit);
    let substation = case.start_build(branch.substation);
    assert_eq!(case.await_build(substation), DoAfterOutcome::Completed);
    let installed = branch.product(case.world(), SUBSTATION_OUTPUT);
    assert_eq!(
        case.world().get::<PowerRelay>(installed).unwrap().step,
        VoltageStep::HighToMedium
    );
    assert!(!case.world().exists(branch.kit));
    assert_eq!(branch.products(case.world()).len(), 3);
    let commissioned = branch.read(case.world());
    assert_eq!(commissioned.main, normal.main);
    assert!(commissioned.sentinel && commissioned.lit);
    assert_eq!(commissioned.feeder, 2);
    assert_eq!(commissioned.load, 2);
    let relay_transfer = case
        .world()
        .resource::<PowerGridState>()
        .unwrap()
        .allocation()
        .unwrap()
        .unwrap()
        .transferred_by(installed);
    assert_eq!(relay_transfer, Some(2));
    assert_eq!(
        case.world()
            .get::<Transform>(engineer)
            .unwrap()
            .teleport_count(),
        teleports
    );
    assert_eq!(
        case.server.session(seats[ENGINEER]).unwrap().entity(),
        Some(engineer)
    );
    case.observe(ENGINEER, branch.load, "built_substation_powers_new_mv_load", "exact_real_hv_to_mv_delivery",
                 json!({
        "action": substation.id.raw(), "relay": net(case.world(), installed), "relay_transfer": relay_transfer,
        "feeder": net(case.world(), branch.feeder), "hv": net(case.world(), hv), "mv": net(case.world(), mv),
        "teleports_before_and_after": teleports, "allocation": commissioned.details(),
    }));

    let world = case.world();
    let map = verify_map(world);
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    assert_eq!(world.resource::<SimRng>().unwrap().seed(), SEED);
    assert_eq!(case.server.runtime().rounds().round(), round);
    let (first_tick, observed_tick) = case.bounds.unwrap();
    let participants = std::array::from_fn::<_, 2, _>(|index| {
        json!({
            "id": net(world, actors[index]), "name": case.server.user(seats[index]).as_str(), "role": ROLES[index],
        })
    });
    let details = json!({
        "case": CASE, "preset": PRESET, "seed": SEED.to_string(), "round": round.to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(), "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
        "participants": participants, "grid": net(world, branch.grid), "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "Regular admission of the chief engineer and a passenger on Grand.",
            "The operator places isolated end devices, blanks and kits; the middle section is empty.",
            "The player's bound input lays HV and MV and installs the substation through the shared construction transaction.",
            "The operator temporarily removes the current pass to check interruption; the original branch stays under load.",
        ],
    });
    writeln!(evidence_file(root, "config.json"), "{details}").unwrap();
}
