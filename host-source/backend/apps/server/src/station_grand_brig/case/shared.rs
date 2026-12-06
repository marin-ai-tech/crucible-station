use std::{collections::BTreeMap, path::Path};

use crucible_combat::COMBAT_INPUT_EVENT;
use crucible_loop::RoundPhase;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{
    ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as N, PlayerInput,
};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_status::{Actions, ActiveAction, ActiveStatus, ActiveStatuses, PERFORM_ACTION_EVENT};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::*;

use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4146;

const OFFICER: usize = 0;
const PASSENGER: usize = 1;
const OFFICER_ROLE: &str = "SecurityOfficer";
const PASSENGER_ROLE: &str = "Passenger";

struct Shift<'server> {
    server: &'server mut TestServer,
    sequence: [u32; 2],
    bodies: [EntityUid; 2],
    site: Site,
    trace: Option<Trace>,
}

impl<'server> Shift<'server> {
    fn start(server: &'server mut TestServer, record: bool) -> Self {
        for (seat, name, role) in [
            (OFFICER, "h46-officer", OFFICER_ROLE),
            (PASSENGER, "h46-passenger", PASSENGER_ROLE),
        ] {
            assert_eq!(server.join_lobby(name).unwrap(), seat);
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.into(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        let requested = server.tick();
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(
            server.runtime().rounds().phase(),
            RoundPhase::InRound,
            "Grand brig fixture must admit the real crew"
        );
        let bodies =
            [OFFICER, PASSENGER].map(|seat| server.session(seat).unwrap().entity().unwrap());
        let world = server.runtime().world();
        let mut installed = world.query::<BrigTimer>().into_snapshot().into_iter();
        let timer = installed.next().expect("one Grand brig timer");
        assert!(installed.next().is_none());
        let site = world.get::<BrigTimer>(timer).unwrap().site;
        for (body, role, has_access) in [
            (bodies[OFFICER], OFFICER_ROLE, true),
            (bodies[PASSENGER], PASSENGER_ROLE, false),
        ] {
            let card = crucible_items::equipped_item(world, body, "id").unwrap();
            assert_eq!(world.get::<RoleDocument>(card).unwrap().role, role);
            assert_eq!(check_worn_access(world, body, site.door), has_access);
        }
        Self {
            server,
            sequence: [0; 2],
            bodies,
            site,
            trace: record.then(|| Trace::new(site.round, requested)),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn observe(
        &mut self,
        id: &str,
        tick: Tick,
        actor: EntityUid,
        target: EntityUid,
        details: impl FnOnce(&Self) -> Value,
    ) {
        if self.trace.is_none() {
            return;
        }
        let observation = json!({
            "case": CASE, "id": id, "round": self.site.round.to_string(), "tick": tick.0,
            "actor": self.net(actor), "target": self.net(target),
            "expected": "pass", "actual": "pass", "details": details(self),
        });
        self.trace.as_mut().unwrap().observation(observation);
    }

    fn position(&self, seat: usize) -> Vec2 {
        self.world()
            .get::<Transform>(self.bodies[seat])
            .unwrap()
            .world_position()
    }

    fn held(&self, seat: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), self.bodies[seat]).unwrap()
    }

    fn deadline(&self) -> Option<Deadline> {
        self.world()
            .get::<BrigTimer>(self.site.timer)
            .unwrap()
            .deadline
    }

    fn door_open(&self) -> bool {
        self.world()
            .get::<AccessDoor>(self.site.door)
            .unwrap()
            .is_open()
    }

    fn input(&mut self, seat: usize, payload: InputPayload) {
        self.sequence[seat] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence[seat],
            payload,
        };
        let record = self
            .trace
            .as_ref()
            .map(|_| evidence::input(self, self.bodies[seat], &input));
        let receipt = self.server.send_bound_input(seat, input);
        assert_eq!(receipt, InputReceipt::Queued);
        if let Some(record) = record {
            self.trace.as_mut().unwrap().action(record);
        }
        self.server.step(1);
    }

    fn command(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
    ) {
        let target = target.map(|uid| self.world().net_entity(uid).unwrap());
        self.input(
            seat,
            InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target,
            }),
        );
    }

    fn use_on(&mut self, seat: usize, target: EntityUid) {
        self.command(seat, "Use", ButtonState::Down, Some(target));
        self.command(seat, "Use", ButtonState::Up, Some(target));
    }

    fn event(&mut self, seat: usize, name: &str, fields: Vec<(&'static str, N)>) {
        self.input(
            seat,
            InputPayload::Event(ClientEvent {
                name: name.into(),
                value: N::Struct(
                    fields
                        .into_iter()
                        .map(|(name, value)| (name.into(), value))
                        .collect(),
                ),
            }),
        );
    }

    fn walking(&mut self, seat: usize, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.command(seat, direction, ButtonState::Down, None);
        for _ in 0..360 {
            if reached(self.position(seat)) {
                break;
            }
            self.server.step(1);
        }
        self.command(seat, direction, ButtonState::Up, None);
        self.server.step(2);
        assert!(
            reached(self.position(seat)),
            "seat {seat} stalled walking {direction} at {:?}",
            self.position(seat)
        );
    }

    fn walk_x(&mut self, seat: usize, goal: f32) {
        if self.position(seat).x < goal {
            self.walking(seat, MOVE_RIGHT, |at| at.x >= goal);
        } else {
            self.walking(seat, MOVE_LEFT, |at| at.x <= goal);
        }
    }

    fn walk_y(&mut self, seat: usize, goal: f32) {
        if self.position(seat).y < goal {
            self.walking(seat, MOVE_UP, |at| at.y >= goal);
        } else {
            self.walking(seat, MOVE_DOWN, |at| at.y <= goal);
        }
    }

    fn toggle_combat(&mut self) {
        let officer = self.bodies[OFFICER];
        let world = self.world();
        let action = world
            .get::<Actions>(officer)
            .unwrap()
            .iter()
            .find(|&action| {
                world
                    .get::<ActiveAction>(action)
                    .is_some_and(|state| state.definition_id() == "StationToggleCombat")
            })
            .unwrap();
        self.event(
            OFFICER,
            PERFORM_ACTION_EVENT,
            vec![
                ("actor", N::Entity(world.net_entity(officer).unwrap())),
                ("action", N::Entity(world.net_entity(action).unwrap())),
                (
                    "connection",
                    N::UInt(self.server.session(OFFICER).unwrap().connection().0),
                ),
                ("target", N::Null),
            ],
        );
    }

    fn strike(&mut self, baton: EntityUid) {
        let aim = self.position(PASSENGER);
        let net = |uid| self.world().net_entity(uid).unwrap();
        self.event(
            OFFICER,
            COMBAT_INPUT_EVENT,
            vec![
                ("actor", N::Entity(net(self.bodies[OFFICER]))),
                (
                    "connection",
                    N::UInt(self.server.session(OFFICER).unwrap().connection().0),
                ),
                ("sequence", N::UInt(u64::from(self.sequence[OFFICER]) + 1)),
                ("kind", N::str("light")),
                ("weapon", N::Entity(net(baton))),
                ("frame", N::Entity(net(self.site.grid))),
                ("position", N::Vec2([aim.x, aim.y])),
                ("target", N::Entity(net(self.bodies[PASSENGER]))),
            ],
        );
        self.server.step(2);
    }

    fn mapped_supply(&self, prototype: &str, position: Vec2) -> EntityUid {
        let world = self.world();
        world
            .entities()
            .into_iter()
            .find(|&uid| {
                world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype)
                    && world.get::<Transform>(uid).is_some_and(|pose| {
                        pose.parent() == Some(self.site.grid) && pose.world_position() == position
                    })
            })
            .unwrap()
    }

    fn release_to_deadline(&mut self) -> (Tick, Tick) {
        let deadline = self
            .deadline()
            .expect("ordinary authorized Use armed the timer");
        let mut last_closed = self.server.tick();
        while self.server.tick() < deadline.earliest {
            assert!(!self.door_open(), "brig opened before timer expiry");
            last_closed = self.server.tick();
            self.server.step(1);
        }
        while !self.door_open() && self.server.tick() < deadline.latest {
            self.server.step(1);
        }
        assert!(
            self.door_open(),
            "timed signal did not release the west door"
        );
        assert!(self.deadline().is_none());
        (last_closed, self.server.tick())
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    witness: impl FnOnce(&World) -> Option<String>,
) {
    crew_escorts_and_releases(server, Some(root), witness);
}

