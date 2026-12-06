//! Common Testkit controls for Classic and authored Grand routes.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crucible_comms::{CommsEvent, MessageKind, drain_events};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::{CellKey, sample};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2, Vector2i, to_local, world_position};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP, WALK};
use crucible_players::RolePriority;
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue, PlayerInput,
};
use crucible_roles::{AdmissionContext, LobbyRoleConsentChanged, set_preferences};
use crucible_testkit::TestServer;

/// Waypoint tolerance in fractions of a tile.
const TOLERANCE: f32 = 0.08;
/// A ready lobby player with a single high role preference.
pub(crate) fn join(server: &mut TestServer, name: &str, role: &str) -> usize {
    let index = server.join_lobby(name).unwrap();
    let user = server.user(index).clone();
    set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([(role.to_owned(), RolePriority::High)]),
    );
    server.set_ready(index, true);
    index
}

pub(crate) fn start(server: &mut TestServer) {
    server.runtime_mut().rounds_mut().request_start();
    server.step(1);
    assert_eq!(
        server.runtime().rounds().phase(),
        RoundPhase::InRound,
        "the preset finished preparation"
    );
}

pub(crate) fn consent_to_hidden_role(server: &mut TestServer, index: usize) {
    let mut event = LobbyRoleConsentChanged {
        user: server.user(index).clone(),
        connection: server.session(index).unwrap().connection(),
        enabled: true,
        accepted: false,
    };
    server.runtime_mut().world_mut().raise_broadcast(&mut event);
    assert!(
        event.accepted,
        "the lobby accepted consent from its live connection"
    );
}

pub(crate) fn body(server: &TestServer, index: usize) -> EntityUid {
    server
        .session(index)
        .and_then(|session| session.entity())
        .expect("the participant has a body")
}

pub(crate) fn prototype(world: &World, uid: EntityUid) -> Option<&str> {
    world.entity_meta(uid).and_then(|meta| meta.prototype())
}

pub(crate) fn entities_of(world: &World, id: &str) -> Vec<EntityUid> {
    world
        .entities()
        .into_iter()
        .filter(|&uid| prototype(world, uid) == Some(id))
        .collect()
}

pub(crate) fn entity_at(world: &World, id: &str, position: Vec2) -> EntityUid {
    entities_of(world, id)
        .into_iter()
        .find(|&uid| {
            world
                .get::<Transform>(uid)
                .is_some_and(|transform| transform.local_position().approx_eq(position, 1e-3))
        })
        .unwrap_or_else(|| panic!("no {id} at {position:?}"))
}

pub(crate) fn grid_of(world: &World, uid: EntityUid) -> EntityUid {
    world
        .get::<Transform>(uid)
        .and_then(Transform::parent)
        .expect("the entity stands on the grid")
}

pub(crate) fn position(world: &World, uid: EntityUid, grid: EntityUid) -> Vec2 {
    to_local(world, grid, world_position(world, uid).unwrap()).unwrap()
}

/// Mean pressure in the authored Classic engineering compartment.
pub(crate) fn engineering_pressure(world: &World, grid: EntityUid) -> f64 {
    let mut total = 0.0;
    let mut cells = 0.0;
    for x in 1..=4 {
        for y in 10..=14 {
            total += sample(world, CellKey::new(grid, Vector2i::new(x, y))).pressure_kpa;
            cells += 1.0;
        }
    }
    total / cells
}

pub(crate) fn client_field(
    server: &TestServer,
    index: usize,
    uid: EntityUid,
    component: &str,
    field: &str,
) -> Option<NeutralValue> {
    let net = server.runtime().world().net_entity(uid)?;
    server
        .client(index)
        .entities
        .get(&net)?
        .component(component)?
        .field(field)
        .cloned()
}

/// Collects the delivered announcements: the addressee and the text.
pub(crate) fn announcements(world: &mut World) -> Vec<(String, String)> {
    drain_events(world)
        .into_iter()
        .filter_map(|event| match event {
            CommsEvent::Delivery(delivery) if delivery.kind == MessageKind::Announcement => Some((
                delivery.recipient.user.as_str().to_owned(),
                delivery.text.to_string(),
            )),
            _ => None,
        })
        .collect()
}

/// Input sequence numbers separately for each participant.
#[derive(Default)]
pub(crate) struct Inputs(pub(crate) BTreeMap<usize, u32>);

