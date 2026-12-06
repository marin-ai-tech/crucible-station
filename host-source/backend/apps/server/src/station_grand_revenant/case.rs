use std::collections::BTreeMap;
use std::path::Path;

use crucible_combat::COMBAT_INPUT_EVENT;
use crucible_damage::apply_damage;
use crucible_ecs::NetEntity;
use crucible_interaction::active_hand_item;
use crucible_loop::RoundEndSource;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ClientEvent, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{AdmissionRequest, AdmissionSelection, RoleHub, enqueue_admission};
use crucible_status::{Actions, ActiveAction, PERFORM_ACTION_EVENT};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::*;

#[path = "trace.rs"]
mod trace;

pub(crate) const SEED: u64 = 4078;

const CREW: usize = 0;
const GUEST: usize = 1;
const SHIFT_SEAT: usize = 2;
const ARRIVAL_START: Vec2 = Vec2::new(103.5, 13.5);

pub(super) struct Witness<'a> {
    server: &'a mut TestServer,
    sequence: [u32; 2],
    trace: Option<trace::Trace>,
}

pub(super) fn start_shift(server: &mut TestServer) {
    assert_eq!(server.join_lobby("Arrivals responder").unwrap(), CREW);
    assert_eq!(server.join_lobby("Revenant applicant").unwrap(), GUEST);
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
    server.set_ready(SHIFT_SEAT, true);
    server.runtime_mut().rounds_mut().request_start();
    server.step(3);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
}

