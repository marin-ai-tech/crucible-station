//! Explicit ECS lifecycle integration; no preset enables this module by default.
use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use crucible_ecs::{
    Component, ComponentRemove, EntityTerminating, EntityUid, System, SystemInit, World,
};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_loop::{RoundRestartCleanup, TickPhase};
use crucible_proto::FieldType;

use crate::binary_receiver::BinaryReceiverSystem;
use crate::{
    BinaryReceiverDefinition, BinarySignalReceiver, DeviceId, DeviceNetwork, Direction, Endpoint,
    NetworkError,
};

#[derive(Default)]
struct DevicePorts;
impl Component for DevicePorts {}

#[derive(Default)]
struct NetworkState {
    graph: DeviceNetwork,
    owners: BTreeMap<DeviceId, EntityUid>,
    queue: VecDeque<QueuedSignal>,
    revision: u64,
}

pub(crate) fn network_revision(world: &World) -> Option<u64> {
    world.resource::<NetworkState>().map(|state| state.revision)
}

pub(crate) fn port_direction(world: &World, uid: EntityUid, port: &str) -> Option<Direction> {
    let endpoint = endpoint(world, uid, port).ok()?;
    world
        .resource::<NetworkState>()?
        .graph
        .ports
        .get(&endpoint)
        .copied()
}

const MAX_PORTS: usize = 4096;
const MAX_LINKS: usize = 8192;
const MAX_PORT_BYTES: usize = 128;
const MAX_PAYLOAD_BYTES: usize = 1024;
const MAX_RECIPIENTS: usize = 32;
const MAX_PENDING: usize = 256;

type DeliveryGuard = fn(&World, EntityUid, EntityUid) -> bool;

struct QueuedSignal {
    tick: crucible_ecs::Tick,
    revision: u64,
    source: EntityUid,
    targets: Vec<EntityUid>,
    ports: Vec<String>,
    payload: Vec<u8>,
    guard: Option<DeliveryGuard>,
}

struct Lifecycle;
impl System for Lifecycle {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<DevicePorts, EntityTerminating, _>(|world, uid, _| {
            remove_owner(world, uid)
        });
        init.subscribe::<DevicePorts, ComponentRemove, _>(|world, uid, _| remove_owner(world, uid));
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(state) = world.resource_mut::<NetworkState>() {
                let revision = state
                    .revision
                    .checked_add(1)
                    .expect("device network revision exhausted");
                *state = NetworkState {
                    revision,
                    ..NetworkState::default()
                };
            }
        });
    }
}

/// Optional core module. Extensions must choose to register it explicitly.
pub struct DeviceNetworkModule;
impl CoreModule for DeviceNetworkModule {
    fn id(&self) -> &'static str {
        "device-network"
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(ComponentSpec::<DevicePorts>::new("DeviceNetworkPorts"));
        ctx.component(ComponentSpec::<BinarySignalReceiver>::new(
            "BinarySignalReceiver",
        ));
        ctx.component(
            ComponentSpec::<BinaryReceiverDefinition>::new("BinaryReceiverDefinition")
                .field("initial", FieldType::Bool)
                .from_prototype(|data| {
                    Ok(BinaryReceiverDefinition {
                        initial: data.bool("initial")?.unwrap_or(false),
                    })
                }),
        );
        ctx.system(Lifecycle);
        ctx.system(BinaryReceiverSystem);
        ctx.tick_phase(TickPhase::Input, "device-network.delivery", deliver_phase);
    }
    fn ready(&self, world: &mut World) -> Result<(), String> {
        if world.resource::<NetworkState>().is_none() {
            world.insert_resource(NetworkState::default());
        }
        Ok(())
    }
    fn reloaded(&self, _world: &mut World) -> Result<(), String> {
        // The graph is runtime state, not derived from prototype reloads.
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeError {
    ModuleUnavailable,
    EntityUnavailable,
    Component(String),
    LimitExceeded,
    Network(NetworkError),
}
impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ModuleUnavailable => f.write_str("device network module is not enabled"),
            Self::EntityUnavailable => f.write_str("device entity is missing or terminating"),
            Self::Component(error) => write!(f, "cannot attach device port owner: {error}"),
            Self::LimitExceeded => f.write_str("device network limit exceeded"),
            Self::Network(error) => write!(f, "{error}"),
        }
    }
}
impl std::error::Error for BridgeError {}
impl From<NetworkError> for BridgeError {
    fn from(value: NetworkError) -> Self {
        Self::Network(value)
    }
}

