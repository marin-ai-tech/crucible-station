use std::num::NonZeroU32;

use crucible_access::{
    DoorServiceAction, door_service_action, door_service_allowed, finish_door_service,
};
use crucible_combat::{
    RestraintAction, complete_restraint_action, register_restraints, restraint_action,
    restraints_of, subscribe_restraints,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext, ServerRuntime};
use crucible_interaction::{
    ActionStage, DoAfterFinished, DoAfterId, DoAfterInterruption, DoAfterOutcome, DoAfterProgress,
    Hands, InteractionKind, InteractionRequest, active_hand_item, cancel_do_after,
    check_actor_action, check_hand_interaction, check_reach, interact_from_hand, release_held_at,
    start_do_after,
};
use crucible_items::Item;
use crucible_map::{Transform, Vec2, set_local_position};
use crucible_players::{ConnectionId, NetUserId, Players};
use crucible_power_grid::door_wiring::{
    DoorWireAction, door_wire_access, door_wire_action, finish_door_wire_action, reserves_wire_tool,
};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, InputControl, NeutralValue, send_network_event,
};
use crucible_roles::bound_input_owner;

use super::{medical, queue_bound_use};

const RANGE: f32 = 1.5;

type BoundControl = (ConnectionId, InputControl);

#[derive(Clone, Copy, PartialEq, Eq)]
enum TimedAction {
    Restraint(RestraintAction),
    Treatment(EntityUid),
    DoorService(DoorServiceAction),
    DoorWire(DoorWireAction),
}

#[derive(Clone, Copy)]
struct TimedUseJob {
    id: DoAfterId,
    request: InteractionRequest,
    action: TimedAction,
    origin: BoundControl,
    target_origin: Option<BoundControl>,
    held: Option<(EntityUid, u64)>,
}

impl Component for TimedUseJob {}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    register_restraints(
        ctx,
        "StationRestraint",
        "StationWornRestraint",
        "StationDetained",
    );
    ctx.component(ComponentSpec::<TimedUseJob>::new("LabTimedUseJob"))
        .system(TimedUseInput);
}

struct TimedUseInput;

impl System for TimedUseInput {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            start(world, actor, input);
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(finish);
        subscribe_restraints(init, |_, _, _, _| {});
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let mut actors = world.query::<TimedUseJob>();
        while let Some(actor) = actors.next(world) {
            if let Some(job) = world.get::<TimedUseJob>(actor).copied()
                && !job_valid(world, job)
                && !cancel_do_after(world, actor, job.id)
            {
                world.remove_component::<TimedUseJob>(actor);
            }
        }
    }
}

fn start(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    (input.function.as_ref() == "Use" && input.state == ButtonState::Down).then_some(())?;
    bound_input_owner(world, actor, origin)?;
    let target = world.entity_by_net(input.target?)?;
    let held = active_hand_item(world, actor).ok()?;
    let request = InteractionRequest {
        actor,
        target,
        kind: held.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
            used,
        }),
        range: RANGE,
    };
    let (action, ticks, movement) = timed_action(world, request)?;
    if world.has::<TimedUseJob>(actor)
        || has_exclusive_target(action)
            && world
                .query::<TimedUseJob>()
                .into_snapshot()
                .iter()
                .any(|&worker| {
                    world.get::<TimedUseJob>(worker).is_some_and(|job| {
                        job.request.target == target && has_exclusive_target(job.action)
                    })
                })
    {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    let held = match held {
        Some(item) => Some((item, world.get::<Item>(item)?.location_revision())),
        None => None,
    };
    let target_origin = target_origin(world, target, origin.1.round);
    if matches!(action, TimedAction::Treatment(_)) && target_origin.is_none() {
        return None;
    }
    if matches!(action, TimedAction::DoorWire(_))
        && (!door_wire_access(world, actor, target)
            || !control_valid(world, request, origin, target_origin, held)
            || check_reach(world, request).is_err()
            || timed_action(world, request).is_none_or(|(current, _, _)| current != action))
    {
        return None;
    }
    let id = start_do_after(world, request, NonZeroU32::new(ticks)?, movement).ok()?;
    let job = TimedUseJob {
        id,
        request,
        action,
        origin,
        target_origin,
        held,
    };
    if !job_valid(world, job) || world.add_component(actor, job).is_err() {
        cancel_do_after(world, actor, id);
        return None;
    }
    Some(())
}

