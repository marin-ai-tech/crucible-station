//! Ordinary food pickup and eating after the Chef develops hunger on Grand.

#[path = "a04/evidence.rs"]
mod evidence;

use std::collections::BTreeMap;
use std::path::Path;

use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::active_hand_item;
use crucible_items::equipped_item;
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::MOVE_RIGHT;
use crucible_players::{RolePriority, SessionStatus};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_substances::{Metabolism, Solution};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use evidence::{Evidence, Subject, net};

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4104;
const CHEF: &str = "Chef";

struct KitchenRound<'a> {
    server: &'a mut TestServer,
    seat: usize,
    sequence: u32,
    subject: Subject,
    evidence: Option<Evidence>,
}

impl KitchenRound<'_> {
    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn check(&mut self, id: &str, expected: &str, actual: &str, details: Value) {
        if let Some(evidence) = &mut self.evidence {
            evidence.observation(self.server, &self.subject, id, expected, actual, details);
        }
        assert_eq!(actual, expected, "A-04/{id}");
    }

    fn check_satiety(&mut self, id: &str, expected: &str) -> f32 {
        let need = metabolism(self.world(), self.subject.actor)
            .need("Satiety")
            .unwrap();
        let band = need.band().unwrap().to_owned();
        let value = need.value();
        let maximum = need.maximum();
        self.check(
            id,
            expected,
            &band,
            json!({
                "satiety": value, "maximum": maximum,
            }),
        );
        value
    }

    fn send(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>, bound: bool) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sequence: self.sequence,
            sub_tick: 0,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
        };
        if let Some(evidence) = &mut self.evidence {
            evidence.action(self.server, function, json!({
                "seat": self.seat, "actor": net(self.server.runtime().world(), self.subject.actor),
                "target": target.map(|item| net(self.server.runtime().world(), item)),
                "state": format!("{state:?}"), "bound": bound,
                "sequence": input.sequence, "client_tick": input.client_tick.0,
            }));
        }
        let receipt = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }
}

fn pose(world: &World, entity: EntityUid) -> &Transform {
    world.get::<Transform>(entity).unwrap()
}

fn metabolism(world: &World, actor: EntityUid) -> &Metabolism {
    world.get::<Metabolism>(actor).unwrap()
}

use super::MapWitness;