/// One delivery addressed to an actual live ECS entity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceDelivery {
    pub target: EntityUid,
    pub port: String,
    pub payload: Vec<u8>,
}

fn id(uid: EntityUid) -> DeviceId {
    DeviceId {
        index: uid.index(),
        generation: uid.generation(),
    }
}
fn endpoint(world: &World, uid: EntityUid, port: &str) -> Result<Endpoint, BridgeError> {
    if world.terminating_or_deleted(uid) {
        return Err(BridgeError::EntityUnavailable);
    }
    Endpoint::new(id(uid), port).map_err(Into::into)
}
fn bump_revision(state: &mut NetworkState) {
    state.revision = state
        .revision
        .checked_add(1)
        .expect("device network revision exhausted");
}
fn remove_owner(world: &mut World, uid: EntityUid) {
    if let Some(state) = world.resource_mut::<NetworkState>() {
        state.graph.remove_device(id(uid));
        if state.owners.remove(&id(uid)).is_some() {
            bump_revision(state);
        }
    }
}

/// Register a port on a live entity. No caller-provided generation is accepted.
pub fn register_port(
    world: &mut World,
    uid: EntityUid,
    port: &str,
    direction: Direction,
) -> Result<(), BridgeError> {
    let ep = endpoint(world, uid, port)?;
    if port.len() > MAX_PORT_BYTES {
        return Err(BridgeError::LimitExceeded);
    }
    if world
        .resource::<NetworkState>()
        .is_some_and(|state| state.graph.ports.len() >= MAX_PORTS)
    {
        return Err(BridgeError::LimitExceeded);
    }
    if world.resource::<NetworkState>().is_none() {
        return Err(BridgeError::ModuleUnavailable);
    }
    let created = !world.has::<DevicePorts>(uid);
    if created {
        world
            .add_component(uid, DevicePorts)
            .map_err(|error| BridgeError::Component(error.to_string()))?;
        if world.terminating_or_deleted(uid) || !world.has::<DevicePorts>(uid) {
            return Err(BridgeError::EntityUnavailable);
        }
    }
    let result = world
        .resource_mut::<NetworkState>()
        .ok_or(BridgeError::ModuleUnavailable)?
        .graph
        .register(ep, direction);
    if let Err(error) = result {
        if created {
            world.remove_component::<DevicePorts>(uid);
        }
        return Err(error.into());
    }
    world
        .resource_mut::<NetworkState>()
        .ok_or(BridgeError::ModuleUnavailable)?
        .owners
        .insert(id(uid), uid);
    bump_revision(world.resource_mut::<NetworkState>().unwrap());
    Ok(())
}

/// Registers a single output after lifecycle callbacks and owner revalidation.
pub(crate) fn register_output_guarded(
    world: &mut World,
    uid: EntityUid,
    port: &str,
    still_valid: impl Fn(&World, EntityUid) -> bool,
) -> Result<(), BridgeError> {
    register_guarded(world, uid, port, Direction::Output, still_valid)
}

/// Registers one input after lifecycle callbacks and owner revalidation.
pub(crate) fn register_input_guarded(
    world: &mut World,
    uid: EntityUid,
    port: &str,
    still_valid: impl Fn(&World, EntityUid) -> bool,
) -> Result<(), BridgeError> {
    register_guarded(world, uid, port, Direction::Input, still_valid)
}

