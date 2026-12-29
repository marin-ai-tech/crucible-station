//! Authoritative environment of logical cells, without a client protocol.

mod exposure;
pub mod exposure_alert;
mod fire;
mod fire_cooling;
mod flow;
mod frontier;
mod gas_observer;
mod gas_release;
mod gas_transfer;
mod gas_vessel;
pub mod grid_impact;
pub mod held_extinguisher;
pub mod personal_protection;
pub mod pressure_repair;
pub mod pressure_site;
pub mod pressure_window;
mod prototypes;
mod reaction;
mod seal_pressure;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crucible_ecs::{EntityUid, Tick, World};
use crucible_map::{MapGrid, Transform, Vector2i, tile_at, to_local};

pub use exposure::{
    ENVIRONMENT_EXPOSURE_COMPONENT, EnvironmentExposure, ExposureChanged, ExposureCondition,
    ExposureEquipment, ExposureEquipmentLookup, PersonalBreathingSupply, RangeState,
    updates_after_environment,
};
pub use fire::{
    FireCommitted, FireScopeId, FireTransition, bind_fire_scope, burning_fire_observer,
    enable_fire_spread, fire_is_burning, owns_fire_observer, request_ignition, unbind_fire_scope,
};
pub use fire_cooling::{
    FireCooling, FireSuppressant, queue_fire_cooling, spend_dry_fire_discharge,
};
pub use flow::{
    BalanceTransfer, EnvironmentStepWork, GasMixerBalance, HeatTransferBalance, ReactionBalance,
    StepBalance, VesselFillBalance,
};
pub use gas_observer::{
    GasCellObserver, GasCellSampleCommitted, GasObserverError, install_gas_cell_observer,
};
pub use gas_release::queue_next_gas_release;
pub use gas_transfer::{
    BulkGasTransfer, CellHeatTransfer, GasMixerFeed, GasMixerTransfer, SelectiveGasTransfer,
    VesselFillTransfer, queue_bulk_gas_transfer, queue_cell_heat_transfer,
    queue_gas_mixer_transfer, queue_selective_gas_transfer, queue_vessel_fill,
};
pub use gas_vessel::{GasVessel, sample_gas_vessel};
pub use prototypes::{
    ENVIRONMENT_PROFILE_KIND, ENVIRONMENT_SUBSTANCE_KIND, EnvironmentModule, MODULE_ID,
};
pub use reaction::ENVIRONMENT_REACTION_KIND;
pub use seal_pressure::EdgeSealPressureCommitted;

/// Amount and energy are stored in millionths of a mole and of a joule respectively.
pub const QUANTA_PER_UNIT: u64 = 1_000_000;
const SCALE: f64 = QUANTA_PER_UNIT as f64;
const GAS_CONSTANT: f64 = 8.314_462_618_153_24;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GasMixture(BTreeMap<String, u64>);

impl GasMixture {
    pub fn try_from_moles<'a>(
        parts: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> Result<Self, EnvironmentError> {
        let mut contents = BTreeMap::new();
        for (id, moles) in parts {
            let moles = quanta(moles)?;
            if id.trim().is_empty() || moles == 0 || contents.insert(id.to_owned(), moles).is_some()
            {
                return Err(EnvironmentError::InvalidMixture);
            }
        }
        Ok(Self(contents))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, f64)> + '_ {
        self.0
            .iter()
            .map(|(id, &raw)| (id.as_str(), raw as f64 / SCALE))
    }

    pub fn amount(&self, id: &str) -> f64 {
        self.raw_amount(id) as f64 / SCALE
    }

    pub fn total_moles(&self) -> f64 {
        self.total_raw() as f64 / SCALE
    }

    pub fn raw_amount(&self, id: &str) -> u64 {
        self.0.get(id).copied().unwrap_or_default()
    }

    fn total_raw(&self) -> u128 {
        self.0.values().map(|&value| u128::from(value)).sum()
    }

    fn add(&mut self, id: &str, amount: u64) -> Result<(), EnvironmentError> {
        if amount != 0 {
            let entry = self.0.entry(id.to_owned()).or_default();
            *entry = entry
                .checked_add(amount)
                .ok_or(EnvironmentError::Overflow)?;
        }
        Ok(())
    }

    fn subtract(&mut self, id: &str, amount: u64) {
        let entry = self
            .0
            .get_mut(id)
            .expect("the gas is present in the source supply");
        *entry -= amount;
        if *entry == 0 {
            self.0.remove(id);
        }
    }
}

