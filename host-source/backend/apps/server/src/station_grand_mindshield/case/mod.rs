use std::{collections::BTreeMap, path::Path};

use crucible_ecs::Tick;
use crucible_items::{equipment_location, equipped_item, move_to_slot, unequip};
use crucible_loop::RoundPhase;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, character_info, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::*;

mod evidence;
use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";

pub(crate) const SEED: u64 = 500_421;
pub(super) const HEAD: usize = 0;
const MEDIC: usize = 1;
const RECRUITER: usize = 2;
const ASSISTANT: usize = 3;
const CREW: [(&str, &str); 4] = [
    ("h50-chief", CHIEF),
    ("h50-medic", "ChiefMedicalOfficer"),
    ("h50-engineer", ENGINEER),
    ("h50-assistant", "TechnicalAssistant"),
];

pub(super) struct Shift<'server> {
    server: &'server mut TestServer,
    seats: Vec<usize>,
    sequence: [u32; 4],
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
            sequence: [0; 4],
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

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn site(&self) -> Site {
        current(self.world()).unwrap()
    }

    pub(super) fn actor(&self, index: usize) -> EntityUid {
        self.server
            .session(self.seats[index])
            .unwrap()
            .entity()
            .unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn party(&self) -> Vec<Value> {
        (0..self.seats.len()).map(|seat| {
            let actor = self.actor(seat);
            let context = live_crew(self.world(), self.site(), actor).unwrap();
            let roles = character_info(self.world(), &context, actor).unwrap();
            let position = self.position(seat);
            let allegiance = self.world().get::<Revolutionary>(actor).map(|role| match role {
                Revolutionary::Recruiter => "recruiter",
                Revolutionary::Member => "member",
            });
            json!({
                "id": self.net(actor), "role": roles.job, "at": [position.x, position.y],
                "card": equipped_item(self.world(), actor, "id").map(|item| self.net(item)),
                "shield": self.world().has::<StationMindShield>(actor), "allegiance": allegiance,
                "private": roles.private_roles.iter().map(|role| role.id.as_str()).collect::<Vec<_>>(),
                "held": self.held(seat).map(|item| self.net(item)),
                "reports": {
                    "protected_subject": self.reports(seat, "Your MindShield blocked the flash."),
                    "protected_target": self.reports(seat, "The target's MindShield blocked recruitment."),
                    "joined": self.reports(seat, "You joined the revolutionary group."),
                },
            })
        }).collect()
    }

    fn action(&mut self, operation: &str, details: Value) {
        self.actions.push(json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "tick": self.server.tick().0, "operation": operation, "details": details,
        }));
    }

    fn held(&self, index: usize) -> Option<EntityUid> {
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

    fn private_role_count(&self, index: usize, role: &str) -> usize {
        let actor = self.actor(index);
        let context = live_crew(self.world(), self.site(), actor).unwrap();
        character_info(self.world(), &context, actor)
            .unwrap()
            .private_roles
            .iter()
            .filter(|assignment| assignment.id == role)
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
        let input = PlayerInput {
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
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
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
        let increasing = coordinate(self) < goal;
        let function = match (horizontal, increasing) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.send(index, function, ButtonState::Down, None, true);
        for _ in 0..360 {
            let at = coordinate(self);
            if (increasing && at >= goal) || (!increasing && at <= goal) {
                self.send(index, function, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "{} stopped at {:?} on the way to {goal}",
            CREW[index].1,
            self.position(index)
        );
    }
}

pub(super) fn mindshield_route<'server>(
    server: &'server mut TestServer,
    mut signed_witness: Option<&mut dyn FnMut(&World) -> String>,
) -> (Shift<'server>, Trace) {
    let mut shift = Shift::start(server, 4);
    let signed_map = signed_witness
        .as_mut()
        .map(|witness| witness(shift.world()));
    let mut trace = Trace::new(&shift, signed_map);
    let site = shift.site();
    let chief = shift.actor(HEAD);
    let medic = shift.actor(MEDIC);
    let recruiter = shift.actor(RECRUITER);
    let assistant = shift.actor(ASSISTANT);
    assert_eq!(site.chief, Some(chief));
    assert_eq!(site.recruiter, Some(recruiter));
    assert!(!shift.world().has::<StationMindShield>(chief));
    assert!(shift.world().has::<StationMindShield>(medic));
    assert!(!shift.world().has::<StationMindShield>(assistant));
    assert_eq!(shift.private_role_count(RECRUITER, RECRUITER_ID), 1);
    assert_eq!(shift.private_role_count(ASSISTANT, MEMBER_ID), 0);
    trace.observe(&shift, "ordinary_crew_and_recruiter_admitted", chief);

    shift.walk(ASSISTANT, true, 15.45);
    shift.use_on(MEDIC, site.applicator);
    assert_eq!(shift.held(MEDIC), Some(site.applicator));
    trace.observe(
        &shift,
        "medic_collects_original_applicator",
        site.applicator,
    );
    shift.walk(MEDIC, false, 30.22);
    shift.use_on(MEDIC, assistant);
    assert!(!shift.world().has::<StationMindShield>(assistant));
    assert_eq!(shift.held(MEDIC), Some(site.applicator));
    trace.observe(&shift, "wrong_subject_stays_unprotected", assistant);
    shift.send(MEDIC, "Use", ButtonState::Down, Some(chief), false);
    assert!(!shift.world().has::<StationMindShield>(chief));
    trace.observe(&shift, "unbound_install_preserves_applicator", chief);
    let card = equipped_item(shift.world(), medic, "id").unwrap();
    let worn = equipment_location(shift.world(), card).unwrap().clone();
    unequip(shift.world_mut(), card, &worn).unwrap();
    shift.action(
        "operator_credential",
        json!({"card": shift.net(card), "worn": false}),
    );
    shift.use_on(MEDIC, chief);
    assert!(!shift.world().has::<StationMindShield>(chief));
    assert_eq!(shift.held(MEDIC), Some(site.applicator));
    assert_eq!(
        shift.reports(
            MEDIC,
            "You need a worn Medical credential to install the MindShield."
        ),
        1
    );
    trace.observe(
        &shift,
        "missing_medical_credential_preserves_applicator",
        chief,
    );
    move_to_slot(shift.world_mut(), card, None, medic, "id").unwrap();
    shift.action(
        "operator_credential",
        json!({"card": shift.net(card), "worn": true}),
    );
    shift.use_on(MEDIC, chief);
    assert!(shift.world().has::<StationMindShield>(chief));
    assert!(shift.world().terminating_or_deleted(site.applicator));
    assert_eq!(shift.held(MEDIC), None);
    assert_eq!(shift.reports(MEDIC, "MindShield installed."), 1);
    trace.observe(&shift, "one_applicator_commits_mindshield", chief);
    let installed_at = shift.server.tick().0;
    let current = shift.position(MEDIC);
    assert!((current.y - shift.position(HEAD).y).abs() <= RANGE);
    shift.walk(MEDIC, false, 32.15);

    shift.use_on(RECRUITER, site.flash);
    assert_eq!(shift.held(RECRUITER), Some(site.flash));
    trace.observe(&shift, "recruiter_collects_the_original_flash", site.flash);
    shift.walk(RECRUITER, true, 15.25);
    shift.walk(RECRUITER, false, 27.80);
    shift.use_on(RECRUITER, chief);
    assert_eq!(shift.world().get::<Revolutionary>(chief), None);
    assert_eq!(shift.private_role_count(HEAD, MEMBER_ID), 0);
    assert_eq!(
        shift.reports(RECRUITER, "The target's MindShield blocked recruitment."),
        1
    );
    assert_eq!(shift.reports(HEAD, "Your MindShield blocked the flash."), 1);
    assert_eq!(
        shift.reports(ASSISTANT, "Your MindShield blocked the flash."),
        0
    );

    trace.observe(&shift, "same_flash_refuses_the_protected_chief", chief);
    shift.walk(RECRUITER, false, 29.14);
    shift.send(RECRUITER, "Use", ButtonState::Down, Some(assistant), false);
    assert_eq!(shift.world().get::<Revolutionary>(assistant), None);
    trace.observe(
        &shift,
        "unbound_flash_preserves_unprotected_assistant",
        assistant,
    );
    shift.use_on(RECRUITER, assistant);
    assert_eq!(shift.held(RECRUITER), Some(site.flash));
    assert_eq!(
        shift.world().get::<Revolutionary>(assistant),
        Some(&Revolutionary::Member)
    );
    assert_eq!(shift.private_role_count(ASSISTANT, MEMBER_ID), 1);
    assert_eq!(
        shift.reports(ASSISTANT, "You joined the revolutionary group."),
        1
    );
    assert_eq!(
        shift.reports(HEAD, "You joined the revolutionary group."),
        0
    );
    let recruited_at = shift.server.tick().0;
    trace.observe(
        &shift,
        "same_flash_recruits_only_the_unprotected_assistant",
        assistant,
    );
    shift.use_on(RECRUITER, assistant);
    assert_eq!(shift.private_role_count(ASSISTANT, MEMBER_ID), 1);
    assert_eq!(
        shift.reports(ASSISTANT, "You joined the revolutionary group."),
        1
    );
    trace.observe(
        &shift,
        "repeated_flash_preserves_one_private_role",
        assistant,
    );
    eprintln!(
        "H-50 round={} implanted={installed_at} recruited={recruited_at} chief={chief:?} medic={medic:?} recruiter={recruiter:?} assistant={assistant:?} flash={:?}",
        site.round, site.flash
    );

    shift.action("operator_restart", json!({"grid": shift.net(site.grid)}));
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("H-50 restart control");
    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Site>().is_none());
    shift.start_round();
    if let Some(witness) = signed_witness {
        assert_eq!(
            trace.signed_map.as_deref(),
            Some(witness(shift.world()).as_str())
        );
    }
    let reset = shift.site();
    assert_ne!(reset.round, site.round);
    assert_ne!(reset.applicator, site.applicator);
    assert_ne!(reset.flash, site.flash);
    assert_ne!(shift.actor(HEAD), chief);
    assert_ne!(shift.actor(ASSISTANT), assistant);
    assert!(!shift.world().has::<StationMindShield>(shift.actor(HEAD)));
    assert!(!shift.world().has::<Revolutionary>(shift.actor(ASSISTANT)));
    assert_eq!(shift.private_role_count(ASSISTANT, MEMBER_ID), 0);
    trace.observe(
        &shift,
        "next_round_starts_with_fresh_devices_and_roles",
        reset.applicator,
    );
    (shift, trace)
}

#[allow(dead_code)] // The built-in runner has its own map source.
pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    mut signed_witness: impl FnMut(&World) -> String,
) {
    let (shift, trace) = mindshield_route(server, Some(&mut signed_witness));
    trace.write(&shift, root);
}
