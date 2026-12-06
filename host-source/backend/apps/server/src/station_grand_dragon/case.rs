use std::{collections::BTreeMap, path::Path};

use crucible_ai::AiController;
use crucible_combat::COMBAT_INPUT_EVENT;
use crucible_damage::Damageable;
use crucible_ecs::NetEntity;
use crucible_loop::RoundEndSource;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{
    ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue, PlayerInput,
};
use crucible_roles::{AdmissionRequest, AdmissionSelection, RoleHub, enqueue_admission};
use crucible_status::{Actions, ActiveAction, PERFORM_ACTION_EVENT};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::*;

#[path = "trace.rs"]
mod trace;

pub(crate) const SEED: u64 = 4077;

const CREW_SEAT: usize = 0;
const GUEST_SEAT: usize = 1;
const OTHER_SEAT: usize = 2;
const SHIFT_SEAT: usize = 3;
const ARRIVAL_START: Vec2 = Vec2::new(103.5, 13.5);
const SOUTH_EAST: Vec2 = Vec2::new(107.8, 13.5);
const BYPASS_Y: f32 = 12.5;

pub(super) struct Trial<'a> {
    server: &'a mut TestServer,
    seq: [u32; 3],
    trace: Option<trace::Trace>,
    combat_enabled: fn(&World, EntityUid) -> bool,
}

