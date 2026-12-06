use std::{collections::BTreeMap, path::Path};

use crucible_crafting::CraftingMachine;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::active_hand_item;
use crucible_items::{Item, ItemLocation, item_location};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_substances::Solution;
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::map_witness::MapWitness;
use super::station_grand_hydroponics::{harvest_seed_identity, is_current_harvest};
use super::station_grand_microwave::{PANTRY, RECIPE, Site, is_delivered_pantry};

#[path = "f36_evidence.rs"]
mod evidence;
pub(crate) use evidence::SEED;
use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";

const CHEF: usize = 0;
const BOTANIST: usize = 1;
const CARGO: usize = 2;
const ROLES: [&str; 3] = ["Chef", "Botanist", "CargoTechnician"];
const MEAL: &str = "CrucibleGrandLumenPantryMeal";

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

impl Axis {
    fn position(self, point: Vec2) -> f32 {
        match self {
            Self::X => point.x,
            Self::Y => point.y,
        }
    }

    fn direction(self, positive: bool) -> &'static str {
        match (self, positive) {
            (Self::X, true) => MOVE_RIGHT,
            (Self::X, false) => MOVE_LEFT,
            (Self::Y, true) => MOVE_UP,
            (Self::Y, false) => MOVE_DOWN,
        }
    }
}

struct Shift<'a> {
    server: &'a mut TestServer,
    actors: [EntityUid; 3],
    sequences: [u32; 3],
    trace: Option<Trace>,
}

