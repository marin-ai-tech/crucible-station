use std::cmp::Reverse;
use std::collections::{BTreeMap, btree_map::Entry};
use std::fmt;

use crucible_ecs::EntityUid;

use crate::{CablePosition, PowerNetworkId, PowerNetworkReading, PowerTopology, VoltageLayer};

/// Energy available from a device at its terminal during one tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerSupply {
    pub device: EntityUid,
    pub terminal: CablePosition,
    pub available: u64,
}

/// Energy requested at a terminal during one tick. Larger priorities are served first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerDemand {
    pub device: EntityUid,
    pub terminal: CablePosition,
    pub requested: u64,
    pub minimum: u64,
    pub priority: i32,
}

/// A lossless, capacity-limited connection between adjacent voltage layers on one grid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerTransfer {
    pub device: EntityUid,
    pub input: CablePosition,
    pub output: CablePosition,
    pub capacity: u64,
}

/// An energy buffer with separate charge and discharge terminals.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerStorage {
    pub device: EntityUid,
    pub input: CablePosition,
    pub output: CablePosition,
    pub capacity: u64,
    pub stored: u64,
    pub charge_limit: u64,
    pub discharge_limit: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllocationError {
    DuplicateSupply(EntityUid),
    DuplicateDemand(EntityUid),
    InvalidMinimum(EntityUid),
    DuplicateTransfer(EntityUid),
    InvalidTransfer(EntityUid),
    DuplicateStorage(EntityUid),
    InvalidStorage(EntityUid),
}

impl fmt::Display for AllocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateSupply(device) => write!(f, "duplicate supply for {device:?}"),
            Self::DuplicateDemand(device) => write!(f, "duplicate demand for {device:?}"),
            Self::InvalidMinimum(device) => write!(f, "minimum exceeds demand for {device:?}"),
            Self::DuplicateTransfer(device) => write!(f, "duplicate transfer for {device:?}"),
            Self::InvalidTransfer(device) => write!(f, "invalid transfer terminals for {device:?}"),
            Self::DuplicateStorage(device) => write!(f, "duplicate storage for {device:?}"),
            Self::InvalidStorage(device) => {
                write!(f, "invalid storage or terminals for {device:?}")
            }
        }
    }
}

impl std::error::Error for AllocationError {}

/// One tick's allocation. Present terminals get zero when disconnected or unserved.
#[derive(Debug, Eq, PartialEq)]
pub struct PowerAllocation {
    drawn: BTreeMap<EntityUid, u64>,
    delivered: BTreeMap<EntityUid, u64>,
    transferred: BTreeMap<EntityUid, u64>,
    charged: BTreeMap<EntityUid, u64>,
    discharged: BTreeMap<EntityUid, u64>,
}

impl PowerAllocation {
    pub fn drawn_from(&self, device: EntityUid) -> Option<u64> {
        self.drawn.get(&device).copied()
    }

    pub fn delivered_to(&self, device: EntityUid) -> Option<u64> {
        self.delivered.get(&device).copied()
    }

    pub fn transferred_by(&self, device: EntityUid) -> Option<u64> {
        self.transferred.get(&device).copied()
    }

    /// Amount charged and discharged, respectively, for one storage device.
    pub fn storage_flow(&self, device: EntityUid) -> Option<(u64, u64)> {
        Some((*self.charged.get(&device)?, *self.discharged.get(&device)?))
    }
}

#[derive(Default)]
struct NetworkAllocation {
    supplies: Vec<PowerSupply>,
    reserves: Vec<PowerSupply>,
    incoming: Vec<(PowerNetworkId, PowerTransfer)>,
}

enum Debit {
    Supply(EntityUid, u64),
    Reserve(EntityUid, u64),
    Transfer(EntityUid, u64),
}

#[derive(Clone, Copy)]
enum AvailablePower {
    Supply,
    Reserve,
}

