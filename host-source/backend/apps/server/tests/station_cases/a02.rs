//! A-02 carries one issued headset through its ordinary custody transitions.

use std::collections::BTreeMap;
use std::path::Path;

use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_interaction::{Hands, active_hand_item};
use crucible_items::{
    CLOSE_STORAGE, Item, ItemLocation, OPEN_STORAGE_SLOT, STORE_HELD_ITEM, StorageContainer,
    TAKE_STORED_ITEM, equipment_location, equipped_item, item_location,
};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_players::RolePriority;
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as N,
    PlayerInput,
};
use crucible_roles::worn_slots::{COMMIT, PREPARE, PREPARED};
use crucible_testkit::TestServer;
use serde_json::json;

#[path = "a02/evidence.rs"]
mod evidence;
use evidence::CaseEvidence;

pub(crate) const SEED: u64 = 4102;
pub(crate) const EARS: &str = "ears";

pub(crate) struct Fixture<'a> {
    pub(crate) server: &'a mut TestServer,
    pub(crate) operator: usize,
    #[allow(dead_code)] // Used by the built-in reference's rejection tests.
    pub(crate) observer: usize,
    pub(crate) actor: EntityUid,
    pub(crate) headset: EntityUid,
    pub(crate) headset_net: NetEntity,
    identity: u64,
    pose: (Option<EntityUid>, Vec2, f64, u32),
    pub(crate) hand: String,
    sequence: u32,
    evidence: Option<CaseEvidence>,
}

fn local_pose(world: &World, item: EntityUid) -> (Option<EntityUid>, Vec2, f64, u32) {
    let pose = world.get::<Transform>(item).unwrap();
    (
        pose.parent(),
        pose.local_position(),
        pose.local_rotation(),
        pose.teleport_count(),
    )
}

pub(crate) fn event(name: &'static str, value: N) -> InputPayload {
    InputPayload::Event(ClientEvent {
        name: name.into(),
        value,
    })
}

pub(crate) fn command(name: &'static str, target: Option<NetEntity>) -> InputPayload {
    InputPayload::Command(InputCommand {
        function: name.into(),
        state: ButtonState::Down,
        coordinates: None,
        target,
    })
}

