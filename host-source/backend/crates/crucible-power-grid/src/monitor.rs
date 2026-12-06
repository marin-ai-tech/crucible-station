use crucible_ecs::{Component, Tick};

use crate::{CablePosition, StorageTerminal};

/// An anchored device observes only the cable at this grid-relative terminal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerMonitorPoint {
    pub terminal: StorageTerminal,
}

impl Component for PowerMonitorPoint {}

/// Totals for one cable component from a single committed allocation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PowerNetworkReading {
    /// Actual input from local sources, incoming relays and local storage discharge.
    pub supplied: u128,
    pub requested: u128,
    pub delivered: u128,
    /// Charge remaining after the tick in storage that can discharge to this network.
    pub reserve: u128,
    pub unpowered_loads: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerMonitorReading {
    pub tick: Tick,
    pub connection: CablePosition,
    /// Absent when the monitor terminal has no cable.
    pub network: Option<PowerNetworkReading>,
}
