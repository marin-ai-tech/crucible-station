use std::collections::BTreeMap;
use std::sync::Arc;

use crucible_ecs::{
    Component, ComponentLifeStage, ComponentRemove, EntityUid, System, SystemInit, Tick, World,
};
use crucible_effects::ApplyOutcome;
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, InteractionKind, InteractionReject, InteractionRequest,
    check_actor_action, check_reach,
};

use crate::definitions::{ActionDefinition, Definitions};
use crate::spawn_instance;

pub const ACTIONS_COMPONENT: &str = "Actions";
pub const ACTIVE_ACTION_COMPONENT: &str = "ActiveAction";
pub const ACTION_CONSCIOUSNESS: &str = "consciousness";

/// The list of action grants available to an actor.
#[derive(Default)]
pub struct Actions(BTreeMap<Arc<str>, EntityUid>);

impl Component for Actions {}

impl Actions {
    pub fn iter(&self) -> impl Iterator<Item = EntityUid> + '_ {
        self.0.values().copied()
    }
}

/// One grant instance. Granting again after a revocation creates a new entity.
pub struct ActiveAction {
    definition: Arc<ActionDefinition>,
    owner: EntityUid,
    cooldown: Option<ActionCooldown>,
    executing: bool,
}

impl Component for ActiveAction {}

impl ActiveAction {
    pub fn owner(&self) -> EntityUid {
        self.owner
    }

    pub fn definition_id(&self) -> &str {
        &self.definition.shape.id
    }

    pub fn target_kind(&self) -> ActionTargetKind {
        match self.definition.shape.target {
            TargetRule::Instant => ActionTargetKind::Instant,
            TargetRule::Entity { .. } => ActionTargetKind::Entity,
        }
    }

    pub fn checks(&self) -> ActionChecks {
        self.definition.shape.checks
    }

    pub fn client_exclusive(&self) -> bool {
        self.definition.shape.client_exclusive
    }

    pub fn cooldown(&self) -> Option<ActionCooldown> {
        self.cooldown
    }

