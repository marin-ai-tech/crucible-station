use std::path::Path;

use crucible_damage::Damageable;
use crucible_interaction::SELECT_ACTIVE_HAND_EVENT;
use crucible_items::{Stack, equipped_item};
use crucible_loop::RoundEndSource;
use crucible_map::{Vec2, place};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{
    ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue, PlayerInput,
};
use crucible_testkit::TestServer;
use crucible_transport::transport_state;
use serde_json::{Value, json};

use super::*;

#[path = "trace.rs"]
mod trace;

const WIZARD: usize = 0;
const CREW: usize = 1;
const CASE: &str = "M-75";
pub(crate) const SEED: u64 = 4075;

pub(super) struct Round<'a> {
    server: &'a mut TestServer,
    inputs: [u32; 2],
    actions: Vec<Value>,
    observations: Vec<Value>,
    first_tick: u32,
}

impl<'a> Round<'a> {
    fn start(server: &'a mut TestServer, wizard_role: bool) -> Self {
        for (seat, name, role) in [
            (WIZARD, "Wizard candidate", "Passenger"),
            (CREW, "Janitor", "Janitor"),
        ] {
            assert_eq!(server.join_lobby(name).unwrap(), seat);
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        if wizard_role {
            let user = server.user(WIZARD).clone();
            let connection = server.session(WIZARD).unwrap().connection();
            let mut consent = crucible_roles::LobbyRoleConsentChanged {
                user,
                connection,
                enabled: true,
                accepted: false,
            };
            server
                .runtime_mut()
                .world_mut()
                .raise_broadcast(&mut consent);
            assert!(consent.accepted);
        }
        server.runtime_mut().rounds_mut().request_start();
        server.step(3);
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        let first_tick = server.tick().0;
        Self {
            server,
            inputs: [0; 2],
            actions: Vec::new(),
            observations: Vec::new(),
            first_tick,
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn body(&self, seat: usize) -> EntityUid {
        self.server.session(seat).unwrap().entity().unwrap()
    }

    fn pose(&self, seat: usize) -> &Transform {
        self.world().get::<Transform>(self.body(seat)).unwrap()
    }

    fn run(&self) -> &WizardRun {
        current(self.world(), RoundPhase::InRound).unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn observe(
        &mut self,
        actor: EntityUid,
        target: EntityUid,
        id: &str,
        result: &str,
        observed: Value,
    ) {
        self.observations.push(json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "tick": self.server.tick().0, "actor": self.net(actor), "target": self.net(target),
            "id": id, "expected": result, "actual": result, "observed": observed
        }));
    }

    fn input(&mut self, seat: usize, payload: InputPayload) {
        self.inputs[seat] += 1;
        let player = self.net(self.body(seat));
        let tick = self.server.tick().0;
        let binding = match &payload {
            InputPayload::Command(command) => {
                let function: &str = command.function.as_ref();
                json!({"function": function, "state": format!("{:?}", command.state),
                       "target": command.target.map(|entity| entity.to_string())})
            }
            InputPayload::Event(event) => {
                let function: &str = event.name.as_ref();
                json!({"function": function})
            }
        };
        assert_eq!(
            self.server.send_bound_input(
                seat,
                PlayerInput {
                    client_tick: Tick(self.server.tick().0 + 1),
                    sub_tick: 0,
                    sequence: self.inputs[seat],
                    payload,
                }
            ),
            InputReceipt::Queued
        );
        self.actions.push(json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "tick": tick, "operation": "bound_input", "actor": player, "client_tick": tick + 1,
            "seat": seat, "sequence": self.inputs[seat], "binding": binding
        }));
        self.server.step(1);
    }

    fn command(&mut self, seat: usize, name: &str, state: ButtonState, target: Option<EntityUid>) {
        let target = target.map(|entity| self.world().net_entity(entity).unwrap());
        self.input(
            seat,
            InputPayload::Command(InputCommand {
                function: name.into(),
                state,
                target,
                coordinates: None,
            }),
        );
    }

    fn use_target(&mut self, seat: usize, target: EntityUid) {
        self.command(seat, "Use", ButtonState::Down, Some(target));
    }