fn register_guarded(
    world: &mut World,
    uid: EntityUid,
    port: &str,
    direction: Direction,
    still_valid: impl Fn(&World, EntityUid) -> bool,
) -> Result<(), BridgeError> {
    let ep = endpoint(world, uid, port)?;
    let validate = |state: &NetworkState| {
        if ep.port().len() > MAX_PORT_BYTES || state.graph.ports.len() >= MAX_PORTS {
            return Err(BridgeError::LimitExceeded);
        }
        if state.graph.ports.contains_key(&ep) {
            return Err(NetworkError::AlreadyRegistered.into());
        }
        Ok(())
    };
    validate(
        world
            .resource::<NetworkState>()
            .ok_or(BridgeError::ModuleUnavailable)?,
    )?;
    let created = !world.has::<DevicePorts>(uid);
    if created {
        world
            .add_component(uid, DevicePorts)
            .map_err(|e| BridgeError::Component(e.to_string()))?;
    }
    let checked = if world.terminating_or_deleted(uid)
        || !world.has::<DevicePorts>(uid)
        || !still_valid(world, uid)
    {
        Err(BridgeError::EntityUnavailable)
    } else {
        world
            .resource::<NetworkState>()
            .ok_or(BridgeError::ModuleUnavailable)
            .and_then(validate)
    };
    if let Err(error) = checked {
        if created
            && world
                .resource::<NetworkState>()
                .is_none_or(|s| !s.owners.contains_key(&id(uid)))
        {
            world.remove_component::<DevicePorts>(uid);
        }
        return Err(error);
    }
    let state = world
        .resource_mut::<NetworkState>()
        .expect("validated device network");
    state.graph.ports.insert(ep, direction);
    state.owners.insert(id(uid), uid);
    bump_revision(state);
    Ok(())
}

/// Registers one input/output pair as one topology change after validating both.
pub(crate) fn register_port_pair(
    world: &mut World,
    uid: EntityUid,
    input: &str,
    output: &str,
    still_valid: impl Fn(&World, EntityUid) -> bool,
) -> Result<(), BridgeError> {
    let input = endpoint(world, uid, input)?;
    let output = endpoint(world, uid, output)?;
    if input == output {
        return Err(NetworkError::AlreadyRegistered.into());
    }
    if input.port().len() > MAX_PORT_BYTES || output.port().len() > MAX_PORT_BYTES {
        return Err(BridgeError::LimitExceeded);
    }
    fn validate(
        state: &NetworkState,
        input: &Endpoint,
        output: &Endpoint,
    ) -> Result<(), BridgeError> {
        if state.graph.ports.len().saturating_add(2) > MAX_PORTS {
            return Err(BridgeError::LimitExceeded);
        }
        if state.graph.ports.contains_key(input) || state.graph.ports.contains_key(output) {
            return Err(NetworkError::AlreadyRegistered.into());
        }
        Ok(())
    }
    validate(
        world
            .resource::<NetworkState>()
            .ok_or(BridgeError::ModuleUnavailable)?,
        &input,
        &output,
    )?;
    let created = !world.has::<DevicePorts>(uid);
    if created {
        world
            .add_component(uid, DevicePorts)
            .map_err(|error| BridgeError::Component(error.to_string()))?;
        if world.terminating_or_deleted(uid) || !world.has::<DevicePorts>(uid) {
            return Err(BridgeError::EntityUnavailable);
        }
    }
    fn remove_unowned_marker(world: &mut World, uid: EntityUid, created: bool) {
        if created
            && world
                .resource::<NetworkState>()
                .is_none_or(|state| !state.owners.contains_key(&id(uid)))
        {
            world.remove_component::<DevicePorts>(uid);
        }
    }
    if world.terminating_or_deleted(uid) || !still_valid(world, uid) {
        remove_unowned_marker(world, uid, created);
        return Err(BridgeError::EntityUnavailable);
    }
    let checked = world
        .resource::<NetworkState>()
        .ok_or(BridgeError::ModuleUnavailable)
        .and_then(|state| validate(state, &input, &output));
    if let Err(error) = checked {
        remove_unowned_marker(world, uid, created);
        return Err(error);
    }
    let state = world
        .resource_mut::<NetworkState>()
        .expect("validated device network");
    state.graph.ports.insert(input, Direction::Input);
    state.graph.ports.insert(output, Direction::Output);
    state.owners.insert(id(uid), uid);
    bump_revision(state);
    Ok(())
}

