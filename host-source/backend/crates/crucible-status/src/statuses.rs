use std::collections::BTreeMap;
use std::sync::Arc;

use crucible_ecs::{
    Cancellable, Component, ComponentLifeStage, ComponentRemove, EntityUid, System, SystemInit,
    Tick, World,
};
use crucible_interaction::ActionEligibility;
use crucible_loop::{TimerId, Timers};

use crate::definitions::{Definitions, StatusDefinition};
use crate::spawn_instance;

pub const ACTIVE_STATUSES_COMPONENT: &str = "ActiveStatuses";
pub const ACTIVE_STATUS_COMPONENT: &str = "ActiveStatus";

/// The status container of one target. One entity per status definition.
#[derive(Default)]
pub struct ActiveStatuses(BTreeMap<Arc<str>, EntityUid>);

impl Component for ActiveStatuses {}

impl ActiveStatuses {
    pub fn iter(&self) -> impl Iterator<Item = EntityUid> + '_ {
        self.0.values().copied()
    }
}

/// An active status instance. The effect interval includes the start and excludes the end.
pub struct ActiveStatus {
    definition: Arc<StatusDefinition>,
    owner: EntityUid,
    started_at: Tick,
    refreshed_at: Tick,
    ends_at: Tick,
    stacks: u32,
    timer: Option<TimerId>,
}

impl Component for ActiveStatus {}

impl ActiveStatus {
    pub fn owner(&self) -> EntityUid {
        self.owner
    }

    pub fn definition_id(&self) -> &str {
        &self.definition.id
    }

    pub fn started_at(&self) -> Tick {
        self.started_at
    }

    pub fn refreshed_at(&self) -> Tick {
        self.refreshed_at
    }

    pub fn ends_at(&self) -> Tick {
        self.ends_at
    }

