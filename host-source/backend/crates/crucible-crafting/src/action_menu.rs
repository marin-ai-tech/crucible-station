//! Opt-in, server-side context action for one catalog construction transition.
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentData, FieldError};
use crucible_interaction::{
    ACTION_CONTEXT, ActionStage, ContextAction, ContextActionsRequested, ContextRequest,
    LocalizedMessage, check_actor_action, send_feedback,
};
use crucible_items::{Stack, equipped_item, inventory_slots};

use crate::construction::can_begin;
use crate::{ConstructionRequest, begin_construction, definitions::component_error};

pub const CONSTRUCTION_ACTION_ID: &str = "construction-begin";

/// Explicitly opts a site into one context action; existing sites remain unchanged.
pub struct ConstructionActionMenu {
    transition: String,
}
impl Component for ConstructionActionMenu {}
impl ConstructionActionMenu {
    pub(crate) fn from_prototype(data: &ComponentData<'_>) -> Result<Self, FieldError> {
        let transition = data
            .string("transition")?
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| component_error(data, "transition", "transition ID required".into()))?;
        Ok(Self { transition })
    }
    pub(crate) fn transition(&self) -> &str {
        &self.transition
    }
}

pub(crate) struct ConstructionActionSystem;
impl System for ConstructionActionSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<ConstructionActionMenu, ContextActionsRequested, _>(|_, _, event| {
            event.offer(
                ContextAction {
                    id: CONSTRUCTION_ACTION_ID.into(),
                    label: LocalizedMessage::new("Begin construction"),
                },
                available,
                perform,
            );
        });
    }
}

fn owned_stacks(world: &World, actor: EntityUid) -> Vec<EntityUid> {
    inventory_slots(world, actor)
        .filter_map(|slot| equipped_item(world, actor, slot))
        .filter(|item| world.has::<Stack>(*item))
        .collect()
}

fn available(world: &World, request: ContextRequest) -> bool {
    let Some(menu) = world.get::<ConstructionActionMenu>(request.target) else {
        return false;
    };
    let sources = owned_stacks(world, request.actor);
    can_begin(
        world,
        &ConstructionRequest {
            actor: request.actor,
            site: request.target,
            transition: &menu.transition,
            sources: &sources,
        },
    )
}

fn perform(world: &mut World, request: ContextRequest) {
    if check_actor_action(world, request.actor, ACTION_CONTEXT, ActionStage::Start).is_err() {
        send_feedback(
            world,
            request.actor,
            LocalizedMessage::new("interaction-action-unavailable"),
        );
        return;
    }
    let Some(transition) = world
        .get::<ConstructionActionMenu>(request.target)
        .map(|menu| menu.transition.clone())
    else {
        return;
    };
    let sources = owned_stacks(world, request.actor);
    if begin_construction(
        world,
        ConstructionRequest {
            actor: request.actor,
            site: request.target,
            transition: &transition,
            sources: &sources,
        },
    )
    .is_err()
    {
        send_feedback(
            world,
            request.actor,
            LocalizedMessage::new("construction-interrupted"),
        );
    }
}