fn draw(
    networks: &BTreeMap<PowerNetworkId, NetworkAllocation>,
    network: PowerNetworkId,
    requested: u64,
    allocation: &mut PowerAllocation,
    debits: &mut Vec<Debit>,
    power: AvailablePower,
) -> u64 {
    if requested == 0 {
        return 0;
    }
    let Some(network) = networks.get(&network) else {
        return 0;
    };
    let mut remaining = requested;
    let (sources, ledger) = match power {
        AvailablePower::Supply => (&network.supplies, &mut allocation.drawn),
        AvailablePower::Reserve => (&network.reserves, &mut allocation.discharged),
    };
    for supply in sources {
        if remaining == 0 {
            break;
        }
        let drawn = ledger.get_mut(&supply.device).unwrap();
        let amount = remaining.min(supply.available - *drawn);
        if amount != 0 {
            *drawn += amount;
            debits.push(match power {
                AvailablePower::Supply => Debit::Supply(supply.device, amount),
                AvailablePower::Reserve => Debit::Reserve(supply.device, amount),
            });
            remaining -= amount;
        }
    }
    for &(upstream, transfer) in &network.incoming {
        if remaining == 0 {
            break;
        }
        let amount = remaining.min(transfer.capacity - allocation.transferred[&transfer.device]);
        if amount == 0 {
            continue;
        }
        // Each upstream step moves to a strictly higher voltage layer, at most twice.
        let provided = draw(networks, upstream, amount, allocation, debits, power);
        if provided != 0 {
            *allocation.transferred.get_mut(&transfer.device).unwrap() += provided;
            debits.push(Debit::Transfer(transfer.device, provided));
            remaining -= provided;
        }
    }
    requested - remaining
}

impl PowerTopology {
    /// Compute deliveries and actual source draws without writing to device state.
    /// Ties between loads and the order of source draws use the full entity ID.
    pub fn allocate(
        &self,
        supplies: impl IntoIterator<Item = PowerSupply>,
        demands: impl IntoIterator<Item = PowerDemand>,
    ) -> Result<PowerAllocation, AllocationError> {
        self.allocate_with_transfers(supplies, demands, [])
    }

    /// Allocate higher-priority loads first, drawing from local supplies before upstream relays.
    /// Partial draws below a load's minimum are returned to every source and relay they used.
    pub fn allocate_with_transfers(
        &self,
        supplies: impl IntoIterator<Item = PowerSupply>,
        demands: impl IntoIterator<Item = PowerDemand>,
        transfers: impl IntoIterator<Item = PowerTransfer>,
    ) -> Result<PowerAllocation, AllocationError> {
        self.allocate_with_storage(supplies, demands, transfers, [])
    }

    /// Serve loads from fixed supply, then reserve. Recharge from the remaining fixed supply.
    /// A buffer never charges from another buffer or while discharging in the same tick.
    pub fn allocate_with_storage(
        &self,
        supplies: impl IntoIterator<Item = PowerSupply>,
        demands: impl IntoIterator<Item = PowerDemand>,
        transfers: impl IntoIterator<Item = PowerTransfer>,
        storage: impl IntoIterator<Item = PowerStorage>,
    ) -> Result<PowerAllocation, AllocationError> {
        self.allocate_monitored(supplies, demands, transfers, storage, &mut BTreeMap::new())
    }

