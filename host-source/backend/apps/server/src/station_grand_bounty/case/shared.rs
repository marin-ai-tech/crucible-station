use std::{collections::BTreeMap, path::Path};

use crucible_ext::SpawnExt;
use crucible_items::{Stack, transfer};
use crucible_map::{Vec2, place};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use crucible_transport::{
    ArrivalDecision, FlightOutcome, TransportError, resolve_flight, transport_state,
};
use serde_json::{Value, json};

use super::INITIAL_BALANCE as BUDGET;
use super::freight::{GrandFreightRoute, grand_freight_route};
use super::*;

pub(crate) use evidence::SEED;

const TECH: usize = 0;
const QM: usize = 1;
const VISITOR: usize = 2;
const ROLES: [&str; 3] = ["CargoTechnician", "Quartermaster", "Passenger"];

struct Shift<'a> {
    server: &'a mut TestServer,
    sequences: [u32; 3],
    trace: Option<evidence::Trace>,
}

impl<'a> Shift<'a> {
    fn start_with(server: &'a mut TestServer, trace: Option<evidence::Trace>) -> Self {
        for (expected, role) in ROLES.into_iter().enumerate() {
            let seat = server.join_lobby(&format!("g42-{role}")).unwrap();
            assert_eq!(seat, expected);
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
        }
        let mut shift = Self {
            server,
            sequences: [0; 3],
            trace,
        };
        shift.start();
        shift
    }

    fn start(&mut self) {
        for seat in 0..ROLES.len() {
            self.server.set_ready(seat, true);
        }
        self.server.runtime_mut().rounds_mut().request_start();
        let start_tick = self.server.tick().0;
        self.server.step(2);
        assert_eq!(
            self.server.runtime().rounds().phase(),
            RoundPhase::InRound,
            "Grand bounty preparation: {:?}",
            crucible_rounds::preset_preparation_error(self.world()),
        );
        for (seat, role) in ROLES.into_iter().enumerate() {
            assert!(
                self.server
                    .runtime()
                    .rounds()
                    .participants()
                    .iter()
                    .any(|entry| {
                        entry.player == *self.server.user(seat)
                            && entry.role == role
                            && entry.entity == Some(self.actor(seat))
                    })
            );
        }
        self.record_at(start_tick, "ready_and_start", json!({"roles": ROLES}));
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

    fn record_at(&mut self, tick: u32, operation: &str, parameters: Value) {
        let round = self.server.runtime().rounds().round().to_string();
        if let Some(trace) = self.trace.as_mut() {
            trace.actions.push(json!({
                "case": evidence::CASE, "round": round, "tick": tick,
                "operation": operation, "parameters": parameters,
            }));
        }
    }

    fn record(&mut self, operation: &str, parameters: Value) {
        self.record_at(self.server.tick().0, operation, parameters);
    }

    fn observe(&mut self, seat: usize, id: &str, result: &str, target: EntityUid, details: Value) {
        if self.trace.is_some() {
            let row = json!({
                "case": evidence::CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": self.server.tick().0, "actor": self.net(self.actor(seat)),
                "target": self.net(target), "id": id, "expected": result, "actual": result,
                "details": details,
            });
            if let Some(trace) = &mut self.trace {
                trace.observations.push(row);
            }
        }
    }

    fn shipment(&self, dispatch: GrandBountyDispatch) -> Value {
        let checkout = dispatch.checkout;
        json!({
            "contract": dispatch.contract, "map": self.net(dispatch.map),
            "flight": format!("{:?}", dispatch.flight.id),
            "crate": self.net(checkout.packing_crate), "crate_identity": dispatch.crate_identity,
            "cargo_revision": dispatch.cargo_revision,
            "manifest": self.net(checkout.manifest), "manifest_identity": checkout.manifest_identity,
            "manifest_revision": checkout.packed_revision,
            "payload": dispatch.payload.map(|good| json!({
                "entity": self.net(good.entity), "identity": good.identity,
                "revision": good.packed_revision, "quantity": good.quantity,
            })),
        })
    }

    fn site(&self) -> Site {
        let maps = self.world().query::<Docket>().into_snapshot();
        assert_eq!(maps.len(), 1);
        current_docket(self.world(), maps[0]).unwrap().site
    }

    fn issuance(&self) -> Issuance {
        current_docket(self.world(), self.site().map)
            .unwrap()
            .issuance
    }

    fn hand(&self, seat: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actor(seat)).unwrap()
    }