fn timed_action(world: &World, request: InteractionRequest) -> Option<(TimedAction, u32, f32)> {
    if let Some((action, ticks, movement)) = restraint_action(world, request) {
        return Some((TimedAction::Restraint(action), ticks, movement));
    }
    if let InteractionKind::Using { used } = request.kind {
        if reserves_wire_tool(world, request.target, Some(used)) {
            return door_wire_action(world, request.target, used)
                .map(|(action, ticks)| (TimedAction::DoorWire(action), ticks, 0.5));
        }
        if let Some((action, ticks)) = door_service_action(world, request.target, used) {
            return door_service_allowed(world, request.target, action).then_some((
                TimedAction::DoorService(action),
                ticks,
                0.5,
            ));
        }
    }
    let (item, ticks) = medical::treatment(world, request)?;
    Some((TimedAction::Treatment(item), ticks, medical::MOVEMENT_LIMIT))
}

fn has_exclusive_target(action: TimedAction) -> bool {
    matches!(
        action,
        TimedAction::Restraint(_) | TimedAction::DoorService(_) | TimedAction::DoorWire(_)
    )
}

fn target_origin(world: &World, target: EntityUid, round: u32) -> Option<BoundControl> {
    let players = world.resource::<Players>()?;
    let session = players.session(players.user_of(target)?)?;
    let origin = (
        session.connection(),
        InputControl {
            entity: target,
            generation: session.control_generation(),
            round,
            track_held: false,
        },
    );
    bound_input_owner(world, target, origin).map(|_| origin)
}

fn control_valid(
    world: &World,
    request: InteractionRequest,
    origin: BoundControl,
    target_origin: Option<BoundControl>,
    held: Option<(EntityUid, u64)>,
) -> bool {
    bound_input_owner(world, request.actor, origin).is_some()
        && target_origin
            .is_none_or(|origin| bound_input_owner(world, request.target, origin).is_some())
        && active_hand_item(world, request.actor) == Ok(held.map(|(item, _)| item))
        && held.is_none_or(|(item, revision)| {
            world
                .get::<Item>(item)
                .is_some_and(|item| item.location_revision() == revision)
        })
}

fn state_valid(world: &World, job: TimedUseJob) -> bool {
    control_valid(world, job.request, job.origin, job.target_origin, job.held)
        && timed_action(world, job.request).is_some_and(|(action, _, _)| action == job.action)
}

fn job_valid(world: &mut World, job: TimedUseJob) -> bool {
    state_valid(world, job)
        && (!matches!(job.action, TimedAction::DoorWire(_))
            || door_wire_access(world, job.request.actor, job.request.target)
                && check_reach(world, job.request).is_ok()
                && state_valid(world, job))
}