impl<'a> Shift<'a> {
    fn new(server: &'a mut TestServer, cargo_order: bool, trace: bool) -> Self {
        let mut roles = ROLES;
        if cargo_order {
            roles[CARGO] = "Quartermaster";
        }
        for (index, role) in roles.into_iter().enumerate() {
            let seat = server.join_lobby(&format!("f36-{role}")).unwrap();
            assert_eq!(seat, index);
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        let start_requested = server.tick().0;
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        let actors = std::array::from_fn(|seat| {
            let body = server.session(seat).unwrap().entity().unwrap();
            assert!(
                server
                    .runtime()
                    .rounds()
                    .participants()
                    .iter()
                    .any(|entry| {
                        entry.player == *server.user(seat)
                            && entry.role == roles[seat]
                            && entry.entity == Some(body)
                    })
            );
            body
        });
        let trace = trace.then(|| Trace {
            actions: vec![json!({
                "case": CASE, "round": server.runtime().rounds().round().to_string(),
                "tick": start_requested, "operation": "ready_and_start", "parameters": {"roles": roles}
            })],
            observations: Vec::new(),
        });
        Self {
            server,
            actors,
            sequences: [0; 3],
            trace,
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn pose(&self, seat: usize) -> &Transform {
        self.entity_pose(self.actors[seat])
    }

    fn entity_pose(&self, entity: EntityUid) -> &Transform {
        self.world().get::<Transform>(entity).unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn observe(&mut self, seat: usize, id: &str, outcome: &str, target: EntityUid, details: Value) {
        if self.trace.is_none() {
            return;
        }
        let row = json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "tick": self.server.tick().0, "actor": self.net(self.actors[seat]),
            "target": self.net(target), "id": id, "expected": outcome, "actual": outcome,
            "details": details
        });
        self.trace.as_mut().unwrap().observations.push(row);
    }

    fn hand(&self, seat: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actors[seat]).unwrap()
    }

    fn use_on(&mut self, seat: usize, target: EntityUid) {
        self.input(seat, "Use", ButtonState::Down, Some(target), true);
    }

    fn pickup(&mut self, seat: usize, item: EntityUid) {
        self.use_on(seat, item);
        assert_eq!(self.hand(seat), Some(item));
    }

    fn drop_item(&mut self, seat: usize) {
        self.input(seat, "Drop", ButtonState::Down, None, true);
        assert!(self.hand(seat).is_none());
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
        if self.trace.is_some() {
            let row = json!({
                "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": self.server.tick().0, "operation": "player_input", "parameters": {
                    "actor": self.net(self.actors[seat]), "function": function, "state": format!("{state:?}"),
                    "bound": bound, "sequence": input.sequence, "client_tick": input.client_tick.0,
                    "target": target.map(|entity| self.net(entity))
                }
            });
            if let Some(trace) = &mut self.trace {
                trace.actions.push(row);
            }
        }
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    fn walk(&mut self, seat: usize, axis: Axis, goal: f32) {
        let start = axis.position(self.pose(seat).local_position());
        let delta = goal - start;
        if delta.abs() < 0.14 {
            return;
        }
        let direction = axis.direction(delta > 0.0);
        let stop = goal - delta.signum() * 0.08;
        self.input(seat, direction, ButtonState::Down, None, true);
        for _ in 0..1_600 {
            let current = axis.position(self.pose(seat).local_position());
            if (current - stop) * delta.signum() >= 0.0 {
                self.input(seat, direction, ButtonState::Up, None, true);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "seat {seat} could not walk to {goal}: {:?}",
            self.pose(seat).local_position()
        );
    }

    fn entities(&self, prototype: &str) -> Vec<EntityUid> {
        self.world()
            .entities()
            .into_iter()
            .filter(|&uid| {
                !self.world().terminating_or_deleted(uid)
                    && self
                        .world()
                        .entity_meta(uid)
                        .and_then(|meta| meta.prototype())
                        == Some(prototype)
            })
            .collect()
    }

    fn only(&self, prototype: &str) -> EntityUid {
        let entities = self.entities(prototype);
        assert_eq!(entities.len(), 1, "one live {prototype}");
        entities[0]
    }

    fn machine(&self, site: Site) -> &CraftingMachine {
        self.world().get::<CraftingMachine>(site.microwave).unwrap()
    }
}

fn bring_harvest(shift: &mut Shift, site: Site) -> EntityUid {
    let tray = shift.only("CrucibleHydroponicTray");
    let seed = shift.only("CrucibleLumenPodSeeds");
    let seed_identity = shift.world().get::<Item>(seed).unwrap().identity();
    shift.pickup(BOTANIST, seed);
    shift.use_on(BOTANIST, tray);
    shift.server.step(1);
    assert!(shift.hand(BOTANIST).is_none());
    shift.walk(BOTANIST, Axis::X, 94.3);
    for prototype in ["CrucibleHydroponicWater", "CrucibleHydroponicFeed"] {
        let cartridge = shift.only(prototype);
        shift.pickup(BOTANIST, cartridge);
        shift.use_on(BOTANIST, tray);
        shift.drop_item(BOTANIST);
    }
    shift.server.step(30);
    shift.use_on(BOTANIST, tray);
    let crop = shift.only("CrucibleLumenPod");
    assert!(is_current_harvest(shift.world(), crop, site.round));
    let lineage = harvest_seed_identity(shift.world(), crop, site.round).unwrap();
    assert_eq!(lineage, seed_identity);
    shift.observe(
        BOTANIST,
        "authored_hydroponic_harvest",
        "harvest_seed_lineage",
        crop,
        json!({"seed_identity": seed_identity, "seed_lineage": lineage,
            "crop_identity": shift.world().get::<Item>(crop).unwrap().identity(), "tray": shift.net(tray)}),
    );
    shift.pickup(BOTANIST, crop);
    shift.walk(BOTANIST, Axis::Y, 57.5);
    shift.walk(BOTANIST, Axis::X, 71.0);
    shift.drop_item(BOTANIST);
    crop
}

fn cook_with_pantry(shift: &mut Shift, site: Site, pantry: EntityUid, crop: EntityUid) {
    assert_eq!(shift.hand(CHEF), Some(pantry));
    let pantry_net = shift.net(pantry);
    let pantry_identity = shift.world().get::<Item>(pantry).unwrap().identity();
    shift.walk(CHEF, Axis::Y, 57.5);
    shift.walk(CHEF, Axis::X, 69.5);
    shift.use_on(CHEF, site.microwave);
    shift.server.step(1);
    assert!(shift.hand(CHEF).is_none());
    assert!(!shift.world().exists(pantry));
    assert_eq!(
        shift.machine(site).available().get("GrandPantryPacket"),
        Some(&1)
    );
    shift.observe(
        CHEF, "delivered_packet_loaded", "same_packet_consumed", site.microwave,
        json!({"packet": pantry_net, "packet_identity": pantry_identity, "units": shift.machine(site).available()["GrandPantryPacket"]}),
    );
    shift.use_on(CHEF, site.microwave);
    assert!(shift.machine(site).active().is_none());
    assert_eq!(shift.machine(site).waiting().len(), 0);

    shift.pickup(CHEF, crop);
    shift.input(CHEF, "Use", ButtonState::Down, Some(site.microwave), false);
    assert_eq!(shift.hand(CHEF), Some(crop));
    assert_eq!(
        shift.machine(site).available().get("GrandLumenHarvest"),
        None
    );
    let crop_net = shift.net(crop);
    let crop_identity = shift.world().get::<Item>(crop).unwrap().identity();
    let lineage = harvest_seed_identity(shift.world(), crop, site.round).unwrap();
    shift.use_on(CHEF, site.microwave);
    shift.server.step(1);
    assert!(!shift.world().exists(crop));
    assert_eq!(
        shift.machine(site).available().get("GrandLumenHarvest"),
        Some(&1)
    );
    shift.observe(
        CHEF,
        "grown_fruit_loaded",
        "same_crop_consumed",
        site.microwave,
        json!({"crop": crop_net, "crop_identity": crop_identity, "seed_lineage": lineage,
            "units": shift.machine(site).available()["GrandLumenHarvest"]}),
    );

    shift.use_on(CHEF, site.microwave);
    shift.server.step(1);
    let order = shift.machine(site).active().unwrap();
    assert_eq!(order.recipe(), RECIPE);
    let id = order.id();
    let (started, due) = order.timing().unwrap();
    assert_eq!(due.0 - started.0, 24);
    assert_eq!(
        shift.machine(site).reserved().get("GrandLumenHarvest"),
        Some(&1)
    );
    assert_eq!(
        shift.machine(site).reserved().get("GrandPantryPacket"),
        Some(&1)
    );
    shift.observe(
        CHEF,
        "timed_recipe_reserved",
        "two_materials_and_24_ticks",
        site.microwave,
        json!({"recipe": RECIPE, "order": id.raw(), "started_tick": started.0, "due_tick": due.0,
            "reserved": shift.machine(site).reserved()}),
    );
    shift.use_on(CHEF, site.microwave);
    assert_eq!(shift.machine(site).active().unwrap().id(), id);
    assert_eq!(shift.machine(site).waiting().len(), 0);
    shift.server.step(due.0 - shift.server.tick().0 - 1);
    assert!(shift.entities(MEAL).is_empty());
    shift.server.step(1);
    let portion = shift.only(MEAL);
    assert_eq!(
        shift
            .world()
            .get::<Solution>(portion)
            .unwrap()
            .volume()
            .raw(),
        200
    );
    assert!(shift.machine(site).reserved().is_empty());
    assert!(shift.machine(site).available().is_empty());
    let portion_net = shift.net(portion);
    let portion_identity = shift.world().get::<Item>(portion).unwrap().identity();
    shift.observe(
        CHEF, "recipe_output_at_deadline", "one_edible_portion", portion,
        json!({"order": id.raw(), "due_tick": due.0, "microwave": shift.net(site.microwave),
            "meal_identity": portion_identity, "volume": shift.world().get::<Solution>(portion).unwrap().volume().raw()}),
    );
    shift.pickup(CHEF, portion);
    shift.input(CHEF, "ActivateItemInHand", ButtonState::Down, None, true);
    shift.server.step(1);
    assert!(!shift.world().exists(portion));
    shift.observe(
        CHEF, "chef_eats_recipe_output", "produced_portion_consumed", site.microwave,
        json!({"meal": portion_net, "meal_identity": portion_identity, "meal_exists": shift.world().exists(portion)}),
    );
}

#[cfg(test)]
pub(crate) fn run_starter(server: &mut TestServer) {
    let mut shift = Shift::new(server, false, false);
    let site = *shift.world().resource::<Site>().unwrap();
    let teleports = [CHEF, BOTANIST, CARGO].map(|seat| shift.pose(seat).teleport_count());
    assert!(shift.entities("CrucibleStationBreadSlice").is_empty());
    let pantry = site.starter_packet.unwrap();
    let pantry_pose = shift.world().get::<Transform>(pantry).unwrap();
    assert_eq!(pantry_pose.local_position(), Vec2::new(17.5, 57.5));
    let crop = bring_harvest(&mut shift, site);
    shift.walk(CARGO, Axis::Y, 57.5);
    shift.walk(CARGO, Axis::X, 16.3);
    shift.pickup(CARGO, pantry);
    shift.walk(CARGO, Axis::X, 68.1);
    shift.use_on(CARGO, site.microwave);
    assert_eq!(shift.hand(CARGO), Some(pantry));
    assert!(shift.machine(site).available().is_empty());
    shift.drop_item(CARGO);

    shift.walk(CHEF, Axis::Y, 57.5);
    shift.walk(CHEF, Axis::X, 69.5);
    shift.pickup(CHEF, pantry);
    cook_with_pantry(&mut shift, site, pantry, crop);
    assert_eq!(
        teleports,
        [CHEF, BOTANIST, CARGO].map(|seat| shift.pose(seat).teleport_count())
    );
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence_dir: Option<&Path>,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    const ORDER_CONSOLE: &str = "CrucibleGrandPantryOrderConsole";
    const APPROVAL_CONSOLE: &str = "CrucibleGrandCargoApprovalConsole";
    const SHIPMENT: &str = "CrucibleGrandPantryShipment";

    let mut shift = Shift::new(server, true, evidence_dir.is_some());
    let map = verify_map(shift.world());
    let site = *shift.world().resource::<Site>().unwrap();
    let teleports = [CHEF, BOTANIST, CARGO].map(|seat| shift.pose(seat).teleport_count());
    assert!(site.starter_packet.is_none());
    assert!(shift.entities(PANTRY).is_empty());
    shift.observe(
        CHEF, "grand_kitchen_roles_admitted", "authored_three_roles", site.microwave,
        json!({"chef": shift.net(shift.actors[CHEF]), "botanist": shift.net(shift.actors[BOTANIST]),
            "quartermaster": shift.net(shift.actors[CARGO]), "starter_packet": site.starter_packet.is_some()}),
    );
    let request = shift.only(ORDER_CONSOLE);
    let approval = shift.only(APPROVAL_CONSOLE);
    shift.walk(CHEF, Axis::X, 67.3);
    shift.walk(CARGO, Axis::Y, 57.3);

    shift.input(CHEF, "Use", ButtonState::Down, Some(request), false);
    let unbound_tick = shift.server.tick().0;
    shift.use_on(CARGO, approval);
    assert!(shift.entities(SHIPMENT).is_empty());
    shift.observe(
        CHEF, "unbound_pantry_request", "no_order_to_approve", request,
        json!({"unbound_tick": unbound_tick, "approval_console": shift.net(approval), "crates": shift.entities(SHIPMENT).len()}),
    );
    shift.use_on(CHEF, request);
    assert!(shift.entities(PANTRY).is_empty());
    shift.observe(
        CHEF,
        "chef_requests_pantry",
        "pending_without_payload",
        request,
        json!({"approval_console": shift.net(approval), "packets": shift.entities(PANTRY).len()}),
    );
    shift.use_on(CARGO, approval);
    let approved_tick = shift.server.tick().0;
    let shipment = shift.only(SHIPMENT);
    let item = shift.only(PANTRY);
    let launched = shift.entity_pose(shipment).teleport_count();
    let identity = shift.world().get::<Item>(item).unwrap().identity();
    let preserves_custody = |shift: &Shift| {
        matches!(item_location(shift.world(), item),
            Some(ItemLocation::Storage(location)) if location.owner == shipment)
    };
    assert!(preserves_custody(&shift));
    assert_eq!(
        shift.entity_pose(shipment).local_position(),
        Vec2::new(17.5, 58.5)
    );
    assert!(!is_delivered_pantry(shift.world(), item, site.round));
    shift.observe(
        CARGO,
        "quartermaster_dispatches_pantry",
        "sealed_cargo_departure",
        approval,
        json!({"crate": shift.net(shipment), "packet": shift.net(item), "packet_identity": identity,
            "source": [17.5, 58.5], "teleports": launched, "stored": preserves_custody(&shift)}),
    );
    shift.use_on(CARGO, approval);
    assert_eq!(shift.only(SHIPMENT), shipment);
    shift.server.step(88);
    assert!(preserves_custody(&shift));
    assert_eq!(shift.entity_pose(shipment).teleport_count(), launched);
    shift.server.step(1);
    assert_eq!(
        shift.entity_pose(shipment).local_position(),
        Vec2::new(70.5, 55.5)
    );
    assert_eq!(shift.entity_pose(shipment).teleport_count(), launched + 1);
    assert!(preserves_custody(&shift));
    assert!(is_delivered_pantry(shift.world(), item, site.round));
    assert_eq!(shift.server.tick().0, approved_tick + 90);
    shift.observe(
        CARGO, "same_pantry_shipment_arrives", "same_payload_after_90_ticks", shipment,
        json!({"packet": shift.net(item), "packet_identity": shift.world().get::<Item>(item).unwrap().identity(),
            "approved_tick": approved_tick, "destination": [70.5, 55.5],
            "teleports": shift.entity_pose(shipment).teleport_count(), "stored": preserves_custody(&shift)}),
    );

    let crop = bring_harvest(&mut shift, site);
    shift.walk(CHEF, Axis::Y, 57.5);
    shift.walk(CHEF, Axis::X, 69.4);
    shift.walk(CHEF, Axis::Y, 56.5);
    shift.input(CHEF, "Use", ButtonState::Down, Some(shipment), false);
    assert!(preserves_custody(&shift));
    shift.observe(
        CHEF, "unbound_pantry_claim", "packet_stays_sealed", shipment,
        json!({"packet": shift.net(item), "stored": preserves_custody(&shift), "hand_empty": shift.hand(CHEF).is_none()}),
    );
    shift.use_on(CHEF, shipment);
    assert_eq!(shift.hand(CHEF), Some(item));
    assert_eq!(
        shift.world().get::<Item>(item).unwrap().identity(),
        identity
    );
    shift.observe(
        CHEF, "chef_claims_same_pantry_packet", "delivered_identity_in_hand", shipment,
        json!({"packet": shift.net(item), "packet_identity": identity, "in_hand": shift.hand(CHEF).map(|item| shift.net(item))}),
    );
    cook_with_pantry(&mut shift, site, item, crop);
    assert_eq!(
        teleports,
        [CHEF, BOTANIST, CARGO].map(|seat| shift.pose(seat).teleport_count())
    );
    if let Some(root) = evidence_dir {
        shift.trace.take().unwrap().finish(&shift, root, map);
    }
}