/// Connect an output and an input on live entities.
pub fn connect_ports(
    world: &mut World,
    source: EntityUid,
    output: &str,
    target: EntityUid,
    input: &str,
) -> Result<bool, BridgeError> {
    let source = endpoint(world, source, output)?;
    let target = endpoint(world, target, input)?;
    let state = world
        .resource_mut::<NetworkState>()
        .ok_or(BridgeError::ModuleUnavailable)?;
    if !state
        .graph
        .links
        .contains(&(source.clone(), target.clone()))
        && state.graph.links.len() >= MAX_LINKS
    {
        return Err(BridgeError::LimitExceeded);
    }
    let changed = state.graph.connect(&source, &target)?;
    if changed {
        bump_revision(state);
    }
    Ok(changed)
}

/// Remove one directed link between live registered ports. An absent link is a no-op.
/// A real removal changes the topology revision and invalidates older queued signals.
pub fn disconnect_ports(
    world: &mut World,
    source: EntityUid,
    output: &str,
    target: EntityUid,
    input: &str,
) -> Result<bool, BridgeError> {
    let source = endpoint(world, source, output)?;
    let target = endpoint(world, target, input)?;
    let state = world
        .resource_mut::<NetworkState>()
        .ok_or(BridgeError::ModuleUnavailable)?;
    let source_direction = state
        .graph
        .ports
        .get(&source)
        .ok_or(NetworkError::MissingEndpoint)?;
    let target_direction = state
        .graph
        .ports
        .get(&target)
        .ok_or(NetworkError::MissingEndpoint)?;
    if *source_direction != Direction::Output || *target_direction != Direction::Input {
        return Err(NetworkError::WrongDirection.into());
    }
    let changed = state.graph.disconnect(&source, &target);
    if changed {
        bump_revision(state);
    }
    Ok(changed)
}

/// Remove one port and its incident links.
pub fn unregister_port(world: &mut World, uid: EntityUid, port: &str) -> Result<bool, BridgeError> {
    let ep = endpoint(world, uid, port)?;
    let state = world
        .resource_mut::<NetworkState>()
        .ok_or(BridgeError::ModuleUnavailable)?;
    let changed = state.graph.unregister(&ep);
    if changed {
        bump_revision(state);
    }
    Ok(changed)
}

/// Resolve direct deliveries; queued or terminating targets are excluded.
pub fn route_signal(
    world: &World,
    source: EntityUid,
    output: &str,
    payload: &[u8],
) -> Result<Vec<DeviceDelivery>, BridgeError> {
    let source = endpoint(world, source, output)?;
    let state = world
        .resource::<NetworkState>()
        .ok_or(BridgeError::ModuleUnavailable)?;
    Ok(state
        .graph
        .route(&source, payload)?
        .into_iter()
        .filter_map(|delivery| {
            let target = *state.owners.get(&delivery.target.device())?;
            if world.terminating_or_deleted(target) {
                return None;
            }
            Some(DeviceDelivery {
                target,
                port: delivery.target.port().to_owned(),
                payload: delivery.payload,
            })
        })
        .collect())
}

pub(crate) fn has_only_link(
    world: &World,
    source: EntityUid,
    output: &str,
    target: EntityUid,
    input: &str,
) -> bool {
    let (Ok(source), Ok(target)) = (
        endpoint(world, source, output),
        endpoint(world, target, input),
    ) else {
        return false;
    };
    world.resource::<NetworkState>().is_some_and(|state| {
        state
            .graph
            .bounded_targets(&source, 1)
            .is_ok_and(|ports| ports.as_slice() == [target])
    })
}

/// One directed link of the device network between two live owners.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkLinkView {
    pub source: EntityUid,
    pub output: String,
    pub target: EntityUid,
    pub input: String,
}

