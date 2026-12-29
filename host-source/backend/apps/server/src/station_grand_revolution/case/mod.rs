use std::path::Path;

use crucible_combat::COMBAT_INPUT_EVENT;
use crucible_ecs::Tick;
use crucible_items::equipped_item;
use crucible_loop::{RoundEndSource, RoundSummary};
use crucible_map::Transform;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{
    ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as Value, PlayerInput,
};
use crucible_roles::{Mind, RoleDocument, character_info, set_preferences};
use crucible_status::{Actions, ActiveAction, PERFORM_ACTION_EVENT};
use crucible_testkit::TestServer;
use serde_json::json;

use super::*;

mod evidence;
use evidence::{Trace, write};

pub(crate) const SEED: u64 = 670_424;
const CHIEF: usize = 0;
const LEADER: usize = 1;
const ASSISTANT: usize = 2;
const SECOND_LEADER: usize = 3;
const JOBS: [&str; 4] = [
    "ChiefEngineer",
    "StationEngineer",
    "TechnicalAssistant",
    "StationEngineer",
];

struct Shift<'a> {
    server: &'a mut TestServer,
    seats: Vec<usize>,
    sequence: [u32; 4],
    trace: Trace,
    map_version: String,
}

impl<'a> Shift<'a> {
    fn new(
        server: &'a mut TestServer,
        count: usize,
        scope: &'static str,
        verify_map: &mut impl FnMut(&World) -> String,
    ) -> Self {
        let mut seats = Vec::new();
        for (index, role) in JOBS[..count].iter().enumerate() {
            let seat = server.join_lobby(&format!("l67-seat-{index}")).unwrap();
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
            trace: Trace::new(scope),
            map_version: String::new(),
        };
        shift.start(verify_map);
        shift.trace.admit(shift.server, &shift.seats);
        shift
    }

    fn start(&mut self, verify_map: &mut impl FnMut(&World) -> String) {
        for &seat in &self.seats {
            self.server.set_ready(seat, true);
        }
        self.trace.start(self.server);
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
        let loaded = verify_map(self.world());
        assert_eq!(crucible_rounds::active_preset(self.world()), Some(PRESET));
        if self.map_version.is_empty() {
            self.map_version = loaded;
        } else {
            assert_eq!(self.map_version, loaded);
        }
        for (index, job) in JOBS[..self.seats.len()].iter().enumerate() {
            let card = equipped_item(self.world(), self.body(index), "id").unwrap();
            assert_eq!(
                self.world()
                    .get::<RoleDocument>(card)
                    .unwrap()
                    .role
                    .as_str(),
                *job
            );
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn route(&self) -> &Revolution {
        self.world().resource::<Revolution>().unwrap()
    }

    fn body(&self, index: usize) -> EntityUid {
        self.server
            .session(self.seats[index])
            .unwrap()
            .entity()
            .unwrap()
    }

    fn net(&self, body: EntityUid) -> String {
        self.world().net_entity(body).unwrap().to_string()
    }

    fn member_roles(&self, body: EntityUid) -> usize {
        let context =
            round_crew(self.world(), self.route().grid, self.route().number, body).unwrap();
        character_info(self.world(), &context, body)
            .unwrap()
            .private_roles
            .iter()
            .filter(|role| role.id == MEMBER_ID)
            .count()
    }

    fn observe(
        &mut self,
        id: &str,
        actor: EntityUid,
        target: EntityUid,
        details: serde_json::Value,
    ) {
        let actor = self.net(actor);
        let target = self.net(target);
        self.trace.observe(self.server, id, actor, target, details);
    }

    fn position(&self, body: EntityUid) -> Vec2 {
        self.world()
            .get::<Transform>(body)
            .unwrap()
            .world_position()
    }

    fn held(&self, index: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), self.body(index)).unwrap()
    }

    fn send(&mut self, index: usize, payload: InputPayload, bound: bool) {
        self.sequence[index] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence[index],
            payload,
        };
        let actor = self.net(self.body(index));
        self.trace.input(self.server, &input, actor, bound);
        let seat = self.seats[index];
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    fn button(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.send(
            seat,
            InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
            bound,
        );
    }

    fn use_on(&mut self, seat: usize, target: EntityUid) {
        self.button(seat, "Use", ButtonState::Down, Some(target), true);
    }

