use std::collections::BTreeMap;

use crucible_ecs::{NetEntity, Tick};
use crucible_interaction::SELECT_ACTIVE_HAND_EVENT;
use crucible_loop::RoundPhase;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ClientEvent, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::set_preferences;
use crucible_testkit::TestServer;
use serde_json::json;

use super::*;

use evidence::Trace;

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 64_027;
const CREW: [(&str, &str); 3] = [
    ("k64-engineer", "StationEngineer"),
    ("k64-assistant", "TechnicalAssistant"),
    ("k64-witness", "ChiefEngineer"),
];

struct Shift<'a> {
    server: &'a mut TestServer,
    seats: [usize; 3],
    sequence: [u32; 3],
    trace: Trace,
}

impl<'a> Shift<'a> {
    fn start(server: &'a mut TestServer, enabled: bool) -> Self {
        if enabled {
            server.runtime_mut().world_mut().insert_resource(Enabled);
        }
        let seats = CREW.map(|(name, role)| {
            let seat = server.join_lobby(name).unwrap();
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.into(), RolePriority::High)]),
            );
            seat
        });
        let mut shift = Self {
            server,
            seats,
            sequence: [0; 3],
            trace: Trace::default(),
        };
        shift.start_round();
        shift.trace.admit(shift.server, shift.seats);
        shift
    }

    fn start_round(&mut self) {
        for seat in self.seats {
            self.server.set_ready(seat, true);
        }
        self.trace.action(self.server, "operator_start");
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
        for (index, (_, role)) in CREW.iter().enumerate() {
            let id = equipped_item(self.world(), self.body(index), "id").unwrap();
            assert_eq!(
                self.world()
                    .get::<crucible_roles::RoleDocument>(id)
                    .unwrap()
                    .role,
                *role,
            );
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn body(&self, index: usize) -> EntityUid {
        self.server
            .session(self.seats[index])
            .unwrap()
            .entity()
            .unwrap()
    }

    fn site(&self) -> Site {
        current(self.world()).unwrap()
    }

    fn net(&self, item: EntityUid) -> NetEntity {
        self.world().net_entity(item).unwrap()
    }

    fn input(&mut self, index: usize, payload: InputPayload, bound: bool) {
        self.sequence[index] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence[index],
            payload,
        };
        let seat = self.seats[index];
        self.trace.input(self.server, seat, &input, bound);
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    fn button(&mut self, index: usize, function: &str, target: Option<EntityUid>) {
        self.command(index, function, ButtonState::Down, target);
    }

    fn command(
        &mut self,
        index: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
    ) {
        self.input(
            index,
            InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|item| self.net(item)),
            }),
            true,
        );
    }

    fn swap_hand(&mut self, index: usize) {
        let actor = self.body(index);
        let hands = self.world().get::<Hands>(actor).unwrap();
        let slot = hands
            .slots()
            .iter()
            .find(|slot| slot.as_str() != hands.active_slot())
            .unwrap();
        self.input(
            index,
            InputPayload::Event(ClientEvent {
                name: SELECT_ACTIVE_HAND_EVENT.into(),
                value: N::Struct(vec![
                    ("actor".into(), N::Entity(self.net(actor))),
                    ("slot".into(), N::str(slot.as_str())),
                ]),
            }),
            true,
        );
    }

    /// The ordinary shift keeps the devices farther from the spawn point than the lone site.
    fn approach(&mut self, index: usize, item: EntityUid) {
        let at = |shift: &Self, entity| {
            shift
                .world()
                .get::<Transform>(entity)
                .unwrap()
                .local_position()
        };
        let actor = self.body(index);
        let goal = at(self, item);
        if (at(self, actor) - goal).length() <= 1.4 {
            return;
        }
        for (along_x, goal) in [(true, goal.x + 1.0), (false, goal.y)] {
            let left = |shift: &Self| {
                let point = at(shift, actor);
                goal - if along_x { point.x } else { point.y }
            };
            let delta = left(self);
            if delta.abs() < 0.2 {
                continue;
            }
            let function = match (along_x, delta > 0.0) {
                (true, true) => MOVE_RIGHT,
                (true, false) => MOVE_LEFT,
                (false, true) => MOVE_UP,
                (false, false) => MOVE_DOWN,
            };
            self.command(index, function, ButtonState::Down, None);
            for _ in 0..300 {
                if left(self) * delta.signum() <= 0.1 {
                    break;
                }
                self.server.step(1);
            }
            self.command(index, function, ButtonState::Up, None);
            assert!(left(self).abs() < 0.4, "the way to the device is blocked");
        }
    }

    fn acquire_device(&mut self, index: usize, kit: Kit) {
        self.approach(index, kit.pda);
        let actor = self.body(index);        self.button(index, "Use", Some(kit.pda));
        assert_eq!(active_hand_item(self.world(), actor), Ok(Some(kit.pda)));
        self.button(index, "Use", Some(kit.pda));
        let panel = self.events(index, PANEL).last().copied().unwrap();
        assert_eq!(panel.field("pda"), Some(&N::Entity(self.net(kit.pda))));
        assert_eq!(panel.field("ready"), Some(&N::Bool(false)));
    }

    fn fit_cartridge(&mut self, index: usize, kit: Kit) {
        self.swap_hand(index);
        self.button(index, "Use", Some(kit.cartridge));
        let actor = self.body(index);
        assert_eq!(
            active_hand_item(self.world(), actor),
            Ok(Some(kit.cartridge))
        );
        let item = self.world().get::<Item>(kit.cartridge).unwrap();
        let (identity, revision) = (item.identity(), item.location_revision());
        self.button(index, "Use", Some(kit.pda));
        assert_eq!(active_hand_item(self.world(), actor), Ok(None));
        assert_eq!(
            equipped_item(self.world(), kit.pda, SLOT),
            Some(kit.cartridge)
        );
        let world = self.world();
        assert_eq!(
            world.get::<Transform>(kit.cartridge).unwrap().parent(),
            Some(kit.pda)
        );
        let inserted = world.get::<Item>(kit.cartridge).unwrap();
        assert_eq!(inserted.identity(), identity);
        assert!(inserted.location_revision() > revision);
    }

    fn send_message(
        &mut self,
        index: usize,
        from: NetEntity,
        to: NetEntity,
        text: &str,
        bound: bool,
    ) {
        self.input(
            index,
            InputPayload::Event(ClientEvent {
                name: SEND.into(),
                value: N::Struct(vec![
                    ("from".into(), N::Entity(from)),
                    ("to".into(), N::Entity(to)),
                    ("text".into(), N::str(text)),
                    ("sender".into(), N::str("client-supplied name")),
                ]),
            }),
            bound,
        );
    }

    fn events(&self, index: usize, name: &str) -> Vec<&N> {
        self.server
            .client(self.seats[index])
            .events
            .iter()
            .filter(|event| event.event.name.as_ref() == name)
            .map(|event| &event.event.value)
            .collect()
    }

    fn messages_seen(&self) -> [usize; 3] {
        [0, 1, 2].map(|index| self.events(index, MESSAGE).len())
    }

    fn contact(&mut self, index: usize, device: EntityUid, peer: EntityUid) -> NetEntity {
        self.button(index, "Use", Some(device));
        let panel = self.events(index, PANEL).last().copied().unwrap();
        assert_eq!(panel.field("ready"), Some(&N::Bool(true)));
        let Some(N::List(contacts)) = panel.field("contacts") else {
            panic!("PDA panel omitted its live contacts");
        };
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].field("name"), Some(&N::str(CREW[1 - index].0)));
        let Some(N::Entity(address)) = contacts[0].field("pda") else {
            panic!("PDA contact omitted its device address");
        };
        assert_eq!(*address, self.net(peer));
        *address
    }
}