impl<'a> Witness<'a> {
    fn new(server: &'a mut TestServer) -> Self {
        start_shift(server);
        let mut witness = Self {
            server,
            sequence: [0; 2],
            trace: None,
        };
        let (body, mind) = witness.admit(
            CREW,
            AdmissionSelection::LateJoin {
                role: "Passenger".into(),
            },
        );
        assert_eq!(witness.position(body), ARRIVAL_START);
        assert_eq!(
            witness.world().get::<Mind>(mind).unwrap().public_role(),
            Some("Passenger")
        );
        witness
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn run(&self) -> &Encounter {
        current(self.world(), RoundPhase::InRound).unwrap()
    }

    fn body(&self, seat: usize) -> EntityUid {
        self.server.session(seat).unwrap().entity().unwrap()
    }

    fn net(&self, entity: EntityUid) -> NetEntity {
        self.world().net_entity(entity).unwrap()
    }

    fn position(&self, entity: EntityUid) -> Vec2 {
        self.world()
            .get::<Transform>(entity)
            .unwrap()
            .local_position()
    }

    fn damage(&self, entity: EntityUid, kind: &str) -> i32 {
        self.world()
            .get::<Damageable>(entity)
            .unwrap()
            .damage()
            .amount(kind)
            .raw()
    }

    fn admit(&mut self, seat: usize, selection: AdmissionSelection) -> (EntityUid, EntityUid) {
        let session = self.server.session(seat).unwrap();
        let context =
            AdmissionContext::capture(self.world(), session.user(), session.connection()).unwrap();
        let hubs = self.world().query::<RoleHub>().into_snapshot();
        let &[hub] = hubs.as_slice() else {
            panic!("a single Grand role hub is required");
        };
        let request = AdmissionRequest {
            context,
            hub,
            tick: self.server.tick(),
            selection,
        };
        enqueue_admission(self.server.runtime_mut().world_mut(), request).unwrap();
        self.server.step(1);
        let body = self.body(seat);
        let mind = self
            .world()
            .query::<Mind>()
            .into_snapshot()
            .into_iter()
            .find(|&entity| {
                self.world().get::<Mind>(entity).is_some_and(|mind| {
                    mind.body() == body && mind.user() == self.server.user(seat)
                })
            })
            .unwrap();
        (body, mind)
    }

    fn observe(&mut self) -> (EntityUid, EntityUid) {
        let (body, mind) = self.admit(GUEST, AdmissionSelection::Observe);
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

    fn input(&mut self, seat: usize, payload: InputPayload, bound: bool) {
        self.sequence[seat] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence[seat],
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
            trace.observe(self.server.tick().0, id, expected, actor, target, details);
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
        let target = target.map(|entity| self.net(entity));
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

    fn use_entity(&mut self, seat: usize, entity: EntityUid) {
        self.command(seat, "Use", ButtonState::Down, Some(entity), true);
    }

    fn walk(&mut self, seat: usize, goal: Vec2) {
        for (horizontal, stop, positive, negative) in [
            (true, goal.x, MOVE_RIGHT, MOVE_LEFT),
            (false, goal.y, MOVE_UP, MOVE_DOWN),
        ] {
            let axis = |witness: &Self| {
                let position = witness.position(witness.body(seat));
                if horizontal { position.x } else { position.y }
            };
            let initial = stop - axis(self);
            if initial.abs() < 0.2 {
                continue;
            }
            let direction = initial.signum();
            let command = if direction > 0.0 { positive } else { negative };
            self.command(seat, command, ButtonState::Down, None, true);
            for _ in 0..300 {
                if (stop - axis(self)) * direction <= 0.10 {
                    break;
                }
                self.server.step(1);
            }
            self.command(seat, command, ButtonState::Up, None, true);
            assert!(
                (stop - axis(self)).abs() < 0.34,
                "seat {seat} could not walk to {goal:?}"
            );
        }
    }

    fn combat_event(&mut self, name: &str, fields: Vec<(&'static str, NeutralValue)>) {
        let value = NeutralValue::Struct(
            fields
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
        );
        self.input(
            CREW,
            InputPayload::Event(ClientEvent {
                name: name.into(),
                value,
            }),
            true,
        );
    }

    fn equip_combat(&mut self) {
        let body = self.body(CREW);
        let toggle = self
            .world()
            .get::<Actions>(body)
            .unwrap()
            .iter()
            .find(|&entity| {
                self.world()
                    .get::<ActiveAction>(entity)
                    .is_some_and(|action| action.definition_id() == "StationToggleCombat")
            })
            .unwrap();
        self.combat_event(
            PERFORM_ACTION_EVENT,
            vec![
                ("actor", NeutralValue::Entity(self.net(body))),
                ("action", NeutralValue::Entity(self.net(toggle))),
                (
                    "connection",
                    NeutralValue::UInt(self.server.session(CREW).unwrap().connection().0),
                ),
                ("target", NeutralValue::Null),
            ],
        );
    }

    fn strike(&mut self, staff: EntityUid, revenant: EntityUid, grid: EntityUid) {
        let aim = self.position(revenant);
        self.combat_event(
            COMBAT_INPUT_EVENT,
            vec![
                ("actor", NeutralValue::Entity(self.net(self.body(CREW)))),
                (
                    "connection",
                    NeutralValue::UInt(self.server.session(CREW).unwrap().connection().0),
                ),
                (
                    "sequence",
                    NeutralValue::UInt(u64::from(self.sequence[CREW] + 1)),
                ),
                ("kind", NeutralValue::str("light")),
                ("weapon", NeutralValue::Entity(self.net(staff))),
                ("frame", NeutralValue::Entity(self.net(grid))),
                ("position", NeutralValue::Vec2([aim.x, aim.y])),
                ("target", NeutralValue::Entity(self.net(revenant))),
            ],
        );
    }
}

#[cfg(test)]
pub(super) fn play(server: &mut TestServer) {
    play_revenant_route(server, None::<fn(&World) -> String>);
}

fn play_revenant_route<'a>(
    server: &'a mut TestServer,
    map_version: Option<impl FnOnce(&World) -> String>,
) -> Witness<'a> {
    let mut witness = Witness::new(server);
    let run = witness.run();
    let (offer, body, grid, shop, owned) = (
        run.offer.entity,
        run.body,
        run.grid,
        run.shop,
        run.owned.clone(),
    );
    let staff = owned
        .iter()
        .copied()
        .find(|&entity| {
            witness
                .world()
                .entity_meta(entity)
                .and_then(|meta| meta.prototype())
                == Some(STAFF)
        })
        .unwrap();
    let crew = witness.body(CREW);
    let (observer, mind) = witness.observe();
    let crew_id = witness.net(crew).to_string();
    let observer_id = witness.net(observer).to_string();
    let revenant_id = witness.net(body).to_string();
    let offer_id = witness.net(offer).to_string();
    let staff_id = witness.net(staff).to_string();
    if let Some(map_version) = map_version {
        let map_version = map_version(witness.world());
        witness.trace = Some(trace::Trace::new(&witness, crew, observer, map_version));
    }
    witness.walk(CREW, Vec2::new(105.3, ARRIVAL_START.y));
    witness.use_entity(CREW, offer);
    witness.command(GUEST, "Use", ButtonState::Down, Some(offer), false);
    assert!(witness.run().mind.is_none());
    witness.use_entity(GUEST, offer);
    assert_eq!(witness.body(GUEST), body);
    assert_eq!(witness.run().mind, Some(mind));
    assert!(witness.world().terminating_or_deleted(observer));
    assert_eq!(witness.body(CREW), crew);
    assert!(
        witness
            .world()
            .get::<Mind>(mind)
            .unwrap()
            .private_role(ROLE)
            .is_some()
    );
    witness.checkpoint("observer_binds_original_revenant", "bound_guest_and_same_mind", &observer_id, &revenant_id,
        json!({"offer": offer_id, "crew": crew_id, "observer": observer_id, "mind": format!("{mind:?}"), "passenger_spawn": [103.5, 13.5]}));

    let wound = shop[0].1.entity;
    let wound_id = witness.net(wound).to_string();
    witness.use_entity(GUEST, wound);
    assert!(witness.run().unlocked.is_empty());
    witness.use_entity(GUEST, crew);
    assert_eq!(witness.damage(crew, "Cellular"), 300);
    assert_eq!(witness.run().essence, 6);
    assert_eq!(witness.run().drained.len(), 1);
    witness.server.step(RECOVERY_TICKS);
    witness.use_entity(GUEST, crew);
    assert_eq!(witness.damage(crew, "Cellular"), 300);
    assert_eq!(witness.run().essence, 6);
    witness.checkpoint("soul_siphon_increases_essence_once", "one_living_mind_grants_six_essence", &observer_id, &crew_id,
        json!({"revenant": revenant_id, "wound": wound_id, "cellular": witness.damage(crew, "Cellular"), "essence": witness.run().essence, "drained": witness.run().drained.len()}));
    witness.use_entity(GUEST, wound);
    assert_eq!(witness.run().selected, Some(Rite::Wound));
    assert_eq!(witness.run().essence, 2);
    witness.use_entity(GUEST, wound);
    witness.use_entity(GUEST, wound);
    assert_eq!(witness.run().essence, 2);
    witness.use_entity(GUEST, crew);
    assert_eq!(witness.damage(crew, "Cellular"), 1200);
    assert_eq!(witness.run().essence, 0);
    witness.checkpoint("wound_trades_essence_for_damage", "one_purchase_and_one_paid_cast", &observer_id, &crew_id,
        json!({"revenant": revenant_id, "wound": wound_id, "essence_by_step": [6, 2, witness.run().essence], "cellular": witness.damage(crew, "Cellular"), "unlocked": witness.run().unlocked.len()}));
    witness.server.step(RECOVERY_TICKS);
    witness.use_entity(GUEST, crew);
    assert_eq!(witness.damage(crew, "Cellular"), 1200);
    assert_eq!(witness.run().essence, 0);

    // The direct check exercises damage filtering; the lethal witness uses held equipment.
    let mut conventional = DamageSpecifier::default();
    conventional.set("Blunt", DamageAmount::from_raw(10000));
    assert_eq!(
        apply_damage(witness.server.runtime_mut().world_mut(), body, conventional),
        Ok(DamageOutcome::Unchanged)
    );
    assert!(alive(witness.world(), body));
    witness.checkpoint("revenant_rejects_blunt_damage", "same_revenant_survives_non_holy_damage", &crew_id, &revenant_id,
        json!({"kind": "Blunt", "requested": 10000, "applied": witness.damage(body, "Blunt"), "alive": true, "driver": "damage-system control"}));
    witness.walk(GUEST, Vec2::new(106.4, 14.5));
    witness.walk(CREW, Vec2::new(107.4, ARRIVAL_START.y));
    witness.use_entity(CREW, staff);
    assert_eq!(active_hand_item(witness.world(), crew), Ok(Some(staff)));
    witness.equip_combat();
    witness.strike(staff, body, grid);
    witness.server.step(18);
    assert_eq!(witness.damage(body, HOLY), 1300);
    assert_eq!(
        witness.server.runtime().rounds().phase(),
        RoundPhase::InRound
    );
    witness.strike(staff, body, grid);
    witness.server.step(2);
    assert_eq!(witness.damage(body, HOLY), 2600);
    assert_eq!(
        witness.world().get::<Vitals>(body).unwrap().state(),
        VitalState::Dead
    );
    let flow = witness.server.runtime().rounds();
    assert_eq!(flow.phase(), RoundPhase::PostRound);
    let summary = flow.last_summary().unwrap().clone();
    assert_eq!(summary.end_reason.source, RoundEndSource::Rule);
    assert!(
        summary
            .objectives
            .iter()
            .any(|entry| entry.objective == OBJECTIVE && entry.completed)
    );
    witness.server.step(2);
    assert_eq!(
        witness.server.runtime().rounds().last_summary(),
        Some(&summary)
    );
    witness.checkpoint("staff_destroys_revenant_and_freezes_results", "ordinary_holy_strikes_produce_crew_victory", &crew_id, &revenant_id,
        json!({"staff": staff_id, "holy": witness.damage(body, HOLY), "source": format!("{:?}", summary.end_reason.source), "reason": summary.end_reason.text, "frozen": true}));
    for _ in 0..90 {
        if witness.server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
        witness.server.step(1);
    }
    assert_eq!(witness.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(witness.world().resource::<Encounter>().is_none());
    assert!(
        owned
            .iter()
            .all(|&entity| witness.world().terminating_or_deleted(entity))
    );
    witness.checkpoint("normal_restart_clears_the_revenant", "all_original_encounter_entities_removed", &crew_id, &revenant_id,
        json!({"old_owned_removed": owned.len(), "phase": format!("{:?}", witness.server.runtime().rounds().phase())}));
    eprintln!(
        "M78 original observer {mind:?} controlled {body:?}; siphon 300, paid wound to 1200 Cellular and two staff strikes 2600 Holy"
    );
    witness
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_version: impl FnOnce(&World) -> String,
) {
    let mut witness = play_revenant_route(server, Some(map_version));
    trace::write(&mut witness, root);
}
