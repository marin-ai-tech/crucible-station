//! One-cell, one-substance observations owned by an opt-in anchored device.

use std::{fmt, sync::Arc};

use crucible_ecs::{Component, EntityUid, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{Map, MapGrid, Transform};

use crate::prototypes::Catalog;
use crate::{CellKey, Environment, EnvironmentError, catalog, last_balance, last_error};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScopeRound {
    Standalone,
    Round(u32),
}

fn active_round(world: &World) -> Option<ScopeRound> {
    match world.resource::<CurrentRoundPhase>() {
        Some(phase) if phase.phase == RoundPhase::InRound => Some(ScopeRound::Round(phase.round)),
        Some(_) => None,
        None => Some(ScopeRound::Standalone),
    }
}

#[derive(Debug)]
struct Binding {
    cell: CellKey,
    map: EntityUid,
    round: ScopeRound,
    substance: String,
}

pub(super) fn mounted_map(world: &World, cell: CellKey, observer: EntityUid) -> Option<EntityUid> {
    if world.terminating_or_deleted(observer)
        || world.terminating_or_deleted(cell.grid)
        || !world.has::<MapGrid>(cell.grid)
    {
        return None;
    }
    let pose = world.get::<Transform>(observer)?;
    let map = pose.map_uid()?;
    let local = pose.local_position();
    (pose.anchored()
        && pose.grid_uid() == Some(cell.grid)
        && pose.parent() == Some(cell.grid)
        && local.x.is_finite()
        && local.y.is_finite()
        && MapGrid::tile_indices(local) == cell.indices
        && !world.terminating_or_deleted(map)
        && world.get::<Map>(map).is_some_and(|map| !map.paused()))
    .then_some(map)
}

/// Server-only marker installed by [install_gas_cell_observer].
pub struct GasCellObserver(Arc<Binding>);
impl Component for GasCellObserver {}

#[derive(Debug, PartialEq, Eq)]
pub enum GasObserverError {
    InvalidScope,
    AlreadyInstalled,
    Environment(EnvironmentError),
}

impl fmt::Display for GasObserverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidScope => {
                f.write_str("gas observer requires an active anchored cell scope")
            }
            Self::AlreadyInstalled => f.write_str("gas observer already installed on this entity"),
            Self::Environment(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for GasObserverError {}

impl From<EnvironmentError> for GasObserverError {
    fn from(error: EnvironmentError) -> Self {
        Self::Environment(error)
    }
}

/// Bind one catalogued substance at an existing cell to an anchored observer.
/// The binding changes neither the gas nor the atmosphere's active frontier.
pub fn install_gas_cell_observer(
    world: &mut World,
    observer: EntityUid,
    cell: CellKey,
    substance: &str,
) -> Result<(), GasObserverError> {
    let round = active_round(world).ok_or(GasObserverError::InvalidScope)?;
    let map = mounted_map(world, cell, observer).ok_or(GasObserverError::InvalidScope)?;
    if world.has::<GasCellObserver>(observer) {
        return Err(GasObserverError::AlreadyInstalled);
    }
    let environment = world
        .resource::<Environment>()
        .ok_or(EnvironmentError::Unavailable)?;
    if !environment.cells.contains_key(&cell) {
        return Err(EnvironmentError::MissingCell.into());
    }
    if !catalog(world)?.has_substance(substance) {
        return Err(EnvironmentError::UnknownSubstance(substance.to_owned()).into());
    }
    world
        .add_component(
            observer,
            GasCellObserver(Arc::new(Binding {
                cell,
                map,
                round,
                substance: substance.to_owned(),
            })),
        )
        .map_err(|_| GasObserverError::InvalidScope)
}

/// A targeted sample of one substance from a successful atmosphere step.
#[derive(Clone, Debug)]
pub struct GasCellSampleCommitted {
    observer: EntityUid,
    binding: Arc<Binding>,
    tick: Tick,
    quantity_quanta: u64,
    partial_pressure_kpa: f64,
    pressure_kpa: f64,
    temperature_kelvin: Option<f64>,
}

impl GasCellSampleCommitted {
    pub fn observer(&self) -> EntityUid {
        self.observer
    }

    pub fn cell(&self) -> CellKey {
        self.binding.cell
    }

    pub fn substance(&self) -> &str {
        &self.binding.substance
    }

    pub fn tick(&self) -> Tick {
        self.tick
    }

    /// Millionths of a mole.
    pub fn quantity_quanta(&self) -> u64 {
        self.quantity_quanta
    }

    pub fn partial_pressure_kpa(&self) -> f64 {
        self.partial_pressure_kpa
    }

    pub fn pressure_kpa(&self) -> f64 {
        self.pressure_kpa
    }

    pub fn temperature_kelvin(&self) -> Option<f64> {
        self.temperature_kelvin
    }

    /// Whether the sample still belongs to the current committed step and binding.
    pub fn is_current(&self, world: &World) -> bool {
        self.tick == world.current_tick()
            && last_error(world).is_none()
            && last_balance(world).is_some_and(|balance| balance.tick == self.tick)
            && self.binding_is_live(world)
    }

    /// The latest successful reading remains usable until the next scheduled
    /// step. A due step that was skipped or rejected cannot extend this interval.
    pub fn covers_current_interval(&self, world: &World) -> bool {
        let tick = world.current_tick();
        self.tick <= tick
            && world.resource::<Environment>().is_some_and(|environment| {
                (self.tick == tick || tick < environment.next_step)
                    && environment.last_error.is_none()
                    && environment
                        .last_balance
                        .as_ref()
                        .is_some_and(|balance| balance.tick == self.tick)
            })
            && self.binding_is_live(world)
    }

    /// Whether a queued consumer may still address this exact original binding.
    /// A live binding alone does not make this sample current.
    pub fn binding_is_live(&self, world: &World) -> bool {
        world
            .get::<GasCellObserver>(self.observer)
            .is_some_and(|observer| Arc::ptr_eq(&observer.0, &self.binding))
            && active_round(world) == Some(self.binding.round)
            && catalog(world).is_ok_and(|catalog| catalog.has_substance(self.substance()))
            && mounted_map(world, self.cell(), self.observer) == Some(self.binding.map)
            && world
                .resource::<Environment>()
                .is_some_and(|environment| environment.cells.contains_key(&self.cell()))
    }

    pub(super) fn publish(mut self, world: &mut World) {
        if self.is_current(world) {
            world.raise(self.observer, &mut self);
        }
    }
}

impl Environment {
    pub(super) fn committed_gas_samples(
        &self,
        world: &World,
        catalog: &Catalog,
        tick: Tick,
    ) -> Vec<GasCellSampleCommitted> {
        let Some(round) = active_round(world) else {
            return Vec::new();
        };
        let mut observers = world.query::<GasCellObserver>().into_snapshot();
        observers.sort_unstable();
        observers
            .into_iter()
            .filter_map(|observer| {
                let binding = &world.get::<GasCellObserver>(observer)?.0;
                if binding.round != round
                    || !catalog.has_substance(&binding.substance)
                    || mounted_map(world, binding.cell, observer) != Some(binding.map)
                {
                    return None;
                }
                let cell = self.cells.get(&binding.cell)?;
                let quantity_quanta = cell.contents.raw_amount(&binding.substance);
                let pressure_kpa = cell.pressure_kpa(catalog);
                let partial_pressure_kpa = if quantity_quanta == 0 {
                    0.0
                } else {
                    pressure_kpa * (quantity_quanta as f64 / cell.contents.total_raw() as f64)
                };
                Some(GasCellSampleCommitted {
                    observer,
                    binding: Arc::clone(binding),
                    tick,
                    quantity_quanta,
                    partial_pressure_kpa,
                    pressure_kpa,
                    temperature_kelvin: cell.temperature(catalog),
                })
            })
            .collect()
    }
}

pub(super) fn forget_cell_observers(world: &mut World, cell: CellKey) {
    for observer in world.query::<GasCellObserver>().into_snapshot() {
        if world
            .get::<GasCellObserver>(observer)
            .is_some_and(|binding| binding.0.cell == cell)
        {
            world.remove_component::<GasCellObserver>(observer);
        }
    }
}
