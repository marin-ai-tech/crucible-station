use std::{collections::BTreeMap, path::Path};

use crucible_ecs::Tick;
use crucible_items::equipped_item;
use crucible_loop::{RoundPhase, SimTime};
use crucible_physics::ecs::MOVE_LEFT;
use crucible_players::{ConnectionId, DisconnectReason, PlayerManager, RolePriority};
use crucible_replication::{InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{
    AdmissionRequest, AdmissionSelection, Mind, PrivateRole, admit, character_info,
    grant_private_role, occupancy, resume, set_preferences, temporary_observation_is_reserved,
};
use crucible_testkit::TestServer;
use crucible_vitals::{DeathTransition, kill};
use serde_json::json;

use super::*;

mod evidence;
use evidence::Trace;

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 71_042;
const CREW: [(&str, &str); 2] = [
    ("l71-medical", "MedicalDoctor"),
    ("l71-technician", "TechnicalAssistant"),
];

struct Shift<'a> {
    server: &'a mut TestServer,
    seats: [usize; 2],
    sequences: [u32; 2],
    trace: Trace,
}

impl<'a> Shift<'a> {
    fn start(server: &'a mut TestServer) -> Self {
        let seats = CREW.map(|(name, job)| {
            let seat = server.join_lobby(name).unwrap();
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(job.into(), RolePriority::High)]),
            );
            seat
        });
        let mut shift = Self {
            server,
            seats,
            sequences: [0; 2],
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
        self.trace.action(self.server, "operator_start", json!({}));
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn body(&self, index: usize) -> EntityUid {
        self.server
            .session(self.seats[index])
            .unwrap()
            .entity()
            .unwrap()
    }

    fn context(&self, index: usize) -> AdmissionContext {
        let session = self.server.session(self.seats[index]).unwrap();
        AdmissionContext::capture(
            self.world(),
            self.server.user(self.seats[index]),
            session.connection(),
        )
        .unwrap()
    }

    fn tick(&self) -> u32 {
        self.server.tick().0
    }

    fn send(
        &mut self,
        index: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequences[index] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.tick() + 1),
            sub_tick: 0,
            sequence: self.sequences[index],
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|uid| self.world().net_entity(uid).unwrap()),
            }),
        };
        let seat = self.seats[index];
        self.trace.input(self.server, seat, &input, bound);
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
    }

    fn x(&self, body: EntityUid) -> f32 {
        self.world()
            .get::<Transform>(body)
            .unwrap()
            .local_position()
            .x
    }

    fn guest(&self) -> EntityUid {
        self.world().resource::<Site>().unwrap().volunteer
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn permanent_observer_cannot_claim(&mut self, hub: EntityUid) -> String {
        let seat = self.server.join_lobby("l71-permanent-observer").unwrap();
        let player = self.server.session(seat).unwrap();
        let context =
            AdmissionContext::capture(self.world(), player.user(), player.connection()).unwrap();
        let request = AdmissionRequest {
            context,
            hub,
            tick: self.server.tick(),
            selection: AdmissionSelection::Observe,
        };
        let observer = admit(self.world_mut(), &request).unwrap().body;
        let observed = self.net(observer);
        self.trace.action(
            self.server,
            "permanent_observer_admitted",
            json!({"observer": observed}),
        );
        let input = PlayerInput {
            client_tick: Tick(self.tick() + 1),
            sub_tick: 0,
            sequence: 1,
            payload: InputPayload::Command(InputCommand {
                function: "Use".into(),
                state: ButtonState::Down,
                coordinates: None,
                target: self.world().net_entity(self.guest()),
            }),
        };
        self.trace.input(self.server, seat, &input, true);
        assert_eq!(
            self.server.send_bound_input(seat, input),
            InputReceipt::Queued
        );
        self.server.step(1);
        assert_eq!(self.server.session(seat).unwrap().entity(), Some(observer));
        assert!(!self.world().resource::<Site>().unwrap().claimed);
        observed
    }
}

#[cfg(test)]
pub(super) fn assert_no_offer(server: &mut TestServer) {
    let shift = Shift::start(server);
    assert!(shift.world().resource::<Site>().is_none());
}

#[cfg(test)]
pub(super) fn assert_guest_route(
    server: &mut TestServer,
    verify_map: impl FnMut(&World) -> String,
) {
    guest_role_route(server, verify_map);
}

pub(crate) fn run(server: &mut TestServer, root: &Path, verify_map: impl FnMut(&World) -> String) {
    let (shift, map_version) = guest_role_route(server, verify_map);
    shift.trace.write(shift.server, root, &map_version);
}