    pub(crate) fn allocate_monitored(
        &self,
        supplies: impl IntoIterator<Item = PowerSupply>,
        demands: impl IntoIterator<Item = PowerDemand>,
        transfers: impl IntoIterator<Item = PowerTransfer>,
        storage: impl IntoIterator<Item = PowerStorage>,
        readings: &mut BTreeMap<PowerNetworkId, PowerNetworkReading>,
    ) -> Result<PowerAllocation, AllocationError> {
        let mut networks = BTreeMap::<PowerNetworkId, NetworkAllocation>::new();
        let mut drawn = BTreeMap::new();
        for supply in supplies {
            let Entry::Vacant(entry) = drawn.entry(supply.device) else {
                return Err(AllocationError::DuplicateSupply(supply.device));
            };
            entry.insert(0);
            if let Some(network) = self.network_at(supply.terminal) {
                networks.entry(network).or_default().supplies.push(supply);
            }
        }

        let mut delivered = BTreeMap::new();
        let mut connected_demands = Vec::new();
        for demand in demands {
            if demand.minimum > demand.requested {
                return Err(AllocationError::InvalidMinimum(demand.device));
            }
            let Entry::Vacant(entry) = delivered.entry(demand.device) else {
                return Err(AllocationError::DuplicateDemand(demand.device));
            };
            entry.insert(0);
            if let Some(network) = self.network_at(demand.terminal) {
                connected_demands.push((network, demand));
            }
        }

        let mut transferred = BTreeMap::new();
        for relay in transfers {
            if relay.input.grid != relay.output.grid
                || !matches!(
                    (relay.input.layer, relay.output.layer),
                    (VoltageLayer::High, VoltageLayer::Medium)
                        | (VoltageLayer::Medium, VoltageLayer::Low)
                )
            {
                return Err(AllocationError::InvalidTransfer(relay.device));
            }
            let Entry::Vacant(entry) = transferred.entry(relay.device) else {
                return Err(AllocationError::DuplicateTransfer(relay.device));
            };
            entry.insert(0);
            if let Some((input, output)) = self
                .network_at(relay.input)
                .zip(self.network_at(relay.output))
            {
                networks
                    .entry(output)
                    .or_default()
                    .incoming
                    .push((input, relay));
            }
        }

        let mut charged = BTreeMap::new();
        let mut discharged = BTreeMap::new();
        let mut charging = Vec::new();
        let mut observed_reserves = Vec::new();
        for buffer in storage {
            if buffer.input.grid != buffer.output.grid || buffer.stored > buffer.capacity {
                return Err(AllocationError::InvalidStorage(buffer.device));
            }
            if discharged.insert(buffer.device, 0).is_some() {
                return Err(AllocationError::DuplicateStorage(buffer.device));
            }
            charged.insert(buffer.device, 0);
            if let Some(network) = self.network_at(buffer.input) {
                charging.push((network, buffer));
            }
            if let Some(network) = self.network_at(buffer.output) {
                if buffer.discharge_limit > 0 && readings.contains_key(&network) {
                    observed_reserves.push((network, buffer));
                }
                networks
                    .entry(network)
                    .or_default()
                    .reserves
                    .push(PowerSupply {
                        device: buffer.device,
                        terminal: buffer.output,
                        available: buffer.stored.min(buffer.discharge_limit),
                    });
            }
        }

        for network in networks.values_mut() {
            network
                .supplies
                .sort_unstable_by_key(|source| source.device);
            network
                .reserves
                .sort_unstable_by_key(|source| source.device);
            network
                .incoming
                .sort_unstable_by_key(|(_, relay)| relay.device);
        }
        connected_demands.sort_unstable_by_key(|(_, load)| (Reverse(load.priority), load.device));
        let mut allocation = PowerAllocation {
            drawn,
            delivered,
            transferred,
            charged,
            discharged,
        };
        let mut debits = Vec::new();
        for &(network, demand) in &connected_demands {
            let supplied = draw(
                &networks,
                network,
                demand.requested,
                &mut allocation,
                &mut debits,
                AvailablePower::Supply,
            );
            let supplied = supplied
                + draw(
                    &networks,
                    network,
                    demand.requested - supplied,
                    &mut allocation,
                    &mut debits,
                    AvailablePower::Reserve,
                );
            if supplied >= demand.minimum {
                allocation.delivered.insert(demand.device, supplied);
            } else {
                for debit in &debits {
                    match *debit {
                        Debit::Supply(device, amount) => {
                            *allocation.drawn.get_mut(&device).unwrap() -= amount
                        }
                        Debit::Reserve(device, amount) => {
                            *allocation.discharged.get_mut(&device).unwrap() -= amount
                        }
                        Debit::Transfer(device, amount) => {
                            *allocation.transferred.get_mut(&device).unwrap() -= amount
                        }
                    }
                }
            }
            debits.clear();
        }
        charging.sort_unstable_by_key(|(_, buffer)| buffer.device);
        for (network, buffer) in charging {
            if allocation.discharged[&buffer.device] == 0 {
                let requested = (buffer.capacity - buffer.stored).min(buffer.charge_limit);
                let charge = draw(
                    &networks,
                    network,
                    requested,
                    &mut allocation,
                    &mut debits,
                    AvailablePower::Supply,
                );
                allocation.charged.insert(buffer.device, charge);
                debits.clear();
            }
        }
        if !readings.is_empty() {
            for (id, reading) in readings.iter_mut() {
                if let Some(network) = networks.get(id) {
                    reading.supplied =
                        network
                            .supplies
                            .iter()
                            .map(|source| u128::from(allocation.drawn[&source.device]))
                            .chain(network.incoming.iter().map(|(_, relay)| {
                                u128::from(allocation.transferred[&relay.device])
                            }))
                            .chain(
                                network.reserves.iter().map(|reserve| {
                                    u128::from(allocation.discharged[&reserve.device])
                                }),
                            )
                            .sum();
                }
            }
            for (network, demand) in connected_demands {
                if let Some(reading) = readings.get_mut(&network) {
                    let delivered = allocation.delivered[&demand.device];
                    reading.requested += u128::from(demand.requested);
                    reading.delivered += u128::from(delivered);
                    reading.unpowered_loads += usize::from(
                        demand.requested > 0 && (delivered == 0 || delivered < demand.minimum),
                    );
                }
            }
            for (network, buffer) in observed_reserves {
                let (charged, discharged) = allocation.storage_flow(buffer.device).unwrap();
                readings.get_mut(&network).unwrap().reserve +=
                    u128::from(buffer.stored - discharged + charged);
            }
        }
        Ok(allocation)
    }
}

