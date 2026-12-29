use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crucible_ecs::{
    Component, ComponentRemove, ComponentShutdown, ComponentStartup, EntityLifeStage, EntityUid,
    System, SystemInit, Tick, World,
};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_loop::{SimTime, TickPhase};
use crucible_map::{Map, MapGrid, Transform, Vector2i, get_tile};
use crucible_proto::PrototypeSet;

use crate::{
    AllocationError, CablePosition, Connections, PowerAllocation, PowerDemand, PowerMonitorPoint,
    PowerMonitorReading, PowerNetworkId, PowerNetworkReading, PowerStorage, PowerSupply,
    PowerTopology, PowerTransfer, TopologyError, VoltageLayer,
};

/// An installed cable uses grid-relative directions and joins only while anchored and intact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerCable {
    pub layer: VoltageLayer,
    pub connections: Connections,
    pub intact: bool,
}

impl Component for PowerCable {}

/// A source whose available energy is provided by the owning gameplay system each tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FixedPowerSource {
    pub layer: VoltageLayer,
    pub available: u64,
}

impl Component for FixedPowerSource {}

/// Server-only source whose output is limited by an internal energy-credit reserve.
/// This is a core accounting primitive, not a fuel loader or player-facing generator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MeteredPowerSource {
    layer: VoltageLayer,
    capacity: u64,
    reserve: u64,
    limit_per_tick: u64,
    enabled: bool,
    connection: MeteredSourceConnection,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MeteredSourceConnection {
    AnchoredTile,
    Socket(Option<SocketBinding>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SocketBinding {
    cable: EntityUid,
    terminal: CablePosition,
    connections: Connections,
}

impl MeteredPowerSource {
    pub fn new(
        layer: VoltageLayer,
        capacity: u64,
        reserve: u64,
        limit_per_tick: u64,
        enabled: bool,
    ) -> Option<Self> {
        (capacity > 0 && reserve <= capacity && limit_per_tick > 0).then_some(Self {
            layer,
            capacity,
            reserve,
            limit_per_tick,
            enabled,
            connection: MeteredSourceConnection::AnchoredTile,
        })
    }

    pub fn reserve(&self) -> u64 {
        self.reserve
    }
    pub fn capacity(&self) -> u64 {
        self.capacity
    }
    /// Adds the full earned credit if it fits. Failure preserves the reserve.
    pub fn try_credit(&mut self, amount: u64) -> bool {
        if amount == 0 || amount > self.capacity - self.reserve {
            return false;
        }
        self.credit_prevalidated(amount);
        true
    }
    pub(crate) fn credit_prevalidated(&mut self, amount: u64) {
        self.reserve = self
            .reserve
            .checked_add(amount)
            .filter(|&v| v <= self.capacity)
            .expect("fuel credit was prevalidated");
    }
    pub fn limit_per_tick(&self) -> u64 {
        self.limit_per_tick
    }
    /// Sets the most the source gives in one tick, at least one credit. The owning gameplay
    /// system decides it, such as an injection rate or a power level.
    pub fn set_limit_per_tick(&mut self, limit: u64) {
        self.limit_per_tick = limit.max(1);
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    /// Sets the server-side gate; this does not expose a player control.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
    pub fn layer(&self) -> VoltageLayer {
        self.layer
    }

    pub(crate) fn requires_socket(mut self) -> Self {
        self.connection = MeteredSourceConnection::Socket(None);
        self
    }

    pub fn has_socket_claim(&self) -> bool {
        matches!(self.connection, MeteredSourceConnection::Socket(Some(_)))
    }
}

impl Component for MeteredPowerSource {}

/// Claim the exact live cable on the source's anchored terminal. A new attachment is off.
pub fn attach_metered_source(world: &mut World, source: EntityUid, cable: EntityUid) -> bool {
    let Some(meter) = world.get::<MeteredPowerSource>(source) else {
        return false;
    };
    if meter.connection != MeteredSourceConnection::Socket(None) || source == cable {
        return false;
    }
    let Some(terminal) = position(world, source, meter.layer) else {
        return false;
    };
    let Some(wire) = world.get::<PowerCable>(cable) else {
        return false;
    };
    if socket_terminal(world, cable, wire) != Some(terminal) {
        return false;
    }
    let binding = SocketBinding {
        cable,
        terminal,
        connections: wire.connections,
    };
    let meter = world
        .get_mut::<MeteredPowerSource>(source)
        .expect("validated meter");
    meter.connection = MeteredSourceConnection::Socket(Some(binding));
    meter.enabled = false;
    world.dirty::<MeteredPowerSource>(source);
    true
}

/// Releases only the source's socket claim and turns the source off.
pub fn detach_metered_source(world: &mut World, source: EntityUid) -> bool {
    let Some(meter) = world
        .get_mut::<MeteredPowerSource>(source)
        .filter(|meter| meter.has_socket_claim())
    else {
        return false;
    };
    meter.connection = MeteredSourceConnection::Socket(None);
    meter.enabled = false;
    world.dirty::<MeteredPowerSource>(source);
    true
}

/// Whether this socket-bound source is still physically on its claimed cable.
pub fn metered_source_connected(world: &World, source: EntityUid) -> bool {
    world
        .get::<MeteredPowerSource>(source)
        .is_some_and(|meter| {
            meter.has_socket_claim() && metered_terminal(world, source, meter).is_some()
        })
}

/// Original panel rating in abstract grid energy credits per simulation second.
/// No orientation, obstruction, tracker or physical irradiance is inferred.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SolarPanel {
    layer: VoltageLayer,
    credits_per_second: u64,
    enabled: bool,
    intact: bool,
    remainder: u64,
    remainder_rate: u32,
}
impl SolarPanel {
    pub fn new(
        layer: VoltageLayer,
        credits_per_second: u64,
        enabled: bool,
        intact: bool,
    ) -> Option<Self> {
        (credits_per_second > 0).then_some(Self {
            layer,
            credits_per_second,
            enabled,
            intact,
            remainder: 0,
            remainder_rate: 0,
        })
    }
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
    pub fn set_intact(&mut self, intact: bool) {
        self.intact = intact;
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn intact(&self) -> bool {
        self.intact
    }
    pub fn layer(&self) -> VoltageLayer {
        self.layer
    }
}
impl Component for SolarPanel {}

/// Trusted server-provided fraction of rated incident light in thousandths.
/// Missing input is darkness; no client or prototype may set this component.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SolarIncident(u16);
impl SolarIncident {
    pub fn new(thousandths: u16) -> Option<Self> {
        (thousandths <= 1000).then_some(Self(thousandths))
    }
    pub fn thousandths(self) -> u16 {
        self.0
    }
}
impl Component for SolarIncident {}

#[derive(Clone, Copy)]
struct SolarSample {
    panel: SolarPanel,
    explicit_incident: Option<SolarIncident>,
    supply: PowerSupply,
    remainder: u64,
    rate: u32,
}

fn solar_sample(panel: SolarPanel, incident: Option<SolarIncident>, tick_rate: u32) -> (u64, u64) {
    let light = incident.map_or(0, |i| i.0);
    if tick_rate == 0 || !panel.enabled || !panel.intact || light == 0 {
        return (0, 0);
    }
    let denominator = u128::from(tick_rate) * 1000;
    let carry = if panel.remainder_rate == tick_rate {
        panel.remainder
    } else {
        0
    };
    let numerator = u128::from(panel.credits_per_second) * u128::from(light) + u128::from(carry);
    (
        (numerator / denominator) as u64,
        (numerator % denominator) as u64,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerLoad {
    pub layer: VoltageLayer,
    pub requested: u64,
    pub minimum: u64,
    pub priority: i32,
}

impl Component for PowerLoad {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VoltageStep {
    HighToMedium,
    MediumToLow,
}

impl VoltageStep {
    fn layers(self) -> (VoltageLayer, VoltageLayer) {
        match self {
            Self::HighToMedium => (VoltageLayer::High, VoltageLayer::Medium),
            Self::MediumToLow => (VoltageLayer::Medium, VoltageLayer::Low),
        }
    }
}

/// A relay connects two voltage layers at the device's installed tile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerRelay {
    pub step: VoltageStep,
    pub capacity: u64,
    pub closed: bool,
    pub intact: bool,
}

impl Component for PowerRelay {}

/// A removable cell retains its charge when detached from a device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnergyCell {
    capacity: u64,
    stored: u64,
}

impl EnergyCell {
    pub fn new(capacity: u64, stored: u64) -> Option<Self> {
        (capacity > 0 && stored <= capacity).then_some(Self { capacity, stored })
    }

    pub fn stored(&self) -> u64 {
        self.stored
    }

    pub fn capacity(&self) -> u64 {
        self.capacity
    }
}

impl Component for EnergyCell {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageTerminal {
    pub layer: VoltageLayer,
    pub offset: Vector2i,
}

/// An installed APC or SMES mount. Breakers on the same entity also gate the cell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerCellMount {
    pub cell: Option<EntityUid>,
    pub input: StorageTerminal,
    pub output: StorageTerminal,
    pub charge_limit: u64,
    pub discharge_limit: u64,
    pub enabled: bool,
}

impl Component for PowerCellMount {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PowerGridError {
    Topology(TopologyError),
    Allocation(AllocationError),
    SharedCell(EntityUid),
    /// An allocation could not be committed against its captured source or storage.
    CommitInvariant(EntityUid),
}

/// Authoritative power state for the last system update. Rejected layouts expose no delivery.
#[derive(Default)]
pub struct PowerGridState {
    cables: Vec<(CablePosition, Connections)>,
    topology: Option<Result<PowerTopology, TopologyError>>,
    allocation: Option<Result<PowerAllocation, PowerGridError>>,
    topology_revision: u64,
    tick: Tick,
    monitor_points: BTreeMap<EntityUid, CablePosition>,
    monitored_networks: BTreeMap<PowerNetworkId, PowerNetworkReading>,
    bound_cables: BTreeMap<EntityUid, BoundCable>,
}

#[derive(Clone)]
struct BoundCable {
    position: CablePosition,
    map: EntityUid,
    source: Option<Arc<str>>,
    source_revision: u32,
    connections: Connections,
    transform_tick: Tick,
    grid_transform_tick: Tick,
    authorized_at: Tick,
    round: Option<u32>,
    valid: bool,
}

/// Survives replacement of PowerGridState, so a missing binding cannot make an
/// explicitly bound cable fall back to ordinary unscoped behavior.
#[derive(Default)]
struct BoundCableGuard;
impl Component for BoundCableGuard {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BoundCableError {
    Unavailable,
    InvalidPlacement,
    UnstablePlacement,
    MissingConnections,
    AlreadyConfigured,
    AlreadyBound,
    ComponentRejected,
    OccupiedCell,
    InstallHandlers,
}

fn prepare_bound_cable(
    world: &World,
    entity: EntityUid,
    cable: PowerCable,
) -> Result<BoundCable, BoundCableError> {
    if cable.connections == Connections::default() {
        return Err(BoundCableError::MissingConnections);
    }
    if !cable.intact {
        return Err(BoundCableError::InvalidPlacement);
    }
    if world
        .entity_meta(entity)
        .is_none_or(|meta| meta.life_stage() != EntityLifeStage::Initialized)
    {
        return Err(BoundCableError::InvalidPlacement);
    }
    if world.has::<PowerCable>(entity) {
        return Err(BoundCableError::AlreadyConfigured);
    }
    let state = world
        .resource::<PowerGridState>()
        .ok_or(BoundCableError::Unavailable)?;
    if state.bound_cables.contains_key(&entity) {
        return Err(BoundCableError::AlreadyBound);
    }
    if world.has::<BoundCableGuard>(entity) {
        return Err(BoundCableError::AlreadyBound);
    }
    let position = position(world, entity, cable.layer).ok_or(BoundCableError::InvalidPlacement)?;
    let map = world
        .get::<Transform>(entity)
        .and_then(Transform::map_uid)
        .ok_or(BoundCableError::InvalidPlacement)?;
    if world
        .get::<crucible_map::Map>(map)
        .is_none_or(|map| map.paused())
    {
        return Err(BoundCableError::InvalidPlacement);
    }
    if crucible_map::get_tile(world, position.grid, position.cell)
        .is_none_or(|tile| tile.is_empty())
    {
        return Err(BoundCableError::InvalidPlacement);
    }
    let transform_tick = world
        .component_last_modified::<Transform>(entity)
        .ok_or(BoundCableError::InvalidPlacement)?;
    let grid_transform_tick = world
        .component_last_modified::<Transform>(position.grid)
        .ok_or(BoundCableError::InvalidPlacement)?;
    // Changes made between ticks are stamped with the next tick, so authorization
    // is stamped with the change tick too: a later change always compares greater.
    let authorized_at = world.change_tick();
    // Tick-only change metadata cannot distinguish mutations before and after
    // the authorization under the same stamp. Defer until a later stable tick.
    if transform_tick >= authorized_at || grid_transform_tick >= authorized_at {
        return Err(BoundCableError::UnstablePlacement);
    }
    let source = world
        .entity_meta(entity)
        .and_then(|meta| meta.prototype())
        .map(Arc::from);
    let source_revision = world
        .entity_meta(entity)
        .ok_or(BoundCableError::InvalidPlacement)?
        .prototype_revision();
    let round = world
        .resource::<crucible_loop::CurrentRoundPhase>()
        .map(|phase| phase.round);
    Ok(BoundCable {
        position,
        map,
        source,
        source_revision,
        connections: cable.connections,
        transform_tick,
        grid_transform_tick,
        authorized_at,
        round,
        valid: true,
    })
}

/// Install one cable with an immutable placement authorization. A revoked
/// authorization remains a tombstone for this entity's lifetime; removal and
/// re-addition cannot silently convert it into an unrestricted cable.
pub fn install_bound_cable(
    world: &mut World,
    entity: EntityUid,
    cable: PowerCable,
) -> Result<(), BoundCableError> {
    let binding = prepare_bound_cable(world, entity, cable)?;
    world
        .add_component(entity, BoundCableGuard)
        .map_err(|_| BoundCableError::ComponentRejected)?;
    world
        .resource_mut::<PowerGridState>()
        .ok_or(BoundCableError::Unavailable)?
        .bound_cables
        .insert(entity, binding);
    if world.add_component(entity, cable).is_err() {
        if let Some(binding) = world
            .resource_mut::<PowerGridState>()
            .and_then(|s| s.bound_cables.get_mut(&entity))
        {
            binding.valid = false;
        }
        return Err(BoundCableError::ComponentRejected);
    }
    if !world.has::<BoundCableGuard>(entity)
        || world
            .resource::<PowerGridState>()
            .and_then(|s| s.bound_cables.get(&entity))
            .is_none_or(|b| !b.valid)
        || world.get::<PowerCable>(entity) != Some(&cable)
    {
        return Err(BoundCableError::ComponentRejected);
    }
    Ok(())
}

/// Install verified cable placements as a set. Validate every entity and cell
/// before writing. Reject worlds where synchronous install handlers could run
/// between insertions. Regular single-cable behavior and removal events are unchanged.
pub fn install_bound_cables(
    world: &mut World,
    cables: &[(EntityUid, PowerCable)],
) -> Result<(), BoundCableError> {
    if cables.is_empty() {
        return Ok(());
    }
    if world.has_component_install_handlers::<BoundCableGuard>()
        || world.has_component_install_handlers::<PowerCable>()
    {
        return Err(BoundCableError::InstallHandlers);
    }
    let mut occupied: BTreeSet<_> = world
        .query::<(PowerCable, Transform)>()
        .into_snapshot()
        .into_iter()
        .filter_map(|entity| position(world, entity, world.get::<PowerCable>(entity)?.layer))
        .collect();
    let mut entities = BTreeSet::new();
    let mut bindings = Vec::with_capacity(cables.len());
    for &(entity, cable) in cables {
        if !entities.insert(entity) {
            return Err(BoundCableError::AlreadyBound);
        }
        let binding = prepare_bound_cable(world, entity, cable)?;
        if !occupied.insert(binding.position) {
            return Err(BoundCableError::OccupiedCell);
        }
        bindings.push((entity, binding));
    }

    // The world is single-threaded and these components have no installation
    // handlers. Entity state and component absence cannot change after preflight.
    for &(entity, cable) in cables {
        world
            .add_component(entity, BoundCableGuard)
            .expect("preflight checked the entity and guard absence");
        world
            .add_component(entity, cable)
            .expect("preflight checked the entity and cable absence");
    }
    world
        .resource_mut::<PowerGridState>()
        .expect("preflight checked power grid availability")
        .bound_cables
        .extend(bindings);
    Ok(())
}

impl PowerGridState {
    pub fn topology_revision(&self) -> u64 {
        self.topology_revision
    }

    pub fn tick(&self) -> Tick {
        self.tick
    }

    pub fn allocation(&self) -> Option<Result<&PowerAllocation, PowerGridError>> {
        self.allocation
            .as_ref()
            .map(|result| result.as_ref().map_err(|error| *error))
    }

    /// The installed, intact cables of the last committed tick in position order, with their sides.
    pub fn cables(&self) -> &[(CablePosition, Connections)] {
        &self.cables
    }

    /// The connected components of [`Self::cables`]; `None` while the layout is rejected.
    pub fn topology(&self) -> Option<&PowerTopology> {
        self.topology.as_ref()?.as_ref().ok()
    }
}

/// Emitted after the current tick's charge and allocation have been committed.
pub struct PowerGridReady;

/// Whether an installed consumer has a positive, sufficient grant for this tick.
pub fn is_load_powered(world: &World, device: EntityUid) -> bool {
    let Some(load) = world.get::<PowerLoad>(device) else {
        return false;
    };
    let Some(state) = world.resource::<PowerGridState>() else {
        return false;
    };
    state.tick == world.current_tick()
        && state
            .allocation()
            .and_then(Result::ok)
            .and_then(|allocation| allocation.delivered_to(device))
            .is_some_and(|delivered| delivered > 0 && delivered >= load.minimum)
}

/// Applies allocation changes after the grid solves and disconnects loads during lifecycle changes.
pub fn subscribe_load_power(init: &mut SystemInit<'_>, apply: fn(&mut World, EntityUid, bool)) {
    init.subscribe_broadcast::<PowerGridReady, _>(move |world, _| {
        let mut consumers = world.query::<PowerLoad>();
        while let Some(entity) = consumers.next(world) {
            let available = is_load_powered(world, entity);
            apply(world, entity, available);
        }
    });
    init.subscribe::<PowerLoad, ComponentStartup, _>(move |world, entity, _| {
        apply(world, entity, false);
    });
    init.subscribe::<PowerLoad, ComponentShutdown, _>(move |world, entity, _| {
        apply(world, entity, false);
    });
}

/// Require a current load grant and enough actual draw from the exact fixed
/// feeder on the same voltage network. The allocator does not attribute
/// individual credits within a shared network.
pub fn is_load_powered_with_fixed_feeder(
    world: &World,
    device: EntityUid,
    feeder: EntityUid,
) -> bool {
    let authorized = || {
        let load = world.get::<PowerLoad>(device)?;
        let fixed = world.get::<FixedPowerSource>(feeder)?;
        let state = world.resource::<PowerGridState>()?;
        let topology = state.topology.as_ref()?.as_ref().ok()?;
        let terminal = position(world, device, load.layer)?;
        let supply = position(world, feeder, fixed.layer)?;
        let network = topology.network_at(terminal)?;
        if state.tick != world.current_tick() || topology.network_at(supply) != Some(network) {
            return None;
        }
        let allocation = state.allocation()?.ok()?;
        let delivered = allocation.delivered_to(device)?;
        let drawn = allocation.drawn_from(feeder)?;
        Some(delivered > 0 && delivered >= load.minimum && drawn >= delivered)
    };
    authorized().unwrap_or(false)
}

/// Last committed sample for an installed monitor's present terminal.
pub fn read_power_monitor(world: &World, device: EntityUid) -> Option<PowerMonitorReading> {
    let monitor = world.get::<PowerMonitorPoint>(device)?;
    let connection = offset_terminal(world, device, monitor.terminal)?;
    let state = world.resource::<PowerGridState>()?;
    state.allocation()?.ok()?;
    if state.monitor_points.get(&device) != Some(&connection) {
        return None;
    }
    let network = state
        .topology
        .as_ref()?
        .as_ref()
        .ok()?
        .network_at(connection);
    Some(PowerMonitorReading {
        tick: state.tick,
        connection,
        network: match network {
            Some(network) => Some(*state.monitored_networks.get(&network)?),
            None => None,
        },
    })
}

/// Opt-in power simulation for extensions that own the installation and use of equipment.
pub struct PowerGridModule;

struct BoundCableLifecycle;

impl System for BoundCableLifecycle {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<PowerCable, ComponentRemove, _>(|world, entity, _| {
            if let Some(binding) = world
                .resource_mut::<PowerGridState>()
                .and_then(|state| state.bound_cables.get_mut(&entity))
            {
                binding.valid = false;
            }
        });
    }
}

impl CoreModule for PowerGridModule {
    fn id(&self) -> &'static str {
        "power-grid"
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &[crucible_map::MODULE_ID]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        crate::prototypes::register(ctx);
        ctx.component(ComponentSpec::<BoundCableGuard>::new(
            "PowerGridBoundCableGuard",
        ));
        ctx.resource(PowerGridState::default());
        ctx.system(BoundCableLifecycle);
        ctx.tick_phase(TickPhase::Input, "power-grid", |world, _| {
            allocate_tick(world)
        });
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        crate::prototypes::validate(set)
    }
}

fn reconcile_bound_cables(world: &mut World) {
    let Some(state) = world.resource::<PowerGridState>() else {
        return;
    };
    if state.bound_cables.is_empty() {
        return;
    }
    let mut dead = Vec::new();
    let mut revoke = Vec::new();
    for (&entity, binding) in &state.bound_cables {
        if !world.exists(entity) {
            dead.push(entity);
            continue;
        }
        if !binding.valid {
            continue;
        }
        let current_round = world
            .resource::<crucible_loop::CurrentRoundPhase>()
            .map(|phase| phase.round);
        let valid = world.current_tick() >= binding.authorized_at
            && world.has::<BoundCableGuard>(entity)
            && current_round == binding.round
            && world.entity_meta(entity).and_then(|meta| meta.prototype())
                == binding.source.as_deref()
            && world
                .entity_meta(entity)
                .is_some_and(|meta| meta.prototype_revision() == binding.source_revision)
            && world.component_last_modified::<Transform>(entity) == Some(binding.transform_tick)
            && world.component_last_modified::<Transform>(binding.position.grid)
                == Some(binding.grid_transform_tick)
            && position(world, entity, binding.position.layer) == Some(binding.position)
            && world.get::<Transform>(entity).and_then(Transform::map_uid) == Some(binding.map)
            && world
                .get::<crucible_map::Map>(binding.map)
                .is_some_and(|map| !map.paused())
            && crucible_map::get_tile(world, binding.position.grid, binding.position.cell)
                .is_some_and(|tile| !tile.is_empty())
            && world.get::<PowerCable>(entity).is_some_and(|cable| {
                cable.layer == binding.position.layer && cable.connections == binding.connections
            });
        if !valid {
            revoke.push(entity);
        }
    }
    if let Some(state) = world.resource_mut::<PowerGridState>() {
        for entity in dead {
            state.bound_cables.remove(&entity);
        }
        for entity in revoke {
            if let Some(binding) = state.bound_cables.get_mut(&entity) {
                binding.valid = false;
            }
        }
    }
}

fn allocate_tick(world: &mut World) {
    reconcile_bound_cables(world);
    let Some(state) = world.resource::<PowerGridState>() else {
        return;
    };
    let tick = world.current_tick();
    if state.allocation.is_some() && state.tick == tick {
        return;
    }
    let mut cables: Vec<_> = installed(world, |device, cable: &PowerCable| {
        Some((
            effective_cable_terminal(world, device, cable)?,
            cable.connections,
        ))
    })
    .collect();
    cables.sort_unstable_by_key(|(terminal, _)| *terminal);

    let replacement = (state.topology.is_none() || cables != state.cables)
        .then(|| PowerTopology::build(cables.iter().copied()));
    let topology = replacement
        .as_ref()
        .or(state.topology.as_ref())
        .expect("initial topology is built");
    let monitor_points: BTreeMap<_, _> = installed(world, |device, monitor: &PowerMonitorPoint| {
        Some((device, offset_terminal(world, device, monitor.terminal)?))
    })
    .collect();
    let mut monitored_networks = BTreeMap::new();
    if let Ok(topology) = topology {
        for network in monitor_points
            .values()
            .filter_map(|&point| topology.network_at(point))
        {
            monitored_networks
                .entry(network)
                .or_insert_with(PowerNetworkReading::default);
        }
    }
    let storage: Vec<_> = installed(world, |device, mount: &PowerCellMount| {
        let cell_id = if let Some(policy) = world.get::<crate::PowerCellSlot>(device) {
            crate::cell_slot::occupant(world, device, policy)?
        } else if world.has::<crate::cell_slot::SlottedMount>(device) {
            return None;
        } else {
            mount.cell?
        };
        if world.terminating_or_deleted(cell_id) {
            return None;
        }
        let cell = world.get::<EnergyCell>(cell_id)?;
        let enabled = mount.enabled
            && world
                .get::<PowerRelay>(device)
                .is_none_or(|relay| relay.closed && relay.intact);
        let input = offset_terminal(world, device, mount.input)?;
        let output = offset_terminal(world, device, mount.output)?;
        Some((
            cell_id,
            PowerStorage {
                device,
                input,
                output,
                capacity: cell.capacity,
                stored: cell.stored,
                charge_limit: if enabled { mount.charge_limit } else { 0 },
                discharge_limit: if enabled { mount.discharge_limit } else { 0 },
            },
        ))
    })
    .collect();
    let mut cells = BTreeSet::new();
    let duplicate_cell = storage
        .iter()
        .map(|(cell, _)| *cell)
        .find(|cell| !cells.insert(*cell));
    let metered: Vec<_> = installed(world, |device, source: &MeteredPowerSource| {
        let snapshot = *source;
        Some((
            snapshot,
            PowerSupply {
                device,
                terminal: metered_terminal(world, device, source)?,
                available: if source.enabled {
                    source.reserve.min(source.limit_per_tick)
                } else {
                    0
                },
            },
        ))
    })
    .collect();
    let tick_rate = world.resource::<SimTime>().map_or(0, SimTime::tick_rate);
    let sky = crate::solar_environment::SolarSky::capture(world);
    let solar: Vec<_> = installed(world, |device, panel: &SolarPanel| {
        let explicit_incident = world.get::<SolarIncident>(device).copied();
        let incident = explicit_incident.or_else(|| sky.incident(world, device, tick));
        let (available, remainder) = solar_sample(*panel, incident, tick_rate);
        Some(SolarSample {
            panel: *panel,
            explicit_incident,
            remainder,
            rate: tick_rate,
            supply: PowerSupply {
                device,
                terminal: position(world, device, panel.layer)?,
                available,
            },
        })
    })
    .collect();
    let mut allocation = match (topology, duplicate_cell) {
        (Ok(topology), None) => topology
            .allocate_monitored(
                installed(world, |device, source: &FixedPowerSource| {
                    Some(PowerSupply {
                        device,
                        terminal: position(world, device, source.layer)?,
                        available: source.available,
                    })
                })
                .chain(metered.iter().map(|(_, supply)| *supply))
                .chain(solar.iter().map(|sample| sample.supply)),
                installed(world, |device, load: &PowerLoad| {
                    Some(PowerDemand {
                        device,
                        terminal: position(world, device, load.layer)?,
                        requested: load.requested,
                        minimum: load.minimum,
                        priority: load.priority,
                    })
                }),
                installed(world, |device, relay: &PowerRelay| {
                    let (input, output) = relay.step.layers();
                    let input = position(world, device, input)?;
                    Some(PowerTransfer {
                        device,
                        input,
                        output: CablePosition {
                            layer: output,
                            ..input
                        },
                        capacity: if relay.closed && relay.intact {
                            relay.capacity
                        } else {
                            0
                        },
                    })
                }),
                storage.iter().map(|(_, buffer)| *buffer),
                &mut monitored_networks,
            )
            .map_err(PowerGridError::Allocation),
        (Err(error), _) => Err(PowerGridError::Topology(*error)),
        (_, Some(cell)) => Err(PowerGridError::SharedCell(cell)),
    };

    if let Ok(result) = &allocation {
        if metered.is_empty() && solar.is_empty() {
            // Preserve the existing fixed-only commit path.
            for (cell_id, buffer) in &storage {
                let (charged, discharged) = result.storage_flow(buffer.device).unwrap();
                if charged != 0 || discharged != 0 {
                    let cell = world.get_mut::<EnergyCell>(*cell_id).unwrap();
                    cell.stored = cell.stored - discharged + charged;
                }
            }
        } else {
            match prepare_metered_commit(world, result, &storage, &metered).and_then(
                |(cells, sources)| {
                    prepare_solar_commit(world, result, &solar)
                        .map(|panels| (cells, sources, panels))
                },
            ) {
                Ok((cells, sources, panels)) => {
                    // No events or user callbacks occur between validation and these writes.
                    for (cell_id, stored) in cells {
                        world
                            .get_mut::<EnergyCell>(cell_id)
                            .expect("prevalidated cell")
                            .stored = stored;
                    }
                    for (source_id, reserve) in sources {
                        world
                            .get_mut::<MeteredPowerSource>(source_id)
                            .expect("prevalidated source")
                            .reserve = reserve;
                        world.dirty::<MeteredPowerSource>(source_id);
                    }
                    for (source_id, remainder, rate) in panels {
                        let panel = world
                            .get_mut::<SolarPanel>(source_id)
                            .expect("prevalidated panel");
                        panel.remainder = remainder;
                        panel.remainder_rate = rate;
                        world.dirty::<SolarPanel>(source_id);
                    }
                }
                Err(error) => allocation = Err(error),
            }
        }
    }
    let state = world
        .resource_mut::<PowerGridState>()
        .expect("state remains installed during allocation");
    if let Some(topology) = replacement {
        state.cables = cables;
        state.topology = Some(topology);
        state.topology_revision = state.topology_revision.wrapping_add(1);
    }
    state.allocation = Some(allocation);
    state.tick = tick;
    state.monitor_points = monitor_points;
    state.monitored_networks = monitored_networks;
    world.raise_broadcast(&mut PowerGridReady);
}

/// Validate every affected cell and source before the first write. The caller
/// must not dispatch any callback between this preparation and the commit.
type CommitWrites = Vec<(EntityUid, u64)>;

fn prepare_metered_commit(
    world: &World,
    allocation: &PowerAllocation,
    storage: &[(EntityUid, PowerStorage)],
    metered: &[(MeteredPowerSource, PowerSupply)],
) -> Result<(CommitWrites, CommitWrites), PowerGridError> {
    let mut cells = Vec::new();
    for (uid, buffer) in storage {
        let invalid = || PowerGridError::CommitInvariant(*uid);
        if let Some(policy) = world.get::<crate::PowerCellSlot>(buffer.device)
            && crate::cell_slot::occupant(world, buffer.device, policy) != Some(*uid)
        {
            return Err(invalid());
        }
        let (charged, discharged) = allocation.storage_flow(buffer.device).ok_or_else(invalid)?;
        let cell = world
            .get::<EnergyCell>(*uid)
            .filter(|_| !world.terminating_or_deleted(*uid))
            .ok_or_else(invalid)?;
        if cell.capacity != buffer.capacity || cell.stored != buffer.stored {
            return Err(invalid());
        }
        let stored = cell
            .stored
            .checked_sub(discharged)
            .and_then(|v| v.checked_add(charged))
            .filter(|&v| v <= cell.capacity)
            .ok_or_else(invalid)?;
        if charged != 0 || discharged != 0 {
            cells.push((*uid, stored));
        }
    }
    let mut sources = Vec::new();
    for (snapshot, supply) in metered {
        let invalid = || PowerGridError::CommitInvariant(supply.device);
        if world.terminating_or_deleted(supply.device)
            || world.get::<MeteredPowerSource>(supply.device) != Some(snapshot)
            || metered_terminal(world, supply.device, snapshot) != Some(supply.terminal)
        {
            return Err(invalid());
        }
        let drawn = allocation.drawn_from(supply.device).ok_or_else(invalid)?;
        if drawn > supply.available {
            return Err(invalid());
        }
        let reserve = snapshot.reserve.checked_sub(drawn).ok_or_else(invalid)?;
        if drawn != 0 {
            sources.push((supply.device, reserve));
        }
    }
    Ok((cells, sources))
}

fn prepare_solar_commit(
    world: &World,
    allocation: &PowerAllocation,
    samples: &[SolarSample],
) -> Result<Vec<(EntityUid, u64, u32)>, PowerGridError> {
    let mut changes = Vec::new();
    for sample in samples {
        let uid = sample.supply.device;
        let invalid = || PowerGridError::CommitInvariant(uid);
        if world.terminating_or_deleted(uid)
            || world.get::<SolarPanel>(uid) != Some(&sample.panel)
            || world.get::<SolarIncident>(uid).copied() != sample.explicit_incident
            || position(world, uid, sample.panel.layer) != Some(sample.supply.terminal)
            || world.resource::<SimTime>().map_or(0, SimTime::tick_rate) != sample.rate
            || allocation
                .drawn_from(uid)
                .is_none_or(|drawn| drawn > sample.supply.available)
        {
            return Err(invalid());
        }
        if sample.panel.remainder != sample.remainder || sample.panel.remainder_rate != sample.rate
        {
            changes.push((uid, sample.remainder, sample.rate));
        }
    }
    Ok(changes)
}

pub(crate) fn offset_terminal(
    world: &World,
    device: EntityUid,
    terminal: StorageTerminal,
) -> Option<CablePosition> {
    let mut position = position(world, device, terminal.layer)?;
    position.cell.x = position.cell.x.checked_add(terminal.offset.x)?;
    position.cell.y = position.cell.y.checked_add(terminal.offset.y)?;
    Some(position)
}

pub(crate) fn installed<'w, C: Component, T>(
    world: &'w World,
    read: impl FnMut(EntityUid, &'w C) -> Option<T> + 'w,
) -> impl Iterator<Item = T> + 'w {
    let mut read = read;
    world
        .query::<(C, Transform)>()
        .into_snapshot()
        .into_iter()
        .filter_map(move |entity| read(entity, world.get::<C>(entity)?))
}

fn effective_cable_terminal(
    world: &World,
    device: EntityUid,
    cable: &PowerCable,
) -> Option<CablePosition> {
    let state = world.resource::<PowerGridState>()?;
    let binding = state.bound_cables.get(&device);
    if !cable.intact
        || (world.has::<BoundCableGuard>(device) && binding.is_none())
        || binding.is_some_and(|binding| !binding.valid)
    {
        return None;
    }
    position(world, device, cable.layer)
}

pub(crate) fn metered_terminal(
    world: &World,
    source: EntityUid,
    meter: &MeteredPowerSource,
) -> Option<CablePosition> {
    let terminal = position(world, source, meter.layer)?;
    match meter.connection {
        MeteredSourceConnection::AnchoredTile => Some(terminal),
        MeteredSourceConnection::Socket(None) => None,
        MeteredSourceConnection::Socket(Some(binding)) => {
            let cable = world.get::<PowerCable>(binding.cable)?;
            (terminal == binding.terminal
                && cable.connections == binding.connections
                && socket_terminal(world, binding.cable, cable) == Some(terminal))
            .then_some(terminal)
        }
    }
}

fn socket_terminal(world: &World, device: EntityUid, cable: &PowerCable) -> Option<CablePosition> {
    let terminal = effective_cable_terminal(world, device, cable)?;
    let map = world.get::<Transform>(device)?.map_uid()?;
    (!world.get::<Map>(map)?.paused() && !get_tile(world, terminal.grid, terminal.cell)?.is_empty())
        .then_some(terminal)
}

pub(crate) fn position(
    world: &World,
    device: EntityUid,
    layer: VoltageLayer,
) -> Option<CablePosition> {
    let transform = world.get::<Transform>(device)?;
    let grid = transform.grid_uid()?;
    let map = transform.map_uid()?;
    if !transform.anchored()
        || transform.parent() != Some(grid)
        || world.terminating_or_deleted(device)
        || world.terminating_or_deleted(grid)
        || world.terminating_or_deleted(map)
        || !world.has::<MapGrid>(grid)
    {
        return None;
    }
    Some(CablePosition {
        grid,
        layer,
        cell: MapGrid::tile_indices(transform.local_position()),
    })
}

#[cfg(test)]
mod tests {
    use crucible_ecs::ComponentInit;
    use crucible_map::{Vec2, anchor, create_grid, create_map, spawn_at, unanchor};

    use super::*;
    use crate::Side;

    #[test]
    fn batch_rejects_reentrant_cable_install_handlers_before_writing() {
        struct ObserveCable;
        impl System for ObserveCable {
            fn initialize(&mut self, init: &mut SystemInit<'_>) {
                init.subscribe::<PowerCable, ComponentInit, _>(|_, _, _| {
                    panic!("a rejected batch must not run an install handler");
                });
            }
        }

        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        builder.add_system(ObserveCable);
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let cable = PowerCable {
            layer: VoltageLayer::High,
            connections: [Side::East, Side::West].into_iter().collect(),
            intact: true,
        };
        let cables = [0, 1].map(|x| {
            crucible_map::set_tile(
                &mut world,
                grid,
                Vector2i::new(x, 0),
                crucible_map::Tile::new(1),
            )
            .unwrap();
            let entity = spawn_at(&mut world, grid, Vec2::new(x as f32 + 0.5, 0.5)).unwrap();
            anchor(&mut world, entity).unwrap();
            (entity, cable)
        });
        world.set_current_tick(Tick(1));
        assert_eq!(
            install_bound_cables(&mut world, &cables),
            Err(BoundCableError::InstallHandlers)
        );
        assert!(
            world
                .resource::<PowerGridState>()
                .unwrap()
                .bound_cables
                .is_empty()
        );
        for (entity, _) in cables {
            assert!(!world.has::<PowerCable>(entity));
            assert!(!world.has::<BoundCableGuard>(entity));
        }
    }

    #[test]
    fn installed_cables_rebuild_before_allocation_on_damage_movement_and_removal() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        let (map, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let installed = |world: &mut World, x: f32| {
            let entity = spawn_at(world, grid, Vec2::new(x, 0.5)).unwrap();
            anchor(world, entity).unwrap();
            entity
        };
        let cable = PowerCable {
            layer: VoltageLayer::Low,
            connections: [Side::East, Side::West].into_iter().collect(),
            intact: true,
        };
        let mut segments = Vec::new();
        for x in [0.5, 1.5, 2.5] {
            let segment = installed(&mut world, x);
            world.add_component(segment, cable).unwrap();
            segments.push(segment);
        }
        let bridge = segments[1];
        let source = installed(&mut world, 0.5);
        world
            .add_component(
                source,
                FixedPowerSource {
                    layer: cable.layer,
                    available: 8,
                },
            )
            .unwrap();
        let load = installed(&mut world, 2.5);
        world
            .add_component(
                load,
                PowerLoad {
                    layer: cable.layer,
                    requested: 5,
                    minimum: 5,
                    priority: 0,
                },
            )
            .unwrap();
        let advance = |world: &mut World, tick, revision, delivered| {
            world.set_current_tick(Tick(tick));
            allocate_tick(world);
            let state = world.resource::<PowerGridState>().unwrap();
            assert_eq!(state.tick(), Tick(tick));
            assert_eq!(state.topology_revision(), revision);
            assert_eq!(
                state.allocation().unwrap().unwrap().delivered_to(load),
                delivered
            );
        };
        advance(&mut world, 1, 1, Some(5));
        advance(&mut world, 2, 1, Some(5));
        world.get_mut::<PowerCable>(bridge).unwrap().intact = false;
        advance(&mut world, 3, 2, Some(0));
        world.get_mut::<PowerCable>(bridge).unwrap().intact = true;
        advance(&mut world, 4, 3, Some(5));
        unanchor(&mut world, bridge);
        crucible_map::set_local_position(&mut world, bridge, Vec2::new(4.5, 0.5)).unwrap();
        anchor(&mut world, bridge).unwrap();
        advance(&mut world, 5, 4, Some(0));
        let replacement = installed(&mut world, 1.5);
        world.add_component(replacement, cable).unwrap();
        advance(&mut world, 6, 5, Some(5));
        assert!(world.queue_delete(replacement));
        advance(&mut world, 7, 6, Some(0));
        assert!(world.queue_delete(map));
        advance(&mut world, 8, 7, None);
    }

    #[test]
    fn solar_rounding_respects_tick_rate_and_darkness() {
        let mut panel = SolarPanel::new(VoltageLayer::Low, 1, true, true).unwrap();
        let incident = Some(SolarIncident::new(1000).unwrap());
        let mut produced = 0;
        for _ in 0..30 {
            let (available, remainder) = solar_sample(panel, incident, 30);
            produced += available;
            panel.remainder = remainder;
            panel.remainder_rate = 30;
        }
        assert_eq!(produced, 1);
        assert_eq!(panel.remainder, 0);
        assert!(SolarIncident::new(1001).is_none());
        panel.remainder = 29000;
        assert_eq!(solar_sample(panel, None, 30), (0, 0));
        // A change in tick rate discards the old denominator's fraction.
        assert_eq!(solar_sample(panel, incident, 60), (0, 1000));
        panel.set_enabled(false);
        assert_eq!(solar_sample(panel, incident, 30), (0, 0));
        panel.set_enabled(true);
        panel.set_intact(false);
        assert_eq!(solar_sample(panel, incident, 30), (0, 0));
    }

    #[test]
    fn solar_allocation_tracks_incident_and_rejects_duplicate_source() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        world.insert_resource(SimTime::new(30));
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let installed = |world: &mut World| {
            let uid = spawn_at(world, grid, Vec2::new(0.5, 0.5)).unwrap();
            anchor(world, uid).unwrap();
            uid
        };
        let cable = installed(&mut world);
        world
            .add_component(
                cable,
                PowerCable {
                    layer: VoltageLayer::Low,
                    connections: [Side::East].into_iter().collect(),
                    intact: true,
                },
            )
            .unwrap();
        let solar = installed(&mut world);
        world
            .add_component(
                solar,
                SolarPanel::new(VoltageLayer::Low, 120, true, true).unwrap(),
            )
            .unwrap();
        let load = installed(&mut world);
        world
            .add_component(
                load,
                PowerLoad {
                    layer: VoltageLayer::Low,
                    requested: 4,
                    minimum: 1,
                    priority: 0,
                },
            )
            .unwrap();
        for (tick, light, expected) in [
            (1, None, 0),
            (2, Some(1000), 4),
            (3, Some(500), 2),
            (4, Some(0), 0),
        ] {
            world.remove_component::<SolarIncident>(solar);
            if let Some(light) = light {
                world
                    .add_component(solar, SolarIncident::new(light).unwrap())
                    .unwrap();
            }
            world.set_current_tick(Tick(tick));
            allocate_tick(&mut world);
            allocate_tick(&mut world);
            let allocation = world
                .resource::<PowerGridState>()
                .unwrap()
                .allocation()
                .unwrap()
                .unwrap();
            assert_eq!(allocation.drawn_from(solar), Some(expected));
            assert_eq!(allocation.delivered_to(load), Some(expected));
        }
        world
            .add_component(
                solar,
                FixedPowerSource {
                    layer: VoltageLayer::Low,
                    available: 1,
                },
            )
            .unwrap();
        world.get_mut::<SolarPanel>(solar).unwrap().remainder = 17;
        world.set_current_tick(Tick(5));
        allocate_tick(&mut world);
        assert_eq!(world.get::<SolarPanel>(solar).unwrap().remainder, 17);
        assert_eq!(
            world
                .resource::<PowerGridState>()
                .unwrap()
                .allocation()
                .unwrap(),
            Err(PowerGridError::Allocation(
                AllocationError::DuplicateSupply(solar)
            ))
        );
    }

    #[test]
    fn combined_solar_and_metered_entity_rejects_without_mutating_either() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        world.insert_resource(SimTime::new(30));
        let (_, map) = create_map(&mut world);
        let grid = create_grid(&mut world, map, Vec2::ZERO).unwrap();
        let source = spawn_at(&mut world, grid, Vec2::new(0.5, 0.5)).unwrap();
        anchor(&mut world, source).unwrap();
        world
            .add_component(
                source,
                PowerCable {
                    layer: VoltageLayer::Low,
                    connections: [Side::East].into_iter().collect(),
                    intact: true,
                },
            )
            .unwrap();
        world
            .add_component(
                source,
                MeteredPowerSource::new(VoltageLayer::Low, 10, 7, 5, true).unwrap(),
            )
            .unwrap();
        let mut panel = SolarPanel::new(VoltageLayer::Low, 1, true, true).unwrap();
        panel.remainder = 9;
        panel.remainder_rate = 30;
        world.add_component(source, panel).unwrap();
        world
            .add_component(source, SolarIncident::new(1000).unwrap())
            .unwrap();
        world.set_current_tick(Tick(1));
        allocate_tick(&mut world);
        assert_eq!(
            world
                .resource::<PowerGridState>()
                .unwrap()
                .allocation()
                .unwrap(),
            Err(PowerGridError::Allocation(
                AllocationError::DuplicateSupply(source)
            ))
        );
        assert_eq!(
            world.get::<MeteredPowerSource>(source).unwrap().reserve(),
            7
        );
        assert_eq!(world.get::<SolarPanel>(source).unwrap().remainder, 9);
    }

    #[test]
    fn authored_sun_shadow_rotation_and_maps_drive_real_grid_delivery() {
        use crate::{SolarMount, SolarOccluder, SolarSun};
        use crucible_map::set_local_rotation;
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        world.insert_resource(SimTime::new(30));
        let (map_a, map_a_id) = create_map(&mut world);
        let (_, map_b_id) = create_map(&mut world);
        let grid_a = create_grid(&mut world, map_a_id, Vec2::ZERO).unwrap();
        let grid_b = create_grid(&mut world, map_b_id, Vec2::ZERO).unwrap();
        let sun = spawn_at(&mut world, map_a, Vec2::ZERO).unwrap();
        world
            .add_component(sun, SolarSun::new(16, 0, 1000).unwrap())
            .unwrap();
        let setup = |world: &mut World, grid| {
            let panel = spawn_at(world, grid, Vec2::new(0.5, 0.5)).unwrap();
            anchor(world, panel).unwrap();
            world
                .add_component(
                    panel,
                    PowerCable {
                        layer: VoltageLayer::Low,
                        connections: [Side::East].into_iter().collect(),
                        intact: true,
                    },
                )
                .unwrap();
            world
                .add_component(
                    panel,
                    SolarPanel::new(VoltageLayer::Low, 120, true, true).unwrap(),
                )
                .unwrap();
            world
                .add_component(panel, SolarMount::new(Side::East))
                .unwrap();
            let load = spawn_at(world, grid, Vec2::new(0.5, 0.5)).unwrap();
            anchor(world, load).unwrap();
            world
                .add_component(
                    load,
                    PowerLoad {
                        layer: VoltageLayer::Low,
                        requested: 4,
                        minimum: 1,
                        priority: 0,
                    },
                )
                .unwrap();
            (panel, load)
        };
        let (panel_a, load_a) = setup(&mut world, grid_a);
        let (panel_b, load_b) = setup(&mut world, grid_b);
        world
            .add_component(panel_b, SolarIncident::new(500).unwrap())
            .unwrap();
        let check = |world: &mut World, tick, a, b| {
            world.set_current_tick(Tick(tick));
            allocate_tick(world);
            let result = world
                .resource::<PowerGridState>()
                .unwrap()
                .allocation()
                .unwrap()
                .unwrap();
            assert_eq!(result.delivered_to(load_a), Some(a));
            assert_eq!(result.delivered_to(load_b), Some(b));
        };
        check(&mut world, 1, 4, 2);
        let shade = spawn_at(&mut world, grid_a, Vec2::new(2.5, 0.5)).unwrap();
        world
            .add_component(shade, SolarOccluder::new(500).unwrap())
            .unwrap();
        check(&mut world, 2, 0, 2);
        // Explicit incident wins over the environment and is not overwritten.
        world
            .add_component(panel_a, SolarIncident::new(500).unwrap())
            .unwrap();
        check(&mut world, 3, 2, 2);
        world.remove_component::<SolarIncident>(panel_a);
        world.remove_component::<SolarOccluder>(shade);
        set_local_rotation(&mut world, panel_a, std::f64::consts::FRAC_PI_2).unwrap();
        check(&mut world, 4, 4, 2); // east local normal follows the panel north
        set_local_rotation(&mut world, panel_a, 0.0).unwrap();
        world
            .get_mut::<SolarMount>(panel_a)
            .unwrap()
            .set_facing(Side::West);
        check(&mut world, 8, 4, 2);
        check(&mut world, 12, 0, 2); // night
        let duplicate = spawn_at(&mut world, map_a, Vec2::ZERO).unwrap();
        world
            .add_component(duplicate, SolarSun::new(16, 0, 1000).unwrap())
            .unwrap();
        check(&mut world, 16, 0, 2); // ambiguous map sun fails closed
        world.remove_component::<SolarSun>(duplicate);
        world
            .get_mut::<SolarMount>(panel_a)
            .unwrap()
            .set_facing(Side::East);
        check(&mut world, 17, 4, 2);
    }

    #[test]
    fn sun_charges_an_smes_cell_and_shadow_or_disconnection_stops_it() {
        use crate::{SolarMount, SolarOccluder, SolarSun};
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        world.insert_resource(SimTime::new(30));
        let (map, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let sun = spawn_at(&mut world, map, Vec2::ZERO).unwrap();
        world
            .add_component(sun, SolarSun::new(40, 0, 1000).unwrap())
            .unwrap();
        let panel = spawn_at(&mut world, grid, Vec2::new(0.5, 0.5)).unwrap();
        anchor(&mut world, panel).unwrap();
        world
            .add_component(
                panel,
                PowerCable {
                    layer: VoltageLayer::Low,
                    connections: [Side::East].into_iter().collect(),
                    intact: true,
                },
            )
            .unwrap();
        world
            .add_component(
                panel,
                SolarPanel::new(VoltageLayer::Low, 240, true, true).unwrap(),
            )
            .unwrap();
        world
            .add_component(panel, SolarMount::new(Side::East))
            .unwrap();
        let cell = world.spawn();
        world
            .add_component(cell, EnergyCell::new(20, 0).unwrap())
            .unwrap();
        let mount = spawn_at(&mut world, grid, Vec2::new(0.5, 0.5)).unwrap();
        anchor(&mut world, mount).unwrap();
        world
            .add_component(
                mount,
                PowerCellMount {
                    cell: Some(cell),
                    input: StorageTerminal {
                        layer: VoltageLayer::Low,
                        offset: Vector2i::new(0, 0),
                    },
                    output: StorageTerminal {
                        layer: VoltageLayer::Medium,
                        offset: Vector2i::new(0, 0),
                    },
                    charge_limit: 3,
                    discharge_limit: 0,
                    enabled: true,
                },
            )
            .unwrap();
        world.set_current_tick(Tick(1));
        allocate_tick(&mut world);
        assert_eq!(world.get::<EnergyCell>(cell).unwrap().stored(), 3);
        let shade = spawn_at(&mut world, grid, Vec2::new(2.5, 0.5)).unwrap();
        world
            .add_component(shade, SolarOccluder::new(500).unwrap())
            .unwrap();
        world.set_current_tick(Tick(2));
        allocate_tick(&mut world);
        assert_eq!(world.get::<EnergyCell>(cell).unwrap().stored(), 3);
        world.remove_component::<SolarOccluder>(shade);
        world.remove_component::<PowerCable>(panel);
        world.set_current_tick(Tick(3));
        allocate_tick(&mut world);
        assert_eq!(world.get::<EnergyCell>(cell).unwrap().stored(), 3);
    }

    #[test]
    fn metered_source_rejects_invalid_reserve_and_limits() {
        assert!(MeteredPowerSource::new(VoltageLayer::Low, 0, 0, 1, true).is_none());
        assert!(MeteredPowerSource::new(VoltageLayer::Low, 10, 11, 1, true).is_none());
        assert!(MeteredPowerSource::new(VoltageLayer::Low, 10, 0, 0, true).is_none());
        assert!(MeteredPowerSource::new(VoltageLayer::Low, 10, 0, 1, false).is_some());
    }

    #[test]
    fn metered_source_debits_only_allocated_energy_once_per_tick() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let installed = |world: &mut World, x| {
            let uid = spawn_at(world, grid, Vec2::new(x, 0.5)).unwrap();
            anchor(world, uid).unwrap();
            uid
        };
        let cable = installed(&mut world, 0.5);
        world
            .add_component(
                cable,
                PowerCable {
                    layer: VoltageLayer::Low,
                    connections: [Side::East].into_iter().collect(),
                    intact: true,
                },
            )
            .unwrap();
        let source = installed(&mut world, 0.5);
        world
            .add_component(
                source,
                MeteredPowerSource::new(VoltageLayer::Low, 10, 7, 5, true).unwrap(),
            )
            .unwrap();
        let load = installed(&mut world, 0.5);
        world
            .add_component(
                load,
                PowerLoad {
                    layer: VoltageLayer::Low,
                    requested: 5,
                    minimum: 1,
                    priority: 0,
                },
            )
            .unwrap();
        world.get_mut::<MeteredPowerSource>(source).unwrap().enabled = false;
        for (tick, delivered, reserve) in [(1, 0, 7), (2, 5, 2), (3, 2, 0), (4, 0, 0)] {
            if tick == 2 {
                world.get_mut::<MeteredPowerSource>(source).unwrap().enabled = true;
            }
            world.set_current_tick(Tick(tick));
            allocate_tick(&mut world);
            allocate_tick(&mut world);
            let allocation = world
                .resource::<PowerGridState>()
                .unwrap()
                .allocation()
                .unwrap()
                .unwrap();
            assert_eq!(allocation.drawn_from(source), Some(delivered));
            assert_eq!(allocation.delivered_to(load), Some(delivered));
            assert_eq!(
                world.get::<MeteredPowerSource>(source).unwrap().reserve(),
                reserve
            );
        }
    }

    #[test]
    fn metered_source_pays_for_storage_charge_and_load_together() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let installed = |world: &mut World| {
            let uid = spawn_at(world, grid, Vec2::new(0.5, 0.5)).unwrap();
            anchor(world, uid).unwrap();
            uid
        };
        for layer in [VoltageLayer::Medium, VoltageLayer::Low] {
            let cable = installed(&mut world);
            world
                .add_component(
                    cable,
                    PowerCable {
                        layer,
                        connections: [Side::East].into_iter().collect(),
                        intact: true,
                    },
                )
                .unwrap();
        }
        let source = installed(&mut world);
        world
            .add_component(
                source,
                MeteredPowerSource::new(VoltageLayer::Medium, 10, 10, 5, true).unwrap(),
            )
            .unwrap();
        let load = installed(&mut world);
        world
            .add_component(
                load,
                PowerLoad {
                    layer: VoltageLayer::Medium,
                    requested: 2,
                    minimum: 2,
                    priority: 0,
                },
            )
            .unwrap();
        let cell = world.spawn();
        world
            .add_component(cell, EnergyCell::new(10, 0).unwrap())
            .unwrap();
        let mount = installed(&mut world);
        world
            .add_component(
                mount,
                PowerCellMount {
                    cell: Some(cell),
                    input: StorageTerminal {
                        layer: VoltageLayer::Medium,
                        offset: Vector2i::new(0, 0),
                    },
                    output: StorageTerminal {
                        layer: VoltageLayer::Low,
                        offset: Vector2i::new(0, 0),
                    },
                    charge_limit: 3,
                    discharge_limit: 0,
                    enabled: true,
                },
            )
            .unwrap();
        world.set_current_tick(Tick(1));
        allocate_tick(&mut world);
        allocate_tick(&mut world);
        let allocation = world
            .resource::<PowerGridState>()
            .unwrap()
            .allocation()
            .unwrap()
            .unwrap();
        assert_eq!(allocation.delivered_to(load), Some(2));
        assert_eq!(allocation.storage_flow(mount), Some((3, 0)));
        assert_eq!(allocation.drawn_from(source), Some(5));
        assert_eq!(
            world.get::<MeteredPowerSource>(source).unwrap().reserve(),
            5
        );
        assert_eq!(world.get::<EnergyCell>(cell).unwrap().stored, 3);
    }

    #[test]
    fn stale_source_aborts_preparation_before_cell_or_source_writes() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let source = spawn_at(&mut world, grid, Vec2::new(0.5, 0.5)).unwrap();
        anchor(&mut world, source).unwrap();
        let snapshot = MeteredPowerSource::new(VoltageLayer::Medium, 10, 10, 5, true).unwrap();
        world.add_component(source, snapshot).unwrap();
        let input = position(&world, source, VoltageLayer::Medium).unwrap();
        let output = CablePosition {
            layer: VoltageLayer::Low,
            ..input
        };
        let topology = PowerTopology::build([(input, [Side::East].into_iter().collect())]).unwrap();
        let supply = PowerSupply {
            device: source,
            terminal: input,
            available: 5,
        };
        let cell = world.spawn();
        world
            .add_component(cell, EnergyCell::new(10, 0).unwrap())
            .unwrap();
        let mount = world.spawn();
        let buffer = PowerStorage {
            device: mount,
            input,
            output,
            capacity: 10,
            stored: 0,
            charge_limit: 3,
            discharge_limit: 0,
        };
        let allocation = topology
            .allocate_with_storage([supply], [], [], [buffer])
            .unwrap();
        assert_eq!(allocation.storage_flow(mount), Some((3, 0)));
        world.get_mut::<MeteredPowerSource>(source).unwrap().reserve = 9;
        assert_eq!(
            prepare_metered_commit(
                &world,
                &allocation,
                &[(cell, buffer)],
                &[(snapshot, supply)]
            ),
            Err(PowerGridError::CommitInvariant(source))
        );
        assert_eq!(world.get::<EnergyCell>(cell).unwrap().stored, 0);
        assert_eq!(
            world.get::<MeteredPowerSource>(source).unwrap().reserve(),
            9
        );
    }

    #[test]
    fn duplicate_fixed_and_metered_source_rejects_without_debit() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let source = spawn_at(&mut world, grid, Vec2::new(0.5, 0.5)).unwrap();
        anchor(&mut world, source).unwrap();
        world
            .add_component(
                source,
                PowerCable {
                    layer: VoltageLayer::Low,
                    connections: [Side::East].into_iter().collect(),
                    intact: true,
                },
            )
            .unwrap();
        world
            .add_component(
                source,
                FixedPowerSource {
                    layer: VoltageLayer::Low,
                    available: 5,
                },
            )
            .unwrap();
        world
            .add_component(
                source,
                MeteredPowerSource::new(VoltageLayer::Low, 10, 7, 5, true).unwrap(),
            )
            .unwrap();
        world.set_current_tick(Tick(1));
        allocate_tick(&mut world);
        assert_eq!(
            world
                .resource::<PowerGridState>()
                .unwrap()
                .allocation()
                .unwrap(),
            Err(PowerGridError::Allocation(
                AllocationError::DuplicateSupply(source)
            ))
        );
        assert_eq!(
            world.get::<MeteredPowerSource>(source).unwrap().reserve(),
            7
        );
    }

    #[test]
    fn installed_relays_restore_lower_voltage_after_switching_and_repair() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let installed = |world: &mut World| {
            let entity = spawn_at(world, grid, Vec2::new(0.5, 0.5)).unwrap();
            anchor(world, entity).unwrap();
            entity
        };
        for layer in [VoltageLayer::High, VoltageLayer::Medium, VoltageLayer::Low] {
            let entity = installed(&mut world);
            world
                .add_component(
                    entity,
                    PowerCable {
                        layer,
                        connections: [Side::East].into_iter().collect(),
                        intact: true,
                    },
                )
                .unwrap();
        }
        let source = installed(&mut world);
        world
            .add_component(
                source,
                FixedPowerSource {
                    layer: VoltageLayer::High,
                    available: 40,
                },
            )
            .unwrap();
        let load = installed(&mut world);
        world
            .add_component(
                load,
                PowerLoad {
                    layer: VoltageLayer::Low,
                    requested: 10,
                    minimum: 10,
                    priority: 0,
                },
            )
            .unwrap();
        let relay = |world: &mut World, step| {
            let entity = installed(world);
            world
                .add_component(
                    entity,
                    PowerRelay {
                        step,
                        capacity: 10,
                        closed: true,
                        intact: true,
                    },
                )
                .unwrap();
            entity
        };
        let substation = relay(&mut world, VoltageStep::HighToMedium);
        let panel = relay(&mut world, VoltageStep::MediumToLow);
        let tick = |world: &mut World, expected| {
            world.set_current_tick(Tick(world.current_tick().0 + 1));
            allocate_tick(world);
            let state = world.resource::<PowerGridState>().unwrap();
            let allocation = state.allocation().unwrap().unwrap();
            assert_eq!(allocation.drawn_from(source), Some(expected));
            assert_eq!(allocation.transferred_by(substation), Some(expected));
            assert_eq!(allocation.transferred_by(panel), Some(expected));
            assert_eq!(allocation.delivered_to(load), Some(expected));
        };
        tick(&mut world, 10);
        world.get_mut::<PowerRelay>(panel).unwrap().closed = false;
        tick(&mut world, 0);
        world.get_mut::<PowerRelay>(panel).unwrap().closed = true;
        world.get_mut::<PowerRelay>(substation).unwrap().intact = false;
        tick(&mut world, 0);
        world.get_mut::<PowerRelay>(substation).unwrap().intact = true;
        tick(&mut world, 10);
    }

    #[test]
    fn apc_and_smes_cells_keep_charge_across_switching_removal_and_repair() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(PowerGridState::default());
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let installed = |world: &mut World, x| {
            let entity = spawn_at(world, grid, Vec2::new(x, 0.5)).unwrap();
            anchor(world, entity).unwrap();
            entity
        };
        for (cell, layer) in [
            (0.5, VoltageLayer::Medium),
            (0.5, VoltageLayer::Low),
            (2.5, VoltageLayer::Low),
        ] {
            let entity = installed(&mut world, cell);
            world
                .add_component(
                    entity,
                    PowerCable {
                        layer,
                        connections: [Side::East].into_iter().collect(),
                        intact: true,
                    },
                )
                .unwrap();
        }
        let source = installed(&mut world, 0.5);
        world
            .add_component(
                source,
                FixedPowerSource {
                    layer: VoltageLayer::Medium,
                    available: 10,
                },
            )
            .unwrap();
        let load = installed(&mut world, 0.5);
        world
            .add_component(
                load,
                PowerLoad {
                    layer: VoltageLayer::Low,
                    requested: 4,
                    minimum: 4,
                    priority: 0,
                },
            )
            .unwrap();
        let apc = installed(&mut world, 0.5);
        world
            .add_component(
                apc,
                PowerRelay {
                    step: VoltageStep::MediumToLow,
                    capacity: 4,
                    closed: true,
                    intact: true,
                },
            )
            .unwrap();
        let cell = world.spawn();
        world
            .add_component(cell, EnergyCell::new(8, 0).unwrap())
            .unwrap();
        let mount = PowerCellMount {
            cell: Some(cell),
            input: StorageTerminal {
                layer: VoltageLayer::Medium,
                offset: Vector2i::new(0, 0),
            },
            output: StorageTerminal {
                layer: VoltageLayer::Low,
                offset: Vector2i::new(0, 0),
            },
            charge_limit: 3,
            discharge_limit: 4,
            enabled: true,
        };
        world.add_component(apc, mount).unwrap();
        let smes = installed(&mut world, 0.5);
        let smes_cell = world.spawn();
        world
            .add_component(smes_cell, EnergyCell::new(10, 0).unwrap())
            .unwrap();
        world
            .add_component(
                smes,
                PowerCellMount {
                    cell: Some(smes_cell),
                    output: StorageTerminal {
                        offset: Vector2i::new(2, 0),
                        ..mount.output
                    },
                    charge_limit: 2,
                    ..mount
                },
            )
            .unwrap();
        let downstream = installed(&mut world, 2.5);
        world
            .add_component(
                downstream,
                PowerLoad {
                    layer: VoltageLayer::Low,
                    requested: 2,
                    minimum: 2,
                    priority: 0,
                },
            )
            .unwrap();
        let tick = |world: &mut World, delivered, separate, apc_charge, smes_charge| {
            world.set_current_tick(Tick(world.current_tick().0 + 1));
            allocate_tick(world);
            // Reentry in the same tick cannot move the charge twice.
            allocate_tick(world);
            let allocation = world
                .resource::<PowerGridState>()
                .unwrap()
                .allocation()
                .unwrap()
                .unwrap();
            assert_eq!(allocation.delivered_to(load), Some(delivered));
            assert_eq!(allocation.delivered_to(downstream), Some(separate));
            assert_eq!(world.get::<EnergyCell>(cell).unwrap().stored(), apc_charge);
            assert_eq!(
                world.get::<EnergyCell>(smes_cell).unwrap().stored(),
                smes_charge
            );
        };
        tick(&mut world, 4, 0, 3, 2);
        tick(&mut world, 4, 2, 6, 0);
        tick(&mut world, 4, 0, 8, 2);
        world.get_mut::<FixedPowerSource>(source).unwrap().available = 0;
        tick(&mut world, 4, 2, 4, 0);
        world.get_mut::<PowerRelay>(apc).unwrap().closed = false;
        tick(&mut world, 0, 0, 4, 0);
        world.get_mut::<PowerRelay>(apc).unwrap().closed = true;
        world.get_mut::<PowerCellMount>(apc).unwrap().cell = None;
        tick(&mut world, 0, 0, 4, 0);
        world.get_mut::<PowerCellMount>(apc).unwrap().cell = Some(cell);
        world.get_mut::<PowerRelay>(apc).unwrap().intact = false;
        tick(&mut world, 0, 0, 4, 0);
        world.get_mut::<PowerRelay>(apc).unwrap().intact = true;
        tick(&mut world, 4, 0, 0, 0);
        tick(&mut world, 0, 0, 0, 0);
        world.get_mut::<FixedPowerSource>(source).unwrap().available = 10;
        tick(&mut world, 4, 0, 3, 2);
        world.get_mut::<PowerCellMount>(smes).unwrap().cell = Some(cell);
        world.set_current_tick(Tick(world.current_tick().0 + 1));
        allocate_tick(&mut world);
        assert_eq!(
            world
                .resource::<PowerGridState>()
                .unwrap()
                .allocation()
                .unwrap(),
            Err(PowerGridError::SharedCell(cell))
        );
        assert_eq!(world.get::<EnergyCell>(cell).unwrap().stored(), 3);
    }
}
