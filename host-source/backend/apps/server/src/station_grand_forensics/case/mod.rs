use std::{collections::BTreeMap, path::Path};

use crucible_ecs::Tick;
use crucible_items::{equipment_location, move_to_slot, unequip};
use crucible_loop::RoundPhase;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::*;

mod evidence;
use evidence::{CASE, Trace};

const ROLES: [(&str, &str); 3] = [
    ("h48-detective", "Detective"),
    ("h48-warden", "Warden"),
    ("h48-director", "ResearchDirector"),
];
const DETECTIVE: usize = 0;
const WARDEN: usize = 1;
const DIRECTOR: usize = 2;
pub(crate) const PRESET: &str = "StationGrand";

pub(crate) const SEED: u64 = 481_726;

pub(super) struct Shift<'server> {
    server: &'server mut TestServer,
    seats: Vec<usize>,
    sequence: [u32; 3],
    actions: Vec<Value>,
}

impl<'server> Shift<'server> {
    pub(super) fn start(server: &'server mut TestServer, roles: usize) -> Self {
        let mut seats = Vec::new();
        for (name, role) in &ROLES[..roles] {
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
            sequence: [0; 3],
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
        for (index, (_, role)) in ROLES[..self.seats.len()].iter().enumerate() {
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

    fn investigation(&self) -> &Investigation {
        self.world().resource::<Investigation>().unwrap()
    }

    fn actor(&self, index: usize) -> EntityUid {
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
        (0..self.seats.len())
            .map(|index| {
                let actor = self.actor(index);
                let position = self.position(index);
                let document = equipped_item(self.world(), actor, "id")
                    .and_then(|id| self.world().get::<RoleDocument>(id));
                json!({
                    "id": self.net(actor), "role": document.map(|doc| doc.role.as_str()),
                    "at": [position.x, position.y],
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
            let position = shift.position(index);
            if horizontal { position.x } else { position.y }
        };
        let forward = coordinate(self) < goal;
        let function = match (horizontal, forward) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.send(index, function, ButtonState::Down, None, true);
        for _ in 0..650 {
            let at = coordinate(self);
            if (forward && at >= goal) || (!forward && at <= goal) {
                self.send(index, function, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "{} stopped at {:?} on the way to {goal}",
            ROLES[index].1,
            self.position(index)
        );
    }
}

pub(super) fn investigation_route<'server>(
    server: &'server mut TestServer,
    mut signed_witness: Option<&mut dyn FnMut(&World) -> String>,
) -> (Shift<'server>, Trace) {
    let mut shift = Shift::start(server, 3);
    let signed_map = signed_witness
        .as_mut()
        .map(|witness| witness(shift.world()));
    let mut trace = Trace::new(&shift, signed_map);
    let bench = shift.investigation().workbench;
    let detective = shift.actor(DETECTIVE);
    let warden = shift.actor(WARDEN);
    let director = shift.actor(DIRECTOR);
    assert!(mounted(shift.world(), bench.grid, bench.case, CASE_CELL));
    assert!(mounted(
        shift.world(),
        bench.grid,
        bench.stand,
        REFERENCE_CELL
    ));
    assert!(mounted(
        shift.world(),
        bench.grid,
        bench.analyzer,
        ANALYZER_CELL
    ));
    assert!(shift.investigation().latent.is_none());
    trace.observe(&shift, "forensic_party_admitted", detective);

    let culprit = trace_pair(shift.world(), bench.round, warden).unwrap();
    let comparison = trace_pair(shift.world(), bench.round, director).unwrap();
    assert_eq!(culprit.fibre, comparison.fibre);
    assert_ne!(culprit.fingerprint, comparison.fingerprint);

    // The Warden reaches the detective's sector along the existing security passage.
    shift.walk(WARDEN, false, 15.38);
    shift.walk(WARDEN, true, 79.20);
    shift.walk(WARDEN, false, 14.80);
    shift.send(WARDEN, "Use", ButtonState::Down, Some(bench.case), false);
    assert!(shift.investigation().latent.is_none());
    trace.observe(&shift, "unbound_open_leaves_case_sealed", bench.case);
    shift.use_on(WARDEN, bench.case);
    assert_eq!(shift.investigation().latent.as_ref(), Some(&culprit));
    trace.observe(&shift, "ordinary_open_retains_two_traces", bench.case);
    let opened = shift.server.tick().0;
    shift.walk(WARDEN, true, 78.15);

    // The other witness touches the same case and submits their own sample.
    shift.walk(DIRECTOR, false, 15.05);
    shift.use_on(DIRECTOR, bench.case);
    assert_eq!(shift.investigation().latent.as_ref(), Some(&culprit));
    trace.observe(
        &shift,
        "different_contact_preserves_first_traces",
        bench.case,
    );
    shift.use_on(DIRECTOR, bench.stand);
    assert_eq!(shift.investigation().references.len(), 1);
    assert_eq!(
        shift.investigation().references[&director].traces,
        comparison
    );
    shift.use_on(DIRECTOR, bench.stand);
    assert_eq!(shift.investigation().references.len(), 1);
    trace.observe(&shift, "alternate_submits_only_one_reference", bench.stand);

    // The actual kit moves from the original deck into the Detective's active hand.
    shift.use_on(DETECTIVE, bench.kit);
    assert_eq!(shift.held(DETECTIVE), Some(bench.kit));
    shift.use_on(DETECTIVE, bench.case);
    assert_eq!(shift.investigation().fingerprint, Some(culprit.fingerprint));
    assert!(shift.investigation().fibre.is_none());
    shift.use_on(DETECTIVE, bench.analyzer);
    assert_eq!(shift.investigation().analysis, Some(Analysis::Incomplete));
    trace.observe(
        &shift,
        "analyzer_requires_both_evidence_samples",
        bench.analyzer,
    );
    assert_eq!(
        shift.reports(DETECTIVE, "The kit needs both a fingerprint and a fibre."),
        1
    );

    let card = equipped_item(shift.world(), detective, "id").unwrap();
    let slot = equipment_location(shift.world(), card).unwrap().clone();
    unequip(shift.world_mut(), card, &slot).unwrap();
    shift.action(
        "operator_credential",
        json!({"card": shift.net(card), "worn": false}),
    );
    shift.use_on(DETECTIVE, bench.case);
    shift.use_on(DETECTIVE, bench.analyzer);
    assert!(shift.investigation().fibre.is_none());
    assert_eq!(shift.investigation().analysis, Some(Analysis::Incomplete));
    assert_eq!(
        shift.reports(
            DETECTIVE,
            "This evidence needs a worn Detective credential."
        ),
        2
    );
    move_to_slot(shift.world_mut(), card, None, detective, "id").unwrap();
    shift.action(
        "operator_credential",
        json!({"card": shift.net(card), "worn": true}),
    );
    shift.send(DETECTIVE, "Use", ButtonState::Down, Some(bench.case), false);
    assert!(shift.investigation().fibre.is_none());
    trace.observe(
        &shift,
        "credentialless_and_unbound_attempts_preserve_evidence",
        bench.case,
    );

    shift.use_on(DETECTIVE, bench.case);
    assert_eq!(
        shift.investigation().fibre.as_deref(),
        Some(culprit.fibre.as_str())
    );
    shift.use_on(DETECTIVE, bench.analyzer);
    assert_eq!(shift.investigation().analysis, Some(Analysis::NoMatch));
    trace.observe(
        &shift,
        "common_fibre_produces_no_false_match",
        bench.analyzer,
    );
    assert_eq!(
        shift.reports(DETECTIVE, "No reference matches both traces."),
        1
    );

    shift.use_on(WARDEN, bench.stand);
    assert_eq!(shift.investigation().references.len(), 2);
    assert_eq!(shift.investigation().references[&warden].traces, culprit);
    trace.observe(
        &shift,
        "original_opener_submits_matching_reference",
        bench.stand,
    );
    shift.use_on(DETECTIVE, bench.analyzer);
    assert_eq!(
        shift.investigation().analysis,
        Some(Analysis::Match(warden))
    );
    assert_eq!(shift.held(DETECTIVE), Some(bench.kit));
    let verdict = "Both traces match h48-warden.";
    assert_eq!(shift.reports(DETECTIVE, verdict), 1);
    assert_eq!(shift.reports(WARDEN, verdict), 0);
    assert_eq!(shift.reports(DIRECTOR, verdict), 0);
    trace.observe(
        &shift,
        "detective_privately_identifies_subject",
        bench.analyzer,
    );
    eprintln!(
        "H-48 round={} opened={} solved={} detective={detective:?} match={warden:?} alternate={director:?} kit={:?} case={:?}",
        bench.round,
        opened,
        shift.server.tick().0,
        bench.kit,
        bench.case,
    );

    shift.action("operator_restart", json!({"grid": shift.net(bench.grid)}));
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("H-48 restart control");
    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Investigation>().is_none());
    shift.start_round();
    if let Some(witness) = signed_witness {
        assert_eq!(
            trace.signed_map.as_deref(),
            Some(witness(shift.world()).as_str())
        );
    }
    let reset = shift.investigation();
    assert_ne!(reset.workbench.round, bench.round);
    assert_ne!(reset.workbench.case, bench.case);
    assert_ne!(reset.workbench.kit, bench.kit);
    assert!(reset.latent.is_none() && reset.fingerprint.is_none() && reset.fibre.is_none());
    assert!(reset.references.is_empty() && reset.analysis.is_none());
    trace.observe(
        &shift,
        "next_round_starts_with_clean_workbench",
        reset.workbench.case,
    );
    (shift, trace)
}

#[allow(dead_code)] // Built-in tests use the same route without a signed-map witness.
pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    mut signed_witness: impl FnMut(&World) -> String,
) {
    let (shift, trace) = investigation_route(server, Some(&mut signed_witness));
    trace.write(&shift, root);
}
