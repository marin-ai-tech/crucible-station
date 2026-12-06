use std::{collections::BTreeMap, path::Path};

use crucible_ecs::NetEntity;
use crucible_items::STORE_HELD_ITEM;
use crucible_loop::RoundPhase;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ClientEvent, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{round_role, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::*;

mod evidence;
use evidence::{CASE, Trace};

pub(super) const OFFICER: usize = 0;
const SUBJECT: usize = 1;
const WITNESS: usize = 2;
pub(crate) const PRESET: &str = "StationGrand";

pub(crate) const SEED: u64 = 47_026;
const PARTY: [(&str, &str); 3] = [
    ("h47-security", "SecurityOfficer"),
    ("h47-subject", "Passenger"),
    ("h47-witness", "Passenger"),
];

pub(super) struct Shift<'server> {
    pub(super) server: &'server mut TestServer,
    seats: Vec<usize>,
    sequence: [u32; 3],
    actions: Option<Vec<Value>>,
}

impl<'server> Shift<'server> {
    pub(super) fn start(server: &'server mut TestServer, crew: usize) -> Self {
        let mut seats = Vec::new();
        for (name, role) in &PARTY[..crew] {
            let seat = server.join_lobby(name).unwrap();
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([((*role).into(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
            seats.push(seat);
        }
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        let shift = Self {
            server,
            seats,
            sequence: [0; 3],
            actions: None,
        };
        for (index, (_, role)) in PARTY[..crew].iter().enumerate() {
            assert_eq!(
                round_role(shift.world(), shift.actor(index)).as_deref(),
                Some(*role)
            );
        }
        shift
    }

    pub(super) fn world(&self) -> &World {
        self.server.runtime().world()
    }

    pub(super) fn actor(&self, index: usize) -> EntityUid {
        self.server
            .session(self.seats[index])
            .unwrap()
            .entity()
            .unwrap()
    }

    fn net(&self, entity: EntityUid) -> NetEntity {
        self.world().net_entity(entity).unwrap()
    }

    fn records(&self) -> &Records {
        self.world().resource::<Records>().unwrap()
    }

    fn position(&self, index: usize) -> Vec2 {
        self.world()
            .get::<Transform>(self.actor(index))
            .unwrap()
            .world_position()
    }

    fn send(&mut self, index: usize, payload: InputPayload, bound: bool) {
        self.sequence[index] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence[index],
            payload,
        };
        let generation = bound.then(|| {
            self.server
                .session(self.seats[index])
                .unwrap()
                .control_generation()
        });
        self.record_input(index, &input, generation);
        let seat = self.seats[index];
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    fn send_stale(&mut self, payload: InputPayload) {
        use crucible_replication::ReplicationState;

        self.sequence[OFFICER] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence[OFFICER],
            payload,
        };
        let seat = self.seats[OFFICER];
        let user = self.server.user(seat).clone();
        let session = self.server.session(seat).unwrap();
        let connection = session.connection();
        let generation = session.control_generation().checked_sub(1).unwrap();
        let origin = InputControl {
            entity: self.actor(OFFICER),
            generation,
            round: self.server.runtime().rounds().round(),
            track_held: false,
        };
        self.record_input(OFFICER, &input, Some(generation));
        {
            let mut model = self.world().resource::<ReplicationState>().unwrap().lock();
            model.set_input_connection(&user, connection);
            assert_eq!(
                model.receive_bound_input(&user, input, origin),
                InputReceipt::Queued
            );
        }
        self.server.step(1);
    }

    fn record_action(&mut self, operation: &str, details: Value) {
        if let Some(actions) = &mut self.actions {
            actions.push(json!({
                "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": self.server.tick().0, "operation": operation, "details": details,
            }));
        }
    }

    fn record_input(&mut self, index: usize, input: &PlayerInput, generation: Option<u64>) {
        if self.actions.is_some() {
            let mut details = evidence::input(input);
            details["actor"] = json!(self.net(self.actor(index)).to_string());
            details["generation"] = json!(generation);
            details["current_generation"] = json!(
                self.server
                    .session(self.seats[index])
                    .unwrap()
                    .control_generation()
            );
            self.record_action("input", details);
        }
    }

    fn command(
        &mut self,
        index: usize,
        function: &str,
        state: ButtonState,
        target: Option<NetEntity>,
    ) {
        self.send(
            index,
            InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target,
            }),
            true,
        );
    }

    fn walk(&mut self, index: usize, horizontal: bool, goal: f32) {
        let coordinate = |test: &Self| {
            let p = test.position(index);
            if horizontal { p.x } else { p.y }
        };
        let increasing = coordinate(self) < goal;
        let move_fn = match (horizontal, increasing) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.command(index, move_fn, ButtonState::Down, None);
        for _ in 0..450 {
            let at = coordinate(self);
            if (increasing && at >= goal) || (!increasing && at <= goal) {
                self.command(index, move_fn, ButtonState::Up, None);
                self.server.step(3);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "{} stopped at {:?} on the way to {goal}",
            PARTY[index].1,
            self.position(index)
        );
    }

    fn open(&mut self, index: usize, terminal: NetEntity) {
        self.command(index, "Use", ButtonState::Down, Some(terminal));
        self.server.step(2);
    }

    pub(super) fn view(&self, index: usize) -> Option<&N> {
        let client = self.server.client(self.seats[index]);
        client
            .entities
            .get(&client.net_entity)?
            .component(view::COMPONENT)
    }

    fn panel(&self) -> &N {
        self.view(OFFICER).unwrap().field("panel").unwrap()
    }

    fn markers(&self) -> &[N] {
        let Some(N::List(markers)) = self.view(OFFICER).and_then(|value| value.field("markers"))
        else {
            return &[];
        };
        markers
    }

    fn no_wire_leak(&self, officer: NetEntity) {
        for party in [SUBJECT, WITNESS] {
            let client = self.server.client(self.seats[party]);
            assert!(
                client.entities.contains_key(&officer),
                "negative viewer needs PVS overlap"
            );
            assert!(
                client
                    .entities
                    .values()
                    .all(|state| state.component(view::COMPONENT).is_none())
            );
            assert!(
                client
                    .frames
                    .iter()
                    .all(|frame| frame.entities.iter().all(|entry| {
                        entry.component(view::COMPONENT).is_none()
                            && entry.component_set.as_ref().is_none_or(|components| {
                                components
                                    .iter()
                                    .all(|component| component.as_ref() != view::COMPONENT)
                            })
                    }))
            );
        }
    }

    fn full(&mut self, index: usize) {
        self.record_action(
            "request_full_frame",
            json!({
                "actor": self.net(self.actor(index)).to_string(),
            }),
        );
        assert!(self.server.request_full_state(self.seats[index]));
        self.server.step(2);
    }

    fn toggle_id(&mut self) {
        self.send(
            OFFICER,
            InputPayload::Event(ClientEvent {
                name: STORE_HELD_ITEM.into(),
                value: N::str("id"),
            }),
            true,
        );
        self.server.step(2);
    }
}

fn uint(value: Option<&N>) -> u64 {
    let Some(N::UInt(value)) = value else {
        panic!("missing unsigned field")
    };
    *value
}

fn request(
    terminal: NetEntity,
    window: u64,
    record: u64,
    revision: u64,
    value: Status,
) -> InputPayload {
    InputPayload::Event(ClientEvent {
        name: WRITE_EVENT.into(),
        value: N::Struct(vec![
            ("terminal".into(), N::Entity(terminal)),
            ("window".into(), N::UInt(window)),
            ("record".into(), N::UInt(record)),
            ("revision".into(), N::UInt(revision)),
            ("status".into(), N::str(value.label())),
        ]),
    })
}

pub(super) fn records_route(
    server: &mut TestServer,
    root: Option<&Path>,
    mut signed_witness: Option<&mut dyn FnMut(&World) -> String>,
) {
    let mut shift = Shift::start(server, 3);
    let signed_map = signed_witness
        .as_mut()
        .map(|witness| witness(shift.world()));
    let mut trace = root.map(|_| Trace::start(&mut shift));
    let mut observe = |shift: &Shift, id: &str, extra: Value| {
        if let Some(trace) = &mut trace {
            trace.observe(shift, id, extra);
        }
    };
    let site = shift.records().site;
    let terminal = shift.net(site.terminal);
    let officer = shift.net(shift.actor(OFFICER));
    let subject = shift.net(shift.actor(SUBJECT));
    let witness = shift.net(shift.actor(WITNESS));
    observe(&shift, "ordinary_records_party_admitted", json!({}));
    shift.walk(OFFICER, true, 43.7);
    shift.walk(OFFICER, false, 16.4);
    shift.walk(SUBJECT, true, 43.2);
    shift.walk(WITNESS, true, 42.0);

    shift.open(WITNESS, terminal);
    shift.no_wire_leak(officer);
    assert!(shift.records().entries.is_empty());
    observe(&shift, "unprivileged_use_keeps_records_private", json!({}));
    shift.open(OFFICER, terminal);
    let panel = shift.panel();
    let window = uint(panel.field("window"));
    let Some(N::List(rows)) = panel.field("rows") else {
        panic!("missing roster")
    };
    let row_for = |actor| {
        rows.iter()
            .find(|row| row.field("actor") == Some(&N::Entity(actor)))
            .unwrap()
    };
    let target_record = uint(row_for(subject).field("record"));
    let witness_record = uint(row_for(witness).field("record"));
    assert_ne!(target_record, witness_record);
    let before = uint(row_for(subject).field("revision"));
    assert_eq!(row_for(subject).field("status"), Some(&N::str("clear")));
    assert!(shift.markers().is_empty());
    observe(
        &shift,
        "authorized_panel_identifies_exact_subject",
        json!({
            "subject_record": target_record, "witness_record": witness_record, "window": window,
        }),
    );
    let wanted = request(terminal, window, target_record, before, Status::Wanted);
    shift.send(WITNESS, wanted.clone(), true);
    shift.send(OFFICER, wanted.clone(), false);
    shift.send_stale(wanted.clone());
    assert_eq!(shift.records().entries[&target_record].revision, before);
    observe(
        &shift,
        "unbound_wrong_seat_and_old_generation_refused",
        json!({}),
    );
    shift.send(OFFICER, wanted.clone(), true);
    let expected = [N::Struct(vec![
        ("actor".into(), N::Entity(subject)),
        ("icon".into(), N::str("wanted")),
        ("revision".into(), N::UInt(before + 1)),
    ])];
    assert_eq!(shift.markers(), expected);
    assert_eq!(shift.records().entries[&witness_record].revision, 0);
    observe(
        &shift,
        "wanted_revision_marks_only_exact_subject",
        json!({}),
    );
    shift.send(OFFICER, wanted, true);
    assert_eq!(shift.records().entries[&target_record].revision, before + 1);
    for seat in [OFFICER, SUBJECT, WITNESS] {
        shift.full(seat);
    }
    shift.no_wire_leak(officer);
    assert_eq!(shift.markers(), expected);
    observe(
        &shift,
        "replay_and_full_frames_keep_one_private_marker",
        json!({}),
    );

    let card = equipped_item(shift.world(), shift.actor(OFFICER), "id").unwrap();
    let old_window_clear = request(terminal, window, target_record, before + 1, Status::Clear);
    shift.toggle_id();
    assert_eq!(
        active_hand_item(shift.world(), shift.actor(OFFICER)).unwrap(),
        Some(card)
    );
    assert!(shift.view(OFFICER).is_none());
    shift.full(OFFICER);
    assert!(shift.view(OFFICER).is_none());
    shift.send(OFFICER, old_window_clear.clone(), true);
    assert_eq!(shift.records().entries[&target_record].revision, before + 1);
    observe(
        &shift,
        "credential_removal_clears_hud_and_refuses_change",
        json!({}),
    );
    shift.toggle_id();
    assert_eq!(
        equipped_item(shift.world(), shift.actor(OFFICER), "id"),
        Some(card)
    );
    assert_eq!(shift.markers(), expected);
    shift.send(OFFICER, old_window_clear, true);
    assert_eq!(shift.records().entries[&target_record].revision, before + 1);
    observe(&shift, "restored_credential_rejects_old_window", json!({}));

    shift.walk(OFFICER, false, 21.15);
    assert!(shift.markers().is_empty());
    shift.full(OFFICER);
    assert!(shift.view(OFFICER).is_none());
    observe(
        &shift,
        "ordinary_movement_out_of_range_clears_marker",
        json!({}),
    );
    shift.walk(OFFICER, false, 16.7);
    assert_eq!(shift.markers(), expected);
    observe(&shift, "return_to_same_subject_restores_marker", json!({}));

    shift.open(OFFICER, terminal);
    let fresh = uint(shift.panel().field("window"));
    assert_ne!(fresh, window);
    shift.send(
        OFFICER,
        request(terminal, fresh, target_record, before + 1, Status::Clear),
        true,
    );
    assert_eq!(shift.records().entries[&target_record].revision, before + 2);
    assert!(shift.markers().is_empty());
    shift.no_wire_leak(officer);
    observe(
        &shift,
        "fresh_authorized_clear_removes_marker",
        json!({
            "window": fresh,
        }),
    );

    shift.send(
        OFFICER,
        request(terminal, fresh, target_record, before + 2, Status::Wanted),
        true,
    );
    assert_eq!(shift.markers().len(), 1);
    shift.record_action(
        "request_round_restart",
        json!({
            "terminal": terminal.to_string(), "last_markers": shift.markers().len(),
        }),
    );
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("H47 records reset");
    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Records>().is_none());
    assert!(!shift.world().exists(site.terminal));
    for &seat in &shift.seats {
        shift.server.set_ready(seat, true);
    }
    shift.server.runtime_mut().rounds_mut().request_start();
    shift.server.step(2);
    if let Some(witness) = signed_witness {
        assert_eq!(signed_map.as_deref(), Some(witness(shift.world()).as_str()));
    }
    let reset = shift.records();
    assert_ne!(reset.site.round, site.round);
    assert_ne!(reset.site.terminal, site.terminal);
    assert!(reset.entries.is_empty() && reset.windows.is_empty());
    assert!(shift.view(OFFICER).is_none());
    observe(
        &shift,
        "new_round_has_fresh_terminal_and_no_records",
        json!({}),
    );
    if let (Some(trace), Some(root)) = (trace, root) {
        trace.write(&shift, root, signed_map);
    }
}

#[allow(dead_code)] // Built-in tests use the same route without a signed-map witness.
pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    mut signed_witness: impl FnMut(&World) -> String,
) {
    records_route(server, Some(root), Some(&mut signed_witness));
}