fn finish(world: &mut World, event: &mut DoAfterFinished) {
    let actor = event.request.actor;
    let Some(job) = world
        .get::<TimedUseJob>(actor)
        .copied()
        .filter(|job| job.id == event.id && job.request == event.request)
    else {
        return;
    };
    world.remove_component::<TimedUseJob>(actor);
    if event.outcome == DoAfterOutcome::Completed
        && !(job_valid(world, job) && commit(world, job))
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

fn commit(world: &mut World, job: TimedUseJob) -> bool {
    match job.action {
        TimedAction::Restraint(action) => complete_restraint_action(world, job.request, action),
        TimedAction::Treatment(item) => medical::apply(world, job.request.target, item, |world| {
            state_valid(world, job)
        }),
        TimedAction::DoorService(action) => {
            let Some((tool, _)) = job.held else {
                return false;
            };
            let Some(message) = finish_door_service(world, job.request.target, tool, action) else {
                return false;
            };
            feedback(world, job.request.actor, message);
            true
        }
        TimedAction::DoorWire(action) => job.held.is_some_and(|(tool, _)| {
            finish_door_wire_action(
                world,
                job.request.actor,
                job.request.target,
                tool,
                action,
                feedback,
            )
        }),
    }
}

pub(super) fn feedback(
    world: &mut World,
    actor: EntityUid,
    message: impl Into<std::sync::Arc<str>>,
) {
    let Some(user) = world
        .resource::<Players>()
        .and_then(|players| players.user_of(actor))
        .cloned()
    else {
        return;
    };
    send_network_event(
        world,
        EventTarget::Player(user),
        crucible_interaction::INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
}

pub(crate) fn verify_restraints(
    runtime: &mut ServerRuntime,
    actor: EntityUid,
    target: EntityUid,
    baton: EntityUid,
) -> Option<()> {
    let operator = NetUserId::new("signed-map-player-1");
    let wearer = NetUserId::new("signed-map-player-2");
    let world = runtime.world_mut();
    let cuffs = world.entities().into_iter().find(|&uid| {
        world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Handcuffs")
    })?;
    let pose = world.get::<Transform>(actor)?;
    let grid = pose.grid_uid()?;
    let at = pose.local_position() + Vec2::new(0.0, -1.0);
    release_held_at(world, actor, baton, grid, at).then_some(())?;
    pick_up(world, actor, cuffs)?;

    queue_bound_use(runtime, &operator, target, 1)?;
    runtime.run_ticks(3);
    let world = runtime.world_mut();
    world.get::<TimedUseJob>(actor)?;
    let original_position = world.get::<Transform>(target)?.local_position();
    set_local_position(world, target, original_position + Vec2::new(2.0, 0.0)).ok()?;
    runtime.run_ticks(2);
    let world = runtime.world_mut();
    (!world.has::<TimedUseJob>(actor)
        && restraints_of(world, target).is_none()
        && active_hand_item(world, actor) == Ok(Some(cuffs)))
    .then_some(())?;
    set_local_position(world, target, original_position).ok()?;

    queue_bound_use(runtime, &operator, target, 2)?;
    runtime.run_ticks(59);
    restraints_of(runtime.world(), target)
        .is_none()
        .then_some(())?;
    runtime.run_ticks(3);
    let world = runtime.world_mut();
    (restraints_of(world, target) == Some(cuffs)
        && active_hand_item(world, actor) == Ok(None)
        && world.get::<Transform>(cuffs)?.parent() == Some(target)
        && check_actor_action(world, target, "interact", ActionStage::Start).is_err())
    .then_some(())?;

    queue_bound_use(runtime, &wearer, target, 1)?;
    runtime.run_ticks(3);
    let world = runtime.world();
    (!world.has::<TimedUseJob>(target) && restraints_of(world, target) == Some(cuffs))
        .then_some(())?;

    queue_bound_use(runtime, &operator, target, 3)?;
    runtime.run_ticks(149);
    (restraints_of(runtime.world(), target) == Some(cuffs)).then_some(())?;
    runtime.run_ticks(3);
    let world = runtime.world_mut();
    (restraints_of(world, target).is_none()
        && check_actor_action(world, target, "interact", ActionStage::Start).is_ok()
        && world.get::<Transform>(cuffs)?.parent() == Some(grid)
        && world.get::<Transform>(cuffs)?.local_position() == original_position)
        .then_some(())?;
    pick_up(world, actor, cuffs)
}

pub(super) fn pick_up(world: &mut World, actor: EntityUid, item: EntityUid) -> Option<()> {
    interact_from_hand(
        world,
        InteractionRequest {
            actor,
            target: item,
            kind: InteractionKind::Hand,
            range: RANGE,
        },
    )
    .ok()?
    .then_some(())?;
    (active_hand_item(world, actor) == Ok(Some(item))).then_some(())
}