impl<'a> Trial<'a> {
    fn start(server: &'a mut TestServer, combat_enabled: fn(&World, EntityUid) -> bool) -> Self {
        assert_eq!(server.join_lobby("Arrivals responder").unwrap(), CREW_SEAT);
        assert_eq!(
            server.join_lobby("Observer dragon guest").unwrap(),
            GUEST_SEAT
        );
        assert_eq!(server.join_lobby("Other observer").unwrap(), OTHER_SEAT);
        assert_eq!(
            server.join_lobby("Grand on-shift crew").unwrap(),
            SHIFT_SEAT
        );
        let user = server.user(SHIFT_SEAT).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([("Passenger".into(), RolePriority::High)]),
        );
        let mut trial = Self {
            server,
            seq: [0; 3],
            trace: None,
            combat_enabled,
        };
        trial.start_round();
        let (body, mind) = trial.admit(
            CREW_SEAT,
            AdmissionSelection::LateJoin {
                role: "Passenger".into(),
            },
        );
        assert_eq!(trial.position(body), ARRIVAL_START);
        assert_eq!(
            trial.world().get::<Mind>(mind).unwrap().public_role(),
            Some("Passenger")
        );
        trial
    }

    fn start_round(&mut self) {
        self.server.set_ready(SHIFT_SEAT, true);
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(3);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn body(&self, seat: usize) -> EntityUid {
        self.server.session(seat).unwrap().entity().unwrap()
    }

    fn run(&self) -> &Encounter {
        current(self.world(), RoundPhase::InRound).unwrap()
    }

    fn net(&self, uid: EntityUid) -> NetEntity {
        self.world().net_entity(uid).unwrap()
    }

    fn position(&self, uid: EntityUid) -> Vec2 {
        self.world().get::<Transform>(uid).unwrap().local_position()
    }

    fn admit(&mut self, seat: usize, selection: AdmissionSelection) -> (EntityUid, EntityUid) {
        let participant = self.server.session(seat).unwrap();
        let context =
            AdmissionContext::capture(self.world(), participant.user(), participant.connection())
                .unwrap();
        let hubs = self.world().query::<RoleHub>().into_snapshot();
        let &[hub] = hubs.as_slice() else {
            panic!("Grand requires one active role hub");
        };
        let request = AdmissionRequest {
            context,
            hub,
            tick: self.server.tick(),
            selection,
        };
        enqueue_admission(self.server.runtime_mut().world_mut(), request).unwrap();
        self.server.step(1);
        (self.body(seat), self.mind(seat))
    }

    fn observe(&mut self, seat: usize) -> (EntityUid, EntityUid) {
        let (body, mind) = self.admit(seat, AdmissionSelection::Observe);
        assert!(self.world().has::<ObserverActions>(body));
        assert!(
            self.world()
                .get::<Mind>(mind)
                .unwrap()
                .public_role()
                .is_none()
        );
        (body, mind)
    }

    fn mind(&self, seat: usize) -> EntityUid {
        let body = self.body(seat);
        self.world()
            .query::<Mind>()
            .into_snapshot()
            .into_iter()
            .find(|&uid| {
                self.world().get::<Mind>(uid).is_some_and(|mind| {
                    mind.body() == body && mind.user() == self.server.user(seat)
                })
            })
            .unwrap()
    }

    fn input(&mut self, seat: usize, payload: InputPayload, bound: bool) {
        self.seq[seat] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.seq[seat],
            payload,
        };
        if self.trace.is_some() {
            let actor = self.net(self.body(seat));
            let tick = self.server.tick().0;
            if let Some(trace) = &mut self.trace {
                trace.input(tick, seat, actor, &input, bound);
            }
        }
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    fn checkpoint(&mut self, id: &str, expected: &str, actor: &str, target: &str, details: Value) {
        if let Some(trace) = &mut self.trace {
            trace.observe(
                self.server.tick().0,
                id,
                expected,
                actor.into(),
                target.into(),
                details,
            );
        }
    }

    fn command(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        let target = target.map(|uid| self.net(uid));
        self.input(
            seat,
            InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                target,
                coordinates: None,
            }),
            bound,
        );
    }

    fn use_target(&mut self, seat: usize, target: EntityUid) {
        self.command(seat, "Use", ButtonState::Down, Some(target), true);
    }

    fn use_network_target(&mut self, seat: usize, target: NetEntity) {
        self.input(
            seat,
            InputPayload::Command(InputCommand {
                function: "Use".into(),
                state: ButtonState::Down,
                target: Some(target),
                coordinates: None,
            }),
            true,
        );
    }

    fn walk(&mut self, seat: usize, goal: Vec2) {
        for (axis, value, positive, negative) in [
            (0, goal.x, MOVE_RIGHT, MOVE_LEFT),
            (1, goal.y, MOVE_UP, MOVE_DOWN),
        ] {
            let here = |trial: &Self| {
                let position = trial.position(trial.body(seat));
                if axis == 0 { position.x } else { position.y }
            };
            let delta = value - here(self);
            if delta.abs() < 0.20 {
                continue;
            }
            let sign = delta.signum();
            let key = if sign > 0.0 { positive } else { negative };
            self.command(seat, key, ButtonState::Down, None, true);
            for _ in 0..300 {
                if (value - here(self)) * sign <= 0.10 {
                    break;
                }
                self.server.step(1);
            }
            self.command(seat, key, ButtonState::Up, None, true);
            if (value - here(self)).abs() >= 0.33 {
                let body = self.body(seat);
                let carp = self
                    .world()
                    .query::<AiController>()
                    .into_snapshot()
                    .into_iter()
                    .filter_map(|uid| {
                        self.world()
                            .get::<Transform>(uid)
                            .map(|pose| (uid, pose.local_position()))
                    })
                    .collect::<Vec<_>>();
                panic!(
                    "seat {seat} ended at {:?}, failed to approach {goal:?} with {key}; carp={carp:?}, vitals={:?}",
                    self.position(body),
                    self.world().get::<Vitals>(body).map(Vitals::state)
                );
            }
        }
    }

    fn event(&mut self, name: &str, fields: Vec<(&'static str, NeutralValue)>) {
        self.input(
            CREW_SEAT,
            InputPayload::Event(ClientEvent {
                name: name.into(),
                value: NeutralValue::Struct(
                    fields
                        .into_iter()
                        .map(|(key, value)| (key.into(), value))
                        .collect(),
                ),
            }),
            true,
        );
    }

    fn combat_toggle(&mut self) {
        let actor = self.body(CREW_SEAT);
        let action = self
            .world()
            .get::<Actions>(actor)
            .unwrap()
            .iter()
            .find(|&value| {
                self.world()
                    .get::<ActiveAction>(value)
                    .is_some_and(|current| current.definition_id() == "StationToggleCombat")
            })
            .unwrap();
        self.event(
            PERFORM_ACTION_EVENT,
            vec![
                ("actor", NeutralValue::Entity(self.net(actor))),
                ("action", NeutralValue::Entity(self.net(action))),
                (
                    "connection",
                    NeutralValue::UInt(self.server.session(CREW_SEAT).unwrap().connection().0),
                ),
                ("target", NeutralValue::Null),
            ],
        );
    }

    fn attack(&mut self, pike: EntityUid, dragon: EntityUid, grid: EntityUid) {
        let aim = self.position(dragon);
        self.event(
            COMBAT_INPUT_EVENT,
            vec![
                (
                    "actor",
                    NeutralValue::Entity(self.net(self.body(CREW_SEAT))),
                ),
                (
                    "connection",
                    NeutralValue::UInt(self.server.session(CREW_SEAT).unwrap().connection().0),
                ),
                (
                    "sequence",
                    NeutralValue::UInt(u64::from(self.seq[CREW_SEAT] + 1)),
                ),
                ("kind", NeutralValue::str("light")),
                ("weapon", NeutralValue::Entity(self.net(pike))),
                ("frame", NeutralValue::Entity(self.net(grid))),
                ("position", NeutralValue::Vec2([aim.x, aim.y])),
                ("target", NeutralValue::Entity(self.net(dragon))),
            ],
        );
    }

    fn defeat_dragon(&mut self, pike: EntityUid, dragon: EntityUid, grid: EntityUid) {
        self.combat_toggle();
        assert!((self.combat_enabled)(self.world(), self.body(CREW_SEAT)));
        let initial = self
            .world()
            .get::<Damageable>(dragon)
            .unwrap()
            .damage()
            .amount("Piercing")
            .raw();
        for hit in 1..=3 {
            self.attack(pike, dragon, grid);
            self.server.step(18);
            assert_eq!(
                self.world()
                    .get::<Damageable>(dragon)
                    .unwrap()
                    .damage()
                    .amount("Piercing")
                    .raw(),
                initial + 1600 * hit,
                "pike strike {hit} at crew {:?} vs dragon {:?}",
                self.position(self.body(CREW_SEAT)),
                self.position(dragon)
            );
        }
        assert_eq!(
            self.world().get::<Vitals>(dragon).unwrap().state(),
            VitalState::Dead
        );
    }
}