    fn input(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequences[seat] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sequence: self.sequences[seat],
            sub_tick: 0,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|uid| self.world().net_entity(uid).unwrap()),
            }),
        };
        let client_tick = input.client_tick.0;
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        if self.trace.is_some() {
            self.record("player_input", json!({
                "actor": self.net(self.actor(seat)), "function": function, "state": format!("{state:?}"),
                "target": target.map(|entity| self.net(entity)), "bound": bound,
                "sequence": self.sequences[seat], "client_tick": client_tick,
            }));
        }
        self.server.step(1);
    }

    fn press(&mut self, seat: usize, target: EntityUid) {
        self.input(seat, "Use", ButtonState::Down, Some(target), true);
    }

    fn position(&self, seat: usize) -> Vec2 {
        self.world()
            .get::<Transform>(self.actor(seat))
            .unwrap()
            .local_position()
    }

    fn walk(&mut self, seat: usize, x: bool, goal: f32) {
        let coordinate = |pose: Vec2| if x { pose.x } else { pose.y };
        let delta = goal - coordinate(self.position(seat));
        if delta.abs() < 0.15 {
            return;
        }
        let direction = match (x, delta > 0.0) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.input(seat, direction, ButtonState::Down, None, true);
        for _ in 0..300 {
            if (coordinate(self.position(seat)) - goal) * delta.signum() >= -0.10 {
                self.input(seat, direction, ButtonState::Up, None, true);
                assert!((coordinate(self.position(seat)) - goal).abs() < 0.32);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "seat {seat} stopped at {:?} approaching {goal}",
            self.position(seat)
        );
    }

    fn approach_printer(&mut self) {
        self.walk(TECH, true, 12.5);
        self.walk(TECH, false, 57.5);
    }

    fn original_manifest(&self) -> Manifest {
        let Issuance::Issued(manifest) = self.issuance() else {
            panic!("printed manifest missing")
        };
        manifest
    }

    fn mapped(&self, prototype: &str, cell: Vector2i) -> EntityUid {
        let world = self.world();
        let entities: Vec<_> = entities_on_tile(world, self.site().grid, cell)
            .into_iter()
            .filter(|&entity| {
                world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(prototype)
            })
            .collect();
        let [entity] = entities.try_into().expect("one mapped bounty supply");
        entity
    }

    fn pack_original(&mut self, site: Site) -> GrandBountyCheckout {
        self.approach_printer();
        self.press(TECH, site.printer);
        let original = self.original_manifest();
        self.observe(
            TECH,
            "bound_manifest_print",
            "original_manifest_issued",
            original.entity,
            json!({"printer": self.net(site.printer), "identity": original.identity}),
        );
        self.press(TECH, original.entity);
        assert_eq!(self.hand(TECH), Some(original.entity));
        self.walk(TECH, true, 13.5);
        self.walk(TECH, false, 58.5);
        self.press(TECH, site.packing_crate);
        let checkout =
            grand_bounty_checkout(self.world(), site.map).expect("original packed by Cargo");
        assert_eq!(
            (checkout.manifest, checkout.manifest_identity),
            (original.entity, original.identity)
        );
        self.observe(
            TECH,
            "original_manifest_packed",
            "issued_paper_checked_into_original_crate",
            site.packing_crate,
            json!({"manifest": self.net(checkout.manifest), "identity": checkout.manifest_identity,
                "packed_revision": checkout.packed_revision, "checkout_tick": checkout.tick.0}),
        );
        checkout
    }
}

