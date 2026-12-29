//! Cable topology and deterministic energy allocation for grid-local power networks.

mod allocation;
pub mod breach_site;
mod cell_slot;
pub mod contained_engine;
pub mod door_wiring;
mod fuel;
pub mod gas_mixer_control;
pub mod gas_pump_control;
mod grid_construction;
pub mod metered_site;
mod monitor;
pub mod monitor_readout;
mod panel_input;
mod panel_receipt;
mod panel_service;
pub mod portable_source;
pub mod power_site;
mod prototypes;
mod runtime;
pub mod scheduled_breaker;
pub mod scheduled_release;
pub mod scrubber_control;
mod sector_panel;
pub mod solar_control;
mod solar_environment;
mod source_control;
pub mod survey;
pub mod vent_control;

pub use allocation::{
    AllocationError, PowerAllocation, PowerDemand, PowerStorage, PowerSupply, PowerTransfer,
};
pub use cell_slot::{PowerCellSlot, PowerCellSlotModule};
pub use fuel::{PacmanFuelModule, PacmanFuelPort};
pub use grid_construction::register_grid_construction;
pub use monitor::{PowerMonitorPoint, PowerMonitorReading, PowerNetworkReading};
pub use panel_input::{register_grid_panel_input, register_grid_panel_input_with};
pub use panel_receipt::{
    GridRepairReceipt, GridRepairReceiptState, MechanicInput, register_grid_repair_receipts,
};
pub use panel_service::{
    GridPanelAction, GridServicePanel, complete_grid_panel_action, grid_panel_action,
    is_installed_apc, register_grid_service_panel, supports_breaker_service,
};
pub use runtime::{
    BoundCableError, EnergyCell, FixedPowerSource, MeteredPowerSource, PowerCable, PowerCellMount,
    PowerGridError, PowerGridModule, PowerGridReady, PowerGridState, PowerLoad, PowerRelay,
    SolarIncident, SolarPanel, StorageTerminal, VoltageStep, attach_metered_source,
    detach_metered_source, install_bound_cable, install_bound_cables, is_load_powered,
    is_load_powered_with_fixed_feeder, metered_source_connected, read_power_monitor,
    subscribe_load_power,
};
pub use sector_panel::{SectorPanelService, register_sector_panel_service};
pub use solar_environment::{
    MAX_TILT_TENTHS, SolarMount, SolarOccluder, SolarSun, angle_between, map_sun,
    map_sun_direction, map_sun_state, panel_tenths, side_tenths,
};

pub use source_control::{
    may_switch_metered_source, register_source_control, switch_metered_source,
};

use std::collections::{BTreeMap, VecDeque, btree_map::Entry};
use std::fmt;

use crucible_ecs::EntityUid;
use crucible_map::Vector2i;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum VoltageLayer {
    High,
    Medium,
    Low,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CablePosition {
    pub grid: EntityUid,
    pub layer: VoltageLayer,
    pub cell: Vector2i,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    North,
    East,
    South,
    West,
}

impl Side {
    const ALL: [Side; 4] = [Side::North, Side::East, Side::South, Side::West];

    fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::East => Self::West,
            Self::South => Self::North,
            Self::West => Self::East,
        }
    }

    fn neighbor(self, position: CablePosition) -> Option<CablePosition> {
        let Vector2i { x, y } = position.cell;
        let cell = match self {
            Self::North => Vector2i::new(x, y.checked_add(1)?),
            Self::East => Vector2i::new(x.checked_add(1)?, y),
            Self::South => Vector2i::new(x, y.checked_sub(1)?),
            Self::West => Vector2i::new(x.checked_sub(1)?, y),
        };
        Some(CablePosition { cell, ..position })
    }
}

/// Cardinal sides that a cable segment can connect to adjacent cells.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Connections(u8);

impl FromIterator<Side> for Connections {
    fn from_iter<I: IntoIterator<Item = Side>>(sides: I) -> Self {
        sides
            .into_iter()
            .fold(Self::default(), |connections, side| {
                Self(connections.0 | (1 << side as u8))
            })
    }
}

impl Connections {
    pub fn has(self, side: Side) -> bool {
        self.0 & (1 << side as u8) != 0
    }

    /// The sides as a bit mask: 1 north, 2 east, 4 south, 8 west.
    pub fn bits(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TopologyError {
    DuplicateCable(CablePosition),
    MissingConnections(CablePosition),
}

impl fmt::Display for TopologyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateCable(position) => write!(f, "duplicate cable at {position:?}"),
            Self::MissingConnections(position) => {
                write!(f, "cable has no connections at {position:?}")
            }
        }
    }
}
impl std::error::Error for TopologyError {}

