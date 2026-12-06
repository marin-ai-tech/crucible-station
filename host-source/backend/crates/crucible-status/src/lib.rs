//! Temporary statuses and active actions granted to an owner.

mod actions;
mod definitions;
mod statuses;

use std::sync::Arc;

use crucible_ecs::{EntityUid, World};
use crucible_ext::SpawnExt;

pub use actions::{
    ACTION_CONSCIOUSNESS, ACTIONS_COMPONENT, ACTIVE_ACTION_COMPONENT, ActionChecks, ActionCooldown,
    ActionError, ActionPerformed, ActionTarget, ActionTargetKind, Actions, ActiveAction,
    grant_action, perform_action, revoke_action,
};
pub use definitions::{ACTION_DEFINITION_KIND, MODULE_ID, STATUS_DEFINITION_KIND, StatusModule};
pub use statuses::{
    ACTIVE_STATUS_COMPONENT, ACTIVE_STATUSES_COMPONENT, ActiveStatus, ActiveStatuses, StatusChange,
    StatusChanged, StatusError, apply_status, remove_status,
};

/// The name of the neutral incoming intent to execute an active action.
pub const PERFORM_ACTION_EVENT: &str = "perform-action";

pub(crate) fn spawn_instance(
    world: &mut World,
    entity_prototype: Option<&Arc<str>>,
) -> Result<EntityUid, String> {
    match entity_prototype {
        Some(prototype) => world
            .spawn_prototype(prototype)
            .map_err(|error| error.to_string()),
        None => Ok(world.spawn()),
    }
}