#[cfg(test)]
mod tests {
    use crucible_ecs::World;
    use crucible_map::Vector2i;

    use super::*;
    use crate::{Side, VoltageLayer};

    fn low_voltage(grid: EntityUid, x: i32) -> CablePosition {
        CablePosition {
            grid,
            layer: VoltageLayer::Low,
            cell: Vector2i::new(x, 0),
        }
    }

    #[test]
    fn deficit_resolves_by_priority_then_entity_without_overflow() {
        let mut world = World::default();
        let position = low_voltage(world.spawn(), 0);
        let topology =
            PowerTopology::build([(position, [Side::East].into_iter().collect())]).unwrap();
        let supply = |device, available| PowerSupply {
            device,
            terminal: position,
            available,
        };
        let demand = |device, requested, minimum, priority| PowerDemand {
            device,
            terminal: position,
            requested,
            minimum,
            priority,
        };
        let source_a = supply(world.spawn(), u64::MAX);
        let source_b = supply(world.spawn(), u64::MAX);
        let first = demand(world.spawn(), u64::MAX, u64::MAX, 10);
        let second = demand(world.spawn(), u64::MAX - 3, 1, 10);
        let skipped = demand(world.spawn(), u64::MAX, 4, 5);
        let last = demand(world.spawn(), 10, 1, 0);
        let demands = [first, second, skipped, last];
        let allocation = topology.allocate([source_a, source_b], demands).unwrap();
        assert_eq!(
            allocation,
            topology
                .allocate([source_b, source_a], demands.into_iter().rev())
                .unwrap()
        );
        assert_eq!(allocation.delivered_to(first.device), Some(u64::MAX));
        assert_eq!(allocation.delivered_to(second.device), Some(u64::MAX - 3));
        assert_eq!(allocation.delivered_to(skipped.device), Some(0));
        assert_eq!(allocation.delivered_to(last.device), Some(3));
        let delivered: u128 = demands
            .into_iter()
            .map(|load| u128::from(allocation.delivered_to(load.device).unwrap()))
            .sum();
        let drawn: u128 = [source_a, source_b]
            .into_iter()
            .map(|source| u128::from(allocation.drawn_from(source.device).unwrap()))
            .sum();
        assert_eq!(drawn, 2 * u128::from(u64::MAX));
        assert_eq!(drawn, delivered);
    }

