//! Access rules and authoritative opening state.

pub mod access_admin;
mod credential_input;
mod door;
mod door_service;
mod powered_door;
mod prototypes;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{CoreModule, Prototypes, RegisterContext};
use crucible_items::{equipped_item, inventory_contents};
use crucible_proto::PrototypeSet;
use crucible_replication::ReplicationState;

pub use credential_input::subscribe_credential_slot;
pub use door::{
    AccessDoor, DOOR_COMPONENT, DoorAttempt, DoorIntent, DoorLockChanged, DoorReject,
    DoorStateChanged, DoorTransition, bind_door_transition_participant, close_door_from_rule,
    open_door_from_rule, request_door, set_door_locked, unbind_door_transition_participant,
};
pub use door_service::{
    DoorService, DoorServiceAction, UNLIT_WELDER_FEEDBACK, door_service_action,
    door_service_allowed, door_service_tool_ready, door_welded, finish_door_service,
    open_powered_door_from_rule, register_door_service,
};
pub use powered_door::{
    POWERED_DOOR_USE_RANGE, PoweredDoor, PoweredDoorObservation, apply_door_power,
    observe_powered_door, observed_powered_door, record_powered_transition, register_powered_door,
    register_powered_door_replication, subscribe_powered_door_inputs,
    subscribe_powered_door_limits, toggle_powered_door, update_powered_doors,
};

pub const MODULE_ID: &str = "access";
pub const ACCESS_TAG_KIND: &str = "accessTag";
pub const ACCESS_GROUP_KIND: &str = "accessGroup";
pub const ACCESS_PROFILE_KIND: &str = "accessRuleProfile";

pub struct AccessModule;

impl CoreModule for AccessModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["interaction", "replication"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        prototypes::register(ctx);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        prototypes::validate(set)
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let state = world
            .resource::<ReplicationState>()
            .ok_or_else(|| "the replication model is not loaded".to_owned())?;
        state
            .lock()
            .components_mut()
            .register::<AccessDoor>(world.registry(), door::door_state)
            .map_err(|error| error.to_string())
    }

    fn reloaded(&self, _world: &mut World) -> Result<(), String> {
        // Replication keeps the registry when prototypes are reloaded.
        Ok(())
    }
}

/// Access identifiers on a carrier.
pub struct AccessCredential {
    tags: BTreeSet<String>,
    identity: u64,
    revision: u64,
}

static NEXT_CREDENTIAL_ID: AtomicU64 = AtomicU64::new(1);

impl AccessCredential {
    pub fn new(tags: impl IntoIterator<Item = String>) -> Self {
        Self {
            tags: tags.into_iter().collect(),
            identity: NEXT_CREDENTIAL_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("credential identity exhausted"),
            revision: 0,
        }
    }

    pub fn tags(&self) -> &BTreeSet<String> {
        &self.tags
    }

    /// Revoking access takes effect on the next check.
    pub fn revoke(&mut self, tag: &str) -> bool {
        if !self.tags.contains(tag) {
            return false;
        }
        self.revision = self
            .revision
            .checked_add(1)
            .expect("credential revision exhausted");
        self.tags.remove(tag)
    }

    /// Changes on replacement even when an identical component is reinserted.
    pub fn identity(&self) -> u64 {
        self.identity
    }
    /// Changes on each effective edit, including an edit that returns to old tags.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn replace_tags(&mut self, tags: BTreeSet<String>) -> bool {
        if self.tags == tags {
            return false;
        }
        self.revision = self
            .revision
            .checked_add(1)
            .expect("credential revision exhausted");
        self.tags = tags;
        true
    }
}

impl Component for AccessCredential {}

/// Each set is an alternative whose conditions must all be met.
pub struct AccessReader {
    alternatives: Vec<BTreeSet<String>>,
    slots: Vec<String>,
    identity: u64,
    revision: u64,
}

static NEXT_READER_ID: AtomicU64 = AtomicU64::new(1);

impl AccessReader {
    pub fn new(alternatives: Vec<BTreeSet<String>>, slots: Vec<String>) -> Self {
        Self {
            alternatives,
            slots,
            identity: NEXT_READER_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("reader identity exhausted"),
            revision: 0,
        }
    }

