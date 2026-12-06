use std::{collections::BTreeMap, path::Path};

use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_items::{equipment_location, equipped_item, move_to_slot, unequip};
use crucible_loop::RoundPhase;
use crucible_players::RolePriority;
use crucible_power_grid::FixedPowerSource;
use crucible_replication::{InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use crucible_vitals::VitalState;
use serde_json::{Value, json};

use super::*;

mod evidence;
pub(crate) use evidence::SEED;
use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";
const ROLE: &str = "Janitor";

pub(super) struct Shift<'server> {
    server: &'server mut TestServer,
    seat: usize,
    sequence: u32,
    actions: Vec<Value>,
}

impl<'server> Shift<'server> {
    pub(super) fn launch(server: &'server mut TestServer) -> Self {
        let seat = server.join_lobby("j60-janitor").unwrap();
        let user = server.user(seat).clone();
        let world = server.runtime_mut().world_mut();
        set_preferences(
            world,
            &user,
            BTreeMap::from([(ROLE.into(), RolePriority::High)]),
        );
        let mut shift = Self {
            server,
            seat,
            sequence: 0,
            actions: Vec::new(),
        };
        shift.start();
        shift
    }

    fn start(&mut self) {
        self.server.set_ready(self.seat, true);
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
        assert_eq!(
            self.world().get::<RoleDocument>(self.card()).unwrap().role,
            ROLE
        );
    }

    pub(super) fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn actor(&self) -> EntityUid {
        self.server.session(self.seat).unwrap().entity().unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn action(&mut self, operation: &str, details: Value) {
        self.actions.push(json!({
            "case": CASE, "tick": self.server.tick().0,
            "round": self.server.runtime().rounds().round().to_string(),
            "operation": operation, "details": details,
        }));
    }

    fn reading(&self, subject: EntityUid) -> Value {
        let site = self.site();
        let pose = self.pose(subject);
        let coordinate = pose.local_position();
        let stage = match site.stage {
            Stage::Empty => json!({"state": "empty"}),
            Stage::Loaded(load) => json!({
                "state": "loaded", "cargo": self.net(load.entity), "kind": format!("{:?}", load.kind),
            }),
            Stage::Moving { load, segment, due } => json!({
                "state": "moving", "cargo": self.net(load.entity), "kind": format!("{:?}", load.kind),
                "segment": segment, "due": due.0,
            }),
        };
        json!({
            "round": site.round, "actor": self.net(self.actor()), "grid": self.net(site.grid),
            "intake": self.net(site.intake), "feeder": self.net(site.feeder), "pipe": self.net(site.pipe),
            "router": self.net(site.router), "reclaim": self.net(site.reclaim), "recovery": self.net(site.recovery),
            "entity": self.net(subject), "parent": pose.parent().map(|parent| self.net(parent)),
            "local": [coordinate.x, coordinate.y], "stage": stage,
            "powered": powered(self.world(), site), "custody": self.world().has::<DisposalCustody>(subject),
            "held": active_hand_item(self.world(), self.actor()).ok().flatten().map(|item| self.net(item)),
            "towed": towed_body(self.world(), self.actor()).map(|body| self.net(body)),
            "collision": self.world().get::<Physics>(subject).map(|physics| physics.can_collide),
            "vitality": self.world().get::<Vitals>(subject).map(|vitals| format!("{:?}", vitals.state())),
            "worn_card": equipped_item(self.world(), self.actor(), "id").map(|card| self.net(card)),
        })
    }

    fn card(&self) -> EntityUid {
        equipped_item(self.world(), self.actor(), "id").unwrap()
    }

    fn site(&self) -> Site {
        current(self.world()).unwrap()
    }

    fn pose(&self, entity: EntityUid) -> &Transform {
        self.world().get::<Transform>(entity).unwrap()
    }

    fn find(&self, prototype: &str) -> EntityUid {
        let world = self.world();
        let matches: Vec<_> = world
            .entities()
            .into_iter()
            .filter(|&entity| {
                world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(prototype)
            })
            .collect();
        let [entity] = matches.as_slice() else {
            panic!("exactly one {prototype}");
        };
        *entity
    }

    fn send(&mut self, function: &str, target: EntityUid, bound: bool) {
        self.sequence += 1;
        self.action("input", json!({
            "actor": self.net(self.actor()), "function": function, "bound": bound, "target": self.net(target),
            "client_tick": self.server.tick().0 + 1, "sequence": self.sequence,
        }));
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state: ButtonState::Down,
                coordinates: None,
                target: self.world().net_entity(target),
            }),
        };
        let received = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(received, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_on(&mut self, target: EntityUid) {
        self.send("Use", target, true);
    }

    fn power(&mut self, available: u64) {
        let feeder = self.site().feeder;
        self.action(
            "operator_power",
            json!({"feeder": self.net(feeder), "available": available}),
        );
        self.world_mut()
            .get_mut::<FixedPowerSource>(feeder)
            .unwrap()
            .available = available;
        self.server.step(2);
    }

    fn loading(&self, payload: EntityUid, expected: Kind) {
        let Stage::Loaded(load) = self.site().stage else {
            panic!("cargo still expected in intake");
        };
        assert_eq!(load.entity, payload);
        assert_eq!(load.kind, expected);
        assert_eq!(self.pose(payload).parent(), Some(self.site().intake));
        assert!(self.world().has::<DisposalCustody>(payload));
    }

    fn segment(&self, payload: EntityUid, expected: Kind, index: usize, parent: EntityUid) {
        let Stage::Moving { load, segment, .. } = self.site().stage else {
            panic!("expected cargo on a physical pipe segment");
        };
        assert_eq!(
            (load.entity, load.kind, segment),
            (payload, expected, index)
        );
        assert_eq!(self.pose(payload).parent(), Some(parent));
        assert!(self.world().has::<DisposalCustody>(payload));
    }

    fn output(&self, payload: EntityUid, destination: Vector2i) {
        assert_eq!(self.site().stage, Stage::Empty);
        assert_eq!(self.pose(payload).parent(), Some(self.site().grid));
        assert_eq!(self.pose(payload).local_position(), center(destination));
        assert!(!self.world().has::<DisposalCustody>(payload));
    }
}

