use std::num::NonZeroU32;

use crucible_access::check_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    DoAfterFinished, DoAfterId, DoAfterInterruption, DoAfterOutcome, DoAfterProgress, Hands,
    InteractionKind, InteractionRequest, LocalizedMessage, active_hand_item, cancel_do_after,
    check_hand_interaction, send_feedback, start_do_after,
};
use crucible_items::Item;
use crucible_players::ConnectionId;
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_roles::bound_input_owner;

use crate::{
    GridPanelAction, GridRepairReceipt, MechanicInput, complete_grid_panel_action,
    grid_panel_action, register_grid_repair_receipts,
};

const RANGE: f32 = 2.0;
const MOVEMENT: f32 = 0.5;

#[derive(Clone, Copy)]
struct ServiceJob {
    id: DoAfterId,
    request: InteractionRequest,
    action: GridPanelAction,
    origin: (ConnectionId, InputControl),
    source: MechanicInput,
    held: Option<(EntityUid, u64)>,
}

impl Component for ServiceJob {}

/// Opt-in input adapter for hosts that provide serviceable grid panels.
pub fn register_grid_panel_input(ctx: &mut RegisterContext<'_>) {
    register_grid_panel_input_with(ctx, RANGE, |world, actor, message| {
        send_feedback(world, actor, LocalizedMessage::new(message));
    });
}

type Feedback = fn(&mut World, EntityUid, &'static str);

/// Registers the panel input adapter with the setting's reach and feedback delivery.
pub fn register_grid_panel_input_with(
    ctx: &mut RegisterContext<'_>,
    range: f32,
    feedback: Feedback,
) {
    register_grid_repair_receipts(ctx, "GridRepairReceipt");
    ctx.component(ComponentSpec::<ServiceJob>::new("GridPanelServiceJob"))
        .system(GridPanelInput { range, feedback });
}

struct GridPanelInput {
    range: f32,
    feedback: Feedback,
}

impl System for GridPanelInput {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let Self { range, feedback } = *self;
        init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
            start_service(world, actor, input, range, feedback);
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(move |world, event| {
            finish_service(world, event, feedback);
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let mut actors = world.query::<ServiceJob>();
        while let Some(actor) = actors.next(world) {
            if let Some(job) = world.get::<ServiceJob>(actor).copied()
                && !job_valid(world, job)
                && !cancel_do_after(world, actor, job.id)
            {
                world.remove_component::<ServiceJob>(actor);
            }
        }
    }
}

fn start_service(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
    range: f32,
    feedback: Feedback,
) {
    let Some(origin) = input.origin else {
        return;
    };
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || bound_input_owner(world, actor, origin).is_none()
    {
        return;
    }
    let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
        return;
    };
    let Ok(held) = active_hand_item(world, actor) else {
        return;
    };
    let Some((action, ticks)) = grid_panel_action(world, target, held) else {
        return;
    };
    let request = InteractionRequest {
        actor,
        target,
        kind: held.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
            used,
        }),
        range,
    };
    if check_hand_interaction(world, request).is_err() {
        return;
    }
    if !check_access(world, actor, target) {
        feedback(
            world,
            actor,
            "Servicing this power panel requires Engineering access.",
        );
        return;
    }
    if world.has::<ServiceJob>(actor)
        || world
            .query::<ServiceJob>()
            .into_snapshot()
            .into_iter()
            .any(|worker| {
                world
                    .get::<ServiceJob>(worker)
                    .is_some_and(|job| job.request.target == target)
            })
    {
        return;
    }
    let held = match held {
        Some(item) => {
            let Some(data) = world.get::<Item>(item) else {
                return;
            };
            Some((item, data.location_revision()))
        }
        None => None,
    };
    let Some(duration) = NonZeroU32::new(ticks) else {
        return;
    };
    if let Ok(id) = start_do_after(world, request, duration, MOVEMENT) {
        let job = ServiceJob {
            id,
            request,
            action,
            origin,
            source: MechanicInput::new(origin, input.sequence),
            held,
        };
        if !job_valid(world, job) || world.add_component(actor, job).is_err() {
            cancel_do_after(world, actor, id);
        } else if action == GridPanelAction::Repair {
            GridRepairReceipt::record_start(world, id, request, job.source);
        }
    }
}

fn job_valid(world: &mut World, job: ServiceJob) -> bool {
    let actor = job.request.actor;
    let held = job.held.map(|(entity, _)| entity);
    check_access(world, actor, job.request.target)
        && bound_input_owner(world, actor, job.origin).is_some()
        && active_hand_item(world, actor) == Ok(held)
        && job.held.is_none_or(|(entity, revision)| {
            world
                .get::<Item>(entity)
                .is_some_and(|item| item.location_revision() == revision)
        })
        && grid_panel_action(world, job.request.target, held)
            .is_some_and(|(current, _)| current == job.action)
}

fn finish_service(world: &mut World, event: &DoAfterFinished, feedback: Feedback) {
    let actor = event.request.actor;
    let Some(job) = world
        .get::<ServiceJob>(actor)
        .copied()
        .filter(|job| job.id == event.id && job.request == event.request)
    else {
        return;
    };
    world.remove_component::<ServiceJob>(actor);
    if event.outcome != DoAfterOutcome::Completed {
        return;
    }
    if job_valid(world, job)
        && let Some(message) = complete_grid_panel_action(world, job.request.target, job.action)
    {
        if job.action == GridPanelAction::Repair {
            GridRepairReceipt::record_commit(world, job.id, job.request, job.source);
        }
        feedback(world, actor, message);
    } else if let Some(progress) = world.get_mut::<DoAfterProgress>(actor)
        && progress.id == event.id
    {
        progress.outcome = Some((
            event.tick,
            DoAfterOutcome::Interrupted(DoAfterInterruption::Cancelled),
        ));
        world.dirty::<DoAfterProgress>(actor);
    }
}