    /// Tag sets, each of which opens the reader on its own.
    pub fn alternatives(&self) -> &[BTreeSet<String>] {
        &self.alternatives
    }

    pub fn identity(&self) -> u64 {
        self.identity
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl Component for AccessReader {}

/// Returns the complete validated alternatives in the current prototype set.
pub fn access_profile(world: &World, id: &str) -> Option<Vec<BTreeSet<String>>> {
    let prototypes = world.resource::<Prototypes>()?;
    let profile = prototypes.set.instantiable(ACCESS_PROFILE_KIND, id).ok()?;
    prototypes::profile_rules(&prototypes.set, profile).ok()
}

/// Applies a validated profile only to the same reader component and revision.
pub fn apply_access_profile(
    world: &mut World,
    target: EntityUid,
    id: &str,
    identity: u64,
    revision: u64,
) -> bool {
    if world.terminating_or_deleted(target) {
        return false;
    }
    let Some(alternatives) = access_profile(world, id) else {
        return false;
    };
    let Some(reader) = world.get_mut::<AccessReader>(target) else {
        return false;
    };
    if reader.identity != identity
        || reader.revision != revision
        || reader.alternatives == alternatives
    {
        return false;
    }
    reader.revision = reader
        .revision
        .checked_add(1)
        .expect("reader revision exhausted");
    reader.alternatives = alternatives;
    world.dirty::<AccessReader>(target);
    true
}

/// Additional permissions from trusted server mechanics on the actor.
pub struct ExtraAccessRequested {
    reader: EntityUid,
    tags: BTreeSet<String>,
}

impl ExtraAccessRequested {
    pub fn reader(&self) -> EntityUid {
        self.reader
    }

    pub fn grant(&mut self, tag: impl Into<String>) {
        self.tags.insert(tag.into());
    }
}

/// Re-reads the configured slots and permissions on every check.
pub fn check_access(world: &mut World, actor: EntityUid, reader: EntityUid) -> bool {
    if world.terminating_or_deleted(actor)
        || world.terminating_or_deleted(reader)
        || !world.has::<AccessReader>(reader)
    {
        return false;
    }
    let mut access = ExtraAccessRequested {
        reader,
        tags: BTreeSet::new(),
    };
    world.raise(actor, &mut access);
    access_with_tags(world, actor, reader, access.tags)
}

/// Read a configured reader and currently worn credentials without raising an
/// access event. Automated commits can revalidate these inputs synchronously.
pub fn check_worn_access(world: &World, actor: EntityUid, reader: EntityUid) -> bool {
    access_with_tags(world, actor, reader, BTreeSet::new())
}

fn access_with_tags(
    world: &World,
    actor: EntityUid,
    reader: EntityUid,
    mut tags: BTreeSet<String>,
) -> bool {
    if world.terminating_or_deleted(actor) || world.terminating_or_deleted(reader) {
        return false;
    }
    let Some(reader) = world.get::<AccessReader>(reader) else {
        return false;
    };
    let mut read = |item| {
        if let Some(credential) = world.get::<AccessCredential>(item) {
            tags.extend(credential.tags.iter().cloned());
        }
    };
    match reader.slots.as_slice() {
        [] => {}
        [slot] => {
            if let Some(item) = equipped_item(world, actor, slot) {
                read(item);
            }
        }
        allowed => {
            for (slot, item) in inventory_contents(world, actor) {
                if let Some(item) = item
                    && allowed.iter().any(|name| name == slot)
                {
                    read(item);
                }
            }
        }
    }
    reader.alternatives.iter().any(|rule| rule.is_subset(&tags))
}

#[cfg(test)]
mod credential_revision_tests {
    use super::AccessCredential;

    #[test]
    fn edit_and_replacement_do_not_reuse_a_version() {
        let mut card = AccessCredential::new(["Common".to_owned()]);
        let initial = (card.identity(), card.revision());
        assert!(card.revoke("Common"));
        assert!(card.replace_tags(["Common".to_owned()].into_iter().collect()));
        assert_ne!((card.identity(), card.revision()), initial);
        assert_ne!(
            (AccessCredential::new(["Common".to_owned()]).identity(), 0),
            initial
        );
    }
}
