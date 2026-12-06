#[path = "evidence.rs"]
mod evidence;
pub(crate) use evidence::run;

pub(crate) const SEED: u64 = 76_001;

use std::collections::BTreeMap;
use std::path::Path;

use crucible_combat::COMBAT_INPUT_EVENT;
use crucible_crafting::CraftingMachine;
use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_ecs::Tick;
use crucible_interaction::DoAfterProgress;
use crucible_loop::RoundSummary;
use crucible_physics::ecs::{Fixtures, MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP, Physics};
use crucible_players::RolePriority;
use crucible_power_grid::{MeteredPowerSource, is_load_powered};
use crucible_replication::{
    ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as Value, PlayerInput,
    ReplicationState,
};
use crucible_roles::{character_info, set_preferences};
use crucible_status::{Actions, ActiveAction, PERFORM_ACTION_EVENT};
use crucible_testkit::TestServer;
use crucible_transport::{Flight, FlightOutcome, transport_state};

use super::*;

pub(super) struct Trial<'a> {
    server: &'a mut TestServer,
    sequences: Vec<u32>,
    evidence: Option<&'a Path>,
}

impl<'a> Trial<'a> {
    #[cfg(test)]
    fn start(server: &'a mut TestServer) -> Self {
        Self::start_roles(server, &[COLLECTOR, "StationEngineer"], None)
    }

    fn start_roles(server: &'a mut TestServer, roles: &[&str], evidence: Option<&'a Path>) -> Self {
        for (seat, &role) in roles.iter().enumerate() {
            assert_eq!(
                server.join_lobby(&format!("m76-seat-{seat}")).unwrap(),
                seat
            );
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        server.runtime_mut().rounds_mut().request_start();
        server.step(3);
        assert_eq!(
            server.runtime().rounds().phase(),
            RoundPhase::InRound,
            "{:?}",
            crucible_rounds::preset_preparation_error(server.runtime().world())
        );
        Self {
            server,
            sequences: vec![0; roles.len()],
            evidence,
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn body(&self, seat: usize) -> EntityUid {
        self.server.session(seat).unwrap().entity().unwrap()
    }

    fn position(&self, seat: usize) -> Vec2 {
        self.world()
            .get::<Transform>(self.body(seat))
            .unwrap()
            .local_position()
    }

    fn control(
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
            target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            coordinates: None,
        });
        self.send(seat, payload, bound);
    }

    fn send(&mut self, seat: usize, payload: InputPayload, bound: bool) {
        self.sequences[seat] += 1;
        let command = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequences[seat],
            payload,
        };
        evidence::capture_input(self, seat, &command, bound);
        let accepted = if bound {
            self.server.send_bound_input(seat, command)
        } else {
            self.server.send_input(seat, command)
        };
        assert_eq!(accepted, InputReceipt::Queued);
        self.server.step(1);
    }