fn simulate_dispatch<'a>(
    mut shift: Shift<'a>,
) -> (Shift<'a>, Site, GrandFreightRoute, GrandBountyDispatch) {
    let site = shift.site();
    let console = shift.mapped(shipment::CONSOLE, Vector2i::new(13, 59));
    let steel = shift.mapped("SheetSteel10", Vector2i::new(16, 58));
    let wrench = shift.mapped("Wrench", Vector2i::new(24, 60));
    let route = grand_freight_route(shift.world(), site.map).unwrap();
    shift.observe(
        TECH, "grand_cargo_admission", "authored_cargo_crew_admitted", site.grid,
        json!({"cargo_technician": shift.net(shift.actor(TECH)), "quartermaster": shift.net(shift.actor(QM)),
            "passenger": shift.net(shift.actor(VISITOR)), "grand_grid": shift.net(site.grid)}),
    );
    let crate_identity = shift
        .world()
        .get::<Item>(site.packing_crate)
        .unwrap()
        .identity();
    let original = shift.pack_original(site);

    shift.walk(QM, false, 58.5);
    shift.press(QM, console);
    assert!(
        transport_state(shift.world(), route.transport)
            .unwrap()
            .active_flight
            .is_none()
    );
    assert!(at_cell(
        shift.world(),
        site.packing_crate,
        site.grid,
        PACK_CELL
    ));
    shift.observe(
        QM,
        "incomplete_dispatch_refused",
        "no_flight_crate_at_packing_cell",
        console,
        json!({"crate": shift.net(site.packing_crate), "active_flight": false}),
    );
    shift.walk(QM, false, 56.5);

    shift.walk(TECH, true, 15.5);
    shift.press(TECH, steel);
    assert_eq!(shift.hand(TECH), Some(steel));
    shift.press(TECH, site.packing_crate);
    assert_eq!(shift.hand(TECH), None);
    shift.walk(TECH, true, 20.5);
    shift.walk(TECH, false, 57.5);
    shift.walk(TECH, true, 24.5);
    shift.walk(TECH, false, 59.5);
    shift.press(TECH, wrench);
    assert_eq!(shift.hand(TECH), Some(wrench));
    // The approval console of the ordinary shift stands in the lower row.
    shift.walk(TECH, false, 57.5);
    shift.walk(TECH, true, 16.5);
    shift.walk(TECH, false, 58.5);
    shift.walk(TECH, true, 14.5);
    shift.press(TECH, site.packing_crate);
    assert_eq!(shift.hand(TECH), None);

    shift.press(TECH, console);
    assert!(
        transport_state(shift.world(), route.transport)
            .unwrap()
            .active_flight
            .is_none()
    );
    assert!(at_cell(
        shift.world(),
        site.packing_crate,
        site.grid,
        PACK_CELL
    ));
    shift.observe(
        TECH,
        "technician_dispatch_refused",
        "no_flight_crate_at_packing_cell",
        console,
        json!({"crate": shift.net(site.packing_crate), "active_flight": false}),
    );
    shift.walk(TECH, true, 15.5);
    shift.walk(QM, false, 58.5);
    shift.input(QM, "Use", ButtonState::Down, Some(console), false);
    assert!(grand_bounty_dispatch(shift.world(), site.map).is_none());
    assert!(
        transport_state(shift.world(), route.transport)
            .unwrap()
            .active_flight
            .is_none()
    );
    assert!(at_cell(
        shift.world(),
        site.packing_crate,
        site.grid,
        PACK_CELL
    ));
    shift.observe(
        QM,
        "unbound_dispatch_refused",
        "no_flight_crate_at_packing_cell",
        console,
        json!({"crate": shift.net(site.packing_crate), "active_flight": false}),
    );
    shift.press(QM, console);
    let receipt =
        grand_bounty_dispatch(shift.world(), site.map).expect("actual one-flight custody");
    assert_eq!(receipt.checkout, original);
    assert_eq!(receipt.quartermaster, shift.actor(QM));
    assert_eq!(receipt.crate_identity, crate_identity);
    assert_eq!(
        receipt.payload.map(|good| (good.entity, good.quantity)),
        [(steel, 10), (wrench, 1)]
    );
    assert_eq!(receipt.flight.id.transport(), route.transport);
    assert!(
        matches!(item_location(shift.world(), site.packing_crate), Some(ItemLocation::Storage(place)) if place.owner == route.carrier_hold)
    );
    assert_nested_custody(&shift, receipt, route.carrier_hold);
    shift.observe(
        QM,
        "one_bound_flight",
        "packed_toolkit_and_same_crate_board_one_flight",
        console,
        json!({"shipment": shift.shipment(receipt), "carrier_hold": shift.net(route.carrier_hold),
            "flight_started": receipt.flight.started_at.0, "flight_due": receipt.flight.due_at.0}),
    );
    shift.press(QM, console);
    assert_eq!(
        grand_bounty_dispatch(shift.world(), site.map),
        Some(receipt)
    );
    assert_eq!(
        transport_state(shift.world(), route.transport)
            .unwrap()
            .active_flight,
        Some(receipt.flight)
    );
    shift.observe(
        QM,
        "active_repeat_refused",
        "same_reserved_flight_and_cargo",
        console,
        json!({"shipment": shift.shipment(receipt)}),
    );

    (shift, site, route, receipt)
}