    pub fn stacks(&self) -> u32 {
        self.stacks
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusChange {
    Applied,
    Refreshed,
    Removed,
    Expired,
}

/// A notification directed at the owner after the container is updated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusChanged {
    pub status: EntityUid,
    pub kind: StatusChange,
    pub tick: Tick,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StatusError {
    ModuleUnavailable,
    UnknownDefinition,
    OwnerUnavailable,
    InstanceChanged,
    DeadlineOverflow,
    Spawn(String),
}

/// Applies a status or refreshes the active entity of the same definition.
pub fn apply_status(
    world: &mut World,
    owner: EntityUid,
    prototype: &str,
) -> Result<EntityUid, StatusError> {
    if !owner_available(world, owner) {
        return Err(StatusError::OwnerUnavailable);
    }
    if world.resource::<Timers>().is_none() {
        return Err(StatusError::ModuleUnavailable);
    }
    let now = world.current_tick();
    let previous = world
        .get::<ActiveStatuses>(owner)
        .and_then(|statuses| statuses.0.get(prototype))
        .copied();
    if let Some(status) = previous
        && let Some(state) = active_status(world, status, now)
    {
        let base = if state.definition.extend {
            state.ends_at
        } else {
            now
        };
        let ends_at = deadline(base, state.definition.duration_ticks)?;
        let stacks = state
            .stacks
            .saturating_add(1)
            .min(state.definition.max_stacks);
        if state.ends_at != ends_at || state.stacks != stacks || state.refreshed_at != now {
            set_duration(world, status, now, ends_at, stacks);
            world.dirty::<ActiveStatuses>(owner);
            notify(world, owner, status, StatusChange::Refreshed);
        }
        return Ok(status);
    }

    let definition = world
        .resource::<Definitions>()
        .ok_or(StatusError::ModuleUnavailable)?
        .statuses
        .get(prototype)
        .cloned()
        .ok_or(StatusError::UnknownDefinition)?;
    let ends_at = deadline(now, definition.duration_ticks)?;
    let status =
        spawn_instance(world, definition.entity_prototype.as_ref()).map_err(StatusError::Spawn)?;
    if !owner_available(world, owner) || world.terminating_or_deleted(status) {
        world.delete(status);
        return Err(StatusError::OwnerUnavailable);
    }
    if !world.has::<ActiveStatuses>(owner)
        && let Err(error) = world.add_component(owner, ActiveStatuses::default())
    {
        world.delete(status);
        return Err(StatusError::Spawn(error.to_string()));
    }
    if let Err(error) = world.add_component(
        status,
        ActiveStatus {
            definition: definition.clone(),
            owner,
            started_at: now,
            refreshed_at: now,
            ends_at,
            stacks: 1,
            timer: None,
        },
    ) {
        world.delete(status);
        return Err(StatusError::Spawn(error.to_string()));
    }
    let Some(statuses) = world.get_mut::<ActiveStatuses>(owner) else {
        world.delete(status);
        return Err(StatusError::OwnerUnavailable);
    };
    if statuses.0.get(prototype).copied() != previous {
        world.delete(status);
        return Err(StatusError::InstanceChanged);
    }
    statuses.0.insert(definition.id.clone(), status);
    world.dirty::<ActiveStatuses>(owner);
    if let Some(previous) = previous {
        // The old entity is already excluded from the container. Cancel its timer.
        remove(world, previous, StatusChange::Expired);
    }
    set_duration(world, status, now, ends_at, 1);
    notify(world, owner, status, StatusChange::Applied);
    Ok(status)
}

/// Removes an instance if it still belongs to the owner.
pub fn remove_status(world: &mut World, status: EntityUid) -> bool {
    remove(world, status, StatusChange::Removed)
}

fn deadline(base: Tick, duration: u32) -> Result<Tick, StatusError> {
    base.0
        .checked_add(duration)
        .map(Tick)
        .ok_or(StatusError::DeadlineOverflow)
}

fn owner_available(world: &World, owner: EntityUid) -> bool {
    !world.terminating_or_deleted(owner)
        && world
            .component_stage::<ActiveStatuses>(owner)
            .is_none_or(|stage| stage < ComponentLifeStage::Stopping)
}

fn active_status(world: &World, status: EntityUid, now: Tick) -> Option<&ActiveStatus> {
    world
        .get::<ActiveStatus>(status)
        .filter(|state| now < state.ends_at && !world.terminating_or_deleted(status))
}

fn set_duration(world: &mut World, status: EntityUid, now: Tick, ends_at: Tick, stacks: u32) {
    let Some(state) = world.get::<ActiveStatus>(status) else {
        return;
    };
    let previous = state.timer;
    let Some(timers) = world.resource_mut::<Timers>() else {
        return;
    };
    if let Some(timer) = previous {
        timers.cancel(timer);
    }
    let timer = timers.schedule_at(ends_at, move |world| {
        if world
            .get::<ActiveStatus>(status)
            .is_some_and(|state| state.ends_at == ends_at && world.current_tick() >= ends_at)
        {
            remove(world, status, StatusChange::Expired);
        }
    });
    if let Some(state) = world.get_mut::<ActiveStatus>(status) {
        state.refreshed_at = now;
        state.ends_at = ends_at;
        state.stacks = stacks;
        state.timer = Some(timer);
        world.dirty::<ActiveStatus>(status);
    }
}

fn remove(world: &mut World, status: EntityUid, kind: StatusChange) -> bool {
    let Some(state) = world.get::<ActiveStatus>(status) else {
        return false;
    };
    let (owner, definition, timer) = (state.owner, state.definition.id.clone(), state.timer);
    if let Some(timer) = timer
        && let Some(timers) = world.resource_mut::<Timers>()
    {
        timers.cancel(timer);
    }
    world.queue_delete(status);
    let Some(statuses) = world.get_mut::<ActiveStatuses>(owner) else {
        return false;
    };
    if statuses.0.get(&definition) != Some(&status) {
        return false;
    }
    statuses.0.remove(&definition);
    world.dirty::<ActiveStatuses>(owner);
    notify(world, owner, status, kind);
    true
}

fn notify(world: &mut World, owner: EntityUid, status: EntityUid, kind: StatusChange) {
    if !world.terminating_or_deleted(owner) {
        let tick = world.current_tick();
        world.raise(owner, &mut StatusChanged { status, kind, tick });
    }
}

pub(crate) struct StatusSystem;

impl System for StatusSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<ActiveStatuses, ActionEligibility, _>(|world, owner, attempt| {
            let now = world.current_tick();
            if world.get::<ActiveStatuses>(owner).is_some_and(|statuses| {
                statuses.iter().any(|status| {
                    active_status(world, status, now).is_some_and(|state| {
                        state.definition.blocked_actions.contains(attempt.action())
                    })
                })
            }) {
                attempt.cancel();
            }
        });
        init.subscribe::<ActiveStatuses, ComponentRemove, _>(|world, owner, _| {
            let statuses: Vec<_> = world
                .get::<ActiveStatuses>(owner)
                .into_iter()
                .flat_map(ActiveStatuses::iter)
                .collect();
            for status in statuses {
                remove_status(world, status);
            }
        });
        init.subscribe::<ActiveStatus, ComponentRemove, _>(|world, status, _| {
            remove_status(world, status);
        });
    }
}
