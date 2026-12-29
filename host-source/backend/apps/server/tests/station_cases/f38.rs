//! Canonical Grand cocktail service against built-in or installed Station.

use std::{collections::BTreeMap, path::Path};

use super::map_witness::MapWitness;
use super::station_grand_bar::{
    BARTENDER, Bar, DOCK, DOSE, OUTLETS, PASSENGER, PRODUCT, SIP, STATUS, current_bar, dock_stamp,
    has_exact_solution,
};
use crucible_access::check_worn_access;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::SpawnExt;
use crucible_interaction::active_hand_item;
use crucible_items::Item;
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_status::{ActiveStatus, ActiveStatuses};
use crucible_substances::{Metabolism, Quantity, Solution};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

#[path = "f38_evidence.rs"]
mod evidence;
use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 38;

const MIXER: usize = 0;
const GUEST: usize = 1;

struct Shift<'a> {
    server: &'a mut TestServer,
    actors: [EntityUid; 2],
    sequences: [u32; 2],
    bar: Bar,
    trace: Option<Trace>,
}

impl<'a> Shift<'a> {
    fn new(server: &'a mut TestServer, record_evidence: bool) -> Self {
        let roles = [BARTENDER, PASSENGER];
        for (expected, role) in roles.into_iter().enumerate() {
            let seat = server.join_lobby(&format!("f38-{role}")).unwrap();
            assert_eq!(seat, expected);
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
            let actor = server.session(seat).unwrap().entity().unwrap();
            assert!(
                server
                    .runtime()
                    .rounds()
                    .participants()
                    .iter()
                    .any(|entry| {
                        entry.player == *server.user(seat)
                            && entry.role == roles[seat]
                            && entry.entity == Some(actor)
                    })
            );
            actor
        });
        let bar = current_bar(server.runtime().world()).expect("opt-in Grand bar");
        let trace = record_evidence.then(|| Trace {
            actions: vec![json!({
                "case": CASE, "round": bar.round.to_string(), "tick": start_requested,
                "operation": "ready_and_start", "parameters": {"roles": roles},
            })],
            observations: Vec::new(),
        });
        Self {
            server,
            actors,
            sequences: [0; 2],
            bar,
            trace,
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn record_action(&mut self, operation: &str, parameters: Value) {
        if let Some(trace) = self.trace.as_mut() {
            trace.actions.push(json!({
                "case": CASE, "round": self.bar.round.to_string(), "tick": self.server.tick().0,
                "operation": operation, "parameters": parameters,
            }));
        }
    }

    fn observe(&mut self, seat: usize, id: &str, result: &str, target: EntityUid, details: Value) {
        if self.trace.is_none() {
            return;
        }
        let glass = self.world().get::<Item>(self.bar.glass).unwrap();
        let mixture = self
            .world()
            .get::<Solution>(self.bar.glass)
            .unwrap()
            .contents();
        let contents: BTreeMap<_, _> = mixture
            .iter()
            .map(|(reagent, amount)| (reagent, amount.raw()))
            .collect();
        let [lumen, dusk, total] = self.quantities();
        let row = json!({
            "case": CASE, "round": self.bar.round.to_string(), "tick": self.server.tick().0,
            "actor": self.net(self.actors[seat]), "target": self.net(target),
            "id": id, "expected": result, "actual": result,
            "details": {
                "glass": self.net(self.bar.glass), "item_identity": glass.identity(),
                "glass_location_revision": glass.location_revision(), "glass_volume": total,
                "glass_contents": contents, "outlet_remaining": [lumen, dusk],
                "guest_intoxicated": self.intoxication(GUEST).is_some(), "witness": details,
            },
        });
        self.trace.as_mut().unwrap().observations.push(row);
    }

    fn position(&self, seat: usize) -> Vec2 {
        self.world()
            .get::<Transform>(self.actors[seat])
            .unwrap()
            .local_position()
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
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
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
            self.record_action("player_input", json!({
                "actor": self.net(self.actors[seat]), "function": function, "state": format!("{state:?}"),
                "target": target.map(|entity| self.net(entity)), "bound": bound,
                "sequence": self.sequences[seat], "client_tick": client_tick,
            }));
        }
        self.server.step(1);
    }

    fn press(&mut self, seat: usize, function: &str, target: Option<EntityUid>) {
        self.input(seat, function, ButtonState::Down, target, true);
    }

