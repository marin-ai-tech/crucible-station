//! Explicit server bindings and post-commit delivery for cell combustion.

use std::collections::{BTreeMap, BTreeSet};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{Map, MapGrid, Transform};

use crate::fire_cooling::{DueCooling, PendingCooling, supply};
use crate::{CellKey, Environment, EnvironmentError, catalog, state};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FireScopeId {
    pub(super) cell: CellKey,
    generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FireTransition {
    Started { rule: String, batches: u64 },
    Ended,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FireRound {
    Standalone,
    Round(u32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FireCommitted {
    scope: FireScopeId,
    observer: EntityUid,
    round: FireRound,
    tick: Tick,
    transition: FireTransition,
}

impl FireCommitted {
    pub fn scope(&self) -> FireScopeId {
        self.scope
    }

    pub fn cell(&self) -> CellKey {
        self.scope.cell
    }

    pub fn observer(&self) -> EntityUid {
        self.observer
    }

    pub fn round(&self) -> Option<u32> {
        match self.round {
            FireRound::Standalone => None,
            FireRound::Round(round) => Some(round),
        }
    }

    pub fn tick(&self) -> Tick {
        self.tick
    }

    pub fn transition(&self) -> &FireTransition {
        &self.transition
    }

    /// Whether the event still belongs to the current successful step and scope.
    pub fn is_current(&self, world: &World) -> bool {
        world.current_tick() == self.tick
            && active_round(world) == Some(self.round)
            && owns_fire_observer(world, self.scope, self.observer)
            && world.resource::<Environment>().is_some_and(|environment| {
                environment
                    .last_balance
                    .as_ref()
                    .is_some_and(|balance| balance.tick == self.tick)
                    && environment.last_error.is_none()
            })
    }

    pub(super) fn publish(mut self, world: &mut World) {
        if self.is_current(world) {
            world.raise(self.observer, &mut self);
        }
    }
}

struct Binding {
    id: FireScopeId,
    igniter: EntityUid,
    observer: EntityUid,
    pending: Option<Tick>,
    spread: bool,
}

#[derive(Default)]
pub(super) struct FireState {
    bindings: BTreeMap<CellKey, Binding>,
    pub(super) burning: BTreeSet<CellKey>,
    pub(super) pending_cooling: BTreeMap<CellKey, PendingCooling>,
    generation: u64,
    round: Option<FireRound>,
}

impl FireState {
    fn sync_round(&mut self, round: Option<FireRound>) {
        if self.round != round {
            self.clear();
            self.round = round;
        }
    }

    pub(super) fn clear(&mut self) {
        self.bindings.clear();
        self.burning.clear();
        self.pending_cooling.clear();
    }

    pub(super) fn forget(&mut self, cell: CellKey) {
        self.bindings.remove(&cell);
        self.burning.remove(&cell);
        self.pending_cooling.remove(&cell);
    }

    pub(super) fn due(&mut self, world: &World, tick: Tick) -> BTreeSet<CellKey> {
        self.sync_round(active_round(world));
        self.bindings.retain(|_, binding| {
            !world.terminating_or_deleted(binding.igniter)
                && !world.terminating_or_deleted(binding.observer)
        });
        let mut due = BTreeSet::new();
        for (&cell, binding) in &mut self.bindings {
            if binding.pending.take_if(|pending| *pending <= tick) == Some(tick)
                && live_owner(world, cell, binding.igniter)
            {
                due.insert(cell);
            }
        }
        due
    }

    pub(super) fn due_cooling(&mut self, world: &World, tick: Tick) -> Vec<DueCooling> {
        let pending = std::mem::take(&mut self.pending_cooling);
        let mut due = Vec::new();
        for (cell, pending) in pending {
            if pending.tick > tick {
                self.pending_cooling.insert(cell, pending);
                continue;
            }
            let request = pending.request;
            if pending.tick == tick
                && self.burning.contains(&cell)
                && self.bindings.get(&cell).is_some_and(|binding| {
                    binding.id == request.scope && binding.observer == request.target
                })
                && live_owner(world, cell, request.target)
                && (pending.allowed)(world, request)
                && let Some(supply) = supply(world, request.suppressant)
            {
                due.push(DueCooling::from_supply(cell, request.suppressant, supply));
            }
        }
        due
    }

    pub(super) fn spread_cells(&self, world: &World) -> BTreeSet<CellKey> {
        self.bindings
            .iter()
            .filter(|(cell, binding)| {
                binding.spread
                    && live_owner(world, **cell, binding.igniter)
                    && live_owner(world, **cell, binding.observer)
            })
            .map(|(&cell, _)| cell)
            .collect()
    }

    pub(super) fn commit(
        &mut self,
        tick: Tick,
        transitions: Vec<(CellKey, FireTransition)>,
    ) -> Vec<FireCommitted> {
        let Some(round) = self.round else {
            return Vec::new();
        };
        let mut events = Vec::new();
        for (cell, transition) in transitions {
            match &transition {
                FireTransition::Started { .. } => {
                    self.burning.insert(cell);
                }
                FireTransition::Ended => {
                    self.burning.remove(&cell);
                }
            }
            if let Some(binding) = self.bindings.get(&cell) {
                events.push(FireCommitted {
                    scope: binding.id,
                    observer: binding.observer,
                    round,
                    tick,
                    transition,
                });
            }
        }
        events
    }
}

fn active_round(world: &World) -> Option<FireRound> {
    match world.resource::<CurrentRoundPhase>() {
        Some(phase) if phase.phase == RoundPhase::InRound => Some(FireRound::Round(phase.round)),
        Some(_) => None,
        None => Some(FireRound::Standalone),
    }
}

fn live_owner(world: &World, cell: CellKey, owner: EntityUid) -> bool {
    !world.terminating_or_deleted(owner)
        && !world.terminating_or_deleted(cell.grid)
        && world.has::<MapGrid>(cell.grid)
        && world.get::<Transform>(owner).is_some_and(|pose| {
            let local = pose.local_position();
            pose.anchored()
                && pose.grid_uid() == Some(cell.grid)
                && pose.parent() == Some(cell.grid)
                && local.x.is_finite()
                && local.y.is_finite()
                && MapGrid::tile_indices(local) == cell.indices
                && pose
                    .map_uid()
                    .and_then(|map| world.get::<Map>(map))
                    .is_some_and(|map| !map.paused())
        })
}

/// Bind one trusted igniter and one observer to an existing cell. No combustion starts here.
pub fn bind_fire_scope(
    world: &mut World,
    cell: CellKey,
    igniter: EntityUid,
    observer: EntityUid,
) -> Result<FireScopeId, EnvironmentError> {
    let round = active_round(world).ok_or(EnvironmentError::InvalidFireScope)?;
    if catalog(world)?.combustion.is_none()
        || !live_owner(world, cell, igniter)
        || !live_owner(world, cell, observer)
    {
        return Err(EnvironmentError::InvalidFireScope);
    }
    let environment = state(world)?;
    if !environment.cells.contains_key(&cell) {
        return Err(EnvironmentError::MissingCell);
    }
    let fire = &mut environment.fire;
    fire.sync_round(Some(round));
    if fire.bindings.contains_key(&cell) {
        return Err(EnvironmentError::InvalidFireScope);
    }
    fire.generation = fire
        .generation
        .checked_add(1)
        .ok_or(EnvironmentError::Overflow)?;
    let id = FireScopeId {
        cell,
        generation: fire.generation,
    };
    fire.bindings.insert(
        cell,
        Binding {
            id,
            igniter,
            observer,
            pending: None,
            spread: false,
        },
    );
    Ok(id)
}

/// Admit this owned cell to the opt-in same-grid spread graph.
pub fn enable_fire_spread(world: &mut World, id: FireScopeId, observer: EntityUid) -> bool {
    if !owns_fire_observer(world, id, observer) {
        return false;
    }
    state(world)
        .unwrap()
        .fire
        .bindings
        .get_mut(&id.cell)
        .unwrap()
        .spread = true;
    true
}

/// Check that the observer still owns this exact bound scope in the live round.
pub fn owns_fire_observer(world: &World, scope: FireScopeId, observer: EntityUid) -> bool {
    let Some(round) = active_round(world) else {
        return false;
    };
    live_owner(world, scope.cell, observer)
        && world.resource::<Environment>().is_some_and(|environment| {
            environment.fire.round == Some(round)
                && environment
                    .fire
                    .bindings
                    .get(&scope.cell)
                    .is_some_and(|binding| {
                        binding.id == scope
                            && binding.observer == observer
                            && !world.terminating_or_deleted(binding.igniter)
                    })
        })
}

/// Vacate a binding without changing the cell's already committed fire or mixture.
pub fn unbind_fire_scope(world: &mut World, id: FireScopeId) -> bool {
    let Ok(environment) = state(world) else {
        return false;
    };
    if !environment
        .fire
        .bindings
        .get(&id.cell)
        .is_some_and(|binding| binding.id == id)
    {
        return false;
    }
    environment.fire.bindings.remove(&id.cell);
    environment.fire.pending_cooling.remove(&id.cell);
    true
}

/// Queue one attempt for the next scheduled step from the binding's live igniter.
pub fn request_ignition(
    world: &mut World,
    id: FireScopeId,
    igniter: EntityUid,
) -> Result<(), EnvironmentError> {
    let round = active_round(world).ok_or(EnvironmentError::InvalidFireScope)?;
    if !live_owner(world, id.cell, igniter) {
        return Err(EnvironmentError::InvalidFireScope);
    }
    let next_tick = world
        .current_tick()
        .0
        .checked_add(1)
        .ok_or(EnvironmentError::Overflow)?;
    let environment = state(world)?;
    let fire = &mut environment.fire;
    if fire.round != Some(round) {
        return Err(EnvironmentError::InvalidFireScope);
    }
    let binding = fire
        .bindings
        .get_mut(&id.cell)
        .filter(|binding| binding.id == id && binding.igniter == igniter)
        .ok_or(EnvironmentError::InvalidFireScope)?;
    binding.pending = Some(environment.next_step.max(Tick(next_tick)));
    Ok(())
}

/// Read the last committed state in the cell's current round, including on a paused grid.
pub fn fire_is_burning(world: &World, cell: CellKey) -> bool {
    !world.terminating_or_deleted(cell.grid)
        && world.resource::<Environment>().is_some_and(|env| {
            env.fire.round == active_round(world) && env.fire.burning.contains(&cell)
        })
}

/// The current owner of an already burning cell, resolved by exact server grid and tile.
pub fn burning_fire_observer(world: &World, cell: CellKey) -> Option<(FireScopeId, EntityUid)> {
    let fire = &world.resource::<Environment>()?.fire;
    let binding = fire.bindings.get(&cell)?;
    (fire.burning.contains(&cell) && owns_fire_observer(world, binding.id, binding.observer))
        .then_some((binding.id, binding.observer))
}