impl Inputs {
    pub(crate) fn send(
        &mut self,
        server: &mut TestServer,
        index: usize,
        sub_tick: u16,
        payload: InputPayload,
    ) {
        let sequence = self.0.entry(index).or_insert(0);
        *sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(server.tick().0 + 1),
            sub_tick,
            sequence: *sequence,
            payload,
        };
        assert_eq!(server.send_input(index, input), InputReceipt::Queued);
    }

    pub(crate) fn command(
        &mut self,
        server: &mut TestServer,
        index: usize,
        sub_tick: u16,
        function: &str,
        down: bool,
        target: Option<EntityUid>,
    ) {
        let target = target.and_then(|uid| server.runtime().world().net_entity(uid));
        self.send(
            server,
            index,
            sub_tick,
            InputPayload::Command(InputCommand {
                function: Arc::from(function),
                state: if down {
                    ButtonState::Down
                } else {
                    ButtonState::Up
                },
                coordinates: None,
                target,
            }),
        );
    }

    pub(crate) fn button(
        &mut self,
        server: &mut TestServer,
        index: usize,
        function: &str,
        down: bool,
    ) {
        self.command(server, index, 0, function, down, None);
    }

    /// "Use" on a target plus one tick for processing.
    pub(crate) fn use_on(&mut self, server: &mut TestServer, index: usize, target: EntityUid) {
        self.command(server, index, 0, "Use", true, Some(target));
        server.step(1);
    }

    pub(crate) fn drop_held(&mut self, server: &mut TestServer, index: usize) {
        self.command(server, index, 0, "Drop", true, None);
        server.step(1);
    }

    pub(crate) fn event(&mut self, server: &mut TestServer, index: usize, event: ClientEvent) {
        self.send(server, index, 0, InputPayload::Event(event));
        server.step(1);
    }

    fn hold(
        &mut self,
        server: &mut TestServer,
        index: usize,
        held: &mut BTreeSet<&'static str>,
        wanted: BTreeSet<&'static str>,
    ) {
        for function in held.difference(&wanted).copied().collect::<Vec<_>>() {
            self.button(server, index, function, false);
        }
        for function in wanted.difference(held).copied().collect::<Vec<_>>() {
            self.button(server, index, function, true);
        }
        *held = wanted;
    }

    /// Leads a participant with movement buttons along the axis segments of the route.
    /// Returns the final position in grid coordinates.
    pub(crate) fn walk(
        &mut self,
        server: &mut TestServer,
        index: usize,
        grid: EntityUid,
        route: &[Vec2],
    ) -> Vec2 {
        let actor = body(server, index);
        let mut held = BTreeSet::new();
        self.button(server, index, WALK, true);
        for &target in route {
            let mut budget = 1200u32;
            loop {
                let here = position(server.runtime().world(), actor, grid);
                assert!(
                    budget > 0,
                    "participant {index} did not reach {target:?}, stands at {here:?}"
                );
                budget -= 1;
                let (dx, dy) = (target.x - here.x, target.y - here.y);
                if dx.abs().max(dy.abs()) > 0.3 {
                    self.hold(
                        server,
                        index,
                        &mut held,
                        BTreeSet::from([direction(dx, dy)]),
                    );
                    server.step(1);
                    continue;
                }
                self.hold(server, index, &mut held, BTreeSet::new());
                settle(server, actor, grid);
                let here = position(server.runtime().world(), actor, grid);
                let (dx, dy) = (target.x - here.x, target.y - here.y);
                if dx.abs() <= TOLERANCE && dy.abs() <= TOLERANCE {
                    break;
                }
                // A short press for half a tick for precise adjustment.
                self.command(server, index, 32768, direction(dx, dy), true, None);
                server.step(1);
                self.button(server, index, direction(dx, dy), false);
            }
        }
        self.hold(server, index, &mut held, BTreeSet::new());
        self.button(server, index, WALK, false);
        server.step(1);
        settle(server, actor, grid);
        position(server.runtime().world(), actor, grid)
    }
}

fn direction(dx: f32, dy: f32) -> &'static str {
    if dx.abs() >= dy.abs() {
        if dx > 0.0 { MOVE_RIGHT } else { MOVE_LEFT }
    } else if dy > 0.0 {
        MOVE_UP
    } else {
        MOVE_DOWN
    }
}

pub(crate) fn settle(server: &mut TestServer, actor: EntityUid, grid: EntityUid) {
    for _ in 0..20 {
        let before = position(server.runtime().world(), actor, grid);
        server.step(1);
        let after = position(server.runtime().world(), actor, grid);
        if before.approx_eq(after, 1e-4) {
            return;
        }
    }
}

pub(crate) fn step_until_announcement(
    server: &mut TestServer,
    text: &str,
    limit: u32,
) -> Vec<(String, String)> {
    let mut seen = Vec::new();
    for _ in 0..limit {
        server.step(1);
        seen.extend(announcements(server.runtime_mut().world_mut()));
        if seen.iter().any(|(_, message)| message.contains(text)) {
            return seen;
        }
    }
    panic!("no announcement \"{text}\" within {limit} ticks: {seen:?}");
}

pub(crate) fn context(server: &TestServer, index: usize) -> AdmissionContext {
    AdmissionContext::capture(
        server.runtime().world(),
        server.user(index),
        server.session(index).unwrap().connection(),
    )
    .unwrap()
}