    pub fn cooldown_ticks(&self) -> u32 {
        self.definition.shape.cooldown_ticks
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionChecks {
    pub consciousness: bool,
    pub can_interact: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionCooldown {
    pub start: Tick,
    pub end: Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionTargetKind {
    Instant,
    Entity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionTarget {
    Instant,
    Entity(EntityUid),
}

#[derive(Clone, Copy)]
pub(crate) enum TargetRule {
    Instant,
    Entity { range: f32 },
}

/// A notification directed at the actor about a completed action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionPerformed {
    pub actor: EntityUid,
    pub action: EntityUid,
    pub target: ActionTarget,
    pub tick: Tick,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ActionError {
    ModuleUnavailable,
    UnknownDefinition,
    OwnerUnavailable,
    UnavailableAction,
    NotOwner,
    ClientExclusive,
    AlreadyExecuting,
    CoolingDown,
    DeadlineOverflow,
    WrongTargetKind,
    Rejected(InteractionReject),
    ConditionNotMet,
    /// The target disappeared while the block was being applied. Effects already executed are kept.
    EffectInterrupted,
    Spawn(String),
}

/// Grants an action. Repeating the grant of an active definition keeps the instance and its deadline.
pub fn grant_action(
    world: &mut World,
    owner: EntityUid,
    prototype: &str,
) -> Result<EntityUid, ActionError> {
    if !owner_available(world, owner) {
        return Err(ActionError::OwnerUnavailable);
    }
    if let Some(action) = granted(world, owner, prototype) {
        return Ok(action);
    }
    let definition = world
        .resource::<Definitions>()
        .ok_or(ActionError::ModuleUnavailable)?
        .actions
        .get(prototype)
        .cloned()
        .ok_or(ActionError::UnknownDefinition)?;
    let action = spawn_instance(world, definition.shape.entity_prototype.as_ref())
        .map_err(ActionError::Spawn)?;
    if !owner_available(world, owner) || world.terminating_or_deleted(action) {
        world.delete(action);
        return Err(ActionError::OwnerUnavailable);
    }
    if !world.has::<Actions>(owner)
        && let Err(error) = world.add_component(owner, Actions::default())
    {
        world.delete(action);
        return Err(ActionError::Spawn(error.to_string()));
    }
    if let Some(existing) = granted(world, owner, prototype) {
        world.delete(action);
        return Ok(existing);
    }
    if let Err(error) = world.add_component(
        action,
        ActiveAction {
            definition: definition.clone(),
            owner,
            cooldown: None,
            executing: false,
        },
    ) {
        world.delete(action);
        return Err(ActionError::Spawn(error.to_string()));
    }
    let Some(actions) = world.get_mut::<Actions>(owner) else {
        world.delete(action);
        return Err(ActionError::OwnerUnavailable);
    };
    actions.0.insert(definition.shape.id.clone(), action);
    world.dirty::<Actions>(owner);
    Ok(action)
}

/// Revokes a specific grant immediately. Its entity is removed when the tick ends.
pub fn revoke_action(world: &mut World, action: EntityUid) -> bool {
    let Some(state) = world.get::<ActiveAction>(action) else {
        return false;
    };
    let (owner, definition) = (state.owner, state.definition.shape.id.clone());
    world.queue_delete(action);
    let Some(actions) = world.get_mut::<Actions>(owner) else {
        return false;
    };
    if actions.0.get(&definition) != Some(&action) {
        return false;
    }
    actions.0.remove(&definition);
    world.dirty::<Actions>(owner);
    true
}

/// Executes an action from a session whose actor has already been set by the caller.
pub fn perform_action(
    world: &mut World,
    actor: EntityUid,
    action: EntityUid,
    target: ActionTarget,
) -> Result<(), ActionError> {
    let current = owned_action(world, actor, action)?;
    if current.client_exclusive() {
        return Err(ActionError::ClientExclusive);
    }
    let now = world.current_tick();
    if current.executing {
        return Err(ActionError::AlreadyExecuting);
    }
    if current.cooldown.is_some_and(|cooldown| now < cooldown.end) {
        return Err(ActionError::CoolingDown);
    }
    let definition = current.definition.clone();
    let end = now
        .0
        .checked_add(definition.shape.cooldown_ticks)
        .map(Tick)
        .ok_or(ActionError::DeadlineOverflow)?;
    world
        .get_mut::<ActiveAction>(action)
        .expect("the grant is verified")
        .executing = true;
    let result = execute(
        world,
        actor,
        action,
        target,
        &definition,
        ActionCooldown { start: now, end },
    );
    if let Some(current) = world.get_mut::<ActiveAction>(action) {
        current.executing = false;
    }
    result
}

fn execute(
    world: &mut World,
    actor: EntityUid,
    action: EntityUid,
    target: ActionTarget,
    definition: &ActionDefinition,
    cooldown: ActionCooldown,
) -> Result<(), ActionError> {
    let checks = definition.shape.checks;
    if checks.consciousness {
        check_actor_action(world, actor, ACTION_CONSCIOUSNESS, ActionStage::Start)
            .map_err(ActionError::Rejected)?;
    }
    if checks.can_interact {
        check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start)
            .map_err(ActionError::Rejected)?;
    }
    owned_action(world, actor, action)?;
    let affected = match (definition.shape.target, target) {
        (TargetRule::Instant, ActionTarget::Instant) => actor,
        (TargetRule::Entity { range }, ActionTarget::Entity(target)) => {
            check_reach(
                world,
                InteractionRequest {
                    actor,
                    target,
                    range,
                    kind: InteractionKind::Hand,
                },
            )
            .map_err(ActionError::Rejected)?;
            target
        }
        _ => return Err(ActionError::WrongTargetKind),
    };
    let effect = definition
        .effect
        .as_ref()
        .ok_or(ActionError::ClientExclusive)?;
    let outcome = effect.apply(world, affected);
    if outcome == ApplyOutcome::ConditionNotMet {
        return Err(ActionError::ConditionNotMet);
    }

    // The target was available before the call. If one of the effects removed it,
    // execution has already begun and the executed effects must not be repeated.
    if !world.terminating_or_deleted(action)
        && let Some(current) = world.get_mut::<ActiveAction>(action)
    {
        current.cooldown = Some(cooldown);
        world.dirty::<ActiveAction>(action);
    }
    if outcome == ApplyOutcome::TargetUnavailable {
        return Err(ActionError::EffectInterrupted);
    }
    world.raise(
        actor,
        &mut ActionPerformed {
            actor,
            action,
            target,
            tick: cooldown.start,
        },
    );
    Ok(())
}

fn owned_action(
    world: &World,
    actor: EntityUid,
    action: EntityUid,
) -> Result<&ActiveAction, ActionError> {
    if !owner_available(world, actor) {
        return Err(ActionError::OwnerUnavailable);
    }
    let current = world
        .get::<ActiveAction>(action)
        .filter(|_| !world.terminating_or_deleted(action))
        .ok_or(ActionError::UnavailableAction)?;
    if current.owner != actor {
        return Err(ActionError::NotOwner);
    }
    if granted(world, actor, current.definition_id()) != Some(action) {
        return Err(ActionError::UnavailableAction);
    }
    Ok(current)
}

fn owner_available(world: &World, owner: EntityUid) -> bool {
    !world.terminating_or_deleted(owner)
        && world
            .component_stage::<Actions>(owner)
            .is_none_or(|stage| stage < ComponentLifeStage::Stopping)
}

fn granted(world: &World, owner: EntityUid, definition: &str) -> Option<EntityUid> {
    let action = world.get::<Actions>(owner)?.0.get(definition).copied()?;
    (!world.terminating_or_deleted(action)).then_some(action)
}

pub(crate) struct ActionSystem;

impl System for ActionSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Actions, ComponentRemove, _>(|world, owner, _| {
            let actions: Vec<_> = world
                .get::<Actions>(owner)
                .into_iter()
                .flat_map(Actions::iter)
                .collect();
            for action in actions {
                revoke_action(world, action);
            }
        });
        init.subscribe::<ActiveAction, ComponentRemove, _>(|world, action, _| {
            revoke_action(world, action);
        });
    }
}