#[cfg(test)]
pub(super) fn play(server: &mut TestServer, combat_enabled: fn(&World, EntityUid) -> bool) {
    play_dragon_route(server, None::<fn(&World) -> String>, combat_enabled);
}

fn play_dragon_route<'a>(
    server: &'a mut TestServer,
    map_version: Option<impl FnOnce(&World) -> String>,
    combat_enabled: fn(&World, EntityUid) -> bool,
) -> Trial<'a> {
    let mut trial = Trial::start(server, combat_enabled);
    let run = trial.run();
    let (offer, dragon, grid, pike, [west, east]) =
        (run.offer, run.dragon, run.grid, run.pike, run.rifts);
    let crew = trial.body(CREW_SEAT);
    let crew_mind = trial.mind(CREW_SEAT);
    let crew_hub = trial.world().get::<Mind>(crew_mind).unwrap().hub();
    let occupancy = crucible_roles::occupancy(trial.world(), crew_hub).unwrap();
    let offer_net = trial.net(offer);
    let (observer, mind) = trial.observe(GUEST_SEAT);
    let (other, _) = trial.observe(OTHER_SEAT);
    let crew_id = trial.net(crew).to_string();
    let dragon_id = trial.net(dragon).to_string();
    let observer_id = trial.net(observer).to_string();
    let other_id = trial.net(other).to_string();
    let pike_id = trial.net(pike).to_string();
    let rift_ids = [
        trial.net(west.anchor).to_string(),
        trial.net(east.anchor).to_string(),
    ];
    if let Some(map_version) = map_version {
        let map_version = map_version(trial.world());
        trial.trace = Some(trace::Trace::new(
            &trial,
            crew,
            observer,
            other,
            map_version,
        ));
    }
    trial.walk(CREW_SEAT, Vec2::new(105.2, ARRIVAL_START.y));
    trial.use_target(CREW_SEAT, offer);
    trial.command(GUEST_SEAT, "Use", ButtonState::Down, Some(offer), false);
    assert!(trial.run().mind.is_none());
    trial.use_target(GUEST_SEAT, offer);
    assert_eq!(trial.body(GUEST_SEAT), dragon);
    assert_eq!(trial.run().mind, Some(mind));
    assert!(trial.world().terminating_or_deleted(observer));
    trial.use_network_target(OTHER_SEAT, offer_net);
    assert_eq!(trial.body(OTHER_SEAT), other);
    assert_eq!(trial.mind(CREW_SEAT), crew_mind);
    assert_eq!(trial.body(CREW_SEAT), crew);
    assert_eq!(
        crucible_roles::occupancy(trial.world(), crew_hub).unwrap(),
        occupancy
    );
    let assignment = trial.world().get::<Mind>(mind).unwrap();
    assert!(assignment.public_role().is_none() && assignment.private_role(ROLE).is_some());
    trial.checkpoint("observer_binds_original_dragon", "same_guest_mind_and_ordinary_crew", &observer_id, &dragon_id,
        json!({"crew": crew_id, "observer": observer_id, "other": other_id, "offer": offer_net.to_string(), "mind": format!("{mind:?}"), "admission": [103.5, 13.5], "occupancy_preserved": true}));
    trial.use_target(OTHER_SEAT, west.anchor);
    assert_eq!(trial.run().rifts[0].state, RiftState::Dormant);
    trial.walk(GUEST_SEAT, west.pad);
    trial.use_target(GUEST_SEAT, west.anchor);
    let west_schedule = trial.run().rifts[0].state;
    let RiftState::Open { due, spawned: 0 } = west_schedule else {
        panic!("the original dragon must open the west rift");
    };
    trial.use_target(GUEST_SEAT, west.anchor);
    assert_eq!(trial.run().rifts[0].state, west_schedule);
    let before_blocked_spawn = trial.run().owned.len();
    trial.server.step(due.0 - trial.server.tick().0 + 1);
    assert_eq!(trial.run().rifts[0].state, west_schedule);
    assert_eq!(trial.run().owned.len(), before_blocked_spawn);
    trial.checkpoint("occupied_pad_preserves_schedule", "blocked_without_consuming_quota", &observer_id, &rift_ids[0],
        json!({"dragon": dragon_id, "scheduled_tick": due.0, "spawned": 0, "occupied_pad": [west.pad.x, west.pad.y]}));

    trial.walk(GUEST_SEAT, Vec2::new(108.0, 14.5));
    trial.walk(CREW_SEAT, SOUTH_EAST);
    trial.use_target(GUEST_SEAT, east.anchor);
    assert!(matches!(
        trial.run().rifts[1].state,
        RiftState::Open { spawned: 0, .. }
    ));
    trial.use_target(CREW_SEAT, east.anchor);
    assert!(matches!(trial.run().rifts[1].state, RiftState::Open { .. }));
    trial.use_target(CREW_SEAT, pike);
    assert_eq!(active_hand_item(trial.world(), crew), Ok(Some(pike)));
    for _ in 0..90 {
        if trial
            .run()
            .rifts
            .iter()
            .all(|rift| matches!(rift.state, RiftState::Open { spawned: 1.., .. }))
        {
            break;
        }
        trial.server.step(1);
    }
    assert!(
        trial
            .run()
            .rifts
            .iter()
            .all(|rift| matches!(rift.state, RiftState::Open { spawned: 1.., .. }))
    );
    let carp = trial
        .run()
        .owned
        .iter()
        .copied()
        .filter(|&body| trial.world().has::<AiController>(body))
        .collect::<Vec<_>>();
    assert!(carp.len() >= 2);
    let RiftState::Open {
        due: east_due,
        spawned: 1,
    } = trial.run().rifts[1].state
    else {
        panic!("the east rift must retain its second spawn when sealed");
    };
    let carp_ids = carp
        .iter()
        .map(|&body| trial.net(body).to_string())
        .collect::<Vec<_>>();
    trial.checkpoint("two_rifts_spawn_real_carp", "both_open_anchors_and_hostile_entities", &observer_id, &rift_ids[1],
        json!({"dragon": dragon_id, "rifts": rift_ids, "carp": carp_ids, "pending_east_tick": east_due.0}));
    let slash_before = trial
        .world()
        .get::<Damageable>(crew)
        .unwrap()
        .damage()
        .amount("Slash")
        .raw();
    trial.use_target(CREW_SEAT, east.anchor);
    assert_eq!(trial.run().rifts[1].state, RiftState::Sealed);
    let mut targeted_crew = false;
    for _ in 0..150 {
        targeted_crew |= carp.iter().any(|&body| {
            trial
                .world()
                .get::<AiController>(body)
                .is_some_and(|ai| ai.target() == Some(crew))
        });
        let slash = trial
            .world()
            .get::<Damageable>(crew)
            .unwrap()
            .damage()
            .amount("Slash")
            .raw();
        if targeted_crew && slash > slash_before {
            break;
        }
        trial.server.step(1);
    }
    assert!(
        targeted_crew,
        "a real rift carp targeted the bound crew member"
    );
    assert!(
        trial
            .world()
            .get::<Damageable>(crew)
            .unwrap()
            .damage()
            .amount("Slash")
            .raw()
            > slash_before,
        "a real rift carp landed contact damage using the authored AI"
    );
    let crew_east_x = trial.position(crew).x;
    trial.walk(CREW_SEAT, Vec2::new(crew_east_x, BYPASS_Y));
    trial.walk(CREW_SEAT, Vec2::new(104.1, BYPASS_Y));
    trial.walk(CREW_SEAT, Vec2::new(104.1, ARRIVAL_START.y));
    trial.use_target(CREW_SEAT, west.anchor);
    assert_eq!(trial.run().rifts[0].state, RiftState::Sealed);
    let spawned = trial.run().owned.len();
    let owned = trial.run().owned.clone();
    let crew_west_x = trial.position(crew).x;
    trial.walk(CREW_SEAT, Vec2::new(crew_west_x, BYPASS_Y));
    trial.walk(CREW_SEAT, Vec2::new(SOUTH_EAST.x, BYPASS_Y));
    trial.walk(CREW_SEAT, SOUTH_EAST);
    assert!(trial.server.tick() > east_due);
    assert_eq!(trial.run().owned.len(), spawned);
    assert!(
        carp.iter()
            .all(|&body| !trial.world().terminating_or_deleted(body))
    );
    let slash_after = trial
        .world()
        .get::<Damageable>(crew)
        .unwrap()
        .damage()
        .amount("Slash")
        .raw();
    trial.checkpoint("crew_seals_both_rifts_after_contact", "pike_closes_anchors_and_existing_carp_remain", &crew_id, &pike_id,
        json!({"rifts": rift_ids, "carp": carp_ids, "pending_east_tick": east_due.0, "slash_before": slash_before, "slash_after": slash_after, "owned_at_closure": spawned, "owned_after_due": trial.run().owned.len()}));
    assert!(
        trial
            .world()
            .get::<Damageable>(dragon)
            .unwrap()
            .total()
            .raw()
            == 0
    );
    trial.defeat_dragon(pike, dragon, grid);
    trial.server.step(2);
    let flow = trial.server.runtime().rounds();
    assert_eq!(flow.phase(), RoundPhase::PostRound);
    let summary = flow.last_summary().unwrap().clone();
    assert_eq!(summary.end_reason.source, RoundEndSource::Rule);
    assert_eq!(
        summary.end_reason.text,
        "The crew defeated the space dragon and sealed every opened rift."
    );
    assert!(
        summary
            .objectives
            .iter()
            .any(|result| result.objective == CREW && result.completed)
    );
    trial.server.step(2);
    assert_eq!(
        trial.server.runtime().rounds().last_summary(),
        Some(&summary)
    );
    let piercing = trial
        .world()
        .get::<Damageable>(dragon)
        .unwrap()
        .damage()
        .amount("Piercing")
        .raw();
    trial.checkpoint("ordinary_pike_combat_freezes_crew_results", "same_dragon_dies_and_round_rule_ends", &crew_id, &dragon_id,
        json!({"pike": pike_id, "piercing": piercing, "reason": summary.end_reason.text, "source": format!("{:?}", summary.end_reason.source), "frozen": true}));
    for _ in 0..90 {
        if trial.server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
        trial.server.step(1);
    }
    assert_eq!(trial.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(trial.world().resource::<Encounter>().is_none());
    assert!(
        owned
            .into_iter()
            .all(|body| trial.world().terminating_or_deleted(body))
    );
    trial.start_round();
    let next = trial.run();
    assert_ne!(next.round, summary.round);
    assert_ne!(next.dragon, dragon);
    assert_ne!(next.offer, offer);
    assert!(next.mind.is_none());
    assert!(
        next.rifts
            .iter()
            .all(|rift| rift.state == RiftState::Dormant)
    );
    let new_dragon = trial.net(next.dragon).to_string();
    let new_offer = trial.net(next.offer).to_string();
    let next_round = next.round;
    trial.checkpoint("normal_restart_replaces_encounter", "old_bodies_removed_and_new_rifts_dormant", &crew_id, &new_dragon,
        json!({"dragon": dragon_id, "offer": offer_net.to_string(), "new_offer": new_offer, "next_round": next_round, "old_owned_removed": spawned, "new_unclaimed": true}));
    println!(
        "M77 ordinary observer mind {mind:?}, dragon {dragon:?}, {} real carp and two sealed rifts; crew won in common Results",
        carp.len()
    );
    trial
}