    fn walk(&mut self, seat: usize, direction: &str, arrives: impl Fn(Vec2) -> bool) {
        self.control(seat, direction, ButtonState::Down, None, true);
        for _ in 0..150 {
            if arrives(self.position(seat)) {
                self.control(seat, direction, ButtonState::Up, None, true);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "seat {seat} did not reach the intake route: {:?}",
            self.position(seat)
        );
    }

    fn wait_for_braking(&mut self, seat: usize) {
        let body = self.body(seat);
        for _ in 0..30 {
            let velocity = self.world().get::<Physics>(body).unwrap().linear_velocity;
            if velocity.length() <= 0.01 {
                return;
            }
            self.server.step(1);
        }
        panic!("seat {seat} kept moving after releasing the control");
    }

    fn use_on(&mut self, target: EntityUid, bound: bool) {
        self.control(0, "Use", ButtonState::Down, Some(target), bound);
    }

    fn event(&mut self, seat: usize, name: &str, fields: Vec<(&'static str, Value)>) {
        let value = Value::Struct(
            fields
                .into_iter()
                .map(|(field, value)| (field.into(), value))
                .collect(),
        );
        self.send(
            seat,
            InputPayload::Event(ClientEvent {
                name: name.into(),
                value,
            }),
            true,
        );
    }

    fn custody(&self) -> &Custody {
        self.world().resource::<Custody>().unwrap()
    }

    fn ship(&self) -> ship::Ship {
        *self.world().resource::<ship::Ship>().unwrap()
    }

    fn await_flight(&mut self, destination: EntityUid) -> Flight {
        let handle = self.ship().transport;
        let flight = transport_state(self.world(), handle)
            .unwrap()
            .active_flight
            .expect("ordinary control must start a fresh flight");
        assert_eq!(flight.destination, destination);
        let ticks = flight.due_at.0 - self.world().current_tick().0;
        self.server.step(ticks + 1);
        let state = transport_state(self.world(), handle).unwrap();
        assert!(state.active_flight.is_none());
        let result = state.last_result.expect("flight must resolve");
        assert_eq!(result.flight, flight);
        assert_eq!(result.outcome, FlightOutcome::Arrived);
        flight
    }

    fn result(&mut self, winner: &str) -> RoundSummary {
        for _ in 0..10 {
            if self.server.runtime().rounds().phase() == RoundPhase::PostRound {
                let result = self
                    .server
                    .runtime()
                    .rounds()
                    .last_summary()
                    .unwrap()
                    .clone();
                assert_eq!(result.end_reason.text, winner);
                assert_eq!(
                    result
                        .objectives
                        .iter()
                        .filter(
                            |objective| objective.objective.starts_with("station.xenoborgs.")
                                && objective.completed
                        )
                        .count(),
                    1
                );
                return result;
            }
            self.server.step(1);
        }
        panic!("Grand Xenoborgs did not finalize ordinary Results");
    }
}

#[cfg(test)]
pub(super) fn moved_chassis_extracts_original_and_powered_core_takes_custody(
    server: &mut TestServer,
    has_initial_body: fn(&World, EntityUid) -> bool,
) {
    let mut trial = Trial::start(server);
    let (actor, crew) = (trial.body(0), trial.body(1));
    let round = trial.server.runtime().rounds().round();
    let binding = trial.custody().core.unwrap();
    let (core, feeder) = (binding.core, binding.feeder);
    let ship = trial.ship();
    assert_eq!(binding.grid, ship.transport.grid());
    assert_ne!(ship.station.grid, binding.grid);
    assert_eq!(binding.round, round);
    assert!(is_collector_body(trial.world(), actor));
    assert!(trial.world().has::<Fixtures>(actor));
    assert!(!has_initial_body(trial.world(), actor));
    let session = trial.server.session(0).unwrap();
    let context =
        AdmissionContext::capture(trial.world(), session.user(), session.connection()).unwrap();
    assert_eq!(
        character_info(trial.world(), &context, actor)
            .unwrap()
            .job
            .as_deref(),
        Some(COLLECTOR)
    );
    assert!(is_load_powered_with_fixed_feeder(
        trial.world(),
        core,
        feeder
    ));
    let before = trial
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .teleport_count();

    trial.walk(1, MOVE_UP, |pose| pose.y >= 28.2);
    trial.walk(1, MOVE_RIGHT, |pose| pose.x >= 17.5);
    trial.walk(1, MOVE_LEFT, |pose| pose.x <= 15.0);
    trial.wait_for_braking(1);
    assert!(check_reach(trial.world(), request(actor, crew)).is_ok());
    trial.use_on(crew, true);
    assert!(trial.custody().pending.is_empty());

    // The operator supplies the deceased donor. All movement, extraction and deposits use the input queue.
    let mut damage = DamageSpecifier::default();
    damage.set("Blunt", DamageAmount::from_decimal("2000").unwrap());
    assert!(matches!(
        apply_damage(trial.world_mut(), crew, damage),
        Ok(DamageOutcome::Changed(_))
    ));
    trial.server.step(1);
    assert_eq!(
        trial.world().get::<Vitals>(crew).unwrap().state(),
        VitalState::Dead
    );
    trial.use_on(crew, false);
    assert!(trial.custody().pending.is_empty());
    trial.use_on(crew, true);
    assert!(trial.custody().pending.contains_key(&actor));
    let start = trial.position(0).x;
    trial.walk(0, MOVE_LEFT, |pose| pose.x <= start - 0.4);
    assert!(trial.custody().pending.is_empty());
    assert!(trial.custody().originals.is_empty());
    assert!(matches!(
        trial.world().get::<DoAfterProgress>(actor).unwrap().outcome,
        Some((_, DoAfterOutcome::Interrupted(_)))
    ));
    trial.walk(0, MOVE_RIGHT, |pose| pose.x >= start);
    trial.wait_for_braking(0);
    assert!(check_reach(trial.world(), request(actor, crew)).is_ok());
    trial.use_on(crew, true);
    let action = trial.custody().pending[&actor].action;
    let progress = *trial.world().get::<DoAfterProgress>(actor).unwrap();
    assert_eq!(progress.id, action);
    assert_eq!(progress.outcome, None);
    let before_extraction = (trial.position(0), trial.position(1));
    let ticks_until_deadline = progress.deadline.0 - trial.world().current_tick().0;
    trial.server.step(ticks_until_deadline + 1);
    let progress = trial.world().get::<DoAfterProgress>(actor).unwrap();
    assert_eq!(progress.id, action);
    assert_eq!(
        progress.outcome.map(|(_, outcome)| outcome),
        Some(DoAfterOutcome::Completed),
        "extraction did not complete: {progress:?}, started at {before_extraction:?}, ended at {:?}",
        (trial.position(0), trial.position(1))
    );
    assert!(!trial.custody().pending.contains_key(&actor));
    let brain = active_hand_item(trial.world(), actor)
        .unwrap()
        .expect("completed extraction must commit a brain to the active manipulator");
    assert_eq!(
        trial.world().entity_meta(brain).unwrap().prototype(),
        Some(BRAIN)
    );
    assert_eq!(trial.custody().originals.len(), 1);
    let &(original_donor, original_brain) = trial.custody().originals.values().next().unwrap();
    assert_eq!(original_donor.round, round);
    assert_eq!(original_donor.body, crew);
    assert_eq!(original_brain, brain);
    assert_eq!(
        trial
            .world()
            .get::<Mind>(original_donor.mind)
            .unwrap()
            .body(),
        crew
    );

    assert!(check_reach(trial.world(), request(actor, core)).is_err());
    trial.use_on(core, true);
    assert_eq!(equipped_item(trial.world(), core, SLOTS[0]), None);
    trial.walk(0, MOVE_LEFT, |pose| pose.x <= 10.5);
    trial.wait_for_braking(0);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(brain)));
    assert_eq!(
        trial
            .world()
            .get::<Transform>(actor)
            .unwrap()
            .teleport_count(),
        before
    );
    trial.use_on(ship.station.control, false);
    assert!(
        transport_state(trial.world(), ship.transport)
            .unwrap()
            .active_flight
            .is_none()
    );
    trial.use_on(ship.station.control, true);
    let inbound = transport_state(trial.world(), ship.transport)
        .unwrap()
        .active_flight
        .unwrap();
    trial.use_on(ship.station.control, true);
    assert_eq!(
        trial.world().get::<Transform>(actor).unwrap().grid_uid(),
        Some(ship.station.grid)
    );
    assert_eq!(
        transport_state(trial.world(), ship.transport)
            .unwrap()
            .active_flight,
        Some(inbound)
    );
    let approach = trial.await_flight(ship.berth);
    let docked = trial
        .world()
        .get::<Transform>(binding.grid)
        .unwrap()
        .world_position();
    trial.use_on(ship.station.control, true);
    assert_eq!(
        trial.world().get::<Transform>(actor).unwrap().grid_uid(),
        Some(binding.grid)
    );
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(brain)));
    assert_eq!(
        trial.world().get::<Transform>(brain).unwrap().grid_uid(),
        Some(binding.grid)
    );

    trial.walk(0, MOVE_LEFT, |pose| pose.x <= 2.35);
    trial.wait_for_braking(0);
    trial.use_on(ship.helm.control, true);
    let departure = trial.await_flight(ship.parking);
    assert_ne!(departure.id, approach.id);
    assert_eq!(
        trial.world().get::<Transform>(actor).unwrap().grid_uid(),
        Some(binding.grid)
    );
    assert_eq!(
        trial.world().get::<Transform>(brain).unwrap().parent(),
        Some(actor)
    );
    assert_ne!(
        trial
            .world()
            .get::<Transform>(binding.grid)
            .unwrap()
            .world_position(),
        docked
    );
    trial.use_on(ship.helm.control, true);
    let returning = trial.await_flight(ship.berth);
    assert_ne!(returning.id, departure.id);
    assert_eq!(
        trial
            .world()
            .get::<Transform>(binding.grid)
            .unwrap()
            .world_position(),
        docked
    );
    trial.walk(0, MOVE_RIGHT, |pose| pose.x >= 3.2);
    trial.wait_for_braking(0);
    assert!(check_reach(trial.world(), request(actor, core)).is_ok());

    let supply = *trial.world().get::<FixedPowerSource>(feeder).unwrap();
    trial
        .world_mut()
        .remove_component::<FixedPowerSource>(feeder);
    trial.server.step(1);
    assert!(!is_load_powered_with_fixed_feeder(
        trial.world(),
        core,
        feeder
    ));
    trial.use_on(core, true);
    assert_eq!(equipped_item(trial.world(), core, SLOTS[0]), None);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(brain)));
    trial.world_mut().add_component(feeder, supply).unwrap();
    trial.server.step(1);
    assert!(is_load_powered_with_fixed_feeder(
        trial.world(),
        core,
        feeder
    ));
    trial.use_on(core, true);
    assert_eq!(equipped_item(trial.world(), core, SLOTS[0]), Some(brain));
    assert_eq!(trial.custody().delivered.len(), 1);
    assert_eq!(
        equipment_location(trial.world(), brain).unwrap().owner,
        core
    );
    assert_eq!(
        trial.world().get::<Transform>(brain).unwrap().parent(),
        Some(core)
    );
    assert_eq!(active_hand_item(trial.world(), actor), Ok(None));

    let meeting = trial.position(0);
    let copy = trial.world_mut().spawn_prototype(BRAIN).unwrap();
    set_parent_with(trial.world_mut(), copy, binding.grid, meeting, 0.0).unwrap();
    let user = trial.server.user(0).clone();
    let is_visible = |world: &World| {
        world
            .resource::<ReplicationState>()
            .unwrap()
            .lock()
            .is_visible(&user, copy)
    };
    for _ in 0..5 {
        if is_visible(trial.world()) {
            break;
        }
        trial.server.step(1);
    }
    assert!(
        is_visible(trial.world()),
        "the collector must see the replacement item"
    );
    assert_eq!(
        trial.world().get::<Hands>(actor).unwrap().active_slot(),
        "right"
    );
    assert_eq!(active_hand_item(trial.world(), actor), Ok(None));
    trial.use_on(copy, false);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(None));
    trial.use_on(copy, true);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(copy)));
    trial.use_on(core, true);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(copy)));
    assert_eq!(equipped_item(trial.world(), core, SLOTS[1]), None);
    assert_eq!(trial.custody().originals.len(), 1);
    assert_eq!(trial.custody().delivered.len(), 1);
}

