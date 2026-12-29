//! Finite suppression requested by a trusted gameplay system and debited at commit.

use crucible_ecs::{Component, EntityUid, Tick, World};

use crate::{
    CellKey, Environment, EnvironmentError, FireScopeId, fire_is_burning, owns_fire_observer, state,
};

/// Server-side supply of authored game suppressant. One use withdraws bounded heat.
pub struct FireSuppressant {
    remaining: u32,
    capacity: u32,
    heat_limit: u64,
    minimum_temperature: f64,
}

impl Component for FireSuppressant {}

impl FireSuppressant {
    pub fn new(uses: u32, heat_limit: u64, minimum_temperature: f64) -> Option<Self> {
        (uses > 0 && heat_limit > 0 && minimum_temperature.is_finite() && minimum_temperature > 0.)
            .then_some(Self {
                remaining: uses,
                capacity: uses,
                heat_limit,
                minimum_temperature,
            })
    }

    pub fn remaining_uses(&self) -> u32 {
        self.remaining
    }

    /// The uses it was authored with.
    pub fn capacity(&self) -> u32 {
        self.capacity
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct FireCooling {
    pub scope: FireScopeId,
    pub target: EntityUid,
    pub actor: EntityUid,
    pub suppressant: EntityUid,
}

pub(super) struct PendingCooling {
    pub(super) request: FireCooling,
    pub(super) tick: Tick,
    pub(super) allowed: fn(&World, FireCooling) -> bool,
}

#[derive(Clone, Copy)]
pub(super) struct DueCooling {
    pub(super) cell: CellKey,
    pub(super) suppressant: EntityUid,
    pub(super) heat_limit: u64,
    pub(super) minimum_temperature: f64,
}

/// Queue one discharge for the next environment step. The gameplay guard is
/// rechecked before solving and may only read world state other than Environment.
pub fn queue_fire_cooling(
    world: &mut World,
    request: FireCooling,
    allowed: fn(&World, FireCooling) -> bool,
) -> Result<(), EnvironmentError> {
    if !owns_fire_observer(world, request.scope, request.target)
        || !allowed(world, request)
        || supply(world, request.suppressant).is_none()
    {
        return Err(EnvironmentError::InvalidFireScope);
    }
    let next_tick = world
        .current_tick()
        .0
        .checked_add(1)
        .ok_or(EnvironmentError::Overflow)?;
    let environment = state(world)?;
    let cell = request.scope.cell;
    let fire = &mut environment.fire;
    if !fire.burning.contains(&cell)
        || fire.pending_cooling.contains_key(&cell)
        || fire
            .pending_cooling
            .values()
            .any(|pending| pending.request.suppressant == request.suppressant)
    {
        return Err(EnvironmentError::InvalidFireScope);
    }
    fire.pending_cooling.insert(
        cell,
        PendingCooling {
            request,
            tick: environment.next_step.max(Tick(next_tick)),
            allowed,
        },
    );
    Ok(())
}

/// Debit one ordinary discharge onto a floor cell without applying a cooling effect.
/// Gameplay must check the actor, aim and custody before calling this.
pub fn spend_dry_fire_discharge(world: &mut World, cell: CellKey, suppressant: EntityUid) -> bool {
    if world.terminating_or_deleted(cell.grid)
        || fire_is_burning(world, cell)
        || supply(world, suppressant).is_none()
        || world.resource::<Environment>().is_none_or(|environment| {
            environment
                .fire
                .pending_cooling
                .values()
                .any(|pending| pending.request.suppressant == suppressant)
        })
    {
        return false;
    }
    debit(world, suppressant);
    true
}

pub(super) fn supply(world: &World, entity: EntityUid) -> Option<&FireSuppressant> {
    if world.terminating_or_deleted(entity) {
        return None;
    }
    world
        .get::<FireSuppressant>(entity)
        .filter(|supply| supply.remaining > 0)
}

impl DueCooling {
    pub(super) fn from_supply(
        cell: CellKey,
        suppressant: EntityUid,
        supply: &FireSuppressant,
    ) -> Self {
        Self {
            cell,
            suppressant,
            heat_limit: supply.heat_limit,
            minimum_temperature: supply.minimum_temperature,
        }
    }

    // The environment step has exclusive world access and emitted no events yet.
    pub(super) fn debit(self, world: &mut World) {
        debit(world, self.suppressant);
    }
}

fn debit(world: &mut World, suppressant: EntityUid) {
    let supply = world
        .get_mut::<FireSuppressant>(suppressant)
        .expect("prepared suppressant");
    supply.remaining -= 1;
    world.dirty::<FireSuppressant>(suppressant);
}