    fn walk(&mut self, seat: usize, horizontal: bool, goal: f32) {
        let body = self.body(seat);
        let coordinate = |shift: &Self| {
            let point = shift.position(body);
            if horizontal { point.x } else { point.y }
        };
        let increasing = coordinate(self) < goal;
        let function = match (horizontal, increasing) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.button(seat, function, ButtonState::Down, None, true);
        for _ in 0..200 {
            let at = coordinate(self);
            if (increasing && at >= goal) || (!increasing && at <= goal) {
                self.button(seat, function, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "{} could not reach {goal} from {:?}",
            JOBS[seat],
            self.position(body)
        );
    }

    fn equip(&mut self, seat: usize, prototype: &str, cell: Vector2i) -> EntityUid {
        let world = self.world();
        let entity = entities_on_tile(world, self.route().grid, cell)
            .into_iter()
            .find(|&entity| {
                world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(prototype)
            })
            .unwrap();
        self.use_on(seat, entity);
        assert_eq!(self.held(seat), Some(entity));
        entity
    }

    fn recruit_assistant(&mut self) {
        let chief = self.body(CHIEF);
        let assistant = self.body(ASSISTANT);
        let grid = self.route().grid;
        assert!(self.world().has::<StationMindShield>(chief));
        self.walk(ASSISTANT, true, 13.55);
        let flash = self.equip(LEADER, FLASH, FLASH_CELL);
        assert_eq!(self.route().flash, flash);
        assert_eq!(
            self.world()
                .get::<PrototypeOverride>(flash)
                .and_then(|presentation| presentation.0.as_deref()),
            Some("ProximitySensor")
        );
        assert_eq!(
            self.world()
                .get::<PresentationName>(flash)
                .map(|presentation| presentation.0.as_ref()),
            Some("Recruitment flash")
        );
        self.walk(LEADER, true, 13.53);
        self.walk(LEADER, false, 27.80);
        self.use_on(LEADER, chief);
        assert!(self.route().members.is_empty());
        assert_eq!(self.world().get::<Revolutionary>(chief), None);
        let leader = self.body(LEADER);
        if self.trace.scope == "revolution" {
            self.observe(
                "protected_chief_refuses_flash",
                leader,
                chief,
                json!({"flash": self.net(flash), "held": self.held(LEADER).map(|item| self.net(item)),
                       "shield": self.world().has::<StationMindShield>(chief),
                       "target_member_roles": self.member_roles(chief), "members": self.route().members.len()}),
            );
        }
        self.walk(LEADER, false, 29.13);
        self.button(LEADER, "Use", ButtonState::Down, Some(assistant), false);
        assert!(self.route().members.is_empty());
        if self.trace.scope == "revolution" {
            self.observe(
                "unbound_flash_preserves_assistant",
                leader,
                assistant,
                json!({"flash": self.net(flash), "target_member_roles": self.member_roles(assistant),
                       "members": self.route().members.len()}),
            );
        }
        self.use_on(LEADER, assistant);
        assert_eq!(
            self.world().get::<Revolutionary>(assistant),
            Some(&Revolutionary::Member)
        );
        assert_eq!(self.route().members.len(), 1);
        assert_eq!(self.member_roles(assistant), 1);
        assert!(self.route().winner.is_none());
        let id = if self.trace.scope == "revolution" {
            "revolution_recruits_assistant"
        } else {
            "crew_branch_starts_with_recruit"
        };
        self.observe(
            id,
            leader,
            assistant,
            json!({"flash": self.net(flash), "grid": self.net(grid), "target_member_roles": self.member_roles(assistant),
                   "members": self.route().members.len(), "winner": self.route().winner.map(|winner| format!("{winner:?}"))}),
        );
    }

    fn event(&mut self, seat: usize, name: &str, fields: Vec<(&'static str, Value)>) {
        let value = Value::Struct(
            fields
                .into_iter()
                .map(|(name, value)| (name.into(), value))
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

    fn toggle_combat(&mut self, seat: usize) {
        let actor = self.body(seat);
        let world = self.world();
        let active = world
            .get::<Actions>(actor)
            .unwrap()
            .iter()
            .find(|&action| {
                world
                    .get::<ActiveAction>(action)
                    .is_some_and(|state| state.definition_id() == "StationToggleCombat")
            })
            .unwrap();
        self.event(
            seat,
            PERFORM_ACTION_EVENT,
            vec![
                ("actor", Value::Entity(world.net_entity(actor).unwrap())),
                ("action", Value::Entity(world.net_entity(active).unwrap())),
                (
                    "connection",
                    Value::UInt(
                        self.server
                            .session(self.seats[seat])
                            .unwrap()
                            .connection()
                            .0,
                    ),
                ),
                ("target", Value::Null),
            ],
        );
    }

    fn defeat_leader(&mut self, baton: EntityUid, target: EntityUid) {
        for _ in 0..60 {
            if self.world().get::<Vitals>(target).unwrap().state() == VitalState::Dead {
                return;
            }
            let aim = self.position(target);
            let net = |entity| Value::Entity(self.world().net_entity(entity).unwrap());
            self.event(
                CHIEF,
                COMBAT_INPUT_EVENT,
                vec![
                    ("actor", net(self.body(CHIEF))),
                    (
                        "connection",
                        Value::UInt(
                            self.server
                                .session(self.seats[CHIEF])
                                .unwrap()
                                .connection()
                                .0,
                        ),
                    ),
                    ("sequence", Value::UInt(u64::from(self.sequence[CHIEF]) + 1)),
                    ("kind", Value::str("light")),
                    ("weapon", net(baton)),
                    ("frame", net(self.route().grid)),
                    ("position", Value::Vec2([aim.x, aim.y])),
                    ("target", net(target)),
                ],
            );
            for _ in 0..23 {
                if self.world().get::<Vitals>(target).unwrap().state() == VitalState::Dead {
                    return;
                }
                self.server.step(1);
            }
        }
        panic!("ordinary combat did not defeat {target:?}");
    }

    fn results(&mut self) -> RoundSummary {
        for _ in 0..105 {
            if self.server.runtime().rounds().phase() == RoundPhase::PostRound {
                return self
                    .server
                    .runtime()
                    .rounds()
                    .last_summary()
                    .unwrap()
                    .clone();
            }
            self.server.step(1);
        }
        panic!("Revolution did not produce ordinary Results");
    }
}

fn objectives(summary: &RoundSummary) -> (bool, bool) {
    let read = |id| {
        summary
            .objectives
            .iter()
            .find(|outcome| outcome.objective == id)
            .unwrap()
            .completed
    };
    (
        read("station.revolution.command"),
        read("station.revolution.crew"),
    )
}

pub(crate) fn run(
    revolution: &mut TestServer,
    crew: &mut TestServer,
    root: Option<&Path>,
    mut verify_map: impl FnMut(&World) -> String,
) {
    let revolution = revolution_route(revolution, &mut verify_map);
    let crew = crew_route(crew, &mut verify_map);
    if let Some(root) = root {
        write(root, &revolution, &crew);
    }
}

#[cfg(test)]
pub(super) fn check_revolution(
    server: &mut TestServer,
    mut verify_map: impl FnMut(&World) -> String,
) {
    revolution_route(server, &mut verify_map);
}

#[cfg(test)]
pub(super) fn check_crew(server: &mut TestServer, mut verify_map: impl FnMut(&World) -> String) {
    crew_route(server, &mut verify_map);
}

fn revolution_route<'a>(
    server: &'a mut TestServer,
    verify_map: &mut impl FnMut(&World) -> String,
) -> Shift<'a> {
    let mut shift = Shift::new(server, 3, "revolution", verify_map);
    let chief = shift.body(CHIEF);
    let leader = shift.body(LEADER);
    let assistant = shift.body(ASSISTANT);
    assert_eq!(shift.route().command, BTreeSet::from([chief]));
    assert_eq!(shift.route().leaders, BTreeSet::from([leader]));
    shift.recruit_assistant();
    let cuffs = shift.equip(ASSISTANT, CUFFS, CUFFS_CELL);
    shift.walk(ASSISTANT, true, 15.33);
    shift.walk(ASSISTANT, false, 29.38);
    shift.use_on(ASSISTANT, chief);
    let result = shift.results();
    assert_eq!(restraints_of(shift.world(), chief), Some(cuffs));
    let mind = shift
        .world()
        .get::<Mind>(shift.route().members[&assistant])
        .unwrap();
    assert!(mind.private_role(MEMBER_ID).is_some());
    shift.observe(
        "recruit_restrains_command",
        assistant,
        chief,
        json!({"cuffs": restraints_of(shift.world(), chief).map(|item| shift.net(item)),
               "assistant_has_member_role": mind.private_role(MEMBER_ID).is_some(), "chief": shift.net(chief)}),
    );
    assert_eq!(result.end_reason.source, RoundEndSource::Rule);
    assert_eq!(result.end_reason.text, REVOLUTION_WINS);
    assert_eq!(objectives(&result), (true, false));
    assert!(shift.route().members.contains_key(&assistant));
    shift.observe(
        "revolution_wins_by_rule",
        assistant,
        chief,
        json!({"source": format!("{:?}", result.end_reason.source), "reason": result.end_reason.text,
               "objectives": objectives(&result), "round": result.round,
               "cuffs": restraints_of(shift.world(), chief).map(|item| shift.net(item))}),
    );
    eprintln!(
        "L-67 Revolution round={} tick={} chief={chief:?} leader={leader:?} recruited={assistant:?} cuffs={cuffs:?}",
        result.round,
        shift.server.tick().0
    );

    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Revolution>().is_none());
    shift.start(verify_map);
    assert_ne!(shift.body(CHIEF), chief);
    assert_ne!(shift.body(ASSISTANT), assistant);
    assert!(shift.route().members.is_empty());
    assert!(shift.route().winner.is_none());
    let fresh_assistant = shift.body(ASSISTANT);
    let fresh_chief = shift.body(CHIEF);
    let facts = json!({"round": shift.route().number, "assistant": shift.net(fresh_assistant),
                       "chief": shift.net(fresh_chief), "flash": shift.net(shift.route().flash),
                       "target_member_roles": shift.member_roles(fresh_assistant),
                       "chief_restraint": restraints_of(shift.world(), fresh_chief).map(|item| shift.net(item)),
                       "members": shift.route().members.len(),
                       "winner": shift.route().winner.map(|winner| format!("{winner:?}"))});
    shift
        .trace
        .observe_restart(shift.server, "fresh_round_clears_revolution", facts);
    shift
}

fn crew_route<'a>(
    server: &'a mut TestServer,
    verify_map: &mut impl FnMut(&World) -> String,
) -> Shift<'a> {
    let mut shift = Shift::new(server, 4, "crew", verify_map);
    let first = shift.body(LEADER);
    let second = shift.body(SECOND_LEADER);
    let assistant = shift.body(ASSISTANT);
    assert_eq!(shift.route().leaders, BTreeSet::from([first, second]));
    shift.recruit_assistant();
    let recruited_mind = shift.route().members[&assistant];
    let recruited_mind_before = shift.world().get::<Mind>(recruited_mind).unwrap();
    assert!(recruited_mind_before.private_role(MEMBER_ID).is_some());
    shift.walk(SECOND_LEADER, true, 15.43);
    shift.walk(SECOND_LEADER, false, 28.35);
    let baton = shift.equip(CHIEF, BATON, BATON_CELL);
    assert_eq!(shift.route().baton, baton);
    shift.toggle_combat(CHIEF);
    shift.defeat_leader(baton, first);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_eq!(shift.route().dead, BTreeSet::from([first]));
    assert_eq!(
        shift.world().get::<Revolutionary>(assistant),
        Some(&Revolutionary::Member)
    );
    assert!(shift.route().winner.is_none());
    let chief = shift.body(CHIEF);
    shift.observe(
        "first_leader_defeat_preserves_revolution",
        chief,
        first,
        json!({"phase": format!("{:?}", shift.server.runtime().rounds().phase()),
               "defeated": shift.route().dead.iter().map(|&body| shift.net(body)).collect::<Vec<_>>(),
               "remaining": shift.net(second), "recruited": shift.net(assistant),
               "baton": shift.held(CHIEF).map(|item| shift.net(item)),
               "mind": format!("{recruited_mind:?}"),
               "target_member_roles": shift.member_roles(assistant)}),
    );