#[cfg(test)]
pub(super) fn three_original_deposits_finalize_the_xenoborg_result_once(server: &mut TestServer) {
    let mut trial = Trial::start_roles(
        server,
        &[
            COLLECTOR,
            "StationEngineer",
            "StationEngineer",
            "ChiefEngineer",
        ],
        None,
    );
    let actor = trial.body(0);
    let round = trial.server.runtime().rounds().round();
    let ship = trial.ship();
    let core = trial.custody().core.unwrap().core;
    let donors = [trial.body(1), trial.body(2), trial.body(3)];

    // The operator places three distinct admitted bodies and supplies the lethal stimulus.
    // Every extraction, crossing and deposit below is current player input.
    for (donor, x) in donors.into_iter().zip([12.05, 12.75, 13.5]) {
        set_parent_with(
            trial.world_mut(),
            donor,
            ship.station.grid,
            Vec2::new(x, 27.6),
            0.0,
        )
        .unwrap();
        let mut damage = DamageSpecifier::default();
        damage.set("Blunt", DamageAmount::from_decimal("2000").unwrap());
        assert!(matches!(
            apply_damage(trial.world_mut(), donor, damage),
            Ok(DamageOutcome::Changed(_))
        ));
    }
    trial.server.step(1);
    trial.walk(0, MOVE_LEFT, |pose| pose.x <= 12.5);
    trial.wait_for_braking(0);

    for (index, donor) in donors.into_iter().enumerate() {
        assert_eq!(
            trial.world().get::<Vitals>(donor).unwrap().state(),
            VitalState::Dead
        );
        trial.use_on(donor, true);
        let action = trial.custody().pending[&actor].action;
        let progress = *trial.world().get::<DoAfterProgress>(actor).unwrap();
        let wait = progress.deadline.0 - trial.world().current_tick().0;
        trial.server.step(wait + 1);
        let after = trial.world().get::<DoAfterProgress>(actor).unwrap();
        assert_eq!(after.id, action);
        assert_eq!(
            after.outcome.map(|(_, outcome)| outcome),
            Some(DoAfterOutcome::Completed)
        );
        let brain = active_hand_item(trial.world(), actor).unwrap().unwrap();
        assert!(trial.custody().originals.values().any(|(source, actual)| {
            source.body == donor && source.round == round && *actual == brain
        }));
        trial.walk(0, MOVE_LEFT, |pose| pose.x <= 10.5);
        trial.wait_for_braking(0);
        if index == 0 {
            trial.use_on(ship.station.control, true);
            trial.await_flight(ship.berth);
        }
        trial.use_on(ship.station.control, true);
        assert_eq!(
            trial.world().get::<Transform>(actor).unwrap().grid_uid(),
            Some(ship.deck.grid)
        );
        trial.walk(0, MOVE_LEFT, |pose| pose.x <= 4.1);
        trial.wait_for_braking(0);
        trial.use_on(core, true);
        assert_eq!(
            equipped_item(trial.world(), core, SLOTS[index]),
            Some(brain)
        );
        assert_eq!(trial.custody().delivered.len(), index + 1);
        if index + 1 < SLOTS.len() {
            trial.use_on(core, true);
            assert_eq!(trial.custody().delivered.len(), index + 1);
            trial.walk(0, MOVE_RIGHT, |pose| pose.x >= 5.35);
            trial.wait_for_braking(0);
            trial.use_on(ship.deck.control, true);
            assert_eq!(
                trial.world().get::<Transform>(actor).unwrap().grid_uid(),
                Some(ship.station.grid)
            );
            trial.walk(0, MOVE_RIGHT, |pose| pose.x >= 12.5);
            trial.wait_for_braking(0);
        }
    }

    let result = trial.result(XENOBORGS_WIN);
    assert_eq!(result.round, round);
    assert!(
        result
            .objectives
            .iter()
            .any(|row| row.objective == "station.xenoborgs.quota" && row.completed)
    );
    let mut late_damage = DamageSpecifier::default();
    late_damage.set("Blunt", DamageAmount::from_decimal("1000").unwrap());
    apply_damage(trial.world_mut(), core, late_damage).unwrap();
    trial.server.step(2);
    assert_eq!(
        trial.server.runtime().rounds().last_summary(),
        Some(&result)
    );
}

