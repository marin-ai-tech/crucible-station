//! Independent directed device-port routing. The caller owns ECS lifecycle and delivery effects.

mod binary_receiver;
mod controls;
mod door_close_sink;
mod ecs_bridge;
mod fire_alarm;
mod gas_alarm;
mod presence_sensor;
mod pressure_alarm;
mod timer;
mod wiring;

pub use binary_receiver::{
    BinaryReceiverDefinition, BinarySignalReceiver, activate_binary_receiver,
    install_binary_receiver,
};
pub use controls::{BinaryDeviceSwitch, DeviceControlsModule, activate_binary_switch};
pub use door_close_sink::{
    CloseCause, CloseSource, DeviceDoorCloseModule, DeviceDoorCloseSink, close_cause,
    has_live_close_input, install_door_close_sink,
};
pub use ecs_bridge::{
    BridgeError, DeviceDelivery, DeviceNetworkModule, DeviceNetworkView, DeviceSignal,
    NetworkLinkView, connect_ports, device_network_view, disconnect_ports, enqueue_signal,
    register_port, route_signal, unregister_port,
};
pub use fire_alarm::{
    DeviceFireAlarm, DeviceFireAlarmModule, FIRE_ALARM_OUTPUT, install_fire_alarm,
};
pub use gas_alarm::{DeviceGasAlarm, DeviceGasAlarmModule, GAS_ALARM_OUTPUT, install_gas_alarm};
pub use presence_sensor::{
    DevicePresenceSensor, DevicePresenceSensorModule, PresenceSnapshot, install_presence_sensor,
    install_presence_target, presence_snapshot,
};
pub use pressure_alarm::{
    DevicePressureAlarm, DevicePressureAlarmModule, PRESSURE_ALARM_OUTPUT, install_pressure_alarm,
    pressure_alarm_latched,
};
pub use timer::{
    DeviceTimer, DeviceTimerDefinition, DeviceTimerModule, DeviceTimerOutcome, TimerResult,
    activate_device_timer, install_device_timer,
};
pub use wiring::{DeviceWiringModule, is_wiring_tool, wire_from_window, wiring_ports};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Generational device identity. Reusing an index with a different generation creates a new ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId {
    pub index: u32,
    pub generation: u32,
}

/// A named port on one specific generation of a device.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Endpoint {
    device: DeviceId,
    port: String,
}

impl Endpoint {
    pub fn new(device: DeviceId, port: impl Into<String>) -> Result<Self, NetworkError> {
        let port = port.into();
        if port.is_empty() {
            return Err(NetworkError::EmptyPort);
        }
        Ok(Self { device, port })
    }
    pub fn device(&self) -> DeviceId {
        self.device
    }
    pub fn port(&self) -> &str {
        &self.port
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkError {
    EmptyPort,
    AlreadyRegistered,
    MissingEndpoint,
    WrongDirection,
    TooManyRecipients,
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyPort => "port ID is empty",
            Self::AlreadyRegistered => "port is already registered",
            Self::MissingEndpoint => "port is not registered",
            Self::WrongDirection => "link requires an output and an input",
            Self::TooManyRecipients => "signal exceeds the recipient limit",
        })
    }
}
impl std::error::Error for NetworkError {}

/// An intended delivery. Routing does not apply it or invoke any device behavior.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub source: Endpoint,
    pub target: Endpoint,
    pub payload: Vec<u8>,
}

/// Directed port graph. Its caller is responsible for removing destroyed devices.
#[derive(Clone, Debug, Default)]
pub struct DeviceNetwork {
    ports: BTreeMap<Endpoint, Direction>,
    links: BTreeSet<(Endpoint, Endpoint)>,
}

impl DeviceNetwork {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        endpoint: Endpoint,
        direction: Direction,
    ) -> Result<(), NetworkError> {
        if self.ports.contains_key(&endpoint) {
            return Err(NetworkError::AlreadyRegistered);
        }
        self.ports.insert(endpoint, direction);
        Ok(())
    }

    /// Returns true only when a new directed link was added.
    pub fn connect(&mut self, source: &Endpoint, target: &Endpoint) -> Result<bool, NetworkError> {
        let source_direction = self
            .ports
            .get(source)
            .ok_or(NetworkError::MissingEndpoint)?;
        let target_direction = self
            .ports
            .get(target)
            .ok_or(NetworkError::MissingEndpoint)?;
        if *source_direction != Direction::Output || *target_direction != Direction::Input {
            return Err(NetworkError::WrongDirection);
        }
        Ok(self.links.insert((source.clone(), target.clone())))
    }

    /// Remove one directed link, returning whether it existed.
    pub fn disconnect(&mut self, source: &Endpoint, target: &Endpoint) -> bool {
        self.links.remove(&(source.clone(), target.clone()))
    }

    /// Remove one port and all incident links, returning whether it existed.
    pub fn unregister(&mut self, endpoint: &Endpoint) -> bool {
        if self.ports.remove(endpoint).is_none() {
            return false;
        }
        self.links
            .retain(|(source, target)| source != endpoint && target != endpoint);
        true
    }

    /// Remove every port on exactly this generation and its incident links.
    pub fn remove_device(&mut self, device: DeviceId) {
        self.ports.retain(|endpoint, _| endpoint.device != device);
        self.links
            .retain(|(source, target)| source.device != device && target.device != device);
    }

    fn bounded_targets(
        &self,
        source: &Endpoint,
        limit: usize,
    ) -> Result<Vec<Endpoint>, NetworkError> {
        match self.ports.get(source) {
            None => return Err(NetworkError::MissingEndpoint),
            Some(Direction::Input) => return Err(NetworkError::WrongDirection),
            Some(Direction::Output) => {}
        }
        let mut targets = Vec::new();
        let first_target = Endpoint {
            device: DeviceId {
                index: 0,
                generation: 0,
            },
            port: String::new(),
        };
        for (_, target) in self
            .links
            .range((source.clone(), first_target)..)
            .take_while(|(from, _)| from == source)
        {
            if targets.len() == limit {
                return Err(NetworkError::TooManyRecipients);
            }
            targets.push(target.clone());
        }
        Ok(targets)
    }

    /// Return direct deliveries ordered by endpoint; does not mutate the graph.
    pub fn route(&self, source: &Endpoint, payload: &[u8]) -> Result<Vec<Delivery>, NetworkError> {
        match self.ports.get(source) {
            None => return Err(NetworkError::MissingEndpoint),
            Some(Direction::Input) => return Err(NetworkError::WrongDirection),
            Some(Direction::Output) => {}
        }
        Ok(self
            .links
            .iter()
            .filter(|(from, _)| from == source)
            .map(|(_, target)| Delivery {
                source: source.clone(),
                target: target.clone(),
                payload: payload.to_vec(),
            })
            .collect())
    }
}
