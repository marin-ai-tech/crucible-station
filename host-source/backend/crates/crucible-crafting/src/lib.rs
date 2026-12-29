//! Construction transitions and production with server-side material reservation.

mod action_menu;
mod construction;
mod context_input;
mod definitions;
mod machine;
mod machine_window;
mod route;
mod tool_flame;

/// Client intents with already verified transport delivery.
pub const QUEUE_RECIPE_EVENT: &str = "queue-crafting-recipe";
pub const CLOSE_MACHINE_EVENT: &str = "close-crafting-machine";

use std::fmt;

use crucible_ecs::{Component, ComponentLifeStage, EntityUid, World};
use crucible_ext::SpawnExt;
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, DoAfterError, DoAfterInterruption, InteractionKind,
    InteractionReject, InteractionRequest, check_actor_action, check_reach,
};
use crucible_items::StackError;
use crucible_map::{MapId, Transform, Vec2, anchor, place, set_parent_with};
use crucible_players::{ConnectionId, NetUserId, PlayerControlled, Players, SessionStatus};

pub use action_menu::{CONSTRUCTION_ACTION_ID, ConstructionActionMenu};
pub use construction::{
    ConstructionFinished, ConstructionRequest, ConstructionSite, ToolQualities, begin_construction,
    begin_guarded_construction,
};
pub use context_input::ConstructionContextInputModule;
pub use definitions::{
    CONSTRUCTION_GRAPH_KIND, CONSTRUCTION_SITE_COMPONENT, CRAFTING_MACHINE_COMPONENT,
    CRAFTING_MATERIAL_KIND, CRAFTING_RECIPE_KIND, CraftingModule, MODULE_ID,
    TOOL_QUALITIES_COMPONENT, TOOL_QUALITY_KIND,
};
pub use machine::{
    CraftingMachine, MachineOrder, MachineOrderFinished, OrderId, RecipeUnlockRequested,
    cancel_order, load_material, queue_recipe, set_machine_enabled, set_machine_external_power,
};
pub use machine_window::{
    MachineWindows, machine_operator_connection, register_machine_windows,
    subscribe_machine_windows, update_machine_windows,
};
pub use route::{
    ConstructionRouteError, ConstructionRouteSummary, ConstructionStepPreview, construction_route,
    construction_route_steps, construction_route_summary,
};
pub use tool_flame::{TOOL_FLAME_COMPONENT, ToolFlame, set_tool_lit, tool_lit, tool_ready};

#[derive(Clone, Debug, PartialEq)]
pub enum CraftingError {
    ModuleUnavailable,
    Unavailable,
    Interaction(InteractionReject),
    Action(DoAfterError),
    Interrupted(DoAfterInterruption),
    UnknownTransition,
    StaleSite,
    BusySite,
    Requirements,
    WrongTool,
    Stack(StackError),
    UnknownMaterial,
    InsufficientMaterials,
    MachineDisabled,
    UnknownRecipe,
    RecipeLocked,
    InvalidQuantity,
    QueueFull,
    UnknownOrder,
    WrongOrderOwner,
    Cancelled,
    DeadlineOverflow,
    IdExhausted,
    SpawnFailed(String),
    PlacementFailed,
}

impl fmt::Display for CraftingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for CraftingError {}

fn live<C: Component>(world: &World, entity: EntityUid) -> Option<&C> {
    if world.terminating_or_deleted(entity)
        || world.component_stage::<C>(entity)? >= ComponentLifeStage::Stopping
    {
        return None;
    }
    world.get::<C>(entity)
}

fn interaction(
    actor: EntityUid,
    target: EntityUid,
    held: Option<EntityUid>,
    range: f32,
) -> InteractionRequest {
    let kind = held.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
        used,
    });
    InteractionRequest {
        actor,
        target,
        kind,
        range,
    }
}

fn check_action(
    world: &mut World,
    request: InteractionRequest,
    stage: ActionStage,
) -> Result<(), CraftingError> {
    let controlled = controller(world, request.actor)?;
    check_reach(world, request).map_err(CraftingError::Interaction)?;
    check_actor_action(world, request.actor, ACTION_INTERACT, stage)
        .map_err(CraftingError::Interaction)?;
    if controller(world, request.actor)? != controlled {
        return Err(CraftingError::Unavailable);
    }
    check_reach(world, request).map_err(CraftingError::Interaction)
}

type Controller = Option<(NetUserId, ConnectionId)>;

fn controller(world: &World, actor: EntityUid) -> Result<Controller, CraftingError> {
    let Some(controlled) = live::<PlayerControlled>(world, actor) else {
        return Ok(None);
    };
    let players = world
        .resource::<Players>()
        .ok_or(CraftingError::Unavailable)?;
    let session = players
        .session(&controlled.user)
        .filter(|session| {
            session.status() == SessionStatus::InGame
                && players.user_of(actor) == Some(&controlled.user)
        })
        .ok_or(CraftingError::Unavailable)?;
    Ok(Some((controlled.user.clone(), session.connection())))
}

#[derive(Clone, Copy, PartialEq)]
struct Placement {
    parent: EntityUid,
    position: Vec2,
    rotation: f64,
    map: MapId,
    anchored: bool,
}

impl Placement {
    fn at(world: &World, entity: EntityUid) -> Option<Self> {
        let transform = live::<Transform>(world, entity)?;
        let parent = transform.parent()?;
        if transform.map_id() == MapId::NULLSPACE || world.terminating_or_deleted(parent) {
            return None;
        }
        Some(Self {
            parent,
            position: transform.local_position(),
            rotation: transform.local_rotation(),
            map: transform.map_id(),
            anchored: transform.anchored(),
        })
    }

    fn spawn(
        self,
        world: &mut World,
        prototype: &str,
        anchored: bool,
    ) -> Result<EntityUid, CraftingError> {
        let uid = world
            .spawn_prototype(prototype)
            .map_err(|error| CraftingError::SpawnFailed(error.to_string()))?;
        let placed = if world.has::<Transform>(uid) {
            set_parent_with(world, uid, self.parent, self.position, self.rotation)
        } else {
            place(world, uid, Some(self.parent), self.position, self.rotation)
        };
        if placed.is_err()
            || (anchored && anchor(world, uid).is_err())
            || world.terminating_or_deleted(uid)
        {
            world.delete(uid);
            return Err(CraftingError::PlacementFailed);
        }
        Ok(uid)
    }
}