#[cfg(test)]
pub(super) fn crew_boards_and_destroys_the_exact_core_with_ordinary_combat(
    server: &mut TestServer,
    combat_enabled: fn(&World, EntityUid) -> bool,
) {
    let mut trial = Trial::start(server);
    let round = trial.server.runtime().rounds().round();
    let ship = trial.ship();
    let core = trial.custody().core.unwrap().core;
    let crew = trial.body(1);
    trial.walk(1, MOVE_UP, |pose| pose.y >= 28.2);
    trial.walk(1, MOVE_LEFT, |pose| pose.x <= 10.55);
    trial.walk(1, MOVE_UP, |pose| pose.y >= 29.25);
    trial.wait_for_braking(1);
    trial.control(
        1,
        "Use",
        ButtonState::Down,
        Some(ship.station.control),
        true,
    );
    assert!(
        transport_state(trial.world(), ship.transport)
            .unwrap()
            .active_flight
            .is_none()
    );
    trial.walk(0, MOVE_LEFT, |pose| pose.x <= 10.9);
    trial.wait_for_braking(0);
    trial.use_on(ship.station.control, true);
    trial.await_flight(ship.berth);
    trial.control(
        1,
        "Use",
        ButtonState::Down,
        Some(ship.station.control),
        true,
    );
    assert_eq!(
        trial.world().get::<Transform>(crew).unwrap().grid_uid(),
        Some(ship.deck.grid)
    );
    let wrench = trial
        .world()
        .query::<crucible_items::Item>()
        .into_snapshot()
        .into_iter()
        .find(|&item| {
            trial.world().entity_meta(item).and_then(|m| m.prototype()) == Some("Wrench")
                && trial
                    .world()
                    .get::<Transform>(item)
                    .and_then(Transform::grid_uid)
                    == Some(ship.deck.grid)
        })
        .unwrap();
    trial.control(1, "Use", ButtonState::Down, Some(wrench), true);
    assert_eq!(active_hand_item(trial.world(), crew), Ok(Some(wrench)));
    trial.walk(1, MOVE_LEFT, |pose| pose.x <= 4.15);
    trial.wait_for_braking(1);

    let action = trial
        .world()
        .get::<Actions>(crew)
        .unwrap()
        .iter()
        .find(|&action| {
            trial
                .world()
                .get::<ActiveAction>(action)
                .is_some_and(|state| state.definition_id() == "StationToggleCombat")
        })
        .unwrap();
    let connection = trial.server.session(1).unwrap().connection().0;
    let crew_net = trial.world().net_entity(crew).unwrap();
    trial.event(
        1,
        PERFORM_ACTION_EVENT,
        vec![
            ("actor", Value::Entity(crew_net)),
            (
                "action",
                Value::Entity(trial.world().net_entity(action).unwrap()),
            ),
            ("connection", Value::UInt(connection)),
            ("target", Value::Null),
        ],
    );
    assert!(combat_enabled(trial.world(), crew));
    let frame = trial.world().net_entity(ship.deck.grid).unwrap();
    let core_net = trial.world().net_entity(core).unwrap();
    let weapon = trial.world().net_entity(wrench).unwrap();
    let aim = trial
        .world()
        .get::<Transform>(core)
        .unwrap()
        .local_position();
    for _ in 0..30 {
        if core_destroyed(trial.world(), core) {
            break;
        }
        let sequence = u64::from(trial.sequences[1]) + 1;
        trial.event(
            1,
            COMBAT_INPUT_EVENT,
            vec![
                ("actor", Value::Entity(crew_net)),
                ("connection", Value::UInt(connection)),
                ("sequence", Value::UInt(sequence)),
                ("kind", Value::str("light")),
                ("weapon", Value::Entity(weapon)),
                ("frame", Value::Entity(frame)),
                ("position", Value::Vec2([aim.x, aim.y])),
                ("target", Value::Entity(core_net)),
            ],
        );
        trial.server.step(21);
    }
    assert!(core_destroyed(trial.world(), core));
    assert!(trial.custody().delivered.is_empty());
    let result = trial.result(CREW_WINS);
    assert_eq!(result.round, round);
    assert!(
        result
            .objectives
            .iter()
            .any(|row| row.objective == "station.xenoborgs.destroy_core" && row.completed)
    );
    trial.server.step(2);
    assert_eq!(
        trial.server.runtime().rounds().last_summary(),
        Some(&result)
    );
}