fn pda_route<T>(server: &mut TestServer, witness: impl FnOnce(&World) -> T) -> (Shift<'_>, T) {
    let mut shift = Shift::start(server, true);
    let map = witness(shift.world());
    let site = shift.site();
    let [engineer, assistant] = site.kits;
    let from = shift.net(engineer.pda);
    let to = shift.net(assistant.pda);
    let cart_net = [engineer, assistant].map(|kit| shift.net(kit.cartridge));
    let devices = [from.to_string(), to.to_string()];
    let cartridges = cart_net.map(|item| item.to_string());
    let crew = [0, 1, 2].map(|index| shift.net(shift.body(index)).to_string());
    let contacts = [devices[1].clone(), devices[0].clone()];
    shift.acquire_device(0, engineer);
    shift.acquire_device(1, assistant);
    let initial_slots = [engineer, assistant].map(|kit| {
        equipped_item(shift.world(), kit.pda, SLOT).map(|item| shift.net(item).to_string())
    });
    shift.trace.observe(
        shift.server,
        "ordinary_crew_pick_up_pdas",
        &crew[0],
        &devices[0],
        json!({"crew": crew, "devices": devices, "cartridges": cartridges, "slots": initial_slots}),
    );
    shift.send_message(0, from, to, "Route before installation", true);
    let before_installation = shift.messages_seen();
    assert_eq!(before_installation, [0, 0, 0]);
    shift.fit_cartridge(0, engineer);
    shift.send_message(0, from, to, "The second PDA has no cartridge", true);
    let half_installed = shift.messages_seen();
    assert_eq!(half_installed, [0, 0, 0]);
    let half_slots = [engineer, assistant].map(|kit| {
        equipped_item(shift.world(), kit.pda, SLOT).map(|item| shift.net(item).to_string())
    });
    shift.trace.observe(
        shift.server,
        "missing_cartridges_block_exchange",
        &crew[0],
        &devices[1],
        json!({"no_cartridge_deliveries": before_installation,
               "one_cartridge_deliveries": half_installed, "one_cartridge_slots": half_slots}),
    );
    shift.fit_cartridge(1, assistant);
    let fitted = shift.server.tick().0;

    let to = shift.contact(0, engineer.pda, assistant.pda);
    let from = shift.contact(1, assistant.pda, engineer.pda);
    assert!(shift.events(2, PANEL).is_empty());
    let slots = [engineer, assistant].map(|kit| {
        shift
            .net(equipped_item(shift.world(), kit.pda, SLOT).unwrap())
            .to_string()
    });
    let parents = [engineer, assistant].map(|kit| {
        let parent = shift
            .world()
            .get::<Transform>(kit.cartridge)
            .unwrap()
            .parent()
            .unwrap();
        shift.net(parent).to_string()
    });
    let witness_panels = shift.events(2, PANEL).len();
    shift.trace.observe(
        shift.server, "fitted_cartridges_enable_live_contacts", &crew[0], &devices[0],
        json!({"slots": slots, "parents": parents, "contact_addresses": contacts, "fitted_tick": fitted,
               "witness_panels": witness_panels}),
    );
    shift.send_message(0, from, to, "Unbound request", false);
    shift.send_message(0, to, from, "The wrong source device", true);
    shift.send_message(0, from, to, "   ", true);
    let refused = shift.messages_seen();
    assert_eq!(refused, [0, 0, 0]);
    shift.trace.observe(
        shift.server,
        "invalid_sends_have_no_delivery",
        &crew[0],
        &devices[1],
        json!({"deliveries": refused}),
    );

    shift.send_message(0, from, to, "  Verify the deck report.  ", true);
    let first = shift.server.tick().0;
    shift.send_message(1, to, from, "Deck report received.", true);
    let reply = shift.server.tick().0;
    assert_eq!(shift.messages_seen(), [2, 2, 0]);
    for index in 0..2 {
        let events = shift.events(index, MESSAGE);
        for (event, (sender, receiver, name, text)) in events.into_iter().zip([
            (from, to, CREW[0].0, "Verify the deck report."),
            (to, from, CREW[1].0, "Deck report received."),
        ]) {
            assert_eq!(event.field("from"), Some(&N::Entity(sender)));
            assert_eq!(event.field("to"), Some(&N::Entity(receiver)));
            assert_eq!(event.field("sender"), Some(&N::str(name)));
            assert_eq!(event.field("text"), Some(&N::str(text)));
        }
    }
    let inboxes = shift
        .seats
        .map(|seat| evidence::messages(shift.server, seat));
    shift.trace.observe(
        shift.server,
        "private_request_and_reply_are_attributed",
        &crew[0],
        &devices[1],
        json!({"deliveries": inboxes, "request_tick": first, "reply_tick": reply}),
    );

    shift.swap_hand(1);
    shift.button(1, "Drop", None);
    assert!(equipment_location(shift.world(), assistant.pda).is_none());
    assert_eq!(
        equipped_item(shift.world(), assistant.pda, SLOT),
        Some(assistant.cartridge)
    );
    shift.send_message(0, from, to, "An unattended receiver", true);
    let dropped = shift.messages_seen();
    assert_eq!(dropped, [2, 2, 0]);
    let retained =
        equipped_item(shift.world(), assistant.pda, SLOT).map(|item| shift.net(item).to_string());
    shift.trace.observe(
        shift.server, "dropped_pda_is_unavailable", &crew[0], &devices[1],
        json!({"unattended": to.to_string(), "retained_cartridge": retained, "deliveries": dropped}),
    );

    shift.trace.action(shift.server, "operator_end");
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("K-64 route complete");
    for _ in 0..90 {
        shift.server.step(1);
        if shift.server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
    }
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Site>().is_none());
    for kit in site.kits {
        assert!(shift.world().terminating_or_deleted(kit.pda));
        assert!(shift.world().terminating_or_deleted(kit.cartridge));
    }
    shift.start_round();
    let fresh = shift.site();
    assert_ne!(fresh.round, site.round);
    assert!(
        fresh
            .kits
            .iter()
            .all(|kit| !ready(shift.world(), fresh, kit.pda))
    );
    let new_devices = fresh.kits.map(|kit| shift.net(kit.pda).to_string());
    let new_slots = fresh.kits.map(|kit| {
        equipped_item(shift.world(), kit.pda, SLOT).map(|item| shift.net(item).to_string())
    });
    shift.trace.observe(
        shift.server,
        "normal_restart_clears_old_devices",
        &crew[0],
        &devices[0],
        json!({"old_devices": devices, "old_cartridges": cartridges, "new_devices": new_devices,
               "new_round": fresh.round, "new_slots": new_slots}),
    );
    eprintln!(
        "K64 round={} installed={fitted} sent={first} replied={reply} pdas={from},{to} \
         cartridges={},{} next_round={}",
        site.round, cart_net[0], cart_net[1], fresh.round,
    );
    (shift, map)
}