fn crew_escorts_and_releases(
    server: &mut TestServer,
    root: Option<&Path>,
    witness: impl FnOnce(&World) -> Option<String>,
) {
    let mut shift = Shift::start(server, root.is_some());
    let map_sha256 = witness(shift.world());
    let baton = shift.mapped_supply("Stunbaton", Vec2::new(43.5, 16.5));
    let cuffs = shift.mapped_supply("Handcuffs", Vec2::new(42.5, 16.5));
    let door = shift.site.door;
    let timer = shift.site.timer;
    let officer = shift.bodies[OFFICER];
    let prisoner = shift.bodies[PASSENGER];
    shift.observe("ordinary_brig_crew_admitted", shift.server.tick(), officer, prisoner, |run| {
        let world = run.world();
        let [officer_card, prisoner_card] = run.bodies.map(|body| {
            run.net(crucible_items::equipped_item(world, body, "id").unwrap())
        });
        json!({
            "roles": [OFFICER_ROLE, PASSENGER_ROLE], "cards": [officer_card, prisoner_card],
            "brig_access": [check_worn_access(world, officer, door), check_worn_access(world, prisoner, door)],
            "grid": run.net(run.site.grid), "door": run.net(door),
        })
    });
    let start_teleports = shift.bodies.map(|body| {
        shift
            .world()
            .get::<Transform>(body)
            .unwrap()
            .teleport_count()
    });

    shift.walk_y(OFFICER, 16.25);
    shift.walk_x(OFFICER, 42.75);
    shift.use_on(OFFICER, baton);
    assert_eq!(shift.held(OFFICER), Some(baton));
    shift.observe(
        "mapped_baton_picked_up",
        shift.server.tick(),
        officer,
        baton,
        |run| json!({"held": run.net(run.held(OFFICER).unwrap())}),
    );
    shift.walk_x(PASSENGER, 42.7);
    shift.toggle_combat();
    shift.strike(baton);
    let world = shift.world();
    assert!(
        world
            .get::<ActiveStatuses>(prisoner)
            .is_some_and(|statuses| {
                statuses.iter().any(|status| {
                    world
                        .get::<ActiveStatus>(status)
                        .is_some_and(|state| state.definition_id() == "StationBatonStun")
                })
            }),
        "no stun after the ordinary baton attack from {:?} to {:?}",
        shift.position(OFFICER),
        shift.position(PASSENGER)
    );
    shift.observe(
        "committed_baton_hit_stuns_detainee",
        shift.server.tick(),
        officer,
        prisoner,
        |run| {
            let world = run.world();
            let stun = world
                .get::<ActiveStatuses>(prisoner)
                .unwrap()
                .iter()
                .filter_map(|status| world.get::<ActiveStatus>(status))
                .find(|state| state.definition_id() == "StationBatonStun")
                .unwrap();
            json!({"baton": run.net(baton), "status": stun.definition_id(),
               "started": stun.started_at().0, "expires": stun.ends_at().0})
        },
    );
    shift.toggle_combat();
    shift.command(OFFICER, "Drop", ButtonState::Down, None);
    shift.command(OFFICER, "Drop", ButtonState::Up, None);
    assert_eq!(shift.held(OFFICER), None);
    shift.use_on(OFFICER, cuffs);
    assert_eq!(shift.held(OFFICER), Some(cuffs));
    shift.use_on(OFFICER, prisoner);
    shift.server.step(110);
    assert_eq!(
        crucible_combat::restraints_of(shift.world(), prisoner),
        Some(cuffs)
    );
    assert_eq!(shift.held(OFFICER), None);
    shift.observe(
        "original_cuffs_attach_to_detainee",
        shift.server.tick(),
        officer,
        prisoner,
        |run| {
            json!({"cuffs": run.net(crucible_combat::restraints_of(run.world(), prisoner).unwrap()),
               "officer_hand_empty": run.held(OFFICER).is_none()})
        },
    );

    shift.walk_x(OFFICER, 44.1);
    shift.walk_y(OFFICER, 15.5);
    shift.walk_x(OFFICER, 46.2);
    shift.use_on(OFFICER, door);
    assert!(shift.door_open());
    shift.walk_x(OFFICER, 49.1);
    shift.walk_y(OFFICER, 16.8);
    shift.walk_x(PASSENGER, 48.9);
    shift.observe("same_detainee_walks_into_west_brig", shift.server.tick(), officer, door, |run| {
        let a = run.position(OFFICER);
        let b = run.position(PASSENGER);
        json!({"detainee": run.net(prisoner), "officer_pos": [a.x, a.y], "detainee_pos": [b.x, b.y],
               "cuffs": run.net(crucible_combat::restraints_of(run.world(), prisoner).unwrap())})
    });
    shift.server.step(155);
    assert!(
        !shift.door_open(),
        "normal automatic close must secure the cleared doorway"
    );

    shift.use_on(OFFICER, timer);
    let deadline = shift
        .deadline()
        .expect("ordinary Brig input armed the timer");
    shift.observe(
        "authorized_timer_arms_after_automatic_close",
        shift.server.tick(),
        officer,
        timer,
        |run| {
            json!({"door": run.net(door), "closed": !run.door_open(),
               "earliest": deadline.earliest.0, "latest": deadline.latest.0})
        },
    );
    let (last_closed, opened) = shift.release_to_deadline();
    shift.observe("same_door_stayed_closed_before_deadline", last_closed, officer, door, |run| {
        json!({"timer": run.net(timer), "last_closed_tick": last_closed.0, "earliest": deadline.earliest.0})
    });
    shift.observe(
        "same_door_opens_from_timed_signal",
        opened,
        officer,
        door,
        |run| {
            json!({"timer": run.net(timer), "open": run.door_open(),
               "timer_consumed": run.deadline().is_none(), "opened_tick": opened.0})
        },
    );
    shift.walk_x(PASSENGER, 46.7);
    assert_eq!(
        crucible_combat::restraints_of(shift.world(), prisoner),
        Some(cuffs)
    );
    assert_eq!(
        shift.bodies.map(|body| shift
            .world()
            .get::<Transform>(body)
            .unwrap()
            .teleport_count()),
        start_teleports,
    );
    assert_eq!(
        shift.server.session(PASSENGER).unwrap().entity(),
        Some(prisoner)
    );
    shift.observe(
        "same_detainee_walks_out_after_timed_release",
        shift.server.tick(),
        prisoner,
        door,
        |run| {
            let b = run.position(PASSENGER);
            let end_teleports = run
                .bodies
                .map(|body| run.world().get::<Transform>(body).unwrap().teleport_count());
            json!({"detainee": run.net(prisoner), "detainee_pos": [b.x, b.y],
               "cuffs": run.net(crucible_combat::restraints_of(run.world(), prisoner).unwrap()),
               "start_teleports": start_teleports, "end_teleports": end_teleports})
        },
    );
    if let (Some(root), Some(trace)) = (root, &shift.trace) {
        trace.write(root, &shift, map_sha256);
    }
}
