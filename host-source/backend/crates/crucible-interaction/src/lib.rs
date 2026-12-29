//! Server-side interaction, hands and tick-based long-running actions.

mod action;
mod context;
mod hands;
pub mod lag_compensation;
mod pickup;
mod reach;

use crucible_ecs::{Cancellable, EntityUid, NetworkPolicy, World};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_loop::TickPhase;
use crucible_proto::{FieldType, PrototypeSet};

pub use action::{
    ACTION_CONTEXT, ACTION_DO_AFTER, ACTION_INTERACT, ActionEligibility, ActionStage, DoAfterError,
    DoAfterFinished, DoAfterId, DoAfterInterruption, DoAfterOutcome, DoAfterProgress,
    cancel_do_after, check_actor_action, start_do_after, start_do_after_for,
};
pub use context::{
    AddressedFeedback, ContextAction, ContextActionError, ContextActionsRequested, ContextRequest,
    ExamineRequested, INTERACTION_FEEDBACK, LocalizedMessage, SELECT_CONTEXT_ACTION,
    context_actions, examine, perform_any_unique_context_action_by_label, perform_context_action,
    perform_unique_context_action_by_label, send_feedback,
};
pub use hands::{
    Hands, HandsError, SELECT_ACTIVE_HAND_EVENT, active_hand_item, select_active_hand,
};
pub use pickup::{
    GroundPickup, pickup_to_hand, register_ground_pickup, release_held_at, subscribe_ground_pickup,
};
pub use reach::{InteractionBlocker, InteractionReject, check_reach};

/// Module identifier in the manifest.
pub const MODULE_ID: &str = "interaction";

/// Optional setting policy for pausing an entity's regular biological steps.
/// Explicit actions continue to use their own eligibility checks.
pub struct PeriodicProcessPause(pub fn(&World, EntityUid) -> bool);

impl PeriodicProcessPause {
    pub fn applies(world: &World, entity: EntityUid) -> bool {
        world
            .resource::<Self>()
            .is_some_and(|policy| (policy.0)(world, entity))
    }
}

/// Registers the obstacle check, the update of long-running actions after physics and the
/// position history of lag compensation.
pub struct InteractionModule;

impl CoreModule for InteractionModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["map", "physics", "items"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(
            ComponentSpec::<InteractionBlocker>::new("InteractionBlocker")
                .field("radius", FieldType::Float)
                .from_prototype(InteractionBlocker::from_prototype),
        )
        .component(
            ComponentSpec::<Hands>::new("Hands")
                .field("slots", FieldType::List(Box::new(FieldType::String)))
                .field("active", FieldType::String)
                .network(NetworkPolicy::AllViewers)
                .from_prototype(Hands::from_prototype),
        )
        .component(
            ComponentSpec::<DoAfterProgress>::new("DoAfterProgress")
                .network(NetworkPolicy::AllViewers),
        )
        .resource(action::PendingActions::default())
        .resource(lag_compensation::PositionHistory::default())
        .tick_phase(TickPhase::Physics, MODULE_ID, |world, _| {
            action::update(world)
        })
        .tick_phase(
            TickPhase::PostPhysics,
            "interaction_position_history",
            |world, _| lag_compensation::record(world),
        );
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        hands::validate_prototypes(set)
    }
}

/// A way of addressing the target. The item identifier is supplied by the server-side caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractionKind {
    Hand,
    Using { used: EntityUid },
}

/// A request from a server mechanic where the player's right to control the actor is already verified.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InteractionRequest {
    pub actor: EntityUid,
    pub target: EntityUid,
    pub kind: InteractionKind,
    pub range: f32,
}

impl InteractionRequest {
    fn used(self) -> Option<EntityUid> {
        match self.kind {
            InteractionKind::Hand => None,
            InteractionKind::Using { used } => Some(used),
        }
    }
}