pub(super) fn exercise_disposal<'server>(
    server: &'server mut TestServer,
    mut signed_witness: Option<&mut dyn FnMut(&World) -> String>,
) -> (Shift<'server>, Trace) {
    let mut shift = Shift::launch(server);
    let signed_map = signed_witness
        .as_mut()
        .map(|witness| witness(shift.world()));
    let site = shift.site();
    let mut trace = Trace::new(&shift, signed_map);
    let actor = shift.actor();
    let card = shift.card();
    let trash = shift.find(TRASH);
    let body = shift.find(TRAINING_BODY);
    assert!(powered(shift.world(), site));
    shift.use_on(site.intake);
    assert_eq!(shift.site().stage, Stage::Empty);
    shift.use_on(trash);
    assert_eq!(active_hand_item(shift.world(), actor), Ok(Some(trash)));

    let slot = equipment_location(shift.world(), card).unwrap().clone();
    shift.action(
        "operator_card",
        json!({"card": shift.net(card), "worn": false}),
    );
    unequip(shift.world_mut(), card, &slot).unwrap();
    shift.use_on(site.intake);
    assert_eq!(shift.site().stage, Stage::Empty);
    assert_eq!(active_hand_item(shift.world(), actor), Ok(Some(trash)));
    trace.observe(&shift, "missing_access_preserves_scrap_in_hand", trash);
    shift.action(
        "operator_card",
        json!({"card": shift.net(card), "worn": true}),
    );
    move_to_slot(shift.world_mut(), card, None, actor, "id").unwrap();
    shift.send("Use", site.intake, false);
    assert_eq!(shift.site().stage, Stage::Empty);
    trace.observe(&shift, "unbound_use_preserves_scrap_in_hand", trash);

    shift.use_on(site.intake);
    shift.loading(trash, Kind::Item);
    trace.observe(&shift, "loaded_scrap_preserves_identity", trash);
    shift.use_on(trash);
    assert_eq!(active_hand_item(shift.world(), actor), Ok(None));
    shift.loading(trash, Kind::Item);
    trace.observe(&shift, "intake_custody_denies_pickup", trash);
    shift.use_on(site.intake);
    shift.segment(trash, Kind::Item, 0, site.intake);
    shift.server.step(SEGMENT_TICKS);
    shift.segment(trash, Kind::Item, 1, site.pipe);
    trace.observe(&shift, "scrap_enters_the_physical_pipe", trash);
    shift.power(0);
    shift.server.step(3 * SEGMENT_TICKS);
    shift.segment(trash, Kind::Item, 1, site.pipe);
    trace.observe(&shift, "power_loss_holds_the_same_scrap", trash);

    let block = mount(
        shift.world_mut(),
        &mut Vec::new(),
        site.grid,
        TRASH,
        center(RECLAIM_CELL),
        false,
    )
    .unwrap();
    shift.action(
        "operator_block_reclaim",
        json!({"item": shift.net(block), "outlet": shift.net(site.reclaim)}),
    );
    shift.power(4);
    shift.segment(trash, Kind::Item, 2, site.router);
    shift.server.step(2 * SEGMENT_TICKS);
    shift.segment(trash, Kind::Item, 2, site.router);
    trace.observe(&shift, "blocked_outlet_holds_scrap_at_switch", trash);
    shift.action(
        "operator_clear_reclaim",
        json!({"item": shift.net(block), "outlet": shift.net(site.reclaim)}),
    );
    shift.world_mut().delete(block);
    shift.server.step(2);
    shift.output(trash, RECLAIM_CELL);
    assert_eq!(shift.find(TRASH), trash);
    let trash_tick = shift.server.tick().0;
    trace.observe(&shift, "same_scrap_reaches_reclaim_outlet", trash);

    assert!(shift.world().get::<Physics>(body).unwrap().can_collide);
    shift.send("TryPullObject", body, true);
    assert_eq!(towed_body(shift.world(), actor), Some(body));
    shift.use_on(site.intake);
    shift.loading(body, Kind::Body);
    assert!(towed_body(shift.world(), actor).is_none());
    assert!(!shift.world().get::<Physics>(body).unwrap().can_collide);
    trace.observe(&shift, "towed_body_switches_to_intake_custody", body);
    shift.use_on(site.intake);
    shift.segment(body, Kind::Body, 0, site.intake);
    shift.server.step(SEGMENT_TICKS);
    shift.segment(body, Kind::Body, 1, site.pipe);
    trace.observe(&shift, "same_body_reaches_the_physical_pipe", body);
    shift.server.step(SEGMENT_TICKS);
    shift.segment(body, Kind::Body, 2, site.router);
    trace.observe(&shift, "same_body_reaches_the_routing_switch", body);
    shift.server.step(SEGMENT_TICKS);
    shift.output(body, RECOVERY_CELL);
    assert_eq!(shift.find(TRAINING_BODY), body);
    assert_eq!(shift.pose(trash).local_position(), center(RECLAIM_CELL));
    assert!(shift.world().get::<Physics>(body).unwrap().can_collide);
    trace.observe(&shift, "same_body_exits_recovery_with_collision", body);
    println!(
        "J-60 round {}: scrap {:?} at reclaim tick {}, body {:?} at recovery tick {}",
        site.round,
        shift.world().net_entity(trash),
        trash_tick,
        shift.world().net_entity(body),
        shift.server.tick().0,
    );

    shift.action("operator_restart", json!({"round": site.round}));
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("J-60 restart control");
    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Site>().is_none());
    shift.start();
    if let Some(witness) = signed_witness {
        assert_eq!(
            trace.signed_map.as_deref(),
            Some(witness(shift.world()).as_str())
        );
    }
    assert_ne!(shift.site().intake, site.intake);
    assert_ne!(shift.find(TRASH), trash);
    assert_ne!(shift.find(TRAINING_BODY), body);
    assert_eq!(shift.site().stage, Stage::Empty);
    trace.observe(
        &shift,
        "round_restart_replaces_site_and_payloads",
        shift.find(TRASH),
    );
    (shift, trace)
}

