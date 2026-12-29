use std::{collections::BTreeMap, path::Path};

use crucible_access::check_worn_access;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{
    DoAfterInterruption, DoAfterOutcome, DoAfterProgress, active_hand_item,
};
#[cfg(test)]
use crucible_items::move_to_slot;
use crucible_items::{Item, Stack, equipped_item, item_location};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_RIGHT};
#[cfg(test)]
use crucible_players::PlayerManager;
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_substances::Solution;
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::map_witness::MapWitness;
#[cfg(test)]
use super::station_grand_butchery::live_hook;
use super::station_grand_butchery::{
    Butcherable, CHEF, DURATION, HOOK, Hook, OUTPUT, SLOT, STACK_KIND, SUBJECT, center,
    grand_butchery_receipt, mounted,
};

#[path = "f37_evidence.rs"]
mod evidence;
pub(crate) use evidence::SEED;
use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";

struct Shift<'a> {
    server: &'a mut TestServer,
    seat: usize,
    actor: EntityUid,
    sequence: u32,
    trace: Option<Trace>,
}

impl<'a> Shift<'a> {
    fn new(server: &'a mut TestServer, record_evidence: bool) -> Self {
        let seat = server.join_lobby("f37-hook-chef").unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(CHEF.into(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        let start_requested = server.tick().0;
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(
            server.runtime().rounds().phase(),
            RoundPhase::InRound,
            "Grand hook round preparation: {:?}",
            crucible_rounds::preset_preparation_error(server.runtime().world()),
        );
        let actor = server
            .session(seat)
            .and_then(|session| session.entity())
            .expect("Grand Chef admission must bind a body");
        assert!(
            server
                .runtime()
                .rounds()
                .participants()
                .iter()
                .any(|entry| {
                    entry.player == user && entry.role == CHEF && entry.entity == Some(actor)
                })
        );
        let trace = record_evidence.then(|| Trace {
            actions: vec![json!({
                "case": CASE, "round": server.runtime().rounds().round().to_string(),
                "tick": start_requested, "operation": "ready_and_start", "parameters": {"role": CHEF}
            })],
            observations: Vec::new(),
        });
        Self {
            server,
            seat,
            actor,
            sequence: 0,
            trace,
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn observe(&mut self, id: &str, result: &str, target: EntityUid, details: Value) {
        if self.trace.is_none() {
            return;
        }
        let record = json!({
            "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
            "tick": self.server.tick().0, "actor": self.net(self.actor), "target": self.net(target),
            "id": id, "expected": result, "actual": result, "details": details,
        });
        self.trace.as_mut().unwrap().observations.push(record);
    }

    fn progress(&self) -> DoAfterProgress {
        *self.world().get::<DoAfterProgress>(self.actor).unwrap()
    }

    fn named(&self, prototype: &str) -> Vec<EntityUid> {
        self.world()
            .entities()
            .into_iter()
            .filter(|&entity| {
                self.world()
                    .entity_meta(entity)
                    .and_then(|meta| meta.prototype())
                    == Some(prototype)
            })
            .collect()
    }

    fn send(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>, bound: bool) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
        };
        let client_tick = input.client_tick.0;
        let queued = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(queued, InputReceipt::Queued);
        if self.trace.is_some() {
            let record = json!({
                "case": CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": self.server.tick().0, "operation": "player_input", "parameters": {
                    "actor": self.net(self.actor), "function": function, "state": format!("{state:?}"),
                    "target": target.map(|entity| self.net(entity)), "bound": bound, "sequence": self.sequence,
                    "client_tick": client_tick,
                },
            });
            if let Some(trace) = &mut self.trace {
                trace.actions.push(record);
            }
        }
        self.server.step(1);
    }

    fn use_on(&mut self, target: EntityUid) {
        self.send("Use", ButtonState::Down, Some(target), true);
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actor).unwrap()
    }

    fn position(&self) -> &Transform {
        self.world().get::<Transform>(self.actor).unwrap()
    }