/// An attempt is directed at participants before game events. Each participant may cancel it.
#[derive(Debug)]
pub struct InteractionAttempt {
    request: InteractionRequest,
    cancelled: bool,
}

impl InteractionAttempt {
    pub fn request(&self) -> InteractionRequest {
        self.request
    }
}

impl Cancellable for InteractionAttempt {
    fn cancel(&mut self) {
        self.cancelled = true;
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}

/// A directed event of interaction by hand.
#[derive(Debug)]
pub struct InteractHand {
    pub request: InteractionRequest,
    pub handled: bool,
}

/// A directed event of interaction with a target through an item.
#[derive(Debug)]
pub struct InteractUsing {
    pub request: InteractionRequest,
    pub handled: bool,
}

/// A directed event on an item when an interaction with a target is unhandled.
#[derive(Debug)]
pub struct AfterInteract {
    pub request: InteractionRequest,
    pub handled: bool,
}

/// Delivers events from a trusted server request with an already confirmed item.
/// The result shows whether the interaction was handled.
pub fn interact(world: &mut World, request: InteractionRequest) -> Result<bool, InteractionReject> {
    interact_checked(world, request, check_reach)
}

/// Runs a request, checking the current active hand before delivering events.
/// The request source confirms control of the actor and sets the allowed range.
pub fn interact_from_hand(
    world: &mut World,
    request: InteractionRequest,
) -> Result<bool, InteractionReject> {
    interact_checked(world, request, check_hand_reach)
}

/// Checks the active hand, reach, actor eligibility and interaction vetoes before a caller's
/// own action. The caller verifies its additional state after this check and commits the effect.
pub fn check_hand_interaction(
    world: &mut World,
    request: InteractionRequest,
) -> Result<(), InteractionReject> {
    check_interaction(world, request, check_hand_reach)
}

fn check_hand_reach(world: &World, request: InteractionRequest) -> Result<(), InteractionReject> {
    let held = active_hand_item(world, request.actor).map_err(InteractionReject::Hand)?;
    if held != request.used() {
        return Err(InteractionReject::Hand(HandsError::ItemMismatch));
    }
    check_reach(world, request)
}

fn check_interaction(
    world: &mut World,
    request: InteractionRequest,
    check: impl Fn(&World, InteractionRequest) -> Result<(), InteractionReject>,
) -> Result<(), InteractionReject> {
    check(world, request)?;
    action::check_action_start(world, request.actor, ACTION_INTERACT)?;
    check(world, request)?;
    let mut attempt = InteractionAttempt {
        request,
        cancelled: false,
    };
    let distinct_target = (request.target != request.actor).then_some(request.target);
    let distinct_used = request
        .used()
        .filter(|&used| used != request.actor && used != request.target);
    for entity in [Some(request.actor), distinct_target, distinct_used]
        .into_iter()
        .flatten()
    {
        world.raise(entity, &mut attempt);
        if attempt.is_cancelled() {
            return Err(InteractionReject::Cancelled);
        }
        check(world, request)?;
    }
    Ok(())
}

fn interact_checked(
    world: &mut World,
    request: InteractionRequest,
    check: impl Fn(&World, InteractionRequest) -> Result<(), InteractionReject>,
) -> Result<bool, InteractionReject> {
    check_interaction(world, request, &check)?;
    match request.kind {
        InteractionKind::Hand => {
            let mut event = InteractHand {
                request,
                handled: false,
            };
            world.raise(request.target, &mut event);
            Ok(event.handled)
        }
        InteractionKind::Using { used } => {
            let mut event = InteractUsing {
                request,
                handled: false,
            };
            world.raise(request.target, &mut event);
            if event.handled {
                return Ok(true);
            }
            if check(world, request).is_err() {
                return Ok(false);
            }
            let mut fallback = AfterInteract {
                request,
                handled: false,
            };
            world.raise(used, &mut fallback);
            Ok(fallback.handled)
        }
    }
}