    #[test]
    fn breaking_a_connected_path_isolates_the_downstream_load_until_reconnected() {
        let mut world = World::default();
        let grid = world.spawn();
        let input = low_voltage(grid, 0);
        let bridge = low_voltage(grid, 1);
        let output = low_voltage(grid, 2);
        let cable = [Side::West, Side::East].into_iter().collect();
        let source = PowerSupply {
            device: world.spawn(),
            terminal: input,
            available: 10,
        };
        let load = PowerDemand {
            device: world.spawn(),
            terminal: output,
            requested: 7,
            minimum: 7,
            priority: 0,
        };
        for (cables, expected) in [
            (vec![(input, cable), (bridge, cable), (output, cable)], 7),
            (vec![(input, cable), (output, cable)], 0),
            (vec![(input, cable)], 0),
            (vec![(input, cable), (bridge, cable), (output, cable)], 7),
        ] {
            let allocation = PowerTopology::build(cables)
                .unwrap()
                .allocate([source], [load])
                .unwrap();
            assert_eq!(allocation.delivered_to(load.device), Some(expected));
            assert_eq!(allocation.drawn_from(source.device), Some(expected));
        }
    }

    #[test]
    fn invalid_inputs_never_produce_an_allocation() {
        let mut world = World::default();
        let position = low_voltage(world.spawn(), 0);
        let topology = PowerTopology::build([]).unwrap();
        let supply = PowerSupply {
            device: world.spawn(),
            terminal: position,
            available: 5,
        };
        let demand = PowerDemand {
            device: world.spawn(),
            terminal: position,
            requested: 1,
            minimum: 1,
            priority: 0,
        };
        assert_eq!(
            topology.allocate([supply, supply], []),
            Err(AllocationError::DuplicateSupply(supply.device))
        );
        assert_eq!(
            topology.allocate([], [demand, demand]),
            Err(AllocationError::DuplicateDemand(demand.device))
        );
        assert_eq!(
            topology.allocate(
                [],
                [PowerDemand {
                    minimum: 2,
                    ..demand
                }]
            ),
            Err(AllocationError::InvalidMinimum(demand.device))
        );
    }

    #[test]
    fn constrained_voltage_chain_rolls_back_a_rejected_load() {
        let mut world = World::default();
        let low = low_voltage(world.spawn(), 0);
        let high = CablePosition {
            layer: VoltageLayer::High,
            ..low
        };
        let medium = CablePosition {
            layer: VoltageLayer::Medium,
            ..low
        };
        let edges = [Side::East].into_iter().collect();
        let topology =
            PowerTopology::build([(high, edges), (medium, edges), (low, edges)]).unwrap();
        let source = PowerSupply {
            device: world.spawn(),
            terminal: high,
            available: 20,
        };
        let substation = PowerTransfer {
            device: world.spawn(),
            input: high,
            output: medium,
            capacity: 8,
        };
        let panel = PowerTransfer {
            device: world.spawn(),
            input: medium,
            output: low,
            capacity: 6,
        };
        let rejected = PowerDemand {
            device: world.spawn(),
            terminal: low,
            requested: 7,
            minimum: 7,
            priority: 10,
        };
        let served = PowerDemand {
            device: world.spawn(),
            requested: 6,
            minimum: 6,
            priority: 2,
            ..rejected
        };
        let high_load = PowerDemand {
            device: world.spawn(),
            terminal: high,
            requested: 20,
            minimum: 0,
            priority: 1,
        };
        let result = topology
            .allocate_with_transfers([source], [rejected, served, high_load], [substation, panel])
            .unwrap();
        assert_eq!(result.delivered_to(rejected.device), Some(0));
        assert_eq!(result.delivered_to(served.device), Some(6));
        assert_eq!(result.delivered_to(high_load.device), Some(14));
        assert_eq!(result.transferred_by(panel.device), Some(6));
        assert_eq!(result.transferred_by(substation.device), Some(6));
        assert_eq!(result.drawn_from(source.device), Some(20));
        assert_eq!(
            result,
            topology
                .allocate_with_transfers(
                    [source],
                    [high_load, served, rejected],
                    [panel, substation]
                )
                .unwrap()
        );
    }

