use std::collections::BTreeMap;
use std::num::NonZeroU32;

use crucible_ecs::{Cancellable, Component, EntityUid, Tick, World};

use crate::reach::{Position, distance_squared, position};
use crate::{InteractionReject, InteractionRequest, LocalizedMessage, check_reach, send_feedback};

pub const ACTION_INTERACT: &str = "interact";
pub const ACTION_CONTEXT: &str = "context";
pub const ACTION_DO_AFTER: &str = "do-after";

/// The moment of an authoritative capability check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionStage {
    Start,
    Finish,
}

/// A capability query on the actor entity.
pub struct ActionEligibility {
    action: &'static str,
    stage: ActionStage,
    cancelled: bool,
}

impl ActionEligibility {
    pub fn action(&self) -> &'static str {
        self.action
    }

    pub fn stage(&self) -> ActionStage {
        self.stage
    }
}

impl Cancellable for ActionEligibility {
    fn cancel(&mut self) {
        self.cancelled = true;
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}

/// Checks a server-side action identifier. The absence of a subscriber keeps the previous permission.
pub fn check_actor_action(
    world: &mut World,
    actor: EntityUid,
    action: &'static str,
    stage: ActionStage,
) -> Result<(), InteractionReject> {
    let mut eligibility = ActionEligibility {
        action,
        stage,
        cancelled: false,
    };
    world.raise(actor, &mut eligibility);
    if world.terminating_or_deleted(actor) {
        Err(InteractionReject::Unavailable(actor))
    } else if eligibility.is_cancelled() {
        Err(InteractionReject::Incapacitated)
    } else {
        Ok(())
    }
}

pub(crate) fn check_action_start(
    world: &mut World,
    actor: EntityUid,
    action: &'static str,
) -> Result<(), InteractionReject> {
    let result = check_actor_action(world, actor, action, ActionStage::Start);
    if result == Err(InteractionReject::Incapacitated) {
        send_feedback(
            world,
            actor,
            LocalizedMessage::new("interaction-action-unavailable"),
        );
    }
    result
}

/// Identifier of a long-running action in the current world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DoAfterId(u64);

impl DoAfterId {
    pub fn raw(self) -> u64 {
        self.0
    }
}

/// State of a start request that did not create an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoAfterError {
    ModuleUnavailable,
    AlreadyActive,
    InvalidMovement,
    DeadlineOverflow,
    IdExhausted,
    Rejected(InteractionReject),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoAfterInterruption {
    Cancelled,
    Moved,
    Rejected(InteractionReject),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoAfterOutcome {
    Completed,
    Interrupted(DoAfterInterruption),
}

/// A broadcast result. The action record has already been removed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoAfterFinished {
    pub id: DoAfterId,
    pub request: InteractionRequest,
    pub tick: Tick,
    pub outcome: DoAfterOutcome,
}

/// The actor's current or last completed action, for displaying the result.
#[derive(Clone, Copy, Debug)]
pub struct DoAfterProgress {
    pub id: DoAfterId,
    pub request: InteractionRequest,
    pub started_at: Tick,
    pub deadline: Tick,
    pub movement_limit: f32,
    pub outcome: Option<(Tick, DoAfterOutcome)>,
}

impl Component for DoAfterProgress {}

#[derive(Clone, Copy)]
struct Pending {
    id: DoAfterId,
    request: InteractionRequest,
    action: &'static str,
    origin: Position,
    movement_limit: f32,
    deadline: Tick,
}

#[derive(Default)]
pub(crate) struct PendingActions {
    next_id: u64,
    by_actor: BTreeMap<EntityUid, Pending>,
}

/// Starts a validated action with a duration in ticks and a movement tolerance in metres.
pub fn start_do_after(
    world: &mut World,
    request: InteractionRequest,
    duration: NonZeroU32,
    movement_limit: f32,
) -> Result<DoAfterId, DoAfterError> {
    start_do_after_for(world, request, ACTION_DO_AFTER, duration, movement_limit)
}

/// Starts a long-running action with a name given by the calling server mechanic.
pub fn start_do_after_for(
    world: &mut World,
    request: InteractionRequest,
    action: &'static str,
    duration: NonZeroU32,
    movement_limit: f32,
) -> Result<DoAfterId, DoAfterError> {
    if !movement_limit.is_finite() || movement_limit < 0.0 {
        return Err(DoAfterError::InvalidMovement);
    }
    check_reach(world, request).map_err(DoAfterError::Rejected)?;
    check_action_start(world, request.actor, action).map_err(DoAfterError::Rejected)?;
    check_reach(world, request).map_err(DoAfterError::Rejected)?;
    let origin = position(world, request.actor).map_err(DoAfterError::Rejected)?;
    let started_at = world.current_tick();
    let deadline = started_at
        .0
        .checked_add(duration.get())
        .map(Tick)
        .ok_or(DoAfterError::DeadlineOverflow)?;
    let pending = world
        .resource_mut::<PendingActions>()
        .ok_or(DoAfterError::ModuleUnavailable)?;
    if pending.by_actor.contains_key(&request.actor) {
        return Err(DoAfterError::AlreadyActive);
    }
    pending.next_id = pending
        .next_id
        .checked_add(1)
        .ok_or(DoAfterError::IdExhausted)?;
    let id = DoAfterId(pending.next_id);
    pending.by_actor.insert(
        request.actor,
        Pending {
            id,
            request,
            action,
            origin,
            movement_limit,
            deadline,
        },
    );
    let progress = DoAfterProgress {
        id,
        request,
        started_at,
        deadline,
        movement_limit,
        outcome: None,
    };
    if let Some(current) = world.get_mut::<DoAfterProgress>(request.actor) {
        *current = progress;
        world.dirty::<DoAfterProgress>(request.actor);
    } else {
        let _ = world.add_component(request.actor, progress);
    }
    Ok(id)
}

/// Cancels only the specified current action of the actor. Calling it again is safe.
pub fn cancel_do_after(world: &mut World, actor: EntityUid, id: DoAfterId) -> bool {
    finish(
        world,
        actor,
        id,
        DoAfterOutcome::Interrupted(DoAfterInterruption::Cancelled),
    )
}

fn finish(world: &mut World, actor: EntityUid, id: DoAfterId, outcome: DoAfterOutcome) -> bool {
    let Some(pending) = world.resource_mut::<PendingActions>() else {
        return false;
    };
    if pending
        .by_actor
        .get(&actor)
        .is_none_or(|entry| entry.id != id)
    {
        return false;
    }
    let entry = pending
        .by_actor
        .remove(&actor)
        .expect("the record was just verified");
    let tick = world.current_tick();
    if let Some(progress) = world.get_mut::<DoAfterProgress>(actor)
        && progress.id == id
    {
        progress.outcome = Some((tick, outcome));
        world.dirty::<DoAfterProgress>(actor);
    }
    let mut result = DoAfterFinished {
        id,
        request: entry.request,
        tick,
        outcome,
    };
    world.raise_broadcast(&mut result);
    true
}

pub(crate) fn update(world: &mut World) {
    let Some(pending) = world.resource::<PendingActions>() else {
        return;
    };
    let entries: Vec<_> = pending.by_actor.values().copied().collect();
    for entry in entries {
        let actor = entry.request.actor;
        let interruption = detect_interruption(world, entry);
        if let Some(reason) = interruption {
            finish(world, actor, entry.id, DoAfterOutcome::Interrupted(reason));
        } else if world.current_tick() >= entry.deadline
            && world
                .resource::<PendingActions>()
                .and_then(|pending| pending.by_actor.get(&actor))
                .is_some_and(|current| current.id == entry.id)
        {
            let interruption = check_actor_action(world, actor, entry.action, ActionStage::Finish)
                .err()
                .map(DoAfterInterruption::Rejected)
                .or_else(|| detect_interruption(world, entry));
            let outcome =
                interruption.map_or(DoAfterOutcome::Completed, DoAfterOutcome::Interrupted);
            if finish(world, actor, entry.id, outcome)
                && interruption
                    == Some(DoAfterInterruption::Rejected(
                        InteractionReject::Incapacitated,
                    ))
            {
                send_feedback(
                    world,
                    actor,
                    LocalizedMessage::new("interaction-action-unavailable"),
                );
            }
        }
    }
}

fn detect_interruption(world: &World, entry: Pending) -> Option<DoAfterInterruption> {
    if let Err(reason) = check_reach(world, entry.request) {
        return Some(DoAfterInterruption::Rejected(reason));
    }
    let current = position(world, entry.request.actor).ok()?;
    if entry.origin.map != current.map
        || distance_squared(entry.origin.point, current.point)
            > f64::from(entry.movement_limit).powi(2)
    {
        return Some(DoAfterInterruption::Moved);
    }
    None
}