    fn walk(&mut self, seat: usize, goal: Vec2) {
        for (axis, value, forward, backward) in [
            (0, goal.x, MOVE_RIGHT, MOVE_LEFT),
            (1, goal.y, MOVE_UP, MOVE_DOWN),
        ] {
            let read = |game: &Self| {
                let position = game.pose(seat).local_position();
                if axis == 0 { position.x } else { position.y }
            };
            let delta = value - read(self);
            if delta.abs() < 0.20 {
                continue;
            }
            let sign = delta.signum();
            let key = if sign > 0.0 { forward } else { backward };
            self.command(seat, key, ButtonState::Down, None);
            for _ in 0..700 {
                if (value - read(self)) * sign <= 0.10 {
                    break;
                }
                self.server.step(1);
            }
            self.command(seat, key, ButtonState::Up, None);
            assert!(
                (value - read(self)).abs() < 0.33,
                "seat {seat}: {key} did not reach {goal:?}, actual {:?}",
                self.pose(seat).local_position()
            );
        }
    }

    fn select_spell(&mut self, seat: usize, spell: Spell) {
        let actor = self.body(seat);
        let actor_net = self.world().net_entity(actor).unwrap();
        let current = self
            .world()
            .get::<Hands>(actor)
            .unwrap()
            .active_slot()
            .to_owned();
        if shop::active_spell(self.world(), actor) != Some(spell) {
            let other = self
                .world()
                .get::<Hands>(actor)
                .unwrap()
                .slots()
                .iter()
                .find(|slot| **slot != current)
                .unwrap()
                .clone();
            self.input(
                seat,
                InputPayload::Event(ClientEvent {
                    name: SELECT_ACTIVE_HAND_EVENT.into(),
                    value: NeutralValue::Struct(vec![
                        ("actor".into(), NeutralValue::Entity(actor_net)),
                        ("slot".into(), NeutralValue::str(other.as_str())),
                    ]),
                }),
            );
        }
        assert_eq!(shop::active_spell(self.world(), actor), Some(spell));
    }
}