    shift.defeat_leader(baton, second);
    let result = shift.results();
    assert_eq!(result.end_reason.source, RoundEndSource::Rule);
    assert_eq!(result.end_reason.text, CREW_WINS);
    assert_eq!(objectives(&result), (false, true));
    assert_eq!(shift.route().dead, BTreeSet::from([first, second]));
    assert!(shift.route().members.is_empty());
    assert_eq!(shift.world().get::<Revolutionary>(assistant), None);
    let recruited_mind_after = shift.world().get::<Mind>(recruited_mind).unwrap();
    assert_eq!(recruited_mind_after.body(), assistant);
    assert!(recruited_mind_after.private_role(MEMBER_ID).is_none());
    assert!(
        result
            .objectives
            .iter()
            .all(|outcome| outcome.private_role_name.as_deref() != Some(MEMBER_ID))
    );
    shift.observe(
        "crew_wins_and_clears_recruit",
        chief,
        assistant,
        json!({"source": format!("{:?}", result.end_reason.source), "reason": result.end_reason.text,
               "objectives": objectives(&result), "round": result.round,
               "defeated": shift.route().dead.iter().map(|&body| shift.net(body)).collect::<Vec<_>>(),
               "mind": format!("{recruited_mind:?}"), "mind_body": shift.net(recruited_mind_after.body()),
               "private_role_present": recruited_mind_after.private_role(MEMBER_ID).is_some(),
               "members": shift.route().members.len()}),
    );
    eprintln!(
        "L-67 Crew round={} tick={} leader_one={first:?} leader_two={second:?} cleared={assistant:?}",
        result.round,
        shift.server.tick().0
    );
    shift
}

#[cfg(test)]
pub(super) fn check_manual_end(
    server: &mut TestServer,
    mut verify_map: impl FnMut(&World) -> String,
) {
    let mut shift = Shift::new(server, 1, "admin", &mut verify_map);
    assert!(shift.route().leaders.is_empty());
    shift.server.step(90);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::InRound);
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("L-67 incomplete test");
    let result = shift.results();
    assert_eq!(result.end_reason.source, RoundEndSource::Admin);
    assert_eq!(objectives(&result), (false, false));
}