impl<'a> Fixture<'a> {
    pub(crate) fn new(server: &'a mut TestServer, evidence_dir: Option<&Path>) -> Self {
        let mut evidence = evidence_dir.map(CaseEvidence::open);
        let mut record = |server: &TestServer, operation, parameters| {
            if let Some(evidence) = evidence.as_mut() {
                evidence.action(server, operation, parameters);
            }
        };
        let operator = server.join_lobby("worn-doctor").unwrap();
        record(
            server,
            "join_lobby",
            json!({"name": "worn-doctor", "seat": operator}),
        );
        let observer = server.join_lobby("worn-observer").unwrap();
        record(
            server,
            "join_lobby",
            json!({"name": "worn-observer", "seat": observer}),
        );
        for (seat, job) in [(operator, "MedicalDoctor"), (observer, "CargoTechnician")] {
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(job.to_owned(), RolePriority::High)]),
            );
            record(
                server,
                "set_preferences",
                json!({"seat": seat, "role": job, "priority": "High"}),
            );
            server.set_ready(seat, true);
            record(server, "set_ready", json!({"seat": seat, "ready": true}));
        }
        record(server, "request_start", json!({"source": "test operator"}));
        server.runtime_mut().rounds_mut().request_start();
        record(server, "advance", json!({"ticks": 2}));
        server.step(2);
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        let actor = server.session(operator).unwrap().entity().unwrap();
        let participant = server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .find(|participant| &participant.player == server.user(operator))
            .unwrap();
        assert_eq!(participant.role, "MedicalDoctor");
        assert_eq!(participant.entity, Some(actor));
        let world = server.runtime().world();
        let headset = equipped_item(world, actor, EARS).unwrap();
        assert_eq!(
            world.entity_meta(headset).unwrap().prototype(),
            Some("ClothingHeadsetMedical")
        );
        assert_eq!(active_hand_item(world, actor), Ok(None));
        let headset_net = world.net_entity(headset).unwrap();
        let identity = world.get::<Item>(headset).unwrap().identity();
        let pose = local_pose(world, headset);
        let hand = world.get::<Hands>(actor).unwrap().active_slot().to_owned();
        Self {
            server,
            operator,
            observer,
            actor,
            headset,
            headset_net,
            identity,
            pose,
            hand,
            sequence: 0,
            evidence,
        }
    }

    pub(crate) fn queue(&mut self, seat: usize, payload: InputPayload, bound: bool) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload,
        };
        if let Some(evidence) = self.evidence.as_mut() {
            evidence.input(self.server, seat, &input, bound);
        }
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
    }

    pub(crate) fn send(&mut self, seat: usize, payload: InputPayload, bound: bool) {
        self.queue(seat, payload, bound);
        self.server.step(1);
    }

    pub(crate) fn prepare(
        &mut self,
        seat: usize,
        slot: &str,
        wear: bool,
        bound: bool,
    ) -> Option<u64> {
        let skip = self.server.client(seat).events.len();
        let input = event(
            PREPARE,
            N::Struct(vec![
                ("item".into(), N::Entity(self.headset_net)),
                ("slot".into(), N::str(slot)),
                ("wear".into(), N::Bool(wear)),
            ]),
        );
        self.send(seat, input, bound);
        let reply = self.server.client(seat).events[skip..]
            .iter()
            .find(|message| message.event.name.as_ref() == PREPARED)?;
        assert_eq!(
            reply.event.value.field("item"),
            Some(&N::Entity(self.headset_net))
        );
        let Some(N::UInt(token)) = reply.event.value.field("token") else {
            panic!("valid preparation returned no token");
        };
        Some(*token)
    }

    pub(crate) fn commit(&mut self, token: u64) {
        self.send(self.operator, event(COMMIT, N::UInt(token)), true);
    }

    pub(crate) fn revision(&self) -> u64 {
        self.server
            .runtime()
            .world()
            .get::<Item>(self.headset)
            .unwrap()
            .location_revision()
    }

    fn assert_identity(&self) {
        let world = self.server.runtime().world();
        assert_eq!(world.net_entity(self.headset), Some(self.headset_net));
        assert_eq!(
            world.get::<Item>(self.headset).unwrap().identity(),
            self.identity
        );
    }

    pub(crate) fn assert_slot(&self, slot: &str) {
        self.assert_identity();
        let world = self.server.runtime().world();
        let custody = equipment_location(world, self.headset).unwrap();
        assert_eq!(custody.owner, self.actor);
        assert_eq!(custody.slot, slot);
        assert_eq!(equipped_item(world, self.actor, slot), Some(self.headset));
        assert_eq!(self.pose.0, Some(self.actor));
        assert_eq!(local_pose(world, self.headset), self.pose);
    }

    pub(crate) fn assert_on_floor(&self, grid: EntityUid, at: Vec2) {
        self.assert_identity();
        let world = self.server.runtime().world();
        assert_eq!(active_hand_item(world, self.actor), Ok(None));
        assert_eq!(item_location(world, self.headset), None);
        let pose = world.get::<Transform>(self.headset).unwrap();
        assert_eq!(pose.parent(), Some(grid));
        assert_eq!(pose.local_position(), at);
    }

    fn assert_stored(&self, bag: EntityUid) {
        self.assert_identity();
        let world = self.server.runtime().world();
        let Some(ItemLocation::Storage(location)) = item_location(world, self.headset) else {
            panic!("worn backpack did not retain the issued headset");
        };
        assert_eq!(location.owner, bag);
        let stored = world
            .get::<StorageContainer>(bag)
            .unwrap()
            .grid()
            .get(self.headset)
            .unwrap();
        assert_eq!(stored.position, location.position);
        assert_eq!(
            world.get::<Transform>(self.headset).unwrap().parent(),
            Some(bag)
        );
        assert_eq!(active_hand_item(world, self.actor), Ok(None));
    }

    fn observe(&mut self, id: &str, expected: &str, bag: EntityUid) {
        if let Some(evidence) = self.evidence.as_mut() {
            evidence.observe(
                self.server.runtime().world(),
                self.actor,
                self.headset,
                bag,
                id,
                expected,
            );
        }
    }
}