    fn approach_hook(&mut self) {
        let [hook] = self.named(HOOK).try_into().unwrap();
        let hook = center(self.world().get::<Hook>(hook).unwrap().cells.hook).x;
        let toward = if hook > self.position().local_position().x {
            MOVE_RIGHT
        } else {
            MOVE_LEFT
        };
        self.send(toward, ButtonState::Down, None, true);
        for _ in 0..50 {
            if (hook - self.position().local_position().x).abs() <= 1.15 {
                self.send(toward, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!("chef did not reach the hook from the ordinary Grand spawn");
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence_dir: Option<&Path>,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut shift = Shift::new(server, evidence_dir.is_some());
    let map = verify_map(shift.world());
    assert!(map.entities > 0);
    let actor = shift.actor;
    let [hook] = shift.named(HOOK).try_into().unwrap();
    let [carcass] = shift.named(SUBJECT).try_into().unwrap();
    let input = shift.net(carcass);
    let identity = shift.world().get::<Item>(carcass).unwrap().identity();
    let teleports = shift.position().teleport_count();
    assert_eq!(shift.position().local_position(), Vec2::new(66.5, 55.5));
    assert!(mounted(shift.world(), hook).is_none());
    assert!(shift.named(OUTPUT).is_empty());
    assert!(check_worn_access(shift.world(), actor, hook));
    shift.observe("chef_at_grand_hook", "grand_chef_with_worn_kitchen", hook, json!({
        "role": CHEF, "worn_access": "Kitchen", "spawn": [shift.position().local_position().x, shift.position().local_position().y],
        "teleport_count": teleports,
    }));
    shift.use_on(carcass);
    assert_eq!(shift.hand(), Some(carcass));
    let stack = shift.world().get::<Stack>(carcass).unwrap();
    assert_eq!(stack.count(), 1);
    assert_eq!(stack.kind(), STACK_KIND);
    assert!(shift.world().has::<Butcherable>(carcass));
    shift.observe(
        "held_butcherable",
        "same_one_unit_in_active_hand",
        carcass,
        json!({
            "item_identity": identity, "stack_kind": stack.kind(), "count": stack.count(),
            "location_revision": shift.world().get::<Item>(carcass).unwrap().location_revision(),
        }),
    );
    shift.use_on(hook);
    assert_eq!(shift.hand(), Some(carcass), "out of reach");
    assert!(mounted(shift.world(), hook).is_none());
    shift.observe(
        "refused_distant_mount",
        "held_and_socket_empty",
        hook,
        json!({"subject": input, "item_identity": identity}),
    );
    shift.approach_hook();
    shift.send("Use", ButtonState::Down, Some(hook), false);
    assert_eq!(shift.hand(), Some(carcass), "unbound Use");
    assert!(mounted(shift.world(), hook).is_none());
    shift.observe(
        "refused_unbound_mount",
        "held_and_socket_empty",
        hook,
        json!({"subject": input, "item_identity": identity}),
    );

    shift.use_on(hook);
    assert_eq!(shift.hand(), None);
    let original_mount = mounted(shift.world(), hook).unwrap();
    assert_eq!(
        (original_mount.entity, original_mount.identity),
        (carcass, identity)
    );
    assert_eq!(
        shift.world().get::<Transform>(carcass).unwrap().parent(),
        Some(hook)
    );
    assert!(shift.world().get::<Transform>(hook).unwrap().anchored());
    assert_eq!(equipped_item(shift.world(), hook, SLOT), Some(carcass));
    shift.observe("bound_subject_mounted", "same_identity_in_anchored_socket", hook, json!({
        "subject": input, "item_identity": identity, "location_revision": original_mount.revision, "slot": SLOT,
    }));
    shift.use_on(hook);
    let first = shift.progress();
    assert_eq!(first.request.target, hook);
    assert_eq!(first.outcome, None);
    assert_eq!(first.deadline.0 - first.started_at.0, DURATION.get());
    shift.use_on(hook);
    assert_eq!(
        shift
            .world()
            .get::<Hook>(hook)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .id,
        Some(first.id)
    );
    let repeated = shift.progress();
    assert_eq!(
        (repeated.id, repeated.deadline, repeated.outcome),
        (first.id, first.deadline, None)
    );
    assert!(shift.named(OUTPUT).is_empty());
    shift.observe(
        "busy_hook_keeps_reservation",
        "same_live_do_after_no_output",
        hook,
        json!({
            "subject": input, "item_identity": identity, "do_after": repeated.id.raw(),
            "started_at": first.started_at.0, "deadline": repeated.deadline.0,
        }),
    );

    shift.use_on(carcass);
    assert_eq!(shift.hand(), Some(carcass));
    assert!(shift.world().get::<Hook>(hook).unwrap().work.is_none());
    assert!(mounted(shift.world(), hook).is_none());
    let interrupted = shift.progress();
    assert_eq!(interrupted.id, first.id);
    let (cancelled_at, outcome) = interrupted.outcome.unwrap();
    assert_eq!(
        outcome,
        DoAfterOutcome::Interrupted(DoAfterInterruption::Cancelled)
    );
    assert!(cancelled_at < first.deadline);
    shift.use_on(hook);
    let remounted = mounted(shift.world(), hook).unwrap();
    assert_eq!(remounted.identity, identity);
    assert!(remounted.revision > original_mount.revision);
    shift.server.step(DURATION.get() + 1);
    assert!(shift.named(OUTPUT).is_empty());
    assert_eq!(mounted(shift.world(), hook).as_ref(), Some(&remounted));
    assert!(shift.server.tick() > first.deadline);
    assert_eq!(shift.world().get::<Stack>(carcass).unwrap().count(), 1);
    shift.observe(
        "detached_work_cancelled",
        "same_subject_cancelled_no_output_after_old_deadline",
        hook,
        json!({
            "subject": input, "item_identity": identity, "cancelled_do_after": first.id.raw(),
            "cancelled_at": cancelled_at.0, "old_deadline": first.deadline.0,
            "first_mount_revision": original_mount.revision, "remount_revision": remounted.revision,
        }),
    );

    shift.use_on(hook);
    let active = shift.progress();
    assert_ne!(active.id, first.id);
    assert_eq!(active.request.target, hook);
    assert_eq!(active.deadline.0 - active.started_at.0, DURATION.get());
    let before_deadline = active.deadline.0 - 1;
    shift.server.step(before_deadline - shift.server.tick().0);
    assert_eq!(shift.server.tick().0, before_deadline);
    assert!(shift.named(OUTPUT).is_empty());
    assert_eq!(mounted(shift.world(), hook).as_ref(), Some(&remounted));
    assert_eq!(shift.progress().outcome, None);
    shift.observe("confirmed_work_deadline", "same_subject_pending_until_due", hook, json!({
        "subject": input, "item_identity": identity, "location_revision": remounted.revision,
        "do_after": active.id.raw(), "started_at": active.started_at.0, "deadline": active.deadline.0,
    }));
    let expected_round = shift.server.runtime().rounds().round();
    shift.server.step(2);
    assert!(!shift.world().exists(carcass));
    assert!(mounted(shift.world(), hook).is_none());
    let [output] = shift.named(OUTPUT).try_into().unwrap();
    let receipt = grand_butchery_receipt(shift.world(), output).unwrap();
    assert_eq!(
        (receipt.actor, receipt.hook, receipt.input),
        (actor, hook, carcass)
    );
    assert_eq!(
        (receipt.input_identity, receipt.round),
        (identity, expected_round)
    );
    assert_eq!(receipt.tick, active.deadline);
    let completed = shift.progress();
    assert_eq!(completed.id, active.id);
    assert_eq!(
        completed.outcome,
        Some((receipt.tick, DoAfterOutcome::Completed))
    );
    let solution = shift.world().get::<Solution>(output).unwrap();
    assert_eq!(solution.volume().raw(), 100);
    assert_eq!(solution.contents().amount("StationMealPortion").raw(), 100);
    let output_identity = shift.world().get::<Item>(output).unwrap().identity();
    assert_ne!(output_identity, identity);
    assert!(item_location(shift.world(), output).is_none());
    let pose = shift.world().get::<Transform>(output).unwrap();
    let site = shift.world().get::<Hook>(hook).unwrap();
    let (grid, floor) = (site.grid, site.cells.output);
    assert_eq!(pose.parent(), Some(grid));
    assert_eq!(
        shift
            .world()
            .get::<Transform>(output)
            .unwrap()
            .local_position(),
        center(floor)
    );
    shift.observe("one_tracked_portion", "one_committed_floor_portion", output, json!({
        "hook": shift.net(hook), "grid": shift.net(grid), "subject": input, "input_identity": receipt.input_identity,
        "output_identity": output_identity, "committed_at": receipt.tick.0, "do_after": completed.id.raw(),
        "consumed_count": 1, "portion_quantity": solution.volume().raw(), "floor_cell": [floor.x, floor.y],
    }));
    shift.use_on(hook);
    shift.server.step(DURATION.get() + 1);
    assert_eq!(shift.named(OUTPUT), vec![output]);
    shift.use_on(output);
    assert_eq!(shift.hand(), Some(output));
    assert_eq!(grand_butchery_receipt(shift.world(), output), Some(receipt));
    assert_eq!(shift.position().teleport_count(), teleports);
    let held = shift.world().get::<Item>(output).unwrap();
    assert_eq!(held.identity(), output_identity);
    shift.observe(
        "chef_takes_same_portion",
        "one_identity_in_active_hand_no_duplicate",
        output,
        json!({
            "output_identity": held.identity(), "location_revision": held.location_revision(),
            "input_identity": receipt.input_identity, "output_count": shift.named(OUTPUT).len(),
            "teleport_count": shift.position().teleport_count(),
        }),
    );
    if let Some(root) = evidence_dir {
        shift.trace.take().unwrap().finish(&shift, root, map);
    }
}

#[cfg(test)]
pub(crate) fn reject_stale_subject(
    server: &mut TestServer,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut shift = Shift::new(server, false);
    assert!(verify_map(shift.world()).entities > 0);
    let [hook] = shift.named(HOOK).try_into().unwrap();
    let [carcass] = shift.named(SUBJECT).try_into().unwrap();
    shift.use_on(carcass);
    shift.approach_hook();
    shift.use_on(hook);
    shift.use_on(hook);
    let expected = mounted(shift.world(), hook).unwrap();

    // External custody ABA in the disposable fixture. Same subject, slot and
    // physical pose before completion, with a newer authoritative revision.
    let world = shift.server.runtime_mut().world_mut();
    crucible_items::unequip(world, carcass, &expected.slot).unwrap();
    move_to_slot(world, carcass, None, hook, SLOT).unwrap();
    shift.server.step(DURATION.get() + 1);
    assert!(shift.named(OUTPUT).is_empty());
    assert_eq!(
        mounted(shift.world(), hook).unwrap().identity,
        expected.identity
    );
    assert!(mounted(shift.world(), hook).unwrap().revision > expected.revision);
    assert!(shift.world().get::<Hook>(hook).unwrap().work.is_none());

    shift.use_on(hook);
    assert!(shift.world().get::<Hook>(hook).unwrap().work.is_some());
    let user = shift.server.user(shift.seat).clone();
    assert!(PlayerManager::detach(
        shift.server.runtime_mut().world_mut(),
        &user
    ));
    assert!(shift.world().get::<Hook>(hook).unwrap().work.is_none());
    assert!(mounted(shift.world(), hook).is_some());
    shift.server.step(DURATION.get() + 1);
    assert!(shift.named(OUTPUT).is_empty());
}

#[cfg(test)]
pub(crate) fn restart_clears_active_work(
    server: &mut TestServer,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut shift = Shift::new(server, false);
    assert!(verify_map(shift.world()).entities > 0);
    let [hook] = shift.named(HOOK).try_into().unwrap();
    let [carcass] = shift.named(SUBJECT).try_into().unwrap();
    shift.use_on(carcass);
    shift.approach_hook();
    shift.use_on(hook);
    shift.use_on(hook);
    assert!(shift.world().get::<Hook>(hook).unwrap().work.is_some());
    let round = shift.server.runtime().rounds().round();
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("F37 restart control");
    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(!shift.world().exists(hook));
    assert!(!shift.world().exists(carcass));
    assert!(shift.named(OUTPUT).is_empty());

    shift.server.set_ready(shift.seat, true);
    shift.server.runtime_mut().rounds_mut().request_start();
    shift.server.step(2);
    assert_eq!(shift.server.runtime().rounds().round(), round + 1);
    let [new_hook] = shift.named(HOOK).try_into().unwrap();
    let [new_carcass] = shift.named(SUBJECT).try_into().unwrap();
    assert_ne!((new_hook, new_carcass), (hook, carcass));
    assert!(live_hook(shift.world(), new_hook).is_some());
    assert!(mounted(shift.world(), new_hook).is_none());
    assert!(shift.named(OUTPUT).is_empty());
}