    #[test]
    fn transfer_needs_both_terminals_and_cannot_move_power_to_a_higher_layer() {
        let mut world = World::default();
        let low = low_voltage(world.spawn(), 0);
        let medium = CablePosition {
            layer: VoltageLayer::Medium,
            ..low
        };
        let edges = [Side::East].into_iter().collect();
        let topology = PowerTopology::build([(low, edges)]).unwrap();
        let relay = PowerTransfer {
            device: world.spawn(),
            input: medium,
            output: low,
            capacity: 30,
        };
        let load = PowerDemand {
            device: world.spawn(),
            terminal: low,
            requested: 10,
            minimum: 10,
            priority: 0,
        };
        let allocation = topology
            .allocate_with_transfers([], [load], [relay])
            .unwrap();
        assert_eq!(allocation.transferred_by(relay.device), Some(0));
        assert_eq!(allocation.delivered_to(load.device), Some(0));
        let reversed = PowerTransfer {
            input: low,
            output: medium,
            ..relay
        };
        let cross_grid = PowerTransfer {
            output: CablePosition {
                grid: world.spawn(),
                ..low
            },
            ..relay
        };
        for invalid in [reversed, cross_grid] {
            assert_eq!(
                topology.allocate_with_transfers([], [load], [invalid]),
                Err(AllocationError::InvalidTransfer(relay.device))
            );
        }
    }

    #[test]
    fn storage_covers_deficits_and_recharges_only_from_surplus_fixed_supply() {
        let mut world = World::default();
        let low = low_voltage(world.spawn(), 0);
        let edges = [Side::East].into_iter().collect();
        let topology = PowerTopology::build([(low, edges)]).unwrap();
        let source = PowerSupply {
            device: world.spawn(),
            terminal: low,
            available: 5,
        };
        let load = PowerDemand {
            device: world.spawn(),
            terminal: low,
            requested: 10,
            minimum: 10,
            priority: 0,
        };
        let reserve = PowerStorage {
            device: world.spawn(),
            input: low,
            output: low,
            capacity: 12,
            stored: 8,
            charge_limit: 6,
            discharge_limit: 6,
        };
        let empty = PowerStorage {
            device: world.spawn(),
            stored: 0,
            ..reserve
        };

        let result = topology
            .allocate_with_storage([source], [load], [], [reserve, empty])
            .unwrap();
        assert_eq!(result.drawn_from(source.device), Some(5));
        assert_eq!(result.delivered_to(load.device), Some(10));
        assert_eq!(result.storage_flow(reserve.device), Some((0, 5)));
        assert_eq!(result.storage_flow(empty.device), Some((0, 0)));

        let result = topology
            .allocate_with_storage([], [load], [], [reserve, empty])
            .unwrap();
        assert_eq!(result.delivered_to(load.device), Some(0));
        assert_eq!(result.storage_flow(reserve.device), Some((0, 0)));
        assert_eq!(result.storage_flow(empty.device), Some((0, 0)));

        let source = PowerSupply {
            available: 22,
            ..source
        };
        let result = topology
            .allocate_with_storage([source], [load], [], [empty, reserve])
            .unwrap();
        assert_eq!(result.delivered_to(load.device), Some(10));
        assert_eq!(result.storage_flow(reserve.device), Some((4, 0)));
        assert_eq!(result.storage_flow(empty.device), Some((6, 0)));
        assert_eq!(result.drawn_from(source.device), Some(20));
    }
}