fn quanta(value: f64) -> Result<u64, EnvironmentError> {
    let raw = (value * SCALE).round();
    if !value.is_finite() || value < 0.0 || raw >= u64::MAX as f64 {
        return Err(EnvironmentError::Overflow);
    }
    Ok(raw as u64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CellKey {
    pub grid: EntityUid,
    pub indices: Vector2i,
}

impl CellKey {
    pub const fn new(grid: EntityUid, indices: Vector2i) -> Self {
        Self { grid, indices }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
    North,
    East,
    South,
    West,
}

impl Direction {
    const ALL: [Self; 4] = [Self::North, Self::East, Self::South, Self::West];

    fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::East => Self::West,
            Self::South => Self::North,
            Self::West => Self::East,
        }
    }

    fn offset(self) -> (i32, i32) {
        match self {
            Self::North => (0, 1),
            Self::East => (1, 0),
            Self::South => (0, -1),
            Self::West => (-1, 0),
        }
    }

    fn adjacent(self, cell: CellKey) -> Option<CellKey> {
        let (dx, dy) = self.offset();
        Some(CellKey::new(
            cell.grid,
            Vector2i::new(
                cell.indices.x.checked_add(dx)?,
                cell.indices.y.checked_add(dy)?,
            ),
        ))
    }
}

#[derive(Clone, Debug)]
pub struct CellSeed {
    volume_liters: f64,
    temperature_kelvin: f64,
    contents: GasMixture,
}

impl CellSeed {
    pub fn new(volume_liters: f64, temperature_kelvin: f64, contents: GasMixture) -> Self {
        Self {
            volume_liters,
            temperature_kelvin,
            contents,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GasSample {
    pub cell: Option<CellKey>,
    pub contents: GasMixture,
    pub pressure_kpa: f64,
    pub temperature_kelvin: Option<f64>,
    pub volume_liters: Option<f64>,
    pub energy_quanta: u64,
}

impl GasSample {
    pub fn partial_pressure_kpa(&self, substance: &str) -> f64 {
        let total = self.contents.total_moles();
        if total == 0.0 {
            return 0.0;
        }
        self.pressure_kpa * (self.contents.amount(substance) / total)
    }
}

#[derive(Clone, Debug)]
pub enum Source {
    Supply {
        contents: GasMixture,
        temperature_kelvin: f64,
    },
    Sink(GasMixture),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvironmentError {
    Unavailable,
    InvalidMixture,
    InvalidVolume,
    InvalidTemperature,
    InvalidInterval,
    InvalidPermeability,
    InvalidEdge,
    InvalidSealOwner,
    InvalidFireScope,
    CellAlreadyInstalled(CellKey),
    MissingCell,
    MissingGrid,
    InvalidSource,
    UnknownSubstance(String),
    UnknownProfile(String),
    ReactionFailed {
        cell: CellKey,
        reaction: String,
        cause: Box<Self>,
    },
    Overflow,
}

impl fmt::Display for EnvironmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("the environment module is unavailable"),
            Self::InvalidMixture => {
                f.write_str("empty names, zero fractions or repeats in the environment composition")
            }
            Self::InvalidVolume => f.write_str("a finite positive environment volume is required"),
            Self::InvalidTemperature => {
                f.write_str("a finite positive absolute temperature is required")
            }
            Self::InvalidInterval => f.write_str("the environment interval must be non-zero"),
            Self::InvalidPermeability => {
                f.write_str("environment permeability must be in the range 0..=1")
            }
            Self::InvalidEdge => {
                f.write_str("neighbouring cells of one grid or an external face are required")
            }
            Self::InvalidSealOwner => {
                f.write_str("a barrier must be anchored to an environment edge")
            }
            Self::InvalidFireScope => f.write_str("a valid ignition binding to a cell is required"),
            Self::CellAlreadyInstalled(key) => {
                write!(f, "environment cell {key:?} is already defined")
            }
            Self::MissingCell => f.write_str("the environment cell is not defined"),
            Self::MissingGrid => f.write_str("the cell grid does not exist"),
            Self::InvalidSource => f.write_str("a source or sink identifier is required"),
            Self::UnknownSubstance(id) => {
                write!(f, "physical properties of substance {id} are not defined")
            }
            Self::UnknownProfile(id) => write!(f, "environment profile {id} not found"),
            Self::ReactionFailed {
                cell,
                reaction,
                cause,
            } => write!(f, "reaction {reaction} in cell {cell:?}: {cause}"),
            Self::Overflow => {
                f.write_str("amount, energy or pressure is outside the environment range")
            }
        }
    }
}

impl std::error::Error for EnvironmentError {}

#[derive(Clone, Debug, PartialEq)]
struct Cell {
    volume_liters: f64,
    contents: GasMixture,
    energy: u64,
}

impl Cell {
    fn validate(&self, catalog: &prototypes::Catalog) -> Result<(), EnvironmentError> {
        catalog.validate_mixture(&self.contents)?;
        let capacity = self.heat_capacity(catalog);
        if self.contents.total_raw() != 0 && !(capacity.is_finite() && capacity > 0.0) {
            return Err(EnvironmentError::Overflow);
        }
        if !self.pressure_kpa(catalog).is_finite() {
            return Err(EnvironmentError::Overflow);
        }
        Ok(())
    }

    fn heat_capacity(&self, catalog: &prototypes::Catalog) -> f64 {
        catalog.heat_capacity(&self.contents)
    }

    fn temperature(&self, catalog: &prototypes::Catalog) -> Option<f64> {
        let heat_capacity = self.heat_capacity(catalog);
        (heat_capacity > 0.0).then(|| self.energy as f64 / SCALE / heat_capacity)
    }

    fn pressure_factor(&self, catalog: &prototypes::Catalog) -> f64 {
        self.temperature(catalog).unwrap_or(0.0) / self.volume_liters * GAS_CONSTANT
    }

    fn pressure_kpa(&self, catalog: &prototypes::Catalog) -> f64 {
        self.pressure_factor(catalog) * self.contents.total_moles()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Edge {
    Between(CellKey, CellKey),
    Outside(CellKey, Direction),
}

struct Environment {
    interval_ticks: u32,
    next_step: Tick,
    cells: BTreeMap<CellKey, Cell>,
    ambient: Option<Cell>,
    edges: BTreeMap<Edge, f64>,
    seals: BTreeMap<Edge, BTreeSet<EntityUid>>,
    sources: BTreeMap<CellKey, BTreeMap<String, Source>>,
    cells_per_grid: BTreeMap<EntityUid, usize>,
    frontier: BTreeMap<EntityUid, BTreeSet<CellKey>>,
    fire: fire::FireState,
    pending_gas_releases: BTreeMap<EntityUid, gas_release::PendingGasRelease>,
    pending_gas_transfers: BTreeMap<EntityUid, gas_transfer::PendingGasTransfer>,
    last_balance: Option<StepBalance>,
    last_work: Option<EnvironmentStepWork>,
    last_error: Option<EnvironmentError>,
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            interval_ticks: 1,
            next_step: Tick::ZERO,
            cells: BTreeMap::new(),
            ambient: None,
            edges: BTreeMap::new(),
            seals: BTreeMap::new(),
            sources: BTreeMap::new(),
            cells_per_grid: BTreeMap::new(),
            frontier: BTreeMap::new(),
            fire: fire::FireState::default(),
            pending_gas_releases: BTreeMap::new(),
            pending_gas_transfers: BTreeMap::new(),
            last_balance: None,
            last_work: None,
            last_error: None,
        }
    }
}

fn state(world: &mut World) -> Result<&mut Environment, EnvironmentError> {
    world
        .resource_mut::<Environment>()
        .ok_or(EnvironmentError::Unavailable)
}

fn catalog(world: &World) -> Result<&prototypes::Catalog, EnvironmentError> {
    world
        .resource::<prototypes::Catalog>()
        .ok_or(EnvironmentError::Unavailable)
}

pub fn configure(world: &mut World, interval_ticks: u32) -> Result<(), EnvironmentError> {
    if interval_ticks == 0 {
        return Err(EnvironmentError::InvalidInterval);
    }
    let next_step = Tick(world.current_tick().0.saturating_add(interval_ticks));
    let environment = state(world)?;
    environment.interval_ticks = interval_ticks;
    environment.next_step = next_step;
    Ok(())
}

pub fn set_cell(world: &mut World, key: CellKey, seed: CellSeed) -> Result<(), EnvironmentError> {
    if !world.has::<MapGrid>(key.grid) || world.terminating_or_deleted(key.grid) {
        return Err(EnvironmentError::MissingGrid);
    }
    let cell = read_cell(catalog(world)?, seed)?;
    state(world)?.seed_cell(key, cell);
    Ok(())
}

/// Installs two new adjacent cells, their base permeability and one anchored seal.
/// All validation precedes mutation. Existing cells and neighboring exterior boundaries
/// conflict with the installation.
pub fn install_sealed_cell_pair(
    world: &mut World,
    owner: EntityUid,
    [(a, seed_a), (b, seed_b)]: [(CellKey, CellSeed); 2],
    permeability: f64,
) -> Result<(), EnvironmentError> {
    let edge = adjacent_edge(a, b)?;
    if !(0.0..=1.0).contains(&permeability) {
        return Err(EnvironmentError::InvalidPermeability);
    }
    if !edge.live_seal_owner(world, owner) {
        return Err(EnvironmentError::InvalidSealOwner);
    }
    let catalog = catalog(world)?;
    let cell_a = read_cell(catalog, seed_a)?;
    let cell_b = read_cell(catalog, seed_b)?;
    let environment = state(world)?;
    for key in [a, b] {
        if environment.cells.contains_key(&key) {
            return Err(EnvironmentError::CellAlreadyInstalled(key));
        }
        if Direction::ALL.iter().any(|&side| {
            side.adjacent(key).is_some_and(|neighbor| {
                environment
                    .edges
                    .contains_key(&Edge::Outside(neighbor, side.opposite()))
            })
        }) {
            return Err(EnvironmentError::InvalidEdge);
        }
    }
    environment.seed_cell(a, cell_a);
    environment.seed_cell(b, cell_b);
    environment.update_edge(edge, permeability);
    environment.update_seal(edge, owner, true);
    Ok(())
}

/// Sets the state of the external reservoir for queries and breathing outside cells.
/// Explicit edges open to the vacuum continue to vent gas into the vacuum.
pub fn set_ambient(world: &mut World, seed: Option<CellSeed>) -> Result<(), EnvironmentError> {
    let catalog = catalog(world)?;
    let cell = seed.map(|seed| read_cell(catalog, seed)).transpose()?;
    state(world)?.ambient = cell;
    Ok(())
}

fn read_cell(catalog: &prototypes::Catalog, seed: CellSeed) -> Result<Cell, EnvironmentError> {
    if !seed.volume_liters.is_finite() || seed.volume_liters <= 0.0 {
        return Err(EnvironmentError::InvalidVolume);
    }
    let cell = Cell {
        energy: catalog.energy(&seed.contents, seed.temperature_kelvin)?,
        contents: seed.contents,
        volume_liters: seed.volume_liters,
    };
    cell.validate(catalog)?;
    Ok(cell)
}

/// Removes an authored cell, its edges and sources. A vacuum face is used to leak a substance.
pub fn remove_cell(world: &mut World, key: CellKey) -> Result<bool, EnvironmentError> {
    let removed = state(world)?.forget_cell(key);
    if removed {
        gas_observer::forget_cell_observers(world, key);
    }
    Ok(removed)
}

pub fn set_edge(
    world: &mut World,
    a: CellKey,
    b: CellKey,
    permeability: f64,
) -> Result<(), EnvironmentError> {
    put_edge(world, adjacent_edge(a, b)?, permeability)
}

fn adjacent_edge(a: CellKey, b: CellKey) -> Result<Edge, EnvironmentError> {
    let distance = a
        .indices
        .x
        .abs_diff(b.indices.x)
        .checked_add(a.indices.y.abs_diff(b.indices.y));
    if a.grid != b.grid || distance != Some(1) {
        return Err(EnvironmentError::InvalidEdge);
    }
    Ok(Edge::between(a, b))
}

/// Adds or releases one anchored entity's independent seal across two installed cells.
/// The base permeability survives every seal. Releasing the last seal wakes both cells.
pub fn set_edge_seal(
    world: &mut World,
    owner: EntityUid,
    a: CellKey,
    b: CellKey,
    sealed: bool,
) -> Result<(), EnvironmentError> {
    let edge = adjacent_edge(a, b)?;
    if sealed && !edge.live_seal_owner(world, owner) {
        return Err(EnvironmentError::InvalidSealOwner);
    }
    let environment = state(world)?;
    if !environment.cells.contains_key(&a) || !environment.cells.contains_key(&b) {
        return Err(EnvironmentError::MissingCell);
    }
    environment.update_seal(edge, owner, sealed);
    Ok(())
}

/// Whether the two live cells have a configured internal edge, regardless of seals.
pub fn has_internal_edge(world: &World, a: CellKey, b: CellKey) -> bool {
    let Ok(edge) = adjacent_edge(a, b) else {
        return false;
    };
    world.resource::<Environment>().is_some_and(|environment| {
        environment.cells.contains_key(&a)
            && environment.cells.contains_key(&b)
            && environment.edges.contains_key(&edge)
            && world.has::<MapGrid>(a.grid)
            && !world.terminating_or_deleted(a.grid)
    })
}

/// Whether a configured internal edge can currently transfer gas.
pub fn is_open_internal_edge(world: &World, a: CellKey, b: CellKey) -> bool {
    let Ok(edge) = adjacent_edge(a, b) else {
        return false;
    };
    world.resource::<Environment>().is_some_and(|environment| {
        environment.edges.contains_key(&edge)
            && world.has::<MapGrid>(a.grid)
            && !world.terminating_or_deleted(a.grid)
            && environment.seals.get(&edge).is_none_or(|owners| {
                !owners
                    .iter()
                    .any(|&owner| edge.live_seal_owner(world, owner))
            })
    })
}

/// Whether this owner currently holds its own live seal on the internal edge.
pub fn owns_edge_seal(world: &World, owner: EntityUid, a: CellKey, b: CellKey) -> bool {
    let Ok(edge) = adjacent_edge(a, b) else {
        return false;
    };
    edge.live_seal_owner(world, owner)
        && world
            .resource::<Environment>()
            .and_then(|environment| environment.seals.get(&edge))
            .is_some_and(|owners| owners.contains(&owner))
}

pub fn set_boundary(
    world: &mut World,
    cell: CellKey,
    side: Direction,
    permeability: f64,
) -> Result<(), EnvironmentError> {
    put_edge(world, Edge::Outside(cell, side), permeability)
}

fn put_edge(world: &mut World, edge: Edge, permeability: f64) -> Result<(), EnvironmentError> {
    if !(0.0..=1.0).contains(&permeability) {
        return Err(EnvironmentError::InvalidPermeability);
    }
    let state = state(world)?;
    let valid = match edge {
        Edge::Between(a, b) => state.cells.contains_key(&a) && state.cells.contains_key(&b),
        Edge::Outside(cell, side) => {
            if side
                .adjacent(cell)
                .is_some_and(|other| state.cells.contains_key(&other))
            {
                return Err(EnvironmentError::InvalidEdge);
            }
            state.cells.contains_key(&cell)
        }
    };
    if !valid {
        return Err(EnvironmentError::MissingCell);
    }
    state.update_edge(edge, permeability);
    Ok(())
}

pub fn set_source(
    world: &mut World,
    id: &str,
    cell: CellKey,
    source: Option<Source>,
) -> Result<(), EnvironmentError> {
    if id.trim().is_empty() {
        return Err(EnvironmentError::InvalidSource);
    }
    let catalog = catalog(world)?;
    match &source {
        Some(Source::Supply {
            contents,
            temperature_kelvin,
        }) => {
            catalog.energy(contents, *temperature_kelvin)?;
        }
        Some(Source::Sink(contents)) => catalog.validate_mixture(contents)?,
        None => {}
    }
    let state = state(world)?;
    if !state.cells.contains_key(&cell) {
        return Err(EnvironmentError::MissingCell);
    }
    let changed = if let Some(source) = source {
        state
            .sources
            .entry(cell)
            .or_default()
            .insert(id.to_owned(), source);
        true
    } else if let Some(sources) = state.sources.get_mut(&cell) {
        let removed = sources.remove(id).is_some();
        if sources.is_empty() {
            state.sources.remove(&cell);
        }
        removed
    } else {
        false
    };
    if changed {
        state.wake_cell(cell);
    }
    Ok(())
}

pub fn sample(world: &World, key: CellKey) -> GasSample {
    let Some(cell) = world
        .resource::<Environment>()
        .and_then(|env| env.cells.get(&key))
        .filter(|_| world.has::<MapGrid>(key.grid) && !world.terminating_or_deleted(key.grid))
    else {
        return ambient_sample(world);
    };
    sample_cell(
        Some(key),
        cell,
        catalog(world).expect("the environment and the catalogue are registered together"),
    )
}

fn ambient_sample(world: &World) -> GasSample {
    world
        .resource::<Environment>()
        .and_then(|env| env.ambient.as_ref())
        .map_or_else(GasSample::default, |cell| {
            sample_cell(
                None,
                cell,
                catalog(world).expect("the environment and the catalogue are registered together"),
            )
        })
}

fn sample_cell(key: Option<CellKey>, cell: &Cell, catalog: &prototypes::Catalog) -> GasSample {
    GasSample {
        cell: key,
        contents: cell.contents.clone(),
        pressure_kpa: cell.pressure_kpa(catalog),
        temperature_kelvin: cell.temperature(catalog),
        volume_liters: Some(cell.volume_liters),
        energy_quanta: cell.energy,
    }
}

fn entity_cell(world: &World, entity: EntityUid) -> Option<CellKey> {
    let transform = world.get::<Transform>(entity)?;
    let position = transform.world_position();
    if let Some(grid) = transform.grid_uid() {
        let local = to_local(world, grid, position)?;
        return Some(CellKey::new(grid, MapGrid::tile_indices(local)));
    }
    let (grid, indices, _) = tile_at(world, transform.map_id(), position)?;
    Some(CellKey::new(grid, indices))
}

pub fn sample_entity(world: &World, entity: EntityUid) -> GasSample {
    entity_cell(world, entity).map_or_else(|| ambient_sample(world), |key| sample(world, key))
}

/// Ticks between environment steps; a breathing tank gives one breath per step. Read-only.
pub fn step_interval_ticks(world: &World) -> Option<u32> {
    Some(world.resource::<Environment>()?.interval_ticks)
}

pub fn last_balance(world: &World) -> Option<&StepBalance> {
    world.resource::<Environment>()?.last_balance.as_ref()
}

/// The amount of work in the last confirmed environment step.
pub fn last_work(world: &World) -> Option<EnvironmentStepWork> {
    world.resource::<Environment>()?.last_work
}

pub fn last_error(world: &World) -> Option<&EnvironmentError> {
    world.resource::<Environment>()?.last_error.as_ref()
}