use super::MapWitness;

pub(crate) fn run(
    server: &mut TestServer,
    evidence_dir: Option<&Path>,
    map_witness: impl FnOnce(&World) -> MapWitness,
) {
    let mut f = Fixture::new(server, evidence_dir);
    let first_tick = f.server.tick().0;
    let revision = f.revision();
    f.assert_slot(EARS);
    let world = f.server.runtime().world();
    let actor_pose = world.get::<Transform>(f.actor).unwrap();
    let (grid, at) = (actor_pose.grid_uid().unwrap(), actor_pose.local_position());
    let bag = equipped_item(world, f.actor, "back").unwrap();
    assert_eq!(world.get::<Transform>(bag).unwrap().parent(), Some(f.actor));
    let bag_net = world.net_entity(bag).unwrap();
    let take = event(
        TAKE_STORED_ITEM,
        N::Struct(vec![
            ("storage".into(), N::Entity(bag_net)),
            ("item".into(), N::Entity(f.headset_net)),
        ]),
    );
    f.observe("issued_headset", "ears", bag);

    let remove = f.prepare(f.operator, EARS, false, true).unwrap();
    f.commit(remove);
    f.assert_slot(&f.hand);
    assert_eq!(f.revision(), revision + 1);
    f.observe("remove_to_hand", "held", bag);
    f.send(f.operator, command("Drop", None), true);
    f.assert_on_floor(grid, at);
    assert_eq!(f.revision(), revision + 2);
    f.observe("drop_to_floor", "floor", bag);
    assert!(
        f.server
            .client(f.operator)
            .entities
            .contains_key(&f.headset_net)
    );
    f.send(f.operator, command("Use", Some(f.headset_net)), true);
    f.assert_slot(&f.hand);
    assert_eq!(f.revision(), revision + 3);
    f.observe("pick_up_from_floor", "held", bag);

    f.send(f.operator, event(OPEN_STORAGE_SLOT, N::str("back")), true);
    f.send(f.operator, event(STORE_HELD_ITEM, N::str("back")), true);
    f.assert_stored(bag);
    assert_eq!(f.revision(), revision + 4);
    f.observe("store_in_worn_backpack", "stored", bag);
    f.send(f.operator, event(CLOSE_STORAGE, N::Entity(bag_net)), true);
    f.send(f.operator, take.clone(), true);
    f.assert_stored(bag);
    let storage = f
        .server
        .runtime()
        .world()
        .get::<StorageContainer>(bag)
        .unwrap();
    assert!(storage.viewer().is_none());
    assert_eq!(f.revision(), revision + 4);
    f.observe("closed_backpack_take_refused", "stored", bag);

    f.send(f.operator, event(OPEN_STORAGE_SLOT, N::str("back")), true);
    f.send(f.operator, take, true);
    f.assert_slot(&f.hand);
    assert_eq!(f.revision(), revision + 5);
    f.observe("take_from_worn_backpack", "held", bag);
    let wear = f.prepare(f.operator, EARS, true, true).unwrap();
    f.commit(wear);
    f.assert_slot(EARS);
    assert_eq!(
        active_hand_item(f.server.runtime().world(), f.actor),
        Ok(None)
    );
    assert_eq!(f.revision(), revision + 6);
    f.observe("wear_from_hand", "ears", bag);
    if let Some(evidence) = f.evidence.take() {
        let map = map_witness(f.server.runtime().world());
        evidence.finish(&f, grid, first_tick, map);
    }
}