#[cfg(test)]
pub(super) fn a_dead_dragon_with_an_open_rift_does_not_end_the_round(
    server: &mut TestServer,
    combat_enabled: fn(&World, EntityUid) -> bool,
) {
    let mut trial = Trial::start(server, combat_enabled);
    let run = trial.run();
    let (offer, dragon, grid, pike, east) =
        (run.offer, run.dragon, run.grid, run.pike, run.rifts[1]);
    trial.observe(GUEST_SEAT);
    trial.use_target(GUEST_SEAT, offer);
    assert_eq!(trial.body(GUEST_SEAT), dragon);
    trial.walk(GUEST_SEAT, Vec2::new(108.0, 14.5));
    trial.walk(CREW_SEAT, SOUTH_EAST);
    trial.use_target(CREW_SEAT, pike);
    assert_eq!(
        active_hand_item(trial.world(), trial.body(CREW_SEAT)),
        Ok(Some(pike))
    );
    trial.use_target(GUEST_SEAT, east.anchor);
    assert!(matches!(trial.run().rifts[1].state, RiftState::Open { .. }));
    trial.defeat_dragon(pike, dragon, grid);
    trial.server.step(2);
    assert_eq!(trial.server.runtime().rounds().phase(), RoundPhase::InRound);
    assert!(trial.server.runtime().rounds().last_summary().is_none());
    assert!(matches!(trial.run().rifts[1].state, RiftState::Open { .. }));
    trial.combat_toggle();
    trial.use_target(CREW_SEAT, east.anchor);
    trial.server.step(2);
    let flow = trial.server.runtime().rounds();
    assert_eq!(flow.phase(), RoundPhase::PostRound);
    assert_eq!(
        flow.last_summary().unwrap().end_reason.source,
        RoundEndSource::Rule
    );
}