fn guest_role_route(
    server: &mut TestServer,
    mut verify_map: impl FnMut(&World) -> String,
) -> (Shift<'_>, String) {
    let mut shift = Shift::start(server);
    let map_version = verify_map(shift.world());
    let original_bodies = [shift.body(0), shift.body(1)];
    let guest = shift.guest();
    let round = shift.context(0).round;
    let assignments = [0, 1].map(|index| {
        let context = shift.context(index);
        let original = original_bodies[index];
        assert_eq!(
            character_info(shift.world(), &context, original)
                .unwrap()
                .job
                .as_deref(),
            Some(CREW[index].1)
        );
        grant_private_role(
            shift.world_mut(),
            &context,
            PrivateRole {
                id: "Former crew assignment".into(),
                briefing: "A briefing reserved for the original crew body.".into(),
                objectives: Vec::new(),
            },
        )
        .unwrap();
        resume(shift.world_mut(), &context).unwrap().mind
    });
    let hub = shift.world().get::<Mind>(assignments[0]).unwrap().hub();
    let original_occupancy = occupancy(shift.world(), hub).unwrap();
    let ids = original_bodies.map(|body| equipped_item(shift.world(), body, "id").unwrap());
    let crew = original_bodies.map(|body| shift.net(body));
    let card_ids = ids.map(|item| shift.net(item));
    let guest_id = shift.net(guest);
    let guest_site = shift
        .world()
        .get::<Transform>(guest)
        .unwrap()
        .local_position();
    let before = crew[0].clone();
    shift.trace.observe(
        shift.server,
        "ordinary_crew_and_arrivals_offer",
        &before,
        &guest_id,
        json!({"crew": crew, "ids": card_ids, "guest": guest_id, "position": [guest_site.x, guest_site.y],
               "occupied": original_occupancy.0}),
    );
    shift.send(0, "Use", ButtonState::Down, Some(guest), true);
    shift.server.step(1);
    assert_eq!(shift.body(0), original_bodies[0]);
    assert!(!shift.world().resource::<Site>().unwrap().claimed);
    let permanent_observer = shift.permanent_observer_cannot_claim(hub);

    // Use the production death event to establish the test's starting condition.
    shift.trace.action(
        shift.server,
        "controlled_vitals_death",
        json!({"bodies": crew}),
    );
    for body in original_bodies {
        assert_eq!(kill(shift.world_mut(), body), DeathTransition::Died);
    }
    shift.server.step(2);
    let observers = [shift.body(0), shift.body(1)];
    for index in 0..2 {
        assert_ne!(observers[index], original_bodies[index]);
        assert!(shift.world().has::<ObserverActions>(observers[index]));
        assert!(temporary_observation_is_reserved(
            shift.world(),
            original_bodies[index],
        ));
    }
    let observed_tick = shift.tick();
    let ghosts = observers.map(|body| shift.net(body));
    let minds = assignments.map(|mind| format!("{mind:?}"));
    let observed_states = original_bodies
        .map(|body| format!("{:?}", shift.world().get::<Vitals>(body).unwrap().state()));
    shift.trace.observe(
        shift.server,
        "death_preserves_minds_in_separate_observers",
        &before,
        &guest_id,
        json!({"crew": crew, "observers": ghosts, "minds": minds, "original_life": observed_states}),
    );
    shift.send(0, "Use", ButtonState::Down, Some(guest), false);
    shift.server.step(1);
    assert_eq!(shift.body(0), observers[0]);
    assert!(!shift.world().resource::<Site>().unwrap().claimed);
    let available = !shift.world().resource::<Site>().unwrap().claimed;
    shift.trace.observe(
        shift.server,
        "ineligible_inputs_leave_offer_available",
        &before,
        &guest_id,
        json!({"living_user": crew[0], "permanent_observer": permanent_observer,
               "unbound_observer": ghosts[0], "available": available}),
    );

    // Both current observers submit ordinary bound Use in the same tick.
    for index in 0..2 {
        shift.send(index, "Use", ButtonState::Down, Some(guest), true);
    }
    shift.server.step(2);
    let winner = (0..2).find(|&index| shift.body(index) == guest).unwrap();
    let other = 1 - winner;
    let claim_tick = shift.tick();
    assert_eq!(shift.body(other), observers[other]);
    assert!(shift.world().terminating_or_deleted(observers[winner]));
    assert!(shift.world().resource::<Site>().unwrap().claimed);
    let former = original_bodies[winner];
    assert_eq!(
        shift.world().get::<Vitals>(former).unwrap().state(),
        VitalState::Dead
    );
    assert_eq!(
        equipped_item(shift.world(), former, "id"),
        Some(ids[winner])
    );
    assert_eq!(equipped_item(shift.world(), guest, "id"), None);
    assert!(!temporary_observation_is_reserved(shift.world(), former));
    assert_eq!(occupancy(shift.world(), hub).unwrap(), original_occupancy);
    let context = shift.context(winner);
    let info = character_info(shift.world(), &context, guest).unwrap();
    assert!(info.job.is_none());
    assert_eq!(info.private_roles.len(), 1);
    assert_eq!(info.private_roles[0].id, VOLUNTEER_NAME);
    let admission = resume(shift.world_mut(), &context).unwrap();
    assert_eq!(
        (admission.body, admission.mind),
        (guest, assignments[winner])
    );
    let occupied = occupancy(shift.world(), hub).unwrap().0;
    let changed = shift.world().resource::<Site>().unwrap().claimed;
    shift.trace.observe(
        shift.server,
        "one_claim_transfers_only_the_guest",
        &crew[winner],
        &guest_id,
        json!({"winner": crew[winner], "winner_observer": ghosts[winner], "other_observer": ghosts[other],
               "mind": format!("{:?}", admission.mind), "retained_crew_id": card_ids[winner],
               "guest_has_crew_id": false, "guest_briefing": info.private_roles[0].id,
               "offer_claimed": changed, "occupied": occupied}),
    );

    let x = shift.x(guest);
    shift.send(winner, MOVE_LEFT, ButtonState::Down, None, true);
    shift.server.step(10);
    shift.send(winner, MOVE_LEFT, ButtonState::Up, None, true);
    shift.server.step(2);
    assert!(shift.x(guest) < x - 0.15, "guest accepts ordinary movement");
    let movement_tick = shift.tick();

    let elapsed = shift.world().resource::<SimTime>().unwrap().elapsed();
    let reconnected = ConnectionId(710);
    shift.trace.action(
        shift.server,
        "ordinary_reconnect",
        json!({"guest": guest_id, "old_connection": context.connection.0, "new_connection": reconnected.0,
               "user": context.user.as_str()}),
    );
    let world = shift.world_mut();
    assert!(PlayerManager::disconnect(
        world,
        &context.user,
        context.connection,
        DisconnectReason::ConnectionLost,
        elapsed,
    ));
    PlayerManager::begin_connect(world, &context.user, CREW[winner].0, reconnected, elapsed);
    PlayerManager::finish_connect(world, &context.user).unwrap();
    assert!(resume(world, &context).is_err());
    let current = shift.context(winner);
    assert_eq!(current.connection, reconnected);
    let returned = resume(shift.world_mut(), &current).unwrap();
    assert_eq!((returned.body, returned.mind), (guest, assignments[winner]));
    let current_guest = shift.net(returned.body);
    let x_after = shift.x(guest);
    shift.trace.observe(
        shift.server,
        "guest_moves_and_resumes_same_identity",
        &crew[winner],
        &guest_id,
        json!({"guest": current_guest, "mind": format!("{:?}", returned.mind),
               "x_before": x, "x_after": x_after, "user": current.user.as_str(),
               "old_connection": context.connection.0, "new_connection": current.connection.0}),
    );

    shift.trace.action(shift.server, "operator_end", json!({}));
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("L-71 route complete");
    for _ in 0..90 {
        shift.server.step(1);
        if shift.server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
    }
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Site>().is_none());
    assert!(shift.world().terminating_or_deleted(guest));
    shift.start_round();
    assert_eq!(verify_map(shift.world()), map_version);
    assert_ne!(shift.context(winner).round, round);
    assert_ne!(shift.guest(), guest);
    assert!(!shift.world().resource::<Site>().unwrap().claimed);
    assert!(resume(shift.world_mut(), &current).is_err());
    let next_guest = shift.net(shift.guest());
    let next_round = shift.context(winner).round;
    shift.trace.observe(
        shift.server,
        "normal_restart_creates_new_offer",
        &crew[winner],
        &guest_id,
        json!({"old_guest": guest_id, "new_guest": next_guest, "new_round": next_round,
               "old_guest_removed": true, "new_offer_unclaimed": true, "old_context_refused": true}),
    );
    eprintln!(
        "L71 round={round} observed={observed_tick} claimed={claim_tick} movement={movement_tick} \
         original={former:?} mind={:?} guest={guest:?} reconnect={} next_round={}",
        assignments[winner],
        reconnected.0,
        shift.context(winner).round,
    );
    (shift, map_version)
}
