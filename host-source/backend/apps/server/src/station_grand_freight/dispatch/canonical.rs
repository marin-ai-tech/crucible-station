use std::{collections::BTreeMap, fs, io::Write, path::Path};

use crucible_access::AccessDoor;
use crucible_interaction::active_hand_item;
use crucible_loop::SimTime;
use crucible_map::MapGrid;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::steel_credit;
use super::*;

const CASE: &str = "G-41";
pub(crate) const SEED: u64 = 41_001;
const MAP: &str = "content/station/maps/grand.yml";
const ASSETS: &[(&str, &str)] = &[
    (
        "grand-freight-carrier.yml",
        "content/station/maps/grand-freight-carrier.yml",
    ),
    (
        "grand-freight-trading-station.yml",
        "content/station/maps/grand-freight-trading-station.yml",
    ),
    (
        "grand-cargo-freight.yml",
        "content/station/prototypes/grand-cargo-freight.yml",
    ),
];

struct Case<'server> {
    server: &'server mut TestServer,
    tech: usize,
    qm: usize,
    map: EntityUid,
    round: u32,
    sequence: u32,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

impl<'server> Case<'server> {
    fn start(server: &'server mut TestServer) -> Self {
        let tech = server.join_lobby("freight-technician").unwrap();
        let qm = server.join_lobby("freight-quartermaster").unwrap();
        for (seat, role) in [(tech, "CargoTechnician"), (qm, "Quartermaster")] {
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        let round = server.runtime().rounds().round();
        let map = server
            .runtime()
            .world()
            .query::<DispatchDesk>()
            .into_snapshot()[0];
        Self {
            server,
            tech,
            qm,
            map,
            round,
            sequence: 0,
            actions: Vec::new(),
            observations: Vec::new(),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn actor(&self, seat: usize) -> EntityUid {
        self.server.session(seat).unwrap().entity().unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn point(&self, entity: EntityUid) -> Vec2 {
        self.world()
            .get::<Transform>(entity)
            .unwrap()
            .world_position()
    }

    fn balance(&self) -> u32 {
        current_office(self.world(), self.map).unwrap().balance
    }

    fn send(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        age: u32,
    ) -> u32 {
        let current = self.server.tick().0;
        let source = if age == 0 {
            current + 1
        } else {
            current.checked_sub(age).unwrap()
        };
        let session = self.server.session(seat).unwrap();
        let actor = self.net(session.entity().unwrap());
        let connection = session.connection().0;
        let generation = session.control_generation();
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(source),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.and_then(|uid| self.world().net_entity(uid)),
            }),
        };
        assert_eq!(
            self.server.send_bound_input(seat, input),
            InputReceipt::Queued
        );
        self.actions.push(json!({
            "case": CASE, "round": self.round.to_string(), "tick": current + 1,
            "operation": "bound_input", "parameters": {
                "function": function, "state": if state == ButtonState::Down { "down" } else { "up" },
                "actor": actor, "target": target.map(|uid| self.net(uid)),
                "sequence": self.sequence, "client_tick": source,
                "connection": connection, "generation": generation,
            }
        }));
        self.sequence
    }

    fn press(&mut self, seat: usize, function: &str, target: Option<EntityUid>, age: u32) -> u32 {
        let sequence = self.send(seat, function, ButtonState::Down, target, age);
        self.server.step(1);
        sequence
    }

    fn walk(&mut self, seat: usize, horizontal: bool, goal: f32) {
        let coordinate = |case: &Self| {
            let pos = case.point(case.actor(seat));
            if horizontal { pos.x } else { pos.y }
        };
        let start = coordinate(self);
        let positive = goal > start;
        let movement = match (horizontal, positive) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.send(seat, movement, ButtonState::Down, None, 0);
        for _ in 0..200 {
            self.server.step(1);
            let value = coordinate(self);
            if (positive && value >= goal) || (!positive && value <= goal) {
                break;
            }
        }
        self.send(seat, movement, ButtonState::Up, None, 0);
        self.server.step(2);
        assert!(
            (coordinate(self) - goal).abs() < 0.48,
            "freight waypoint {goal:?} at {:?}",
            self.point(self.actor(seat))
        );
    }

    fn observe(
        &mut self,
        id: &str,
        result: &str,
        actor: EntityUid,
        target: EntityUid,
        details: Value,
    ) {
        self.observations.push(json!({
            "case": CASE, "round": self.round.to_string(), "tick": self.server.tick().0,
            "id": id, "actor": self.net(actor), "target": self.net(target),
            "expected": result, "actual": result, "details": details,
        }));
    }
}

fn write_rows(root: &Path, file: &str, rows: &[Value]) {
    let mut output = fs::File::create_new(root.join(file)).unwrap();
    for row in rows {
        writeln!(output, "{row}").unwrap();
    }
}

fn hash(path: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> (String, String),
) {
    let map_hash = hash(&root.join("grand.yml"));
    let sources: Vec<_> = ASSETS
        .iter()
        .map(|&(name, source)| {
            let sha256 = hash(&root.join(name));
            json!({"name": name, "source": source, "sha256": sha256})
        })
        .collect();

    let mut case = Case::start(server);
    let (loaded_hash, version) = verify_map(case.world());
    assert_eq!(map_hash, loaded_hash);
    assert_eq!(version, format!("grand@{}", &map_hash[..12]));
    let first_tick = case.server.tick().0;
    let tech = case.actor(case.tech);
    let qm = case.actor(case.qm);
    let tech_spawn = case.point(tech);
    let qm_spawn = case.point(qm);
    assert_eq!(tech_spawn, Vec2::new(14.5, 55.5));
    assert_eq!(qm_spawn, Vec2::new(14.5, 56.5));
    let grid = current_office(case.world(), case.map).unwrap().grid;
    let fixture = |prototype, position| {
        case.world()
            .entities()
            .into_iter()
            .find(|&uid| {
                case.world()
                    .entity_meta(uid)
                    .and_then(|meta| meta.prototype())
                    == Some(prototype)
                    && case.world().get::<Transform>(uid).is_some_and(|pose| {
                        pose.parent() == Some(grid) && pose.world_position() == position
                    })
            })
            .unwrap()
    };
    let steel = fixture("SheetSteel10", Vec2::new(16.5, 58.5));
    let hatch = fixture("CrucibleGrandCargoFreightHatch", Vec2::new(8.5, 58.5));
    let desk = case.world().get::<DispatchDesk>(case.map).unwrap();
    let (console, pallet) = (desk.console, desk.pallet);
    let route = grand_freight_route(case.world(), case.map).unwrap();
    for (digest, (asset, _)) in route.source_digests.into_iter().zip(ASSETS) {
        let digest = digest.expect("authored freight map has a source digest");
        assert_eq!(
            format!("{:x}", sha2::digest::Output::<Sha256>::from(digest)),
            hash(&root.join(asset))
        );
    }
    let carrier = route.transport.grid();
    assert_ne!(carrier, grid);
    assert_ne!(carrier, route.trading_grid);
    assert_ne!(route.trading_grid, grid);
    for deck in [grid, carrier, route.trading_grid] {
        assert_eq!(
            case.world().get::<Transform>(deck).unwrap().map_uid(),
            Some(case.map)
        );
    }
    let identity = case.world().get::<Item>(steel).unwrap().identity();
    let steel_net = case.net(steel);
    let units = case.world().get::<Stack>(steel).unwrap().count();
    assert_eq!(units, 10);
    let before = case.balance();
    let participant = |seat, actor| {
        json!({
            "id":case.net(actor), "role":crucible_roles::round_role(case.world(),actor).unwrap(),
            "session":case.server.user(seat).as_str(),
        })
    };
    let roles = [participant(case.tech, tech), participant(case.qm, qm)];
    assert_eq!(roles[0]["role"], "CargoTechnician");
    assert_eq!(roles[1]["role"], "Quartermaster");
    case.observe("authored_cargo_spawns", "distinct_roles_and_grids", tech, steel, json!({
        "tech":case.net(tech), "quartermaster":case.net(qm), "tech_spawn":[tech_spawn.x,tech_spawn.y],
        "qm_spawn":[qm_spawn.x,qm_spawn.y], "grand_grid":case.net(grid), "carrier":case.net(carrier),
        "trading_grid":case.net(route.trading_grid), "item":steel_net, "identity":identity, "units":units,
    }));

    case.walk(case.tech, false, 58.3);
    case.walk(case.tech, true, 15.28);
    let pickup = case.press(case.tech, "Use", Some(steel), 0);
    assert_eq!(active_hand_item(case.world(), tech), Ok(Some(steel)));
    case.walk(case.tech, true, 9.75);
    let open = case.press(case.tech, "Use", Some(hatch), 0);
    assert!(case.world().get::<AccessDoor>(hatch).unwrap().is_open());
    case.walk(case.tech, true, 6.75);
    let drop = case.press(case.tech, "Drop", None, 0);
    let pose = case.world().get::<Transform>(steel).unwrap();
    assert_eq!(pose.parent(), Some(grid));
    assert_eq!(MapGrid::tile_indices(pose.local_position()), PALLET_CELL);
    assert_eq!(item_location(case.world(), steel), None);
    case.observe("authored_stack_reaches_pallet", "same_loose_stack", tech, pallet, json!({
        "item":steel_net,"identity":identity,"units":units,"pallet":case.net(pallet),"hatch":case.net(hatch),
        "pickup_sequence":pickup,"hatch_sequence":open,"drop_sequence":drop,
        "cell":[PALLET_CELL.x,PALLET_CELL.y],"balance":case.balance(),
    }));

    case.walk(case.tech, true, 9.5);
    let use_request = |actor| InteractionRequest {
        actor,
        target: console,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    assert!(check_reach(case.world(), use_request(tech)).is_ok());
    let denied_role = case.press(case.tech, "Use", Some(console), 0);
    assert!(
        transport_state(case.world(), route.transport)
            .unwrap()
            .active_flight
            .is_none()
    );
    case.walk(case.qm, true, 11.65);
    case.walk(case.qm, false, 58.55);
    assert!(check_reach(case.world(), use_request(qm)).is_ok());
    assert!(check_worn_access(case.world(), qm, console));
    let denied_age = case.press(case.qm, "Use", Some(console), CONTROL_AGE + 1);
    assert!(
        transport_state(case.world(), route.transport)
            .unwrap()
            .active_flight
            .is_none()
    );
    assert_eq!(case.balance(), before);
    assert_eq!(item_location(case.world(), steel), None);
    case.observe("invalid_dispatch_leaves_cargo_and_balance", "wrong_role_and_stale_input_denied", qm, console, json!({
        "item":steel_net,"console":case.net(console),"role_sequence":denied_role,"stale_sequence":denied_age,
        "balance":case.balance(),"active_flight":false,
    }));

    let start_position = case.point(carrier);
    let launch = case.press(case.qm, "Use", Some(console), 0);
    let flight = transport_state(case.world(), route.transport)
        .unwrap()
        .active_flight
        .unwrap();
    assert_eq!(flight.started_at, case.server.tick());
    assert_eq!(flight.destination, route.arrival);
    let flight_id = format!("{:?}", flight.id);
    assert!(
        matches!(item_location(case.world(), steel), Some(ItemLocation::Storage(place)) if place.owner == route.carrier_hold)
    );
    let hold_revision = case.world().get::<Item>(steel).unwrap().location_revision();
    let repeat_launch = case.press(case.qm, "Use", Some(console), 0);
    assert_eq!(
        transport_state(case.world(), route.transport)
            .unwrap()
            .active_flight,
        Some(flight)
    );
    assert_eq!(case.balance(), before);
    case.observe("quartermaster_launches_once", "one_bound_flight", qm, console, json!({
        "item":steel_net,"identity":identity,"units":units,"flight":flight_id,"console":case.net(console),
        "launch_sequence":launch,"repeat_sequence":repeat_launch,"hold":case.net(route.carrier_hold),
        "launch_tick":flight.started_at.0,"due_tick":flight.due_at.0,"balance":case.balance(),
        "hold_revision":hold_revision,"start":[start_position.x,start_position.y],
    }));

    case.server
        .step(flight.due_at.0.checked_sub(case.server.tick().0).unwrap());
    let result = transport_state(case.world(), route.transport)
        .unwrap()
        .last_result
        .unwrap();
    assert_eq!(result.flight, flight);
    assert_eq!(result.outcome, FlightOutcome::Arrived);
    let arrived = case.point(carrier);
    assert_ne!(arrived, start_position);
    assert_eq!(arrived, case.point(route.arrival));
    assert_eq!(result.resolved_at, case.server.tick());
    assert_eq!(case.balance(), before);
    assert!(
        matches!(item_location(case.world(), steel), Some(ItemLocation::Storage(place)) if place.owner == route.carrier_hold)
    );
    case.observe("checked_arrival_precedes_payment", "same_carrier_arrived", qm, carrier, json!({
        "flight":flight_id,"carrier":case.net(carrier),"item":steel_net,"hold":case.net(route.carrier_hold),
        "trading_grid":case.net(route.trading_grid),"position":[arrived.x,arrived.y],
        "resolved_tick":result.resolved_at.0,"balance":case.balance(),
    }));

    case.server.step(1);
    let credited = case.balance();
    let proof_tick = case.server.tick().0;
    let credit = steel_credit(units).unwrap();
    assert_eq!(credited, before + credit);
    let repeat_sale = case.press(case.qm, "Use", Some(console), 0);
    case.server.step(16);
    assert_eq!(case.balance(), credited);
    assert_eq!(case.net(steel), steel_net);
    assert_eq!(
        case.world().get::<Item>(steel).unwrap().identity(),
        identity
    );
    let receiver_revision = case.world().get::<Item>(steel).unwrap().location_revision();
    assert!(receiver_revision > hold_revision);
    assert_eq!(case.world().get::<Stack>(steel).unwrap().count(), units);
    assert_eq!(
        case.world().get::<Transform>(steel).unwrap().parent(),
        Some(route.receiving_store)
    );
    assert_eq!(
        case.world()
            .get::<Transform>(route.receiving_store)
            .unwrap()
            .parent(),
        Some(route.trading_grid)
    );
    assert!(
        matches!(item_location(case.world(), steel), Some(ItemLocation::Storage(place)) if place.owner == route.receiving_store)
    );
    assert!(
        case.world()
            .get::<StorageContainer>(route.carrier_hold)
            .unwrap()
            .grid()
            .get(steel)
            .is_none()
    );
    assert_eq!(
        case.world()
            .get::<StorageContainer>(route.receiving_store)
            .unwrap()
            .grid()
            .items()
            .count(),
        1
    );
    assert_eq!(
        transport_state(case.world(), route.transport)
            .unwrap()
            .last_result,
        Some(result)
    );
    case.observe("same_stack_delivered_for_one_credit", "physical_receiver_single_credit", qm, route.receiving_store, json!({
        "flight":flight_id,"item":steel_net,"identity":identity,"units":units,"receiver_revision":receiver_revision,
        "receiver":case.net(route.receiving_store),"trading_grid":case.net(route.trading_grid),"delivery_tick":proof_tick,
        "credit":credit,"balance_before":before,"balance_after":credited,"balance_repeated":case.balance(),"repeat_sequence":repeat_sale,
    }));

    write_rows(root, "actions.jsonl", &case.actions);
    write_rows(root, "observations.jsonl", &case.observations);
    write_rows(
        root,
        "config.json",
        &[json!({
            "case":CASE,"round":case.round.to_string(),"preset":PRESET,"seed":SEED.to_string(),
            "tick_rate":case.world().resource::<SimTime>().unwrap().tick_rate(),"map_source":MAP,
            "map_sha256":map_hash,"map_version":version,"freight_sources":sources,"participants":roles,
            "first_tick":first_tick,"observed_tick":case.server.tick().0,
            "conditions":["server evidence candidate with two virtual clients; stock UI verification is separate",
                "ordinary authored spawns, bound movement and interaction, original authored steel",
                "native carrier and receiver presentation remains unverified"],
        })],
    );
}