#[cfg(test)]
pub(super) fn an_early_victory_reports_that_the_dragon_opened_no_rifts(
    server: &mut TestServer,
    combat_enabled: fn(&World, EntityUid) -> bool,
) {
    let mut trial = Trial::start(server, combat_enabled);
    let run = trial.run();
    let (offer, dragon, grid, pike) = (run.offer, run.dragon, run.grid, run.pike);
    trial.observe(GUEST_SEAT);
    trial.use_target(GUEST_SEAT, offer);
    assert_eq!(trial.body(GUEST_SEAT), dragon);
    trial.walk(GUEST_SEAT, Vec2::new(108.0, 14.5));
    trial.walk(CREW_SEAT, SOUTH_EAST);
    trial.use_target(CREW_SEAT, pike);
    trial.defeat_dragon(pike, dragon, grid);
    trial.server.step(2);
    let flow = trial.server.runtime().rounds();
    assert_eq!(flow.phase(), RoundPhase::PostRound);
    let result = &flow.last_summary().unwrap().end_reason;
    assert_eq!(result.source, RoundEndSource::Rule);
    assert_eq!(
        result.text,
        "The crew defeated the space dragon before it opened a rift."
    );
}

#[cfg(test)]
pub(super) fn ordinary_grand_has_no_dragon_encounter(server: &mut TestServer) {
    let trial = Trial::start(server, |_, _| false);
    assert!(trial.world().resource::<Encounter>().is_none());
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_version: impl FnOnce(&World) -> String,
    combat_enabled: fn(&World, EntityUid) -> bool,
) {
    let mut trial = play_dragon_route(server, Some(map_version), combat_enabled);
    trace::write(&mut trial, root);
}