/// Identifies one connected component by its smallest cable position in this snapshot.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PowerNetworkId(CablePosition);

/// An immutable snapshot of connected cable components. Only the loader supplies live cables.
#[derive(Debug, Eq, PartialEq)]
pub struct PowerTopology {
    membership: BTreeMap<CablePosition, PowerNetworkId>,
    network_count: usize,
}

impl PowerTopology {
    pub fn build(
        cables: impl IntoIterator<Item = (CablePosition, Connections)>,
    ) -> Result<Self, TopologyError> {
        let mut layout = BTreeMap::new();
        for (position, connections) in cables {
            if connections == Connections::default() {
                return Err(TopologyError::MissingConnections(position));
            }
            if layout.insert(position, connections).is_some() {
                return Err(TopologyError::DuplicateCable(position));
            }
        }

        let mut membership = BTreeMap::new();
        let mut pending = VecDeque::new();
        let mut network_count = 0;
        for &position in layout.keys() {
            let Entry::Vacant(entry) = membership.entry(position) else {
                continue;
            };
            let network = PowerNetworkId(position);
            entry.insert(network);
            network_count += 1;
            pending.push_back(position);
            while let Some(current) = pending.pop_front() {
                let connections = layout[&current];
                for side in Side::ALL.into_iter().filter(|&side| connections.has(side)) {
                    let Some(neighbor) = side.neighbor(current) else {
                        continue;
                    };
                    if layout
                        .get(&neighbor)
                        .is_some_and(|segment| segment.has(side.opposite()))
                        && let Entry::Vacant(entry) = membership.entry(neighbor)
                    {
                        entry.insert(network);
                        pending.push_back(neighbor);
                    }
                }
            }
        }
        Ok(Self {
            membership,
            network_count,
        })
    }

    pub fn network_at(&self, position: CablePosition) -> Option<PowerNetworkId> {
        self.membership.get(&position).copied()
    }

    pub fn network_count(&self) -> usize {
        self.network_count
    }
}

#[cfg(test)]
mod tests {
    use crucible_ecs::World;

    use super::*;
    use Side::{East, North, South, West};
    use VoltageLayer::{High, Low};

    fn cable(grid: EntityUid, layer: VoltageLayer, x: i32, y: i32) -> CablePosition {
        CablePosition {
            grid,
            layer,
            cell: Vector2i::new(x, y),
        }
    }

    #[test]
    fn a_ring_is_one_component_in_any_input_order_and_splits_after_cuts() {
        let grid = World::default().spawn();
        let a = cable(grid, High, 0, 0);
        let b = cable(grid, High, 1, 0);
        let c = cable(grid, High, 1, 1);
        let d = cable(grid, High, 0, 1);
        let ring = [
            (a, [East, North].into_iter().collect()),
            (b, [West, North].into_iter().collect()),
            (c, [South, West].into_iter().collect()),
            (d, [East, South].into_iter().collect()),
        ];
        let first = PowerTopology::build(ring).unwrap();
        assert_eq!(first, PowerTopology::build(ring.into_iter().rev()).unwrap());
        assert_eq!(first.network_count(), 1);
        assert_eq!(first.network_at(c), Some(PowerNetworkId(a)));

        let cut = PowerTopology::build([ring[0], ring[2]]).unwrap();
        assert_eq!(cut.network_count(), 2);
        assert_ne!(cut.network_at(a), cut.network_at(c));
        assert_eq!(cut.network_at(b), None);
    }

    #[test]
    fn only_reciprocal_sides_in_the_same_grid_and_layer_join() {
        let mut world = World::default();
        let grid = world.spawn();
        let other_grid = world.spawn();
        let a = cable(grid, High, i32::MAX - 1, -2);
        let b = cable(grid, High, i32::MAX, -2);
        let low = cable(grid, Low, i32::MAX, -2);
        let other = cable(other_grid, High, i32::MAX, -2);
        let topology = PowerTopology::build([
            (a, [East].into_iter().collect()),
            (b, [East].into_iter().collect()),
            (low, [West].into_iter().collect()),
            (other, [West].into_iter().collect()),
        ])
        .unwrap();
        assert_eq!(topology.network_count(), 4);
    }

    #[test]
    fn duplicates_and_empty_cables_are_rejected() {
        let position = cable(World::default().spawn(), Low, 0, 0);
        let segment = (position, [West].into_iter().collect());
        assert_eq!(
            PowerTopology::build([segment, segment]),
            Err(TopologyError::DuplicateCable(position))
        );
        assert_eq!(
            PowerTopology::build([(position, Connections::default())]),
            Err(TopologyError::MissingConnections(position))
        );
    }
}