    fn walk(&mut self, seat: usize, x: bool, goal: f32) {
        let coordinate = |position: Vec2| if x { position.x } else { position.y };
        let delta = goal - coordinate(self.position(seat));
        if delta.abs() < 0.16 {
            return;
        }
        let direction = match (x, delta > 0.0) {
            (true, true) => MOVE_RIGHT,
            (true, false) => crucible_physics::ecs::MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.input(seat, direction, ButtonState::Down, None, true);
        for _ in 0..1_600 {
            if (coordinate(self.position(seat)) - goal) * delta.signum() >= -0.10 {
                self.input(seat, direction, ButtonState::Up, None, true);
                assert!((coordinate(self.position(seat)) - goal).abs() < 0.32);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "seat {seat} could not walk to {goal} from {:?}",
            self.position(seat)
        );
    }

    /// Goes around the phase knot site that the ordinary shift keeps on the straight way.
    fn walk_to_bar(&mut self) {
        for (x, goal) in [
            (true, 79.5),
            (false, 43.5),
            (true, 77.0),
            (false, 47.5),
            (true, 79.5),
            (false, 53.5),
        ] {
            self.walk(GUEST, x, goal);
        }
    }

    fn dock(&mut self) {
        assert_eq!(self.position(MIXER), Vec2::new(79.5, 55.5));
        self.press(MIXER, "Use", Some(self.bar.glass));
        assert_eq!(
            active_hand_item(self.world(), self.actors[MIXER]),
            Ok(Some(self.bar.glass))
        );
        self.walk(MIXER, false, 54.5);
        self.press(MIXER, "Drop", None);
        assert!(dock_stamp(self.world(), self.bar).is_some());
    }

    fn quantities(&self) -> [u32; 3] {
        [self.bar.outlets[0], self.bar.outlets[1], self.bar.glass]
            .map(|entity| self.world().get::<Solution>(entity).unwrap().volume().raw())
    }

    fn intoxication(&self, seat: usize) -> Option<(EntityUid, &ActiveStatus)> {
        let actor = self.actors[seat];
        self.world()
            .get::<ActiveStatuses>(actor)?
            .iter()
            .find_map(|uid| {
                let state = self.world().get::<ActiveStatus>(uid)?;
                (state.definition_id() == STATUS).then_some((uid, state))
            })
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut shift = Shift::new(server, root.is_some());
    let map = verify_map(shift.world());
    assert!(map.entities > 0);
    let Bar {
        glass,
        outlets,
        identity,
        ..
    } = shift.bar;
    assert_eq!(shift.position(GUEST), Vec2::new(14.5, 15.5));
    assert!(check_worn_access(
        shift.world(),
        shift.actors[MIXER],
        outlets[0]
    ));
    assert!(!check_worn_access(
        shift.world(),
        shift.actors[GUEST],
        outlets[0]
    ));
    let guest = shift.actors[GUEST];
    shift.observe(
        MIXER,
        "bar_roles_admitted",
        "bartender_wears_service_visitor_does_not",
        outlets[0],
        json!({
            "bartender_role": BARTENDER, "visitor": shift.net(guest), "visitor_role": PASSENGER,
            "guest_spawn": [shift.position(GUEST).x, shift.position(GUEST).y],
            "outlets": outlets.map(|outlet| shift.net(outlet)),
        }),
    );

    shift.press(MIXER, "Use", Some(outlets[0]));
    assert_eq!(shift.quantities(), [100, 100, 0]);
    assert!(dock_stamp(shift.world(), shift.bar).is_none());
    shift.observe(
        MIXER,
        "missing_dock_rejected",
        "source_and_glass_unchanged",
        outlets[0],
        json!({"docked": false}),
    );
    shift.dock();
    shift.observe(
        MIXER,
        "serving_glass_docked",
        "same_empty_glass_in_receiving_cell",
        glass,
        json!({
            "dock": [DOCK.x, DOCK.y], "grid": shift.net(shift.bar.grid),
        }),
    );
    shift.input(MIXER, "Use", ButtonState::Down, Some(outlets[0]), false);
    assert_eq!(shift.quantities(), [100, 100, 0]);
    shift.observe(
        MIXER,
        "unbound_dispense_refused",
        "source_and_glass_unchanged",
        outlets[0],
        json!({"bound": false}),
    );

    shift.walk(MIXER, false, 51.5);
    shift.press(MIXER, "Use", Some(outlets[0]));
    assert_eq!(shift.quantities(), [100, 100, 0]);
    shift.observe(
        MIXER,
        "distant_dispense_refused",
        "source_and_glass_unchanged",
        outlets[0],
        json!({
            "bartender_position": [shift.position(MIXER).x, shift.position(MIXER).y],
        }),
    );
    shift.walk(MIXER, false, 54.5);

    // This route uses ordinary public room centerlines. It avoids the Brig airlocks.
    shift.walk(GUEST, false, 29.5);
    shift.walk_to_bar();
    shift.press(GUEST, "Use", Some(outlets[0]));
    assert_eq!(shift.quantities(), [100, 100, 0]);
    shift.observe(
        GUEST,
        "visitor_dispense_refused",
        "source_and_glass_unchanged",
        outlets[0],
        json!({
            "visitor_position": [shift.position(GUEST).x, shift.position(GUEST).y],
        }),
    );
    shift.press(MIXER, "Use", Some(outlets[1]));
    assert_eq!(shift.quantities(), [100, 100, 0]);
    shift.observe(
        MIXER,
        "out_of_order_dispenser_refused",
        "source_and_glass_unchanged",
        outlets[1],
        json!({}),
    );

    shift.press(MIXER, "Use", Some(outlets[0]));
    assert_eq!(shift.quantities(), [0, 100, 100]);
    assert!(has_exact_solution(shift.world(), glass, OUTLETS[0].1, DOSE));
    assert!(shift.intoxication(GUEST).is_none());
    shift.observe(
        MIXER,
        "first_dose_only",
        "first_source_debited_unreacted_glass",
        outlets[0],
        json!({
            "transferred": DOSE.raw(), "reagent": OUTLETS[0].1,
        }),
    );
    shift.press(MIXER, "Use", Some(outlets[0]));
    assert_eq!(shift.quantities(), [0, 100, 100]);
    shift.observe(
        MIXER,
        "depleted_source_refused",
        "unreacted_dose_retained",
        outlets[0],
        json!({}),
    );
    shift.press(MIXER, "Use", Some(outlets[1]));
    assert_eq!(shift.quantities(), [0, 0, 200]);
    assert!(has_exact_solution(shift.world(), glass, PRODUCT, SIP));
    assert!(shift.intoxication(GUEST).is_none());
    shift.observe(MIXER, "second_dose_reacts", "both_sources_debited_same_glass_product_without_status", outlets[1], json!({
        "transferred": DOSE.raw(), "reagent": OUTLETS[1].1, "product": PRODUCT, "product_volume": SIP.raw(),
    }));

    shift.press(GUEST, "Use", Some(glass));
    assert_eq!(active_hand_item(shift.world(), guest), Ok(Some(glass)));
    assert_eq!(
        shift.world().get::<Item>(glass).unwrap().identity(),
        identity
    );
    shift.observe(
        GUEST,
        "visitor_holds_same_glass",
        "mixed_glass_in_visitor_active_hand",
        glass,
        json!({
            "held_by": shift.net(guest),
        }),
    );
    shift.input(GUEST, "ActivateItemInHand", ButtonState::Down, None, false);
    assert_eq!(shift.quantities(), [0, 0, 200]);
    assert!(shift.intoxication(GUEST).is_none());
    shift.observe(
        GUEST,
        "unbound_sip_refused",
        "held_cocktail_retained_without_status",
        glass,
        json!({"bound": false}),
    );

    // Exercise compatibility with an ordinary pre-existing needs profile and
    // a separate dose already in its digestion buffer.
    let world = shift.server.runtime_mut().world_mut();
    assert!(world.remove_component::<Metabolism>(guest));
    let needs = Metabolism::from_profile(world, "StationSurvivalNeeds").unwrap();
    world.add_component(guest, needs).unwrap();
    let prior_vessel = world.spawn_prototype("GrandMedicalBaseOutlet").unwrap();
    let prior = crucible_substances::ingest(world, guest, prior_vessel, DOSE).unwrap();
    assert_eq!(prior.amount("StationMedicalBase"), DOSE);
    world.delete(prior_vessel);
    let prior_due = world
        .get::<Metabolism>(guest)
        .unwrap()
        .next_update()
        .unwrap();
    shift.record_action("controlled_existing_metabolism", json!({
        "actor": shift.net(guest), "profile": "StationSurvivalNeeds", "prequeued_substance": "StationMedicalBase",
        "prequeued_volume": prior.volume().raw(), "first_due": prior_due.0,
    }));

    shift.press(GUEST, "ActivateItemInHand", None);
    assert_eq!(shift.quantities(), [0, 0, 0]);
    assert_eq!(active_hand_item(shift.world(), guest), Ok(Some(glass)));
    assert!(shift.intoxication(GUEST).is_none());
    let metabolism = shift.world().get::<Metabolism>(guest).unwrap();
    assert_eq!(metabolism.next_update(), Some(prior_due));
    assert_eq!(metabolism.pending_volume(), Quantity::from_raw(300));
    assert!(metabolism.has_pending_substance("StationMedicalBase"));
    assert!(metabolism.need("Satiety").is_some());
    assert!(metabolism.need("Thirst").is_some());
    shift.observe(GUEST, "bound_sip_enters_existing_metabolism", "full_sip_preserves_pending_dose_and_needs", glass, json!({
        "swallowed": SIP.raw(), "pending_volume": metabolism.pending_volume().raw(),
        "satiety": metabolism.need("Satiety").unwrap().value(), "thirst": metabolism.need("Thirst").unwrap().value(),
        "first_due": prior_due.0,
    }));
    shift.server.step(prior_due.0 - shift.server.tick().0);
    assert!(shift.intoxication(GUEST).is_none());
    let first_stage = shift.server.tick();
    shift.server.step(6);
    let (instance, status) = shift
        .intoxication(GUEST)
        .expect("the committed metabolic stage applies one status");
    assert_eq!(status.owner(), guest);
    assert_eq!(status.stacks(), 1);
    assert_eq!(status.started_at(), Tick(prior_due.0 + 6));
    let expires = status.ends_at();
    assert_eq!(expires.0 - status.started_at().0, 90);
    let metabolism = shift.world().get::<Metabolism>(guest).unwrap();
    assert_eq!(metabolism.pending_volume(), Quantity::ZERO);
    assert!(metabolism.need("Satiety").is_some());
    assert!(metabolism.need("Thirst").is_some());
    assert!(shift.intoxication(MIXER).is_none());
    shift.observe(GUEST, "visitor_timed_status", "one_visitor_status_after_digestion", guest, json!({
        "status_entity": format!("{instance:?}"), "definition": status.definition_id(), "stacks": status.stacks(),
        "started_at": status.started_at().0, "ends_at": expires.0, "no_status_at_first_digest": first_stage.0,
        "bartender_affected": shift.intoxication(MIXER).is_some(),
    }));

    shift.press(GUEST, "ActivateItemInHand", None);
    assert_eq!(shift.intoxication(GUEST).unwrap().1.ends_at(), expires);
    let replay_deadline = shift.intoxication(GUEST).unwrap().1.ends_at();
    shift.server.step(expires.0 - shift.server.tick().0 - 1);
    assert_eq!(shift.intoxication(GUEST).unwrap().0, instance);
    let last_active = shift.server.tick();
    shift.server.step(1);
    assert!(shift.intoxication(GUEST).is_none());
    assert_eq!(shift.server.tick(), expires);
    shift.observe(GUEST, "status_expires_without_refresh", "same_deadline_and_status_removed", guest, json!({
        "status_entity": format!("{instance:?}"), "last_active": last_active.0, "ends_at_after_repeat": replay_deadline.0,
        "expired_at": shift.server.tick().0,
    }));
    if let (Some(trace), Some(root)) = (shift.trace.take(), root) {
        trace.finish(&shift, root, map);
    }
}

#[cfg(test)]
pub(crate) fn reject_moved_and_redocked_glass(server: &mut TestServer) {
    let mut shift = Shift::new(server, false);
    let Bar { glass, outlets, .. } = shift.bar;
    shift.dock();
    shift.press(MIXER, "Use", Some(outlets[0]));
    let primed = dock_stamp(shift.world(), shift.bar).unwrap();
    assert_eq!(shift.quantities(), [0, 100, 100]);
    shift.press(MIXER, "Use", Some(glass));
    assert_eq!(
        active_hand_item(shift.world(), shift.actors[MIXER]),
        Ok(Some(glass))
    );
    shift.press(MIXER, "Use", Some(outlets[1]));
    assert_eq!(shift.quantities(), [0, 100, 100]);
    shift.press(MIXER, "Drop", None);
    let redocked = dock_stamp(shift.world(), shift.bar).expect("same floor cell");
    assert_eq!(primed.identity, redocked.identity);
    assert_ne!(primed.location_revision, redocked.location_revision);
    shift.press(MIXER, "Use", Some(outlets[1]));
    assert_eq!(shift.quantities(), [0, 100, 100]);

    shift.walk(MIXER, true, 78.5);
    shift.walk(GUEST, false, 29.5);
    shift.walk_to_bar();
    shift.press(GUEST, "Use", Some(glass));
    assert_eq!(
        active_hand_item(shift.world(), shift.actors[GUEST]),
        Ok(Some(glass))
    );
    shift.press(GUEST, "ActivateItemInHand", None);
    shift.server.step(5);
    assert_eq!(shift.quantities(), [0, 100, 100]);
    assert!(shift.intoxication(GUEST).is_none());
}