fn play_route(server: &mut TestServer) -> Round<'_> {
    let mut round = Round::start(server, true);
    let [wizard, original_crew] = [round.body(WIZARD), round.body(CREW)];
    let run = round.run();
    let scene = &run.scene;
    let [lair, station, shuttle] = [scene.lair, scene.station, scene.transport.grid()];
    let [
        [lair_gate, shuttle_exit],
        [station_gate, shuttle_station_exit],
    ] = scene.endpoints;
    let [arc_offer, moth_offer] = scene.offers;
    let pilot = scene.pilot;
    let coins = equipped_item(round.world(), wizard, "belt").unwrap();
    let crew_pack = equipped_item(round.world(), original_crew, "back").unwrap();
    let minds = [wizard, original_crew].map(|actor| {
        round
            .world()
            .query::<Mind>()
            .into_snapshot()
            .into_iter()
            .find(|&uid| {
                round
                    .world()
                    .get::<Mind>(uid)
                    .is_some_and(|mind| mind.body() == actor)
            })
            .unwrap()
    });
    assert!(assigned(round.world(), wizard).is_some());
    assert!(assigned(round.world(), original_crew).is_none());
    assert_eq!(round.pose(WIZARD).grid_uid(), Some(lair));
    assert_eq!(round.pose(CREW).local_position(), Vec2::new(105.5, 55.5));
    assert_eq!(round.pose(CREW).grid_uid(), Some(station));
    assert_eq!(round.world().get::<Stack>(coins).unwrap().count(), 5);
    let [lair_id, station_id, shuttle_id] = [lair, station, shuttle].map(|grid| round.net(grid));
    round.observe(
        wizard,
        lair,
        "consenting_wizard_and_ordinary_crew_spawn",
        "wizard_lair_and_ordinary_grand",
        json!({"lair": lair_id, "station": station_id, "shuttle": shuttle_id,
               "crew": round.net(original_crew), "wizard_mind": round.net(minds[0]),
               "crew_mind": round.net(minds[1]), "role": ROLE, "starting_wizcoin": 5}),
    );
    round.use_target(CREW, arc_offer);
    assert_eq!(round.world().get::<Stack>(coins).unwrap().count(), 5);
    round.use_target(WIZARD, arc_offer);
    assert_eq!(round.world().get::<Stack>(coins).unwrap().count(), 3);
    round.use_target(WIZARD, arc_offer);
    assert_eq!(round.world().get::<Stack>(coins).unwrap().count(), 3);
    round.use_target(WIZARD, moth_offer);
    assert_eq!(round.world().get::<Stack>(coins).unwrap().count(), 0);
    let foci = round
        .world()
        .get::<Hands>(wizard)
        .unwrap()
        .slots()
        .iter()
        .map(|slot| round.net(equipped_item(round.world(), wizard, slot).unwrap()))
        .collect::<Vec<_>>();
    assert_eq!(foci.len(), 2);
    assert_ne!(foci[0], foci[1]);
    round.observe(
        wizard,
        coins,
        "two_spells_debit_one_physical_purse",
        "two_unique_foci_and_no_repeat_debit",
        json!({"purse": round.net(coins), "balances": [5, 5, 3, 3, 0],
               "offers": [round.net(arc_offer), round.net(moth_offer)], "foci": foci}),
    );

    round.walk(CREW, Vec2::new(105.5, 62.5));
    round.walk(CREW, Vec2::new(105.5, 73.5));
    round.walk(CREW, Vec2::new(108.5, 73.5));
    round.use_target(CREW, station_gate.control);
    assert_eq!(round.pose(CREW).grid_uid(), Some(station));

    round.walk(WIZARD, Vec2::new(1.5, 2.5));
    round.use_target(WIZARD, lair_gate.control);
    assert_eq!(round.pose(WIZARD).grid_uid(), Some(shuttle));
    let aboard = round.pose(WIZARD).local_position();
    let start = round
        .world()
        .get::<Transform>(shuttle)
        .unwrap()
        .world_position();
    round.use_target(WIZARD, pilot);
    assert!(matches!(round.run().voyage, Voyage::InFlight(_)));
    let Voyage::InFlight(flight) = round.run().voyage else {
        unreachable!()
    };
    round.use_target(WIZARD, shuttle_exit.control);
    assert_eq!(round.pose(WIZARD).grid_uid(), Some(shuttle));
    assert_eq!(round.pose(WIZARD).local_position(), aboard);
    round.server.step(8);
    let in_flight = round
        .world()
        .get::<Transform>(shuttle)
        .unwrap()
        .world_position();
    assert_ne!(in_flight, start);
    for _ in 0..FLIGHT_TIME.get() {
        if round.server.tick() >= flight.due_at {
            break;
        }
        round.server.step(1);
    }
    assert!(matches!(round.run().voyage, Voyage::AtStation));
    assert_ne!(
        round
            .world()
            .get::<Transform>(shuttle)
            .unwrap()
            .world_position(),
        start
    );
    assert_eq!(round.pose(WIZARD).grid_uid(), Some(shuttle));
    assert_eq!(round.pose(WIZARD).local_position(), aboard);
    let reached = round
        .world()
        .get::<Transform>(shuttle)
        .unwrap()
        .world_position();
    assert_ne!(reached, in_flight);
    let result = transport_state(round.world(), round.run().scene.transport)
        .unwrap()
        .last_result
        .unwrap();
    assert_eq!(result.flight, flight);
    assert_eq!(result.outcome, FlightOutcome::Arrived);
    round.walk(WIZARD, Vec2::new(1.5, 2.5));
    round.use_target(WIZARD, shuttle_station_exit.control);
    assert_eq!(round.pose(WIZARD).grid_uid(), Some(station));
    assert_eq!(round.body(WIZARD), wizard);
    round.observe(wizard, shuttle, "same_passenger_and_shuttle_arrive_from_lair", "physical_crossings_and_checked_flight",
        json!({"lair": round.net(lair), "station": round.net(station),
               "start": [start.x, start.y], "in_flight": [in_flight.x, in_flight.y], "arrived": [reached.x, reached.y],
               "flight_start": flight.started_at.0, "arrival_due": flight.due_at.0,
               "controls": [round.net(lair_gate.control), round.net(pilot), round.net(shuttle_exit.control), round.net(shuttle_station_exit.control)],
               "early_station_gate": round.net(station_gate.control), "in_flight_disembark_refused": true}));

    round.select_spell(WIZARD, Spell::ArcStrike);
    let before = round
        .world()
        .get::<Damageable>(original_crew)
        .unwrap()
        .total();
    let mid = (round.pose(WIZARD).local_position() + round.pose(CREW).local_position()) * 0.5;
    let obstacle = {
        let world = round.server.runtime_mut().world_mut();
        let obstacle = world.spawn();
        place(world, obstacle, Some(station), mid, 0.0).unwrap();
        world
            .add_component(
                obstacle,
                crucible_interaction::InteractionBlocker::new(0.30).unwrap(),
            )
            .unwrap();
        obstacle
    };
    let obstacle_id = round.net(obstacle);
    round.use_target(WIZARD, original_crew);
    assert_eq!(
        round
            .world()
            .get::<Damageable>(original_crew)
            .unwrap()
            .total(),
        before
    );
    round.server.runtime_mut().world_mut().delete(obstacle);
    round.server.step(1);
    round.use_target(WIZARD, original_crew);
    let after = round
        .world()
        .get::<Damageable>(original_crew)
        .unwrap()
        .total();
    assert!(after > before);
    let active_arc = active_hand_item(round.world(), wizard).unwrap().unwrap();
    round.observe(
        wizard,
        original_crew,
        "arc_strike_obstruction_and_real_damage",
        "blocked_cast_then_authoritative_damage",
        json!({"focus": round.net(active_arc), "obstacle": obstacle_id,
               "before_and_blocked": before.raw(), "after_unobstructed": after.raw()}),
    );
    round.server.step(21);
    round.select_spell(WIZARD, Spell::MothForm);
    round.use_target(WIZARD, original_crew);
    let moth = round.body(CREW);
    assert_ne!(moth, original_crew);
    assert!(!round.world().has::<Hands>(moth));
    assert_eq!(round.pose(CREW).grid_uid(), Some(station));
    assert_eq!(round.world().get::<Mind>(minds[1]).unwrap().body(), moth);
    let started = round.pose(CREW).local_position();
    let moth_id = round.net(moth);
    let active_moth = active_hand_item(round.world(), wizard).unwrap().unwrap();
    assert_eq!(
        equipped_item(round.world(), original_crew, "back"),
        Some(crew_pack)
    );
    let vault = round
        .world()
        .get::<Transform>(original_crew)
        .unwrap()
        .parent()
        .unwrap();
    assert!(
        round
            .world()
            .get::<crucible_map::Map>(vault)
            .unwrap()
            .paused()
    );
    round.walk(CREW, Vec2::new(107.75, 73.5));
    let moved = round.pose(CREW).local_position();
    assert_ne!(moved, started);
    round.server.step(125);
    assert_eq!(round.body(CREW), original_crew);
    assert_eq!(
        equipped_item(round.world(), original_crew, "back"),
        Some(crew_pack)
    );
    assert_eq!(
        round
            .world()
            .get::<Damageable>(original_crew)
            .unwrap()
            .total(),
        after
    );
    assert!(round.world().terminating_or_deleted(moth));
    assert_eq!(
        round.world().get::<Mind>(minds[1]).unwrap().body(),
        original_crew
    );
    assert_eq!(round.pose(CREW).grid_uid(), Some(station));
    round.observe(original_crew, original_crew, "moth_form_rebinds_and_restores_the_same_crew", "same_mind_body_and_backpack_after_movement",
        json!({"original": round.net(original_crew), "temporary": moth_id, "mind": round.net(minds[1]),
               "focus": round.net(active_moth), "backpack": round.net(crew_pack),
               "start": [started.x, started.y], "moving_form": [moved.x, moved.y],
               "restored_damage": after.raw(), "vault_paused": true}));

    for _ in 0..2_000 {
        if round.server.runtime().rounds().phase() == RoundPhase::PostRound {
            break;
        }
        round.server.step(1);
    }
    let flow = round.server.runtime().rounds();
    assert_eq!(flow.phase(), RoundPhase::PostRound);
    let results = flow.last_summary().unwrap().clone();
    assert_eq!(results.end_reason.source, RoundEndSource::Policy);
    assert!(
        results
            .objectives
            .iter()
            .any(|outcome| outcome.objective == ROLE
                && outcome.player.as_ref() == Some(round.server.user(WIZARD))
                && outcome.completed)
    );
    let finish_tick = round.server.tick().0;
    round.server.step(2);
    assert_eq!(
        round.server.runtime().rounds().last_summary(),
        Some(&results)
    );
    round.observe(wizard, wizard, "ordinary_round_freezes_wizard_survival", "timer_policy_with_live_wizard_and_frozen_results",
        json!({"reason": results.end_reason.text, "source": "policy", "finish_tick": finish_tick,
               "wizard_alive": alive(round.world(), wizard), "same_wizard_mind": round.net(minds[0]),
               "frozen": true}));
    println!(
        "M75 two paid spells, same shuttle and passenger, actual damage and reversible body, Wizard survival"
    );
    round
}

#[cfg(test)]
pub(super) fn play(server: &mut TestServer) {
    play_route(server);
}

#[cfg(test)]
pub(super) fn without_role(server: &mut TestServer) {
    let round = Round::start(server, false);
    assert!(round.world().resource::<WizardRun>().is_none());
    assert!(shop::active_spell(round.world(), round.body(WIZARD)).is_none());
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_version: impl FnOnce(&World) -> String,
) {
    let round = play_route(server);
    trace::write(&round, root, map_version(round.world()));
}