/// A read-only view of the device network: every entity that owns a port, with its ports and
/// their directions, and every directed link, in a stable order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceNetworkView {
    /// The topology revision the view was read at; any change of ports or links changes it.
    pub revision: u64,
    pub devices: Vec<(EntityUid, Vec<(String, Direction)>)>,
    pub links: Vec<NetworkLinkView>,
}

/// The device network as it is now; `None` when the module is not enabled. Read-only: a setting
/// shows it, for example as an overlay of the station's devices or of a dungeon's mechanisms.
pub fn device_network_view(world: &World) -> Option<DeviceNetworkView> {
    let state = world.resource::<NetworkState>()?;
    let mut devices: BTreeMap<EntityUid, Vec<(String, Direction)>> = BTreeMap::new();
    for (endpoint, direction) in &state.graph.ports {
        if let Some(&owner) = state.owners.get(&endpoint.device())
            && !world.terminating_or_deleted(owner)
        {
            devices
                .entry(owner)
                .or_default()
                .push((endpoint.port().to_owned(), *direction));
        }
    }
    let links = state
        .graph
        .links
        .iter()
        .filter_map(|(source, target)| {
            let from = *state.owners.get(&source.device())?;
            let to = *state.owners.get(&target.device())?;
            (devices.contains_key(&from) && devices.contains_key(&to)).then(|| NetworkLinkView {
                source: from,
                output: source.port().to_owned(),
                target: to,
                input: target.port().to_owned(),
            })
        })
        .collect();
    Some(DeviceNetworkView {
        revision: state.revision,
        devices: devices.into_iter().collect(),
        links,
    })
}

/// Signal delivered as a directed ECS event at the input phase of a later tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSignal {
    pub source: EntityUid,
    pub port: String,
    pub payload: Vec<u8>,
}

/// Queue an atomic fanout for a later tick. Any topology mutation cancels old signals.
pub fn enqueue_signal(
    world: &mut World,
    source: EntityUid,
    output: &str,
    payload: &[u8],
) -> Result<usize, BridgeError> {
    enqueue_signal_guarded(world, source, output, payload, None)
}

pub(crate) fn enqueue_signal_guarded(
    world: &mut World,
    source: EntityUid,
    output: &str,
    payload: &[u8],
    guard: Option<DeliveryGuard>,
) -> Result<usize, BridgeError> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(BridgeError::LimitExceeded);
    }
    let ep = endpoint(world, source, output)?;
    let tick = world.current_tick();
    let state = world
        .resource_mut::<NetworkState>()
        .ok_or(BridgeError::ModuleUnavailable)?;
    if state.queue.len() >= MAX_PENDING {
        return Err(BridgeError::LimitExceeded);
    }
    let targets = state.graph.bounded_targets(&ep, MAX_RECIPIENTS)?;
    let mut owners = Vec::with_capacity(targets.len());
    let mut ports = Vec::with_capacity(targets.len());
    for target in targets {
        if let Some(owner) = state.owners.get(&target.device()) {
            owners.push(*owner);
            ports.push(target.port().to_owned());
        }
    }
    let count = owners.len();
    state.queue.push_back(QueuedSignal {
        tick,
        revision: state.revision,
        source,
        targets: owners,
        ports,
        payload: payload.to_vec(),
        guard,
    });
    Ok(count)
}

