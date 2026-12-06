//! Installation from a held glass stack into a fixed pressure-window frame.

use std::num::NonZeroU32;

use crate::pressure_window::{frame_cells, prepare_pressure_window, pressure_limit};
use crate::{CellKey, is_open_internal_edge, last_error, sample, set_edge_seal};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, DoAfterFinished, DoAfterId, DoAfterInterruption, DoAfterOutcome,
    DoAfterProgress, Hands, InteractionKind, InteractionRequest, active_hand_item, cancel_do_after,
    check_actor_action, check_hand_interaction, check_reach, start_do_after,
};
use crucible_items::{Item, ItemLocation, Stack, StackWithdrawal, consume_stacks, item_location};
use crucible_map::Transform;
use crucible_players::{ConnectionId, PlayerDetached};
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};

pub type Origin = (ConnectionId, InputControl);

#[derive(Clone, Copy)]
pub struct RepairPolicy {
    pub pane: &'static str,
    pub pane_component: &'static str,
    pub glass: &'static str,
    pub glass_kind: &'static str,
    pub repair_component: &'static str,
    pub authorize: fn(&World, EntityUid, Origin) -> bool,
}

const RANGE: f32 = 1.5;
const DURATION: NonZeroU32 = NonZeroU32::new(30).unwrap();
const MOVEMENT_LIMIT: f32 = 0.2;

#[derive(Clone, PartialEq, Eq)]
struct HeldGlass {
    entity: EntityUid,
    location: ItemLocation,
    identity: u64,
    revision: u64,
}

fn held_glass(
    world: &World,
    actor: EntityUid,
    item: EntityUid,
    policy: RepairPolicy,
) -> Option<HeldGlass> {
    if active_hand_item(world, actor) != Ok(Some(item))
        || world.entity_meta(item)?.prototype() != Some(policy.glass)
        || world.get::<Transform>(item)?.parent() != Some(actor)
        || world
            .get::<Stack>(item)
            .is_none_or(|stack| stack.kind() != policy.glass_kind || stack.count() == 0)
    {
        return None;
    }
    let data = world.get::<Item>(item)?;
    Some(HeldGlass {
        entity: item,
        location: item_location(world, item)?.clone(),
        identity: data.identity(),
        revision: data.location_revision(),
    })
}

#[derive(Clone)]
struct Work {
    policy: RepairPolicy,
    origin: Origin,
    request: InteractionRequest,
    cells: [CellKey; 2],
    glass: HeldGlass,
}

impl Work {
    fn ready(&self, world: &World, prepared: Option<EntityUid>) -> bool {
        let actor = self.request.actor;
        let [a, b] = self.cells;
        if !(self.policy.authorize)(world, actor, self.origin)
            || world.get::<Transform>(actor).and_then(Transform::grid_uid) != Some(a.grid)
            || frame_cells(world, self.request.target) != Some(self.cells)
            || check_reach(world, self.request).is_err()
            || held_glass(world, actor, self.glass.entity, self.policy).as_ref()
                != Some(&self.glass)
            || !is_open_internal_edge(world, a, b)
            || last_error(world).is_some()
        {
            return false;
        }
        let [left, right] = self.cells.map(|cell| sample(world, cell));
        left.cell == Some(a)
            && right.cell == Some(b)
            && pressure_limit(
                world,
                prepared,
                self.policy.pane,
                self.policy.pane_component,
            )
            .is_some_and(|limit| (left.pressure_kpa - right.pressure_kpa).abs() <= limit)
    }

    fn commit(&self, world: &mut World) -> Option<()> {
        let actor = self.request.actor;
        check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Finish).ok()?;
        if !self.ready(world, None) {
            return None;
        }
        let glass = self.glass.entity;
        let [a, b] = self.cells;
        let pane = prepare_pressure_window(world, self.policy.pane, a, b).ok()?;
        if !self.ready(world, Some(pane)) || set_edge_seal(world, pane, a, b, true).is_err() {
            world.delete(pane);
            return None;
        }
        let cost = StackWithdrawal {
            source: glass,
            location: &self.glass.location,
            location_revision: self.glass.revision,
            kind: self.policy.glass_kind,
            amount: NonZeroU32::MIN,
        };
        if consume_stacks(world, &[cost]).is_err() {
            let _ = set_edge_seal(world, pane, a, b, false);
            world.delete(pane);
            return None;
        }
        if world
            .get::<Stack>(glass)
            .is_some_and(|stack| stack.count() == 0)
        {
            world.queue_delete(glass);
            world.dirty::<Hands>(actor);
        }
        Some(())
    }
}

#[derive(Clone)]
struct PendingRepair {
    id: DoAfterId,
    work: Work,
}

impl Component for PendingRepair {}

fn begin(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
    policy: RepairPolicy,
) -> Option<()> {
    let origin = input.origin?;
    let frame = input.target.and_then(|net| world.entity_by_net(net))?;
    let cells = frame_cells(world, frame)?;
    let item = active_hand_item(world, actor).ok().flatten()?;
    let request = InteractionRequest {
        actor,
        target: frame,
        kind: InteractionKind::Using { used: item },
        range: RANGE,
    };
    let work = Work {
        policy,
        origin,
        request,
        cells,
        glass: held_glass(world, actor, item, policy)?,
    };
    if world.has::<PendingRepair>(actor) || !work.ready(world, None) {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    let id = start_do_after(world, request, DURATION, MOVEMENT_LIMIT).ok()?;
    if !work.ready(world, None)
        || world
            .add_component(actor, PendingRepair { id, work })
            .is_err()
    {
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
        .get::<PendingRepair>(actor)
        .filter(|pending| pending.id == event.id && pending.work.request == event.request)
        .cloned()
    else {
        return;
    };
    world.remove_component::<PendingRepair>(actor);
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

struct PressureWindowRepairSystem(RepairPolicy);

impl System for PressureWindowRepairSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let policy = self.0;
        init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = begin(world, actor, input, policy);
            }
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(|world, event| finish(world, event));
        init.subscribe::<PendingRepair, PlayerDetached, _>(|world, actor, _| {
            if let Some(pending) = world.get::<PendingRepair>(actor) {
                let id = pending.id;
                cancel_do_after(world, actor, id);
            }
        });
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, policy: RepairPolicy) {
    ctx.component(ComponentSpec::<PendingRepair>::new(policy.repair_component).persisted(false))
        .system(PressureWindowRepairSystem(policy));
}
