use std::{collections::BTreeMap, num::NonZeroU32};

use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, DoAfterFinished, DoAfterId, DoAfterInterruption, DoAfterOutcome,
    DoAfterProgress, Hands, InteractionKind, InteractionRequest, active_hand_item, cancel_do_after,
    check_actor_action, check_hand_interaction, check_reach, start_do_after,
};
use crucible_items::{Item, ItemLocation, item_location};
use crucible_loop::RoundRestartCleanup;
use crucible_map::{Transform, Vec2};
use crucible_players::PlayerDetached;
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_substances::{Mixture, Solution, dispose, transfer};

use crucible_roles::bound_input_owner as bound_owner;

use super::station_device_input::Origin;

const MOP: &str = "CrucibleJanitorLiquidMop";
const BUCKET: &str = "CrucibleJanitorBucket";
const DRAIN: &str = "CrucibleJanitorFloorDrain";
const DURATION: NonZeroU32 = NonZeroU32::new(30).unwrap();

#[derive(Default)]
struct Drain;
impl Component for Drain {}

/// Authoritative accounting event: this is the exact mixture removed at the drain.
#[derive(Clone, Debug)]
pub struct JanitorDisposed {
    pub actor: EntityUid,
    pub drain: EntityUid,
    pub mixture: Mixture,
    pub round: u32,
    pub sequence: u32,
    pub tick: crucible_ecs::Tick,
}

#[derive(Default)]
struct DisposalReceipts(BTreeMap<EntityUid, JanitorDisposed>);

/// Most recent committed disposal by this actor in the current round.
pub fn last_janitor_disposal(world: &World, actor: EntityUid) -> Option<&JanitorDisposed> {
    world.resource::<DisposalReceipts>()?.0.get(&actor)
}

#[derive(Clone, PartialEq, Eq)]
struct ItemSnapshot {
    entity: EntityUid,
    identity: u64,
    revision: u64,
    location: Option<ItemLocation>,
}
fn item_snapshot(world: &World, uid: EntityUid) -> Option<ItemSnapshot> {
    let item = world.get::<Item>(uid)?;
    Some(ItemSnapshot {
        entity: uid,
        identity: item.identity(),
        revision: item.location_revision(),
        location: item_location(world, uid).cloned(),
    })
}

#[derive(Clone, PartialEq)]
struct FloorPlacement {
    parent: EntityUid,
    position: Vec2,
    teleport: u32,
    anchored: bool,
}
fn floor(world: &World, actor: EntityUid, target: EntityUid) -> Option<FloorPlacement> {
    let actor_pose = world.get::<Transform>(actor)?;
    let pose = world.get::<Transform>(target)?;
    let grid = actor_pose.grid_uid()?;
    if actor_pose.parent() != Some(grid)
        || pose.parent() != Some(grid)
        || pose.grid_uid() != Some(grid)
    {
        return None;
    }
    Some(FloorPlacement {
        parent: grid,
        position: pose.local_position(),
        teleport: pose.teleport_count(),
        anchored: pose.anchored(),
    })
}

#[derive(Clone)]
struct Work {
    origin: Origin,
    sequence: u32,
    request: InteractionRequest,
    source: ItemSnapshot,
    source_solution: Solution,
    target_item: Option<ItemSnapshot>,
    target_solution: Option<Solution>,
    target_pose: FloorPlacement,
    drain: bool,
    source_solution_tick: Tick,
    source_transform_tick: Tick,
    target_solution_tick: Option<Tick>,
    target_transform_tick: Tick,
}

