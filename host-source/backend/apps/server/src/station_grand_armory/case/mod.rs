use std::{collections::BTreeMap, path::Path};

use crucible_ecs::Tick;
use crucible_items::{equipped_item, item_location, unequip};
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

pub(super) const WARDEN: usize = 0;
const DETECTIVE: usize = 1;
const CREW: [(&str, &str); 2] = [("h49-warden", "Warden"), ("h49-detective", "Detective")];
pub(crate) const SEED: u64 = 490_217;

pub(super) struct Shift<'server> {
    server: &'server mut TestServer,
    seats: Vec<usize>,
    sequence: [u32; 2],
    actions: Vec<Value>,
}

impl<'server> Shift<'server> {
    pub(super) fn start(server: &'server mut TestServer, count: usize) -> Self {
        let mut seats = Vec::new();
        for (name, role) in &CREW[..count] {
            let seat = server.join_lobby(name).unwrap();
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([((*role).into(), RolePriority::High)]),
            );
            seats.push(seat);
        }
        let mut shift = Self {
            server,
            seats,
            sequence: [0; 2],
            actions: Vec::new(),
        };
        shift.start_round();
        shift
    }

    fn start_round(&mut self) {
        for &seat in &self.seats {
            self.server.set_ready(seat, true);
        }
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
        for (index, (_, role)) in CREW[..self.seats.len()].iter().enumerate() {
            let card = equipped_item(self.world(), self.actor(index), "id").unwrap();
            assert_eq!(
                self.world()
                    .get::<RoleDocument>(card)
                    .unwrap()
                    .role
                    .as_str(),
                *role
            );
        }
    }

    pub(super) fn world(&self) -> &World {
        self.server.runtime().world()
    }

    pub(super) fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    pub(super) fn actor(&self, index: usize) -> EntityUid {
        self.server
            .session(self.seats[index])
            .unwrap()
            .entity()
            .unwrap()
    }

    pub(super) fn armory(&self) -> &Armory {
        self.world().resource::<Armory>().unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn crew(&self) -> Vec<Value> {
        (0..self.seats.len())
            .map(|seat| {
                let actor = self.actor(seat);
                let card = equipped_item(self.world(), actor, "id");
                let role = card.and_then(|id| self.world().get::<RoleDocument>(id));
                let at = self.position(seat);
                json!({
                    "id": self.net(actor), "card": card.map(|entity| self.net(entity)),
                    "role": role.map(|document| document.role.as_str()), "at": [at.x, at.y],
                })
            })
            .collect()
    }

    fn action(&mut self, operation: &str, details: Value) {
        self.actions.push(json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "tick": self.server.tick().0, "operation": operation, "details": details,
        }));
    }

    pub(super) fn held(&self, index: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actor(index)).unwrap()
    }

    fn position(&self, index: usize) -> Vec2 {
        self.world()
            .get::<Transform>(self.actor(index))
            .unwrap()
            .world_position()
    }

    fn reports(&self, index: usize, message: &str) -> usize {
        self.server
            .client(self.seats[index])
            .events
            .iter()
            .filter(|event| {
                event.event.name.as_ref() == INTERACTION_FEEDBACK
                    && event.event.value == NeutralValue::str(message)
            })
            .count()
    }

    fn send(
        &mut self,
        index: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence[index] += 1;
        self.action("input", json!({
            "actor": self.net(self.actor(index)), "function": function, "state": format!("{state:?}"),
            "target": target.map(|entity| self.net(entity)), "bound": bound,
            "client_tick": self.server.tick().0 + 1, "sequence": self.sequence[index],
        }));
        let payload = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence[index],
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
        };
        let seat = self.seats[index];
        let received = if bound {
            self.server.send_bound_input(seat, payload)
        } else {
            self.server.send_input(seat, payload)
        };
        assert_eq!(received, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_on(&mut self, index: usize, target: EntityUid) {
        self.send(index, "Use", ButtonState::Down, Some(target), true);
    }

    fn walk(&mut self, index: usize, horizontal: bool, goal: f32) {
        let coordinate = |shift: &Self| {
            let at = shift.position(index);
            if horizontal { at.x } else { at.y }
        };
        let forward = coordinate(self) < goal;
        let function = match (horizontal, forward) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.send(index, function, ButtonState::Down, None, true);
        for _ in 0..400 {
            let at = coordinate(self);
            if (forward && at >= goal) || (!forward && at <= goal) {
                self.send(index, function, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "{} could not reach {goal} from {:?}",
            CREW[index].1,
            self.position(index)
        );
    }
}

pub(super) fn issuance_route<'server>(
    server: &'server mut TestServer,
    mut signed_witness: Option<&mut dyn FnMut(&World) -> String>,
) -> (Shift<'server>, Trace) {
    let mut shift = Shift::start(server, 2);
    let signed_map = signed_witness
        .as_mut()
        .map(|witness| witness(shift.world()));
    let mut trace = Trace::new(&shift, signed_map);
    let station = shift.armory().installation;
    let warden = shift.actor(WARDEN);
    let detective = shift.actor(DETECTIVE);
    assert_eq!(
        shift
            .world()
            .get::<Transform>(station.item)
            .unwrap()
            .parent(),
        Some(station.rack)
    );
    assert_eq!(
        equipped_item(shift.world(), station.rack, RACK_SLOT),
        Some(station.item)
    );
    for (door, cell) in [
        (station.west, WEST_CELL),
        (station.east, EAST_CELL),
        (station.north, NORTH_CELL),
    ] {
        assert!(fixed(shift.world(), station.grid, door, cell));
        assert!(check_worn_access(shift.world(), warden, door));
        assert!(!check_worn_access(shift.world(), detective, door));
        assert!(!shift.world().get::<AccessDoor>(door).unwrap().is_open());
        assert!(shift.world().get::<Physics>(door).unwrap().can_collide);
    }
    assert!(matches!(
        shift.world().get::<AccessReader>(station.west).unwrap().alternatives(),
        [tags] if tags.len() == 2 && tags.contains("Armory") && tags.contains("Brig")
    ));

    trace.observe(&shift, "ordinary_armory_crew_and_three_gates", station.rack);
    shift.walk(DETECTIVE, false, 15.38);
    shift.walk(DETECTIVE, true, 74.68);
    shift.use_on(DETECTIVE, station.east);
    assert!(
        !shift
            .world()
            .get::<AccessDoor>(station.east)
            .unwrap()
            .is_open()
    );
    shift.send(DETECTIVE, MOVE_LEFT, ButtonState::Down, None, true);
    shift.server.step(18);
    shift.send(DETECTIVE, MOVE_LEFT, ButtonState::Up, None, true);
    assert!(shift.position(DETECTIVE).x > center(EAST_CELL).x);
    assert!(
        shift
            .world()
            .get::<Physics>(station.east)
            .unwrap()
            .can_collide
    );
    trace.observe(&shift, "closed_east_gate_blocks_detective", station.east);
    shift.walk(DETECTIVE, true, 75.15);
    shift.walk(DETECTIVE, false, 14.42);

    shift.walk(WARDEN, false, 15.38);
    shift.walk(WARDEN, true, 59.10);
    shift.use_on(WARDEN, station.west);
    assert!(
        shift
            .world()
            .get::<AccessDoor>(station.west)
            .unwrap()
            .is_open()
    );
    trace.observe(&shift, "warden_opens_original_west_gate", station.west);
    shift.walk(WARDEN, true, 68.25);
    let entered = shift.server.tick().0;
    trace.observe(&shift, "warden_passes_original_west_gate", station.west);
    shift.use_on(WARDEN, station.item);
    assert_eq!(shift.held(WARDEN), None);
    shift.send(WARDEN, "Use", ButtonState::Down, Some(station.rack), false);
    assert_eq!(shift.held(WARDEN), None);
    trace.observe(
        &shift,
        "direct_pickup_and_unbound_use_leave_stock",
        station.rack,
    );
    let card = equipped_item(shift.world(), warden, "id").unwrap();
    let location = equipment_location(shift.world(), card).unwrap().clone();
    unequip(shift.world_mut(), card, &location).unwrap();
    shift.action(
        "operator_credential",
        json!({"card": shift.net(card), "worn": false}),
    );
    shift.use_on(WARDEN, station.rack);
    assert_eq!(
        equipped_item(shift.world(), station.rack, RACK_SLOT),
        Some(station.item)
    );
    assert_eq!(
        shift.reports(WARDEN, "The rack needs a worn Armory credential."),
        1
    );
    trace.observe(&shift, "rack_requires_worn_credential", station.rack);
    move_to_slot(shift.world_mut(), card, None, warden, "id").unwrap();
    shift.action(
        "operator_credential",
        json!({"card": shift.net(card), "worn": true}),
    );

    shift.use_on(WARDEN, station.rack);
    assert_eq!(shift.held(WARDEN), Some(station.item));
    assert_eq!(
        shift
            .world()
            .get::<Transform>(station.item)
            .unwrap()
            .parent(),
        Some(warden)
    );
    assert_eq!(shift.armory().issued_to, Some(warden));
    assert_eq!(equipped_item(shift.world(), station.rack, RACK_SLOT), None);
    assert_eq!(
        equipped_item(shift.world(), station.item, "gun_magazine"),
        None
    );
    assert_eq!(
        equipped_item(shift.world(), station.item, "gun_chamber"),
        None
    );
    let issued = shift.server.tick().0;
    trace.observe(
        &shift,
        "warden_checks_out_original_unloaded_item",
        station.item,
    );
    shift.send(WARDEN, "Drop", ButtonState::Down, None, true);
    assert_eq!(shift.held(WARDEN), None);
    shift.use_on(WARDEN, station.rack);
    assert_eq!(shift.reports(WARDEN, "The armory rack is empty."), 1);
    assert_eq!(shift.held(WARDEN), None);
    trace.observe(&shift, "empty_rack_cannot_issue_again", station.rack);
    shift.use_on(WARDEN, station.item);
    assert_eq!(shift.held(WARDEN), Some(station.item));

    shift.walk(WARDEN, true, 72.10);
    shift.use_on(WARDEN, station.east);
    assert!(
        shift
            .world()
            .get::<AccessDoor>(station.east)
            .unwrap()
            .is_open()
    );
    shift.walk(WARDEN, true, 74.64);
    trace.observe(&shift, "same_item_clears_the_east_gate", station.east);
    shift.send(WARDEN, "Drop", ButtonState::Down, None, true);
    assert_eq!(shift.held(WARDEN), None);
    assert!(item_location(shift.world(), station.item).is_none());
    assert!(
        shift
            .world()
            .get::<Transform>(station.item)
            .unwrap()
            .world_position()
            .x
            > center(EAST_CELL).x
    );
    trace.observe(
        &shift,
        "bound_drop_places_original_item_outside",
        station.item,
    );
    shift.send(
        DETECTIVE,
        "Use",
        ButtonState::Down,
        Some(station.item),
        false,
    );
    assert_eq!(shift.held(DETECTIVE), None);
    trace.observe(
        &shift,
        "unbound_pickup_preserves_the_floor_item",
        station.item,
    );
    shift.use_on(DETECTIVE, station.item);
    assert_eq!(shift.held(DETECTIVE), Some(station.item));
    assert_eq!(shift.armory().issued_to, Some(warden));
    assert_eq!(equipped_item(shift.world(), station.rack, RACK_SLOT), None);
    trace.observe(
        &shift,
        "detective_receives_the_same_issued_item",
        station.item,
    );
    eprintln!(
        "H-49 round={} entered={entered} issued={issued} received={} warden={warden:?} recipient={detective:?} item={:?} rack={:?}",
        station.round,
        shift.server.tick().0,
        station.item,
        station.rack,
    );

    shift.action("operator_restart", json!({"grid": shift.net(station.grid)}));
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("H-49 armory restart");
    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Armory>().is_none());
    assert!(shift.world().terminating_or_deleted(station.item));
    shift.start_round();
    if let Some(witness) = signed_witness {
        assert_eq!(
            trace.signed_map.as_deref(),
            Some(witness(shift.world()).as_str())
        );
    }
    let reset = shift.armory();
    assert_ne!(reset.installation.round, station.round);
    assert_ne!(reset.installation.item, station.item);
    assert_eq!(reset.issued_to, None);
    assert_eq!(
        equipped_item(shift.world(), reset.installation.rack, RACK_SLOT),
        Some(reset.installation.item)
    );
    trace.observe(
        &shift,
        "next_round_has_a_fresh_stocked_item",
        reset.installation.item,
    );
    (shift, trace)
}

#[allow(dead_code)] // Built-in tests write the original evidence without a signed-map witness.
pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    mut signed_witness: impl FnMut(&World) -> String,
) {
    let (shift, trace) = issuance_route(server, Some(&mut signed_witness));
    trace.write(&shift, root);
}