#[cfg(test)]
pub(super) fn workshop_burns_fuel_and_returns_reserved_steel_on_outage(server: &mut TestServer) {
    let mut trial = Trial::start(server);
    let actor = trial.body(0);
    let ship = trial.ship();
    let bay = *trial.world().resource::<workshop::Workshop>().unwrap();
    let aboard = |world: &World, prototype: &str| {
        world
            .query::<crucible_items::Item>()
            .into_snapshot()
            .into_iter()
            .filter(|&item| {
                world.entity_meta(item).and_then(|meta| meta.prototype()) == Some(prototype)
                    && world.get::<Transform>(item).and_then(Transform::grid_uid) == Some(bay.grid)
            })
            .collect::<Vec<_>>()
    };
    assert!(!is_load_powered(trial.world(), bay.lathe));
    trial.walk(0, MOVE_LEFT, |pose| pose.x <= 10.5);
    trial.wait_for_braking(0);
    trial.use_on(ship.station.control, true);
    trial.await_flight(ship.berth);
    trial.use_on(ship.station.control, true);
    assert_eq!(
        trial.world().get::<Transform>(actor).unwrap().grid_uid(),
        Some(bay.grid)
    );
    trial.walk(0, MOVE_LEFT, |pose| pose.x <= 2.6);
    trial.walk(0, MOVE_DOWN, |pose| pose.y <= 2.55);
    trial.wait_for_braking(0);

    let fuel = aboard(trial.world(), workshop::FUEL)[0];
    trial.use_on(fuel, true);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(fuel)));
    trial.use_on(bay.extractor, false);
    assert_eq!(
        trial
            .world()
            .get::<MeteredPowerSource>(bay.extractor)
            .unwrap()
            .reserve(),
        0
    );
    trial.use_on(bay.extractor, true);
    assert_eq!(
        trial
            .world()
            .get::<crucible_items::Stack>(fuel)
            .unwrap()
            .count(),
        1
    );
    trial.control(0, "Drop", ButtonState::Down, None, true);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(None));
    trial.walk(0, MOVE_RIGHT, |pose| pose.x >= 4.25);
    trial.wait_for_braking(0);
    assert!(is_load_powered(trial.world(), bay.lathe));
    let source = *trial
        .world()
        .get::<MeteredPowerSource>(bay.extractor)
        .unwrap();
    assert!((0..240).contains(&source.reserve()));

    let steel = aboard(trial.world(), "SheetSteel10")[0];
    trial.use_on(steel, true);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(steel)));
    trial.use_on(bay.lathe, true);
    trial.server.step(2);
    assert_eq!(active_hand_item(trial.world(), actor), Ok(None));
    let initial = trial
        .world()
        .get::<CraftingMachine>(bay.lathe)
        .unwrap()
        .available()["Steel"];
    assert_eq!(initial, 1000);
    let tools = aboard(trial.world(), "Wrench").len();
    trial.use_on(bay.lathe, true);
    assert_eq!(
        trial
            .world()
            .get::<CraftingMachine>(bay.lathe)
            .unwrap()
            .reserved()["Steel"],
        200
    );
    let interrupted = *trial
        .world()
        .get::<MeteredPowerSource>(bay.extractor)
        .unwrap();
    trial
        .world_mut()
        .remove_component::<MeteredPowerSource>(bay.extractor);
    trial.server.step(3);
    let machine = trial.world().get::<CraftingMachine>(bay.lathe).unwrap();
    assert!(!machine.enabled());
    assert!(machine.reserved().is_empty());
    assert_eq!(machine.available()["Steel"], initial);
    assert_eq!(aboard(trial.world(), "Wrench").len(), tools);

    trial
        .world_mut()
        .add_component(bay.extractor, interrupted)
        .unwrap();
    trial.server.step(3);
    trial.use_on(bay.lathe, true);
    trial.server.step(32);
    let machine = trial.world().get::<CraftingMachine>(bay.lathe).unwrap();
    assert!(machine.enabled());
    assert_eq!(machine.available()["Steel"], initial - 200);
    assert!(machine.reserved().is_empty());
    assert_eq!(aboard(trial.world(), "Wrench").len(), tools + 1);
}