fn deliver_phase(world: &mut World, _: f32) {
    let tick = world.current_tick();
    let mut pending = Vec::new();
    if let Some(state) = world.resource_mut::<NetworkState>() {
        while state.queue.front().is_some_and(|entry| entry.tick < tick) {
            pending.push(state.queue.pop_front().unwrap());
        }
    }
    for signal in pending {
        for (target, port) in signal.targets.into_iter().zip(signal.ports) {
            if world.terminating_or_deleted(signal.source)
                || world.terminating_or_deleted(target)
                || world
                    .resource::<NetworkState>()
                    .is_none_or(|s| s.revision != signal.revision)
                || signal
                    .guard
                    .is_some_and(|guard| !guard(world, signal.source, target))
            {
                continue;
            }
            world.raise(
                target,
                &mut DeviceSignal {
                    source: signal.source,
                    port,
                    payload: signal.payload.clone(),
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_ecs::{ComponentRegistration, Tick};

    #[derive(Default)]
    struct Receiver;
    impl Component for Receiver {}
    #[derive(Default)]
    struct Received(Vec<DeviceSignal>);
    #[derive(Default)]
    struct Requeue;
    impl Component for Requeue {}
    struct RequeueSystem;
    impl System for RequeueSystem {
        fn initialize(&mut self, init: &mut SystemInit<'_>) {
            init.subscribe::<Requeue, DeviceSignal, _>(|world, _, signal| {
                if signal.payload == b"first" {
                    enqueue_signal(world, signal.source, "out", b"second").unwrap();
                }
            });
        }
    }
    struct ReceiverSystem;
    impl System for ReceiverSystem {
        fn initialize(&mut self, init: &mut SystemInit<'_>) {
            init.subscribe::<Receiver, DeviceSignal, _>(|world, _, signal| {
                world
                    .resource_mut::<Received>()
                    .unwrap()
                    .0
                    .push(signal.clone());
            });
        }
    }

    fn world() -> World {
        let mut builder = World::builder();
        builder
            .register_component(ComponentRegistration::new::<DevicePorts>(
                "DeviceNetworkPorts",
                "device-network",
            ))
            .unwrap();
        builder
            .register_component(ComponentRegistration::new::<Receiver>("Receiver", "test"))
            .unwrap();
        builder
            .register_component(ComponentRegistration::new::<Requeue>("Requeue", "test"))
            .unwrap();
        builder
            .insert_resource(NetworkState::default())
            .insert_resource(Received::default())
            .add_system(Lifecycle)
            .add_system(ReceiverSystem)
            .add_system(RequeueSystem);
        builder.build().unwrap().0
    }

    #[test]
    fn network_view_lists_live_owners_ports_and_links() {
        let mut world = world();
        assert_eq!(
            device_network_view(&world).map(|view| view.devices.len()),
            Some(0)
        );
        let source = world.spawn();
        let target = world.spawn();
        let gone = world.spawn();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "close", Direction::Input).unwrap();
        register_port(&mut world, gone, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "close").unwrap();
        connect_ports(&mut world, source, "out", gone, "in").unwrap();
        world.delete(gone);
        let view = device_network_view(&world).unwrap();
        assert_eq!(
            view.devices,
            vec![
                (source, vec![("out".to_owned(), Direction::Output)]),
                (target, vec![("close".to_owned(), Direction::Input)]),
            ]
        );
        assert_eq!(
            view.links,
            vec![NetworkLinkView {
                source,
                output: "out".into(),
                target,
                input: "close".into(),
            }]
        );
        let revision = view.revision;
        disconnect_ports(&mut world, source, "out", target, "close").unwrap();
        let view = device_network_view(&world).unwrap();
        assert!(view.links.is_empty());
        assert!(view.revision > revision);
    }

    #[test]
    fn queued_signals_wait_one_tick_and_reject_overload_atomically() {
        let mut world = world();
        let source = world.spawn();
        let target = world.spawn();
        world.add_component(target, Receiver).unwrap();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        world.set_current_tick(Tick(1));
        assert_eq!(
            enqueue_signal(&mut world, source, "out", &vec![0; MAX_PAYLOAD_BYTES + 1]),
            Err(BridgeError::LimitExceeded)
        );
        for _ in 0..MAX_PENDING {
            assert_eq!(enqueue_signal(&mut world, source, "out", b"x"), Ok(1));
        }
        assert_eq!(
            enqueue_signal(&mut world, source, "out", b"overflow"),
            Err(BridgeError::LimitExceeded)
        );
        deliver_phase(&mut world, 0.0);
        assert!(world.resource::<Received>().unwrap().0.is_empty());
        world.set_current_tick(Tick(2));
        deliver_phase(&mut world, 0.0);
        let received = &world.resource::<Received>().unwrap().0;
        assert_eq!(received.len(), MAX_PENDING);
        assert!(received.iter().all(|event| event.payload == b"x"));
    }

    #[test]
    fn failed_owner_guard_does_not_advance_revision_or_cancel_queued_signal() {
        let mut world = world();
        let source = world.spawn();
        let target = world.spawn();
        let candidate = world.spawn();
        world.add_component(target, Receiver).unwrap();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        world.set_current_tick(Tick(1));
        enqueue_signal(&mut world, source, "out", b"existing").unwrap();
        let revision = network_revision(&world);
        assert_eq!(
            register_port_pair(&mut world, candidate, "trigger", "out", |_, _| false),
            Err(BridgeError::EntityUnavailable)
        );
        assert_eq!(network_revision(&world), revision);
        assert!(!world.has::<DevicePorts>(candidate));
        world.set_current_tick(Tick(2));
        deliver_phase(&mut world, 0.0);
        assert_eq!(world.resource::<Received>().unwrap().0.len(), 1);
    }

    #[test]
    fn topology_changes_and_round_restart_cancel_queued_signals() {
        let mut world = world();
        let source = world.spawn();
        let target = world.spawn();
        world.add_component(target, Receiver).unwrap();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        world.set_current_tick(Tick(1));
        enqueue_signal(&mut world, source, "out", b"old").unwrap();
        unregister_port(&mut world, target, "in").unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        world.set_current_tick(Tick(2));
        deliver_phase(&mut world, 0.0);
        assert!(world.resource::<Received>().unwrap().0.is_empty());
        enqueue_signal(&mut world, source, "out", b"restart").unwrap();
        world.raise_broadcast(&mut RoundRestartCleanup { round: 1 });
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        world.set_current_tick(Tick(3));
        deliver_phase(&mut world, 0.0);
        assert!(world.resource::<Received>().unwrap().0.is_empty());
    }

    #[test]
    fn signals_enqueued_by_recipient_wait_until_next_tick() {
        let mut world = world();
        let source = world.spawn();
        let target = world.spawn();
        world.add_component(target, Receiver).unwrap();
        world.add_component(target, Requeue).unwrap();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        world.set_current_tick(Tick(1));
        enqueue_signal(&mut world, source, "out", b"first").unwrap();
        world.set_current_tick(Tick(2));
        deliver_phase(&mut world, 0.0);
        deliver_phase(&mut world, 0.0);
        assert_eq!(world.resource::<Received>().unwrap().0.len(), 1);
        world.set_current_tick(Tick(3));
        deliver_phase(&mut world, 0.0);
        let received = &world.resource::<Received>().unwrap().0;
        assert_eq!(received.len(), 2);
        assert_eq!(received[1].payload, b"second");
    }

    #[test]
    fn excessive_fanout_is_rejected_without_enqueuing() {
        let mut world = world();
        let source = world.spawn();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        for _ in 0..=MAX_RECIPIENTS {
            let target = world.spawn();
            register_port(&mut world, target, "in", Direction::Input).unwrap();
            connect_ports(&mut world, source, "out", target, "in").unwrap();
        }
        assert_eq!(
            enqueue_signal(&mut world, source, "out", b"x"),
            Err(BridgeError::Network(NetworkError::TooManyRecipients))
        );
        assert!(world.resource::<NetworkState>().unwrap().queue.is_empty());
    }

    #[test]
    fn graph_and_port_limits_reject_without_mutation() {
        let mut world = world();
        let sources = [world.spawn(), world.spawn(), world.spawn()];
        let target = world.spawn();
        assert_eq!(
            register_port(
                &mut world,
                target,
                &"a".repeat(MAX_PORT_BYTES + 1),
                Direction::Input
            ),
            Err(BridgeError::LimitExceeded)
        );
        for source in sources {
            register_port(&mut world, source, "out", Direction::Output).unwrap();
        }
        for i in 0..MAX_PORTS - sources.len() {
            register_port(&mut world, target, &format!("in{i}"), Direction::Input).unwrap();
        }
        assert_eq!(
            register_port(&mut world, target, "overflow", Direction::Input),
            Err(BridgeError::LimitExceeded)
        );
        for source in &sources[..2] {
            for i in 0..MAX_PORTS - sources.len() {
                connect_ports(&mut world, *source, "out", target, &format!("in{i}")).unwrap();
            }
        }
        let remainder = MAX_LINKS - 2 * (MAX_PORTS - sources.len());
        for i in 0..remainder {
            connect_ports(&mut world, sources[2], "out", target, &format!("in{i}")).unwrap();
        }
        assert_eq!(
            connect_ports(
                &mut world,
                sources[2],
                "out",
                target,
                &format!("in{remainder}")
            ),
            Err(BridgeError::LimitExceeded)
        );
        assert_eq!(
            connect_ports(&mut world, sources[2], "out", target, "in0"),
            Ok(false)
        );
        let state = world.resource::<NetworkState>().unwrap();
        assert_eq!(state.graph.ports.len(), MAX_PORTS);
        assert_eq!(state.graph.links.len(), MAX_LINKS);
    }

    #[test]
    fn deletion_removes_links_and_reused_generation_stays_disconnected() {
        let mut world = world();
        let source = world.spawn();
        let target = world.spawn();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        assert_eq!(
            route_signal(&world, source, "out", b"x").unwrap()[0].target,
            target
        );
        world.delete(target);
        let replacement = world.spawn();
        assert_eq!(replacement.index(), target.index());
        assert_ne!(replacement.generation(), target.generation());
        register_port(&mut world, replacement, "in", Direction::Input).unwrap();
        assert!(
            route_signal(&world, source, "out", b"x")
                .unwrap()
                .is_empty()
        );
        connect_ports(&mut world, source, "out", replacement, "in").unwrap();
        assert_eq!(
            route_signal(&world, source, "out", b"x").unwrap()[0].target,
            replacement
        );
    }

    #[test]
    fn restart_clears_links_and_ports_of_surviving_entities() {
        let mut world = world();
        let source = world.spawn();
        let target = world.spawn();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        world.raise_broadcast(&mut RoundRestartCleanup { round: 1 });
        assert_eq!(
            route_signal(&world, source, "out", b"old"),
            Err(BridgeError::Network(NetworkError::MissingEndpoint))
        );
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        assert!(
            route_signal(&world, source, "out", b"new")
                .unwrap()
                .is_empty()
        );
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        assert_eq!(
            route_signal(&world, source, "out", b"new").unwrap().len(),
            1
        );
        world.raise_broadcast(&mut RoundRestartCleanup { round: 2 });
        assert_eq!(
            route_signal(&world, source, "out", b"old"),
            Err(BridgeError::Network(NetworkError::MissingEndpoint))
        );
    }

    #[test]
    fn reload_and_repeated_ready_do_not_reset_active_links() {
        let mut world = world();
        let source = world.spawn();
        let target = world.spawn();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        DeviceNetworkModule.ready(&mut world).unwrap();
        DeviceNetworkModule.reloaded(&mut world).unwrap();
        assert_eq!(
            route_signal(&world, source, "out", b"x").unwrap()[0].target,
            target
        );
    }

    #[test]
    fn queued_deletion_and_component_removal_disable_deliveries() {
        let mut world = world();
        let source = world.spawn();
        let target = world.spawn();
        register_port(&mut world, source, "out", Direction::Output).unwrap();
        register_port(&mut world, target, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", target, "in").unwrap();
        assert!(world.queue_delete(target));
        assert!(
            route_signal(&world, source, "out", b"x")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            register_port(&mut world, target, "other", Direction::Input),
            Err(BridgeError::EntityUnavailable)
        );
        world.end_tick();
        let next = world.spawn();
        register_port(&mut world, next, "in", Direction::Input).unwrap();
        connect_ports(&mut world, source, "out", next, "in").unwrap();
        assert!(world.remove_component::<DevicePorts>(next));
        assert!(
            route_signal(&world, source, "out", b"x")
                .unwrap()
                .is_empty()
        );
        register_port(&mut world, next, "in", Direction::Input).unwrap();
        assert!(
            route_signal(&world, source, "out", b"x")
                .unwrap()
                .is_empty()
        );
    }
}