/// A component changed on the input tick has no distinguishable pre-input
/// baseline. Wait for a later input instead of accepting same-tick ABA.
fn stable_before_tick<C: Component>(world: &World, uid: EntityUid) -> Option<Tick> {
    world
        .component_last_modified::<C>(uid)
        .filter(|tick| *tick < world.current_tick())
}
impl Work {
    fn ready(&self, world: &World) -> bool {
        let actor = self.request.actor;
        let source = self.source.entity;
        let target = self.request.target;
        if bound_owner(world, actor, self.origin).is_none()
            || world.terminating_or_deleted(target)
            || active_hand_item(world, actor) != Ok(Some(source))
            || item_snapshot(world, source).as_ref() != Some(&self.source)
            || world.component_last_modified::<Solution>(source) != Some(self.source_solution_tick)
            || world.component_last_modified::<Transform>(source)
                != Some(self.source_transform_tick)
            || world.component_last_modified::<Transform>(target)
                != Some(self.target_transform_tick)
            || world.get::<Transform>(source).and_then(Transform::parent) != Some(actor)
            || world.get::<Solution>(source) != Some(&self.source_solution)
            || self.source_solution.contents().is_empty()
            || floor(world, actor, target).as_ref() != Some(&self.target_pose)
            || check_reach(world, self.request).is_err()
        {
            return false;
        }
        if self.drain {
            world.entity_meta(source).and_then(|meta| meta.prototype()) == Some(BUCKET)
                && world.entity_meta(target).and_then(|meta| meta.prototype()) == Some(DRAIN)
                && world.has::<Drain>(target)
                && self.target_pose.anchored
        } else {
            matches!(
                world.entity_meta(source).and_then(|meta| meta.prototype()),
                Some(MOP | "MopItem")
            ) && (world.entity_meta(source).and_then(|meta| meta.prototype()) != Some("MopItem")
                || grand_active(world))
                && world.entity_meta(target).and_then(|meta| meta.prototype()) == Some(BUCKET)
                && item_snapshot(world, target).as_ref() == self.target_item.as_ref()
                && self
                    .target_item
                    .as_ref()
                    .is_some_and(|item| item.location.is_none())
                && world.get::<Solution>(target) == self.target_solution.as_ref()
                && world.component_last_modified::<Solution>(target) == self.target_solution_tick
                && self
                    .target_solution
                    .as_ref()
                    .is_some_and(|solution| solution.volume() < solution.capacity())
        }
    }
    fn commit(&self, world: &mut World) -> Option<()> {
        check_actor_action(
            world,
            self.request.actor,
            ACTION_INTERACT,
            ActionStage::Finish,
        )
        .ok()?;
        if !self.ready(world) {
            return None;
        }
        let amount = self.source_solution.volume();
        if self.drain {
            world.resource::<DisposalReceipts>()?;
            let mixture = dispose(world, self.source.entity, amount).ok()?;
            if mixture.is_empty() {
                return None;
            }
            let mut receipt = JanitorDisposed {
                actor: self.request.actor,
                drain: self.request.target,
                mixture,
                round: self.origin.1.round,
                sequence: self.sequence,
                tick: world.current_tick(),
            };
            world
                .resource_mut::<DisposalReceipts>()?
                .0
                .insert(self.request.actor, receipt.clone());
            world.raise_broadcast(&mut receipt);
        } else {
            let outcome = transfer(world, self.source.entity, self.request.target, amount).ok()?;
            if outcome.moved.is_empty() {
                return None;
            }
        }
        Some(())
    }
}

#[derive(Clone)]
struct Pending {
    id: DoAfterId,
    work: Work,
}
impl Component for Pending {}

fn begin(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    let target = input.target.and_then(|net| world.entity_by_net(net))?;
    let source = active_hand_item(world, actor).ok().flatten()?;
    let drain = world.has::<Drain>(target);
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Using { used: source },
        range: 1.5,
    };
    let work = Work {
        origin,
        sequence: input.sequence,
        request,
        source: item_snapshot(world, source)?,
        source_solution: world.get::<Solution>(source)?.clone(),
        target_item: (!drain).then(|| item_snapshot(world, target)).flatten(),
        target_solution: (!drain)
            .then(|| world.get::<Solution>(target).cloned())
            .flatten(),
        target_pose: floor(world, actor, target)?,
        drain,
        source_solution_tick: stable_before_tick::<Solution>(world, source)?,
        source_transform_tick: stable_before_tick::<Transform>(world, source)?,
        target_solution_tick: if drain {
            None
        } else {
            Some(stable_before_tick::<Solution>(world, target)?)
        },
        target_transform_tick: stable_before_tick::<Transform>(world, target)?,
    };
    if world.has::<Pending>(actor) || !work.ready(world) {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    let id = start_do_after(world, request, DURATION, 0.2).ok()?;
    if !work.ready(world) || world.add_component(actor, Pending { id, work }).is_err() {
        cancel_do_after(world, actor, id);
        return None;
    }
    Some(())
}

fn finish(world: &mut World, event: &DoAfterFinished) {
    let actor = event.request.actor;
    if !world.get::<DoAfterProgress>(actor).is_some_and(|progress| {
        progress.id == event.id
            && progress.request == event.request
            && progress.outcome == Some((event.tick, event.outcome))
    }) {
        return;
    }
    let Some(pending) = world
        .get::<Pending>(actor)
        .filter(|pending| pending.id == event.id && pending.work.request == event.request)
        .cloned()
    else {
        return;
    };
    world.remove_component::<Pending>(actor);
    if event.outcome == DoAfterOutcome::Completed
        && pending.work.commit(world).is_none()
        && let Some(progress) = world.get_mut::<DoAfterProgress>(actor)
        && progress.id == event.id
    {
        progress.outcome = Some((
            event.tick,
            DoAfterOutcome::Interrupted(DoAfterInterruption::Cancelled),
        ));
        world.dirty::<DoAfterProgress>(actor);
    }
}

struct JanitorTransferSystem;
impl System for JanitorTransferSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = begin(world, actor, input);
            }
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(|world, event| finish(world, event));
        init.subscribe::<Pending, PlayerDetached, _>(|world, actor, _| {
            if let Some(pending) = world.get::<Pending>(actor) {
                let id = pending.id;
                cancel_do_after(world, actor, id);
            }
        });
        init.subscribe::<Hands, PlayerDetached, _>(|world, actor, _| {
            if let Some(receipts) = world.resource_mut::<DisposalReceipts>() {
                receipts.0.remove(&actor);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(receipts) = world.resource_mut::<DisposalReceipts>() {
                receipts.0.clear();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.resource(DisposalReceipts::default());
    ctx.component(ComponentSpec::<Drain>::new("StationJanitorFloorDrain").from_default())
        .component(ComponentSpec::<Pending>::new("StationJanitorTransfer").persisted(false))
        .system(JanitorTransferSystem);
}