pub(super) fn recover_avatar(shift: &mut Shift<'_>) -> EntityUid {
    let site = shift.site();
    let mannequin = shift.find(TRAINING_BODY);
    let replaced = shift.net(mannequin);
    let position = shift.pose(mannequin).local_position();
    shift.world_mut().delete(mannequin);
    let avatar = mount(
        shift.world_mut(),
        &mut Vec::new(),
        site.grid,
        "MobHuman",
        position,
        false,
    )
    .unwrap();
    let mut precondition = DamageSpecifier::default();
    precondition.set("Blunt", DamageAmount::from_raw(12_000));
    assert!(matches!(
        apply_damage(shift.world_mut(), avatar, precondition),
        Ok(DamageOutcome::Changed(_))
    ));
    assert_eq!(
        shift.world().get::<Vitals>(avatar).unwrap().state(),
        VitalState::Critical
    );
    shift.action(
        "operator_critical_fixture",
        json!({
            "training_body_replaced": replaced, "avatar": shift.net(avatar), "state": "Critical",
        }),
    );
    shift.send("TryPullObject", avatar, true);
    assert_eq!(towed_body(shift.world(), shift.actor()), Some(avatar));
    shift.use_on(site.intake);
    shift.loading(avatar, Kind::Body);
    shift.use_on(site.intake);
    shift.server.step(3 * SEGMENT_TICKS);
    shift.output(avatar, RECOVERY_CELL);
    assert_eq!(
        shift.world().get::<Vitals>(avatar).unwrap().state(),
        VitalState::Critical
    );
    assert!(shift.world().get::<Physics>(avatar).unwrap().can_collide);
    avatar
}

fn write_route(
    server: &mut TestServer,
    root: &Path,
    witness: Option<&mut dyn FnMut(&World) -> String>,
) {
    let (mut shift, mut trace) = exercise_disposal(server, witness);
    let avatar = recover_avatar(&mut shift);
    trace.observe(
        &shift,
        "critical_avatar_exits_with_its_state_intact",
        avatar,
    );
    trace.write(root, &shift.actions);
}

#[allow(dead_code)] // Used by the built-in test wrapper.
pub(super) fn run_builtin(server: &mut TestServer, root: &Path) {
    write_route(server, root, None);
}

#[allow(dead_code)] // Used by the signed package worker.
pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    mut signed_witness: impl FnMut(&World) -> String,
) {
    write_route(server, root, Some(&mut signed_witness));
}