pub(crate) fn run(
    server: &mut TestServer,
    evidence_directory: Option<&Path>,
    enable_fixture: impl FnOnce(&mut World),
    map_witness: impl FnOnce(&World) -> MapWitness,
) {
    let mut evidence = evidence_directory.map(Evidence::open);
    let mut action = |server: &TestServer, name, parameters| {
        if let Some(evidence) = &mut evidence {
            evidence.action(server, name, parameters);
        }
    };
    action(
        server,
        "enable_grand_kitchen_fixture",
        json!({"enabled": true}),
    );
    enable_fixture(server.runtime_mut().world_mut());
    action(server, "join_lobby", json!({"name": "a04-chef"}));
    let seat = server.join_lobby("a04-chef").unwrap();
    let user = server.user(seat).clone();
    action(
        server,
        "set_preferences",
        json!({"seat": seat, "role": CHEF, "priority": "High"}),
    );
    set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([(CHEF.to_owned(), RolePriority::High)]),
    );
    action(server, "set_ready", json!({"seat": seat, "ready": true}));
    server.set_ready(seat, true);
    action(server, "request_start", json!({}));
    server.runtime_mut().rounds_mut().request_start();
    action(server, "advance_admission", json!({"ticks": 2}));
    server.step(2);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let session = server.session(seat).unwrap();
    assert_eq!(session.status(), SessionStatus::InGame);
    let actor = session.entity().unwrap();
    let world = server.runtime().world();
    let map = map_witness(world);
    let card = equipped_item(world, actor, "id").unwrap();
    let role = world.get::<RoleDocument>(card).unwrap().role.clone();
    let spawn = pose(world, actor).local_position();
    assert_eq!(spawn, Vec2::new(66.5, 55.5));

    let bread = world
        .entities()
        .into_iter()
        .find(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype())
                == Some("CrucibleStationBreadSlice")
        })
        .expect("bread placed on Grand");
    assert_eq!(pose(world, bread).parent(), pose(world, actor).parent());
    assert_eq!(pose(world, bread).local_position(), Vec2::new(69.5, 55.5));
    let teleports = pose(world, actor).teleport_count();
    let subject = Subject::new(world, actor, bread);
    let mut fixture = KitchenRound {
        server,
        seat,
        sequence: 0,
        evidence,
        subject,
    };
    fixture.check(
        "chef_admitted",
        CHEF,
        &role,
        json!({"spawn": [spawn.x, spawn.y]}),
    );
    fixture.check_satiety("initial_satiety", "Sated");

    if let Some(evidence) = &mut fixture.evidence {
        evidence.action(fixture.server, "wait_for_hunger", json!({"ticks": 150}));
    }
    fixture.server.step(150);
    let hungry_value = fixture.check_satiety("natural_hunger", "Empty");

    fixture.send("Use", ButtonState::Down, Some(bread), true);
    let hand = active_hand_item(fixture.world(), actor).unwrap();
    fixture.check(
        "distant_pickup",
        "refused",
        if hand.is_none() { "refused" } else { "held" },
        json!({"hand_empty": hand.is_none()}),
    );
    fixture.send(MOVE_RIGHT, ButtonState::Down, None, true);
    for _ in 0..30 {
        if pose(fixture.world(), actor).world_position().x >= 68.0 {
            break;
        }
        fixture.server.step(1);
    }
    fixture.send(MOVE_RIGHT, ButtonState::Up, None, true);
    assert!(pose(fixture.world(), actor).world_position().x >= 68.0);
    assert_eq!(pose(fixture.world(), actor).teleport_count(), teleports);
    fixture.send("Use", ButtonState::Down, Some(bread), true);
    let held = active_hand_item(fixture.world(), actor) == Ok(Some(bread));
    let actor_pose = pose(fixture.world(), actor);
    let position = actor_pose.world_position();
    fixture.check("bound_pickup", "held", if held { "held" } else { "refused" },
        json!({"position": [position.x, position.y], "teleport_count": actor_pose.teleport_count()}));

    fixture.send("ActivateItemInHand", ButtonState::Down, None, false);
    let world = fixture.world();
    let volume = world.get::<Solution>(bread).unwrap().volume().raw();
    let pending = metabolism(world, actor).pending_volume().raw();
    fixture.check(
        "unbound_bite",
        "refused",
        if volume == 200 && pending == 0 {
            "refused"
        } else {
            "changed"
        },
        json!({"portion_remaining": volume, "digestion_pending": pending}),
    );

    fixture.send("ActivateItemInHand", ButtonState::Down, None, true);
    let gone = !fixture.world().exists(bread);
    let empty = active_hand_item(fixture.world(), actor) == Ok(None);
    let pending = metabolism(fixture.world(), actor).pending_volume().raw();
    fixture.check(
        "bound_bite",
        "digestion-queued",
        if gone && empty && pending == 200 {
            "digestion-queued"
        } else {
            "unexpected"
        },
        json!({"portion_removed": gone, "hand_empty": empty, "digestion_pending": pending}),
    );
    if let Some(evidence) = &mut fixture.evidence {
        evidence.action(fixture.server, "advance_digestion", json!({"ticks": 8}));
    }
    fixture.server.step(8);
    let after = metabolism(fixture.world(), actor);
    assert_eq!(after.pending_volume().raw(), 0);
    let sated = after.need("Satiety").unwrap();
    assert!(sated.value() > hungry_value && sated.value() <= sated.maximum());
    fixture.check_satiety("satiety_restored", "Sated");
    if let Some(evidence) = fixture.evidence.take() {
        evidence.finish(fixture.server, &fixture.subject, map);
    }
}
