use std::{collections::BTreeMap, path::Path};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::SpawnExt;
use crucible_interaction::{Hands, SELECT_ACTIVE_HAND_EVENT, active_hand_item};
use crucible_items::{
    Item, ItemLocation, OPEN_STORAGE_SLOT, StorageContainer, TAKE_STORED_ITEM, TransferDestination,
    equipped_item, item_location, move_to_slot, transfer,
};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2, place};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{
    AlwaysVisible, ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt,
    NeutralValue, PlayerInput, PrivateContainerViewer, ReplicationState,
};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::map_witness::MapWitness;
#[cfg(test)]
use super::station_grand_mail::{CONTENT, GRAND_MAIL_OPENED, Issuance, center, free_floor};
use super::station_grand_mail::{
    GRAND_PARCEL_OPENED, GrandMailReceipt, GrandParcelReceipt, OUTPUT_CELL, Site, at_cell,
    grand_mail_parcel_receipt, grand_mail_receipt, live_mailbox, worn_card,
};

#[path = "g44_evidence.rs"]
mod evidence;
pub(crate) use super::station_grand_mail::PRESET;
pub(crate) use evidence::SEED;

const COURIER: usize = 0;
const ADDRESSEE: usize = 1;

struct Shift<'server> {
    server: &'server mut TestServer,
    sequence: [u32; 2],
    trace: Option<evidence::Trace>,
}