fn arrive(shift: &mut Shift<'_>, route: GrandFreightRoute, dispatch: GrandBountyDispatch) {
    shift
        .server
        .step(dispatch.flight.due_at.0 - shift.server.tick().0 + 1);
    let arrived = transport_state(shift.world(), route.transport)
        .unwrap()
        .last_result
        .unwrap();
    assert_eq!(
        (arrived.flight, arrived.outcome),
        (dispatch.flight, FlightOutcome::Arrived)
    );
    assert_nested_custody(shift, dispatch, route.carrier_hold);
    shift.observe(
        QM,
        "checked_arrival",
        "same_flight_arrived_with_nested_cargo",
        route.carrier_hold,
        json!({"shipment": shift.shipment(dispatch), "arrival_tick": arrived.resolved_at.0,
            "destination": shift.net(arrived.flight.destination)}),
    );
}

fn assert_nested_custody(shift: &Shift<'_>, dispatch: GrandBountyDispatch, owner: EntityUid) {
    let world = shift.world();
    let crate_entity = dispatch.checkout.packing_crate;
    assert_eq!(
        world.get::<Transform>(crate_entity).unwrap().parent(),
        Some(owner)
    );
    assert!(
        matches!(item_location(world, crate_entity), Some(ItemLocation::Storage(place)) if place.owner == owner)
    );
    let manifest = dispatch.checkout;
    assert_eq!(
        stored_revision(
            world,
            manifest.manifest,
            manifest.manifest_identity,
            crate_entity
        ),
        Some(manifest.packed_revision)
    );
    for good in dispatch.payload {
        assert_eq!(
            stored_revision(world, good.entity, good.identity, crate_entity),
            Some(good.packed_revision)
        );
    }
    assert_eq!(
        world
            .get::<Stack>(dispatch.payload[0].entity)
            .unwrap()
            .count(),
        10
    );
}

fn assert_one_settlement(
    shift: &Shift<'_>,
    site: Site,
    route: GrandFreightRoute,
    receipt: GrandBountyDispatch,
    settled: GrandBountySettlement,
) {
    assert_eq!(settled.dispatch, receipt);
    assert_eq!(settled.receiver, route.receiving_store);
    assert_eq!(
        (
            settled.reward,
            settled.balance_before,
            settled.balance_after
        ),
        (85, BUDGET, BUDGET + 85)
    );
    assert!(settled.received_revision > receipt.cargo_revision);
    assert_nested_custody(shift, receipt, route.receiving_store);
    assert_eq!(
        grand_bounty_balance(shift.world(), site.map),
        Some(BUDGET + 85)
    );
}