impl<'server> Shift<'server> {
    fn new(
        server: &'server mut TestServer,
        recipient_role: &str,
        trace: Option<evidence::Trace>,
    ) -> Self {
        let roles = ["CargoTechnician", recipient_role];
        for (seat, role) in roles.into_iter().enumerate() {
            assert_eq!(server.join_lobby(&format!("g44-{role}")).unwrap(), seat);
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        let start = server.tick();
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(
            server.runtime().rounds().phase(),
            RoundPhase::InRound,
            "Grand mail preparation: {:?}",
            crucible_rounds::preset_preparation_error(server.runtime().world()),
        );
        let mut shift = Self {
            server,
            sequence: [0; 2],
            trace,
        };
        let participants = shift.server.runtime().rounds().participants();
        for (seat, role) in roles.into_iter().enumerate() {
            assert!(participants.iter().any(|participant| {
                participant.entity == Some(shift.actor(seat)) && participant.role == role
            }));
        }
        shift.record_at(
            start,
            "ready_and_start",
            json!({"courier": shift.net(shift.actor(COURIER)), "addressee": shift.net(shift.actor(ADDRESSEE))}),
        );
        shift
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

    fn record_at(&mut self, tick: Tick, operation: &str, parameters: Value) {
        if let Some(trace) = &mut self.trace {
            trace.actions.push(json!({
                "case": evidence::CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": tick.0, "operation": operation, "parameters": parameters,
            }));
        }
    }

    fn record(&mut self, operation: &str, parameters: Value) {
        self.record_at(self.server.tick(), operation, parameters);
    }

    fn observe(&mut self, seat: usize, id: &str, outcome: &str, target: EntityUid, details: Value) {
        let actor = self.net(self.actor(seat));
        let target = self.net(target);
        if let Some(trace) = &mut self.trace {
            trace.observations.push(json!({
                "case": evidence::CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": self.server.tick().0, "actor": actor, "target": target,
                "id": id, "expected": outcome, "actual": outcome, "details": details,
            }));
        }
    }

    fn pose_counts(&self) -> [u32; 2] {
        [COURIER, ADDRESSEE].map(|seat| {
            self.world()
                .get::<Transform>(self.actor(seat))
                .unwrap()
                .teleport_count()
        })
    }

    fn custody(&self, item: EntityUid) -> Value {
        let world = self.world();
        let held = item_location(world, item).map(|location| match location {
            ItemLocation::Equipment(place) => json!({
                "location": "equipment", "owner": self.net(place.owner), "slot": place.slot,
            }),
            ItemLocation::Storage(place) => json!({
                "location": "storage", "owner": self.net(place.owner),
            }),
        });
        let parent = world
            .get::<Transform>(item)
            .and_then(Transform::parent)
            .map(|uid| self.net(uid));
        let item_component = world.get::<Item>(item).unwrap();
        json!({
            "id": self.net(item), "identity": item_component.identity(),
            "revision": item_component.location_revision(), "parent": parent, "held": held,
        })
    }

    fn observe_parcel(&mut self, seat: usize, id: &str, outcome: &str, site: Site, extra: Value) {
        let receipt = self.parcel_receipt();
        self.observe(
            seat,
            id,
            outcome,
            receipt.parcel,
            json!({
                "teleporter": self.net(site.teleporter), "grid": self.net(site.grid),
                "parcel": self.custody(receipt.parcel), "payload": self.custody(receipt.payload),
                "queued": receipt.queued.0, "due": receipt.expected_arrival.map(|t| t.0),
                "arrived": receipt.arrived.map(|t| t.0), "opened": receipt.opened.map(|t| t.0),
                "id_card": receipt.id_card.map(|uid| self.net(uid)), "extra": extra,
            }),
        );
    }

    fn map(&self) -> EntityUid {
        self.world()
            .get::<Transform>(self.actor(COURIER))
            .and_then(Transform::map_uid)
            .unwrap()
    }

    fn receipt(&self) -> Option<GrandMailReceipt> {
        grand_mail_receipt(self.world(), self.map())
    }

    fn parcel_receipt(&self) -> GrandParcelReceipt {
        grand_mail_parcel_receipt(self.world(), self.map()).unwrap()
    }

    fn visible(&self, seat: usize, entity: EntityUid) -> bool {
        self.world()
            .resource::<ReplicationState>()
            .unwrap()
            .lock()
            .is_visible(self.server.user(seat), entity)
    }

    fn send(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        let payload = InputPayload::Command(InputCommand {
            function: function.into(),
            state,
            coordinates: None,
            target: target.map(|entity| self.world().net_entity(entity).unwrap()),
        });
        self.send_payload(seat, payload, bound);
    }

    fn event(&mut self, seat: usize, name: &str, value: NeutralValue) {
        self.send_payload(
            seat,
            InputPayload::Event(ClientEvent {
                name: name.into(),
                value,
            }),
            true,
        );
    }

    fn send_payload(&mut self, seat: usize, payload: InputPayload, bound: bool) {
        self.sequence[seat] += 1;
        let client_tick = Tick(self.server.tick().0 + 1);
        let sequence = self.sequence[seat];
        if self.trace.is_some() {
            let actor = self.net(self.actor(seat));
            let params = match &payload {
                InputPayload::Command(command) => json!({
                    "actor": actor, "sequence": sequence, "client_tick": client_tick.0,
                    "bound": bound, "function": command.function.as_ref(),
                    "state": format!("{:?}", command.state),
                    "target": command.target.map(|net| net.to_string()),
                }),
                InputPayload::Event(event) => {
                    let field = |name| match event.value.field(name) {
                        Some(NeutralValue::Entity(entity)) => json!(entity.to_string()),
                        Some(NeutralValue::Str(text)) => json!(text.as_ref()),
                        _ => panic!("missing recorded field {name}"),
                    };
                    let event_data = match event.name.as_ref() {
                        OPEN_STORAGE_SLOT => {
                            let NeutralValue::Str(slot) = &event.value else {
                                panic!("storage event lacks the slot");
                            };
                            json!({"slot": slot.as_ref()})
                        }
                        TAKE_STORED_ITEM => {
                            json!({"storage": field("storage"), "item": field("item")})
                        }
                        SELECT_ACTIVE_HAND_EVENT => {
                            json!({"actor": field("actor"), "slot": field("slot")})
                        }
                        name => panic!("unrecorded mail input {name}"),
                    };
                    json!({
                        "actor": actor, "sequence": sequence, "client_tick": client_tick.0,
                        "bound": bound, "event": event.name.as_ref(), "event_data": event_data,
                    })
                }
            };
            self.record("player_input", params);
        }
        let input = PlayerInput {
            client_tick,
            sequence,
            sub_tick: 0,
            payload,
        };
        let result = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(result, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_target(&mut self, seat: usize, target: EntityUid) {
        self.send(seat, "Use", ButtonState::Down, Some(target), true);
    }

    fn open_held(&mut self, seat: usize, bound: bool) {
        self.send(seat, "ActivateItemInHand", ButtonState::Down, None, bound);
    }

    fn hand(&self, seat: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actor(seat)).unwrap()
    }

    fn select_hand(&mut self, seat: usize, slot: &str) {
        let actor = self.world().net_entity(self.actor(seat)).unwrap();
        self.event(
            seat,
            SELECT_ACTIVE_HAND_EVENT,
            NeutralValue::Struct(vec![
                ("actor".into(), NeutralValue::Entity(actor)),
                ("slot".into(), NeutralValue::str(slot)),
            ]),
        );
    }

    fn position(&self, seat: usize) -> Vec2 {
        self.world()
            .get::<Transform>(self.actor(seat))
            .unwrap()
            .local_position()
    }

    fn walk(&mut self, seat: usize, horizontal: bool, goal: f32) {
        let coordinate = |pose: Vec2| if horizontal { pose.x } else { pose.y };
        let delta = goal - coordinate(self.position(seat));
        if delta.abs() < 0.15 {
            return;
        }
        let direction = match (horizontal, delta > 0.0) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.send(seat, direction, ButtonState::Down, None, true);
        for _ in 0..300 {
            if (coordinate(self.position(seat)) - goal) * delta.signum() >= -0.10 {
                self.send(seat, direction, ButtonState::Up, None, true);
                assert!((coordinate(self.position(seat)) - goal).abs() < 0.32);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "seat {seat} could not approach {goal} from {:?}",
            self.position(seat)
        );
    }

    fn approach_mail(&mut self) -> Site {
        let site = live_mailbox(self.world(), self.map()).unwrap().site;
        self.walk(COURIER, true, 12.5);
        self.walk(COURIER, false, 58.5);
        site
    }

    #[cfg(test)]
    fn read_events(&self, seat: usize) -> impl Iterator<Item = &NeutralValue> {
        self.events(seat, GRAND_MAIL_OPENED)
    }

    fn events<'a>(&'a self, seat: usize, name: &'a str) -> impl Iterator<Item = &'a NeutralValue> {
        self.server
            .client(seat)
            .events
            .iter()
            .filter(move |message| message.event.name.as_ref() == name)
            .map(|message| &message.event.value)
    }

    // Controlled identity substitution for the negative gate. The play route above
    // uses only player input for the letter and leaves the released card unchanged.
    fn swap_card(&mut self, body: EntityUid, current: EntityUid, replacement: EntityUid) {
        let world = self.server.runtime_mut().world_mut();
        let source = item_location(world, current).cloned().unwrap();
        transfer(world, current, Some(&source), TransferDestination::Free).unwrap();
        move_to_slot(world, replacement, None, body, "id").unwrap();
    }
}

#[cfg(test)]
pub(crate) fn check_letter(server: &mut TestServer) {
    let mut shift = Shift::new(server, "Quartermaster", None);
    let site = shift.approach_mail();
    shift.send(
        COURIER,
        "Use",
        ButtonState::Down,
        Some(site.teleporter),
        false,
    );
    assert_eq!(shift.receipt(), None);
    shift.use_target(COURIER, site.teleporter);
    let arrived = shift.receipt().expect("one arrived letter");
    assert_eq!(arrived.courier, shift.actor(COURIER));
    assert_eq!(arrived.recipient, shift.actor(ADDRESSEE));
    assert!(at_cell(
        shift.world(),
        arrived.letter,
        site.grid,
        OUTPUT_CELL
    ));
    shift.use_target(COURIER, site.teleporter);
    assert_eq!(shift.receipt(), Some(arrived));

    shift.use_target(COURIER, arrived.letter);
    assert_eq!(shift.hand(COURIER), Some(arrived.letter));
    shift.open_held(COURIER, true);
    assert_eq!(shift.receipt(), Some(arrived));
    shift.walk(COURIER, true, 13.5);
    shift.send(COURIER, "Drop", ButtonState::Down, None, true);
    assert_eq!(shift.hand(COURIER), None);

    shift.walk(ADDRESSEE, false, 58.5);
    shift.use_target(ADDRESSEE, arrived.letter);
    assert_eq!(shift.hand(ADDRESSEE), Some(arrived.letter));
    assert_eq!(shift.receipt(), Some(arrived));
    shift.open_held(ADDRESSEE, false);
    assert_eq!(shift.receipt(), Some(arrived));

    let substitute = shift
        .server
        .runtime_mut()
        .world_mut()
        .spawn_prototype("CargoIDCard")
        .unwrap();
    shift.swap_card(arrived.recipient, arrived.id_card, substitute);
    shift.open_held(ADDRESSEE, true);
    assert_eq!(shift.receipt(), Some(arrived));
    assert_eq!(shift.read_events(ADDRESSEE).count(), 0);
    shift.swap_card(arrived.recipient, substitute, arrived.id_card);

    shift.open_held(ADDRESSEE, true);
    let opened = shift.receipt().expect("letter after opening");
    assert_eq!(
        opened,
        GrandMailReceipt {
            opened: Some(shift.server.tick()),
            ..arrived
        }
    );
    let contents = shift.read_events(ADDRESSEE).next().expect("private letter");
    let net = shift.world().net_entity(arrived.letter).unwrap();
    assert_eq!(contents.field("letter"), Some(&NeutralValue::Entity(net)));
    assert_eq!(contents.field("text"), Some(&NeutralValue::str(CONTENT)));
    assert_eq!(shift.read_events(COURIER).count(), 0);
    shift.open_held(ADDRESSEE, true);
    assert_eq!(shift.receipt(), Some(opened));
    assert_eq!(shift.read_events(ADDRESSEE).count(), 1);
}

#[cfg(test)]
pub(crate) fn check_missing_address(server: &mut TestServer) {
    let mut shift = Shift::new(server, "Passenger", None);
    let site = shift.approach_mail();
    shift.use_target(COURIER, site.teleporter);
    assert_eq!(shift.receipt(), None);
    assert!(matches!(
        live_mailbox(shift.world(), site.map).unwrap().issuance,
        Issuance::Pending
    ));
    assert!(free_floor(shift.world(), site.grid, OUTPUT_CELL, None));
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence_root: Option<&Path>,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let trace = evidence_root.map(|_| evidence::Trace::default());
    let mut shift = Shift::new(server, "Quartermaster", trace);
    let map = verify_map(shift.world());
    assert!(map.entities > 0);
    let site = live_mailbox(shift.world(), shift.map()).unwrap().site;
    let queued = shift.parcel_receipt();
    let due = queued
        .expected_arrival
        .expect("scheduled from RoundStarted");
    assert!(due.0 > shift.server.tick().0);
    assert!(queued.arrived.is_none());
    assert_stored(shift.world(), queued.parcel, site.teleporter);
    assert_stored(shift.world(), queued.payload, queued.parcel);
    assert!(!shift.visible(COURIER, queued.parcel));
    assert!(!shift.visible(ADDRESSEE, queued.payload));
    let teleports = shift.pose_counts();
    shift.observe_parcel(
        COURIER,
        "sealed_inlet",
        "physical_parcel_and_packet_in_round_inlet",
        site,
        json!({"teleports": teleports}),
    );

    shift.server.step(due.0 - shift.server.tick().0 - 1);
    assert_eq!(shift.parcel_receipt(), queued);
    shift.server.step(1);
    let arrived = shift.parcel_receipt();
    assert_eq!(arrived.arrived, Some(due));
    assert_eq!(arrived.parcel, queued.parcel);
    assert_eq!(arrived.payload, queued.payload);
    assert_eq!(arrived.parcel_identity, queued.parcel_identity);
    assert_eq!(arrived.payload_identity, queued.payload_identity);
    assert_eq!(arrived.recipient, Some(shift.actor(ADDRESSEE)));
    assert!(at_cell(
        shift.world(),
        queued.parcel,
        site.grid,
        OUTPUT_CELL
    ));
    assert_stored(shift.world(), queued.payload, queued.parcel);
    assert!(shift.receipt().is_none());
    shift.observe_parcel(
        COURIER,
        "automatic_arrival",
        "original_parcel_arrives_on_scheduled_tick",
        site,
        json!({"cell": [OUTPUT_CELL.x, OUTPUT_CELL.y]}),
    );

    shift.approach_mail();
    shift.use_target(COURIER, queued.parcel);
    assert_eq!(shift.hand(COURIER), Some(queued.parcel));
    assert!(!shift.visible(COURIER, queued.payload));
    shift.observe_parcel(
        COURIER,
        "courier_custody",
        "courier_holds_original_sealed_parcel",
        site,
        json!({"payload_visible": shift.visible(COURIER, queued.payload)}),
    );
    let session = shift.server.session(COURIER).unwrap();
    let viewer = PrivateContainerViewer {
        actor: shift.actor(COURIER),
        connection: session.connection(),
        generation: session.control_generation(),
        round: queued.round,
    };
    assert_eq!(
        viewer.current_actor(shift.world()),
        Some(shift.actor(COURIER))
    );
    let world = shift.server.runtime_mut().world_mut();
    world.add_component(queued.parcel, viewer).unwrap();
    world.add_component(queued.payload, AlwaysVisible).unwrap();
    shift.record(
        "controlled_visibility",
        json!({
            "actor": shift.net(shift.actor(COURIER)), "parcel": shift.net(queued.parcel),
            "payload": shift.net(queued.payload), "enabled": true,
        }),
    );
    shift.record(
        "full_state_request",
        json!({"actor": shift.net(shift.actor(COURIER))}),
    );
    assert!(shift.server.request_full_state(COURIER));
    shift.server.step(1);
    let frame = shift.server.client(COURIER).frames.last().unwrap();
    let parcel_net = shift.world().net_entity(queued.parcel).unwrap();
    let payload_net = shift.world().net_entity(queued.payload).unwrap();
    let full_frame = json!({
        "from_tick": frame.from_tick.0,
        "parcel_in_frame": frame.entities.iter().any(|entity| entity.entity == parcel_net),
        "payload_in_frame": frame.entities.iter().any(|entity| entity.entity == payload_net),
    });
    assert_eq!(frame.from_tick, Tick::ZERO);
    assert!(
        frame
            .entities
            .iter()
            .any(|entry| entry.entity == parcel_net)
    );
    assert!(
        frame
            .entities
            .iter()
            .all(|entry| entry.entity != payload_net)
    );
    shift.observe_parcel(
        COURIER,
        "sealed_full_resync",
        "holder_full_frame_omits_locked_payload",
        site,
        full_frame,
    );
    let world = shift.server.runtime_mut().world_mut();
    assert!(world.remove_component::<PrivateContainerViewer>(queued.parcel));
    assert!(world.remove_component::<AlwaysVisible>(queued.payload));
    shift.record(
        "controlled_visibility",
        json!({
            "actor": shift.net(shift.actor(COURIER)), "parcel": shift.net(queued.parcel),
            "payload": shift.net(queued.payload), "enabled": false,
        }),
    );
    let hand_slot = shift
        .world()
        .get::<Hands>(shift.actor(COURIER))
        .unwrap()
        .active_slot()
        .to_owned();
    shift.event(COURIER, OPEN_STORAGE_SLOT, NeutralValue::str(hand_slot));
    assert_eq!(
        shift
            .world()
            .get::<StorageContainer>(queued.parcel)
            .unwrap()
            .viewer(),
        None
    );
    shift.event(
        COURIER,
        TAKE_STORED_ITEM,
        NeutralValue::Struct(vec![
            ("storage".into(), NeutralValue::Entity(parcel_net)),
            ("item".into(), NeutralValue::Entity(payload_net)),
        ]),
    );
    shift.open_held(COURIER, true);
    assert_eq!(shift.parcel_receipt(), arrived);
    assert_stored(shift.world(), queued.payload, queued.parcel);
    assert_eq!(shift.events(COURIER, GRAND_PARCEL_OPENED).count(), 0);
    shift.observe_parcel(
        COURIER,
        "courier_refused",
        "storage_bypass_and_use_leave_packet_locked",
        site,
        json!({"open_events": shift.events(COURIER, GRAND_PARCEL_OPENED).count()}),
    );

    shift.walk(COURIER, true, 13.5);
    shift.send(COURIER, "Drop", ButtonState::Down, None, true);
    shift.walk(ADDRESSEE, false, 58.5);
    shift.use_target(ADDRESSEE, queued.parcel);
    assert_eq!(shift.hand(ADDRESSEE), Some(queued.parcel));
    assert!(!shift.visible(ADDRESSEE, queued.payload));
    shift.observe_parcel(
        ADDRESSEE,
        "ordinary_handoff",
        "same_parcel_held_by_addressee",
        site,
        json!({"payload_visible": shift.visible(ADDRESSEE, queued.payload)}),
    );
    shift.open_held(ADDRESSEE, false);
    assert_eq!(shift.parcel_receipt(), arrived);
    shift.observe_parcel(
        ADDRESSEE,
        "unbound_refused",
        "unbound_activation_leaves_packet_locked",
        site,
        json!({"open_events": shift.events(ADDRESSEE, GRAND_PARCEL_OPENED).count()}),
    );

    let recipient = arrived.recipient.unwrap();
    let original_card = arrived.id_card.unwrap();
    let substitute = shift
        .server
        .runtime_mut()
        .world_mut()
        .spawn_prototype("CargoIDCard")
        .unwrap();
    shift.swap_card(recipient, original_card, substitute);
    shift.record("controlled_worn_id", json!({
        "actor": shift.net(recipient), "removed": shift.net(original_card), "worn": shift.net(substitute),
    }));
    shift.open_held(ADDRESSEE, true);
    assert_eq!(shift.parcel_receipt(), arrived);
    assert_eq!(shift.events(ADDRESSEE, GRAND_PARCEL_OPENED).count(), 0);
    assert_stored(shift.world(), queued.payload, queued.parcel);
    shift.observe_parcel(
        ADDRESSEE,
        "wrong_id_refused",
        "substitute_id_leaves_packet_locked",
        site,
        json!({"worn_card": shift.net(worn_card(shift.world(), recipient).unwrap().0)}),
    );
    shift.swap_card(recipient, substitute, original_card);
    shift.record("controlled_worn_id", json!({
        "actor": shift.net(recipient), "removed": shift.net(substitute), "worn": shift.net(original_card),
    }));

    let hands = shift.world().get::<Hands>(recipient).unwrap();
    let active_slot = hands.active_slot().to_owned();
    let spare_slot = hands
        .slots()
        .iter()
        .find(|slot| slot.as_str() != active_slot.as_str())
        .unwrap()
        .clone();
    // Controlled occupied hand; the player clears it using the ordinary controls.
    let world = shift.server.runtime_mut().world_mut();
    let wrench = world.spawn_prototype("Wrench").unwrap();
    move_to_slot(world, wrench, None, recipient, &spare_slot).unwrap();
    place(world, wrench, Some(recipient), Vec2::ZERO, 0.0).unwrap();
    shift.record(
        "controlled_second_hand",
        json!({
            "actor": shift.net(recipient), "item": shift.net(wrench), "slot": spare_slot,
        }),
    );
    shift.open_held(ADDRESSEE, true);
    assert_eq!(shift.parcel_receipt(), arrived);
    assert_stored(shift.world(), queued.payload, queued.parcel);
    shift.observe_parcel(
        ADDRESSEE,
        "other_hand_busy",
        "occupied_other_hand_leaves_packet_locked",
        site,
        json!({"item": shift.net(equipped_item(shift.world(), recipient, &spare_slot).unwrap()),
            "slot": spare_slot}),
    );
    shift.select_hand(ADDRESSEE, &spare_slot);
    assert_eq!(shift.hand(ADDRESSEE), Some(wrench));
    shift.send(ADDRESSEE, "Drop", ButtonState::Down, None, true);
    shift.select_hand(ADDRESSEE, &active_slot);
    assert_eq!(shift.hand(ADDRESSEE), Some(queued.parcel));

    shift.open_held(ADDRESSEE, true);
    let opened = shift.parcel_receipt();
    assert_eq!(
        opened,
        GrandParcelReceipt {
            opened: Some(shift.server.tick()),
            ..arrived
        }
    );
    assert_eq!(shift.hand(ADDRESSEE), Some(queued.parcel));
    assert!(matches!(
        item_location(shift.world(), queued.payload),
        Some(ItemLocation::Equipment(place))
            if place.owner == recipient && place.slot == spare_slot
    ));
    assert_eq!(
        shift
            .world()
            .get::<Transform>(queued.payload)
            .and_then(Transform::parent),
        Some(recipient)
    );
    assert_eq!(
        shift
            .world()
            .get::<Item>(queued.payload)
            .unwrap()
            .identity(),
        queued.payload_identity
    );
    assert_eq!(
        shift
            .world()
            .get::<StorageContainer>(queued.parcel)
            .unwrap()
            .grid()
            .items()
            .count(),
        0
    );
    let event = shift
        .events(ADDRESSEE, GRAND_PARCEL_OPENED)
        .next()
        .expect("private parcel receipt");
    assert_eq!(
        event.field("parcel"),
        Some(&NeutralValue::Entity(parcel_net))
    );
    assert_eq!(
        event.field("payload"),
        Some(&NeutralValue::Entity(payload_net))
    );
    assert_eq!(shift.events(COURIER, GRAND_PARCEL_OPENED).count(), 0);
    shift.record("full_state_request", json!({"actor": shift.net(recipient)}));
    assert!(shift.server.request_full_state(ADDRESSEE));
    shift.server.step(1);
    let frame = shift.server.client(ADDRESSEE).frames.last().unwrap();
    let from_tick = frame.from_tick;
    let payload_in_frame = frame
        .entities
        .iter()
        .any(|entry| entry.entity == payload_net);
    assert_eq!(frame.from_tick, Tick::ZERO);
    assert!(
        frame
            .entities
            .iter()
            .any(|entry| entry.entity == payload_net)
    );
    shift.observe_parcel(
        ADDRESSEE,
        "exact_id_extraction",
        "original_packet_released_to_other_hand",
        site,
        json!({"from_tick": from_tick.0, "payload_in_frame": payload_in_frame,
            "worn_card": shift.net(worn_card(shift.world(), recipient).unwrap().0),
            "recipient_events": shift.events(ADDRESSEE, GRAND_PARCEL_OPENED).count(),
            "courier_events": shift.events(COURIER, GRAND_PARCEL_OPENED).count()}),
    );
    shift.open_held(ADDRESSEE, true);
    assert_eq!(shift.parcel_receipt(), opened);
    assert_eq!(shift.events(ADDRESSEE, GRAND_PARCEL_OPENED).count(), 1);
    assert_eq!(shift.pose_counts(), teleports);
    shift.observe_parcel(
        ADDRESSEE,
        "one_extraction",
        "repeat_preserves_same_packet_and_private_receipt",
        site,
        json!({"teleports": shift.pose_counts(),
            "recipient_events": shift.events(ADDRESSEE, GRAND_PARCEL_OPENED).count(),
            "courier_events": shift.events(COURIER, GRAND_PARCEL_OPENED).count()}),
    );
    if let Some(root) = evidence_root {
        shift.trace.take().unwrap().write(&shift, root, map);
    }
}

#[cfg(test)]
pub(crate) fn check_blocked_outlet(server: &mut TestServer) {
    let mut shift = Shift::new(server, "Quartermaster", None);
    let site = live_mailbox(shift.world(), shift.map()).unwrap().site;
    let queued = shift.parcel_receipt();
    let due = queued.expected_arrival.unwrap();
    // Controlled occupancy before the scheduled attempt. The courier clears it using
    // the usual pickup command, without touching the queue or its identities.
    let world = shift.server.runtime_mut().world_mut();
    let obstruction = world.spawn_prototype("Wrench").unwrap();
    place(
        world,
        obstruction,
        Some(site.grid),
        center(OUTPUT_CELL),
        0.0,
    )
    .unwrap();
    shift.server.step(due.0 - shift.server.tick().0 + 2);
    assert_eq!(shift.parcel_receipt(), queued);
    assert_stored(shift.world(), queued.parcel, site.teleporter);
    assert_stored(shift.world(), queued.payload, queued.parcel);

    shift.approach_mail();
    shift.use_target(COURIER, obstruction);
    assert_eq!(shift.hand(COURIER), Some(obstruction));
    shift.server.step(2);
    let arrived = shift.parcel_receipt();
    assert!(arrived.arrived.is_some_and(|tick| tick.0 > due.0));
    assert_eq!(arrived.parcel_identity, queued.parcel_identity);
    assert_eq!(arrived.payload_identity, queued.payload_identity);
    assert!(at_cell(
        shift.world(),
        queued.parcel,
        site.grid,
        OUTPUT_CELL
    ));
    assert_stored(shift.world(), queued.payload, queued.parcel);
}

fn assert_stored(world: &World, entity: EntityUid, owner: EntityUid) {
    assert!(
        matches!(item_location(world, entity), Some(ItemLocation::Storage(place)) if place.owner == owner)
    );
    assert_eq!(
        world.get::<Transform>(entity).and_then(Transform::parent),
        Some(owner)
    );
}