fn assert_repeat_does_not_credit(
    shift: &mut Shift<'_>,
    site: Site,
    route: GrandFreightRoute,
    settled: GrandBountySettlement,
) {
    let receipt = settled.dispatch;
    shift.record(
        "controlled_replay_of_resolved_arrival",
        json!({
            "flight": format!("{:?}", receipt.flight.id),
        }),
    );
    let world = shift.server.runtime_mut().world_mut();
    assert_eq!(
        resolve_flight(world, receipt.flight.id, ArrivalDecision::Accepted),
        Err(TransportError::StaleFlight)
    );
    let console = shift.mapped(shipment::CONSOLE, Vector2i::new(13, 59));
    shift.press(QM, console);
    shift.server.step(32);
    assert_eq!(
        grand_bounty_settlement(shift.world(), site.map),
        Some(settled)
    );
    assert_eq!(
        grand_bounty_balance(shift.world(), site.map),
        Some(BUDGET + 85)
    );
    assert_eq!(
        shift
            .world()
            .get::<StorageContainer>(route.receiving_store)
            .unwrap()
            .grid()
            .items()
            .count(),
        1
    );
    assert_nested_custody(shift, receipt, route.receiving_store);
    shift.observe(
        QM, "settlement_repeat_refused", "stale_arrival_and_bound_use_leave_one_credit", console,
        json!({"shipment": shift.shipment(receipt), "receiver": shift.net(route.receiving_store),
            "settlement_tick": settled.tick.0, "balance": settled.balance_after, "received_crates": 1}),
    );
}

fn fill_receiver(shift: &mut Shift<'_>, receiver: EntityUid) -> Vec<EntityUid> {
    let world = shift.server.runtime_mut().world_mut();
    (0..12)
        .map(|_| {
            let blocker = world.spawn_prototype("Wrench").unwrap();
            transfer(
                world,
                blocker,
                None,
                TransferDestination::Storage {
                    owner: receiver,
                    position: None,
                },
            )
            .unwrap();
            place(world, blocker, Some(receiver), Vec2::ZERO, 0.0).unwrap();
            blocker
        })
        .collect()
}

fn wait_for_receiving_capacity(started: Shift<'_>) -> Shift<'_> {
    let (mut shift, site, route, receipt) = simulate_dispatch(started);
    let fillers = fill_receiver(&mut shift, route.receiving_store);
    let receiver = shift.net(route.receiving_store);
    let full_items: Vec<_> = fillers.iter().map(|&item| shift.net(item)).collect();
    shift.record(
        "controlled_fill_receiver",
        json!({
            "receiver": receiver, "items": full_items,
        }),
    );
    arrive(&mut shift, route, receipt);
    shift.server.step(16);
    assert!(grand_bounty_settlement(shift.world(), site.map).is_none());
    assert_eq!(grand_bounty_balance(shift.world(), site.map), Some(BUDGET));
    assert_nested_custody(&shift, receipt, route.carrier_hold);
    assert_eq!(
        grand_bounty_dispatch(shift.world(), site.map),
        Some(receipt)
    );
    let receiver_items = shift
        .world()
        .get::<StorageContainer>(route.receiving_store)
        .unwrap()
        .grid()
        .items()
        .count();
    assert_eq!(receiver_items, fillers.len());
    shift.observe(
        QM,
        "full_receiver_defers",
        "same_cargo_retained_without_credit",
        route.receiving_store,
        json!({"shipment": shift.shipment(receipt), "balance": BUDGET,
            "receiver_items": receiver_items, "carrier_hold": shift.net(route.carrier_hold)}),
    );

    let world = shift.server.runtime_mut().world_mut();
    for filler in fillers {
        assert!(world.delete(filler));
    }
    shift.record(
        "controlled_clear_receiver",
        json!({
            "receiver": receiver, "items": full_items,
        }),
    );
    shift.server.step(16);
    let settled = grand_bounty_settlement(shift.world(), site.map)
        .expect("same crate retried after space opened");
    assert_one_settlement(&shift, site, route, receipt, settled);
    shift.observe(
        QM,
        "original_delivery_credited",
        "same_nested_crate_received_for_85_once",
        route.receiving_store,
        json!({"shipment": shift.shipment(settled.dispatch), "settlement_tick": settled.tick.0,
            "received_revision": settled.received_revision, "reward": settled.reward,
            "balance_before": settled.balance_before, "balance_after": settled.balance_after}),
    );
    assert_repeat_does_not_credit(&mut shift, site, route, settled);
    shift
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> (String, String),
) {
    let started = Shift::start_with(server, Some(evidence::Trace::default()));
    let mut shift = wait_for_receiving_capacity(started);
    let (map_hash, map_version) = verify_map(shift.world());
    shift
        .trace
        .take()
        .unwrap()
        .finish(&shift, root, &map_hash, &map_version);
}
