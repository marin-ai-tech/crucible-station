//! Tick-scoped gas and heat transport for explicitly mounted atmosphere devices.

use std::collections::BTreeSet;

use crucible_ecs::{EntityUid, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};

use crate::gas_observer::mounted_map;
use crate::{CellKey, Environment, GasVessel, catalog, state};

fn mounted_pair(
    world: &World,
    inlet_owner: EntityUid,
    outlet_owner: EntityUid,
    inlet: CellKey,
    outlet: CellKey,
) -> bool {
    inlet_owner != outlet_owner
        && inlet != outlet
        && inlet.grid == outlet.grid
        && mounted_map(world, inlet, inlet_owner)
            .is_some_and(|map| mounted_map(world, outlet, outlet_owner) == Some(map))
}

fn cells_exist(environment: &Environment, inlet: CellKey, outlet: CellKey) -> bool {
    environment.cells.contains_key(&inlet) && environment.cells.contains_key(&outlet)
}

/// Move at most the specified quantity of one species to an existing waste
/// cell. The solver moves only the amount and energy actually extracted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectiveGasTransfer {
    pub device: EntityUid,
    pub waste: EntityUid,
    pub inlet: CellKey,
    pub outlet: CellKey,
    pub substance: String,
    pub limit_quanta: u64,
}

impl SelectiveGasTransfer {
    /// Check the live mounts, declared species and both current atmosphere cells.
    pub fn is_configured(&self, world: &World) -> bool {
        self.limit_quanta > 0
            && self.valid(world)
            && world
                .resource::<Environment>()
                .is_some_and(|env| cells_exist(env, self.inlet, self.outlet))
    }

    fn valid(&self, world: &World) -> bool {
        mounted_pair(world, self.device, self.waste, self.inlet, self.outlet)
            && catalog(world).is_ok_and(|catalog| catalog.has_substance(&self.substance))
    }
}

/// Carry a proportional batch from the mounted supply to the mounted vent.
/// Refuse the whole batch if the resulting outlet pressure would exceed its
/// authored limit. The amount is in mixture quanta and the pressure limit in milli-kPa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BulkGasTransfer {
    pub supply: EntityUid,
    pub vent: EntityUid,
    pub inlet: CellKey,
    pub outlet: CellKey,
    pub limit_quanta: u64,
    pub outlet_limit_milli_kpa: u32,
}

impl BulkGasTransfer {
    pub fn is_configured(&self, world: &World) -> bool {
        self.limit_quanta > 0
            && self.outlet_limit_milli_kpa > 0
            && self.valid(world)
            && world
                .resource::<Environment>()
                .is_some_and(|env| cells_exist(env, self.inlet, self.outlet))
    }

    fn valid(&self, world: &World) -> bool {
        mounted_pair(world, self.supply, self.vent, self.inlet, self.outlet)
    }
}

/// One exact feed per solver tick, in game mixture quanta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GasMixerFeed {
    pub owner: EntityUid,
    pub cell: CellKey,
    pub take_quanta: u64,
}

/// One atomic batch from two mounted feeds into a third, mounted mixing chamber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GasMixerTransfer {
    pub mixer: EntityUid,
    pub feeds: [GasMixerFeed; 2],
    pub outlet: CellKey,
    pub outlet_limit_milli_kpa: u32,
}

impl GasMixerTransfer {
    pub fn is_configured(&self, world: &World) -> bool {
        self.outlet_limit_milli_kpa > 0
            && self.feeds.iter().all(|feed| feed.take_quanta > 0)
            && self.valid(world)
            && world.resource::<Environment>().is_some_and(|env| {
                env.cells.contains_key(&self.outlet)
                    && self
                        .feeds
                        .iter()
                        .all(|feed| env.cells.contains_key(&feed.cell))
            })
    }

    fn valid(&self, world: &World) -> bool {
        let [left, right] = self.feeds;
        left.cell != right.cell
            && left.owner != right.owner
            && self
                .feeds
                .iter()
                .all(|feed| mounted_pair(world, feed.owner, self.mixer, feed.cell, self.outlet))
    }
}

/// Pump heat without carrying gas. The thermostat floor is in millikelvin
/// and the per-step heat limit is in the same quanta as cell energy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellHeatTransfer {
    pub cooler: EntityUid,
    pub radiator: EntityUid,
    pub cold: CellKey,
    pub reject: CellKey,
    pub heat_limit: u64,
    pub minimum_millikelvin: u32,
}

impl CellHeatTransfer {
    pub fn is_configured(&self, world: &World) -> bool {
        self.heat_limit > 0
            && self.minimum_millikelvin > 0
            && self.valid(world)
            && world
                .resource::<Environment>()
                .is_some_and(|env| cells_exist(env, self.cold, self.reject))
    }

    fn valid(&self, world: &World) -> bool {
        mounted_pair(world, self.cooler, self.radiator, self.cold, self.reject)
    }
}

/// A proportional batch from one mounted inlet into an entity-owned vessel.
/// The caller must keep the exact port attachment and actuator power valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VesselFillTransfer {
    pub pump: EntityUid,
    pub inlet: CellKey,
    pub vessel: EntityUid,
    pub limit_quanta: u64,
}

impl VesselFillTransfer {
    pub fn is_configured(&self, world: &World) -> bool {
        self.limit_quanta > 0
            && self.valid(world)
            && world
                .resource::<Environment>()
                .is_some_and(|env| env.cells.contains_key(&self.inlet))
    }

    fn valid(&self, world: &World) -> bool {
        self.pump != self.vessel
            && mounted_map(world, self.inlet, self.pump).is_some()
            && !world.terminating_or_deleted(self.vessel)
            && world.has::<GasVessel>(self.vessel)
    }
}

pub(super) enum GasTransfer {
    Selective(
        SelectiveGasTransfer,
        fn(&World, &SelectiveGasTransfer) -> bool,
    ),
    Bulk(BulkGasTransfer, fn(&World, &BulkGasTransfer) -> bool),
    Mixer(GasMixerTransfer, fn(&World, &GasMixerTransfer) -> bool),
    Fill(VesselFillTransfer, fn(&World, &VesselFillTransfer) -> bool),
    Heat(CellHeatTransfer, fn(&World, &CellHeatTransfer) -> bool),
}

impl GasTransfer {
    fn device(&self) -> EntityUid {
        match self {
            Self::Selective(transfer, _) => transfer.device,
            Self::Bulk(transfer, _) => transfer.vent,
            Self::Mixer(transfer, _) => transfer.mixer,
            Self::Fill(transfer, _) => transfer.pump,
            Self::Heat(transfer, _) => transfer.radiator,
        }
    }

    pub(super) fn endpoints(&self) -> impl Iterator<Item = CellKey> {
        let (primary, secondary, third) = match self {
            Self::Selective(transfer, _) => (transfer.inlet, Some(transfer.outlet), None),
            Self::Bulk(transfer, _) => (transfer.inlet, Some(transfer.outlet), None),
            Self::Mixer(transfer, _) => (
                transfer.feeds[0].cell,
                Some(transfer.feeds[1].cell),
                Some(transfer.outlet),
            ),
            Self::Fill(transfer, _) => (transfer.inlet, None, None),
            Self::Heat(transfer, _) => (transfer.cold, Some(transfer.reject), None),
        };
        [Some(primary), secondary, third].into_iter().flatten()
    }

    fn allowed(&self, world: &World) -> bool {
        match self {
            Self::Selective(transfer, guard) => transfer.valid(world) && guard(world, transfer),
            Self::Bulk(transfer, guard) => transfer.valid(world) && guard(world, transfer),
            Self::Mixer(transfer, guard) => transfer.valid(world) && guard(world, transfer),
            Self::Fill(transfer, guard) => transfer.valid(world) && guard(world, transfer),
            Self::Heat(transfer, guard) => transfer.valid(world) && guard(world, transfer),
        }
    }
}

/// Queue one fill for the current atmosphere tick.
/// The guard runs again while the environment resource is temporarily removed.
pub fn queue_vessel_fill(
    world: &mut World,
    transfer: VesselFillTransfer,
    allowed: fn(&World, &VesselFillTransfer) -> bool,
) -> bool {
    transfer.is_configured(world)
        && allowed(world, &transfer)
        && queue(world, GasTransfer::Fill(transfer, allowed))
}

pub(super) struct PendingGasTransfer {
    pub(super) transfer: GasTransfer,
    tick: Tick,
    round: u32,
}

fn active_round(world: &World) -> Option<u32> {
    world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
}

/// Submit at most one request per device for the current atmosphere step.
/// The caller's runtime authority is checked at submission and before entering
/// the solver. Failed steps consume the request.
pub fn queue_selective_gas_transfer(
    world: &mut World,
    transfer: SelectiveGasTransfer,
    allowed: fn(&World, &SelectiveGasTransfer) -> bool,
) -> bool {
    transfer.is_configured(world)
        && allowed(world, &transfer)
        && queue(world, GasTransfer::Selective(transfer, allowed))
}

/// Submit a finite, power-gated bulk batch for this tick, under the same
/// lifetime and atomicity rules as a selective transfer.
pub fn queue_bulk_gas_transfer(
    world: &mut World,
    transfer: BulkGasTransfer,
    allowed: fn(&World, &BulkGasTransfer) -> bool,
) -> bool {
    transfer.is_configured(world)
        && allowed(world, &transfer)
        && queue(world, GasTransfer::Bulk(transfer, allowed))
}

/// Queue a mixer batch under the same round, device and power guard as other transfers.
pub fn queue_gas_mixer_transfer(
    world: &mut World,
    transfer: GasMixerTransfer,
    allowed: fn(&World, &GasMixerTransfer) -> bool,
) -> bool {
    transfer.is_configured(world)
        && allowed(world, &transfer)
        && queue(world, GasTransfer::Mixer(transfer, allowed))
}

/// Queue heat transfer under the same current-tick and live mounting rules as gas transport.
/// The guard must also work during solving, while the environment resource is borrowed.
pub fn queue_cell_heat_transfer(
    world: &mut World,
    transfer: CellHeatTransfer,
    allowed: fn(&World, &CellHeatTransfer) -> bool,
) -> bool {
    transfer.is_configured(world)
        && allowed(world, &transfer)
        && queue(world, GasTransfer::Heat(transfer, allowed))
}

fn queue(world: &mut World, transfer: GasTransfer) -> bool {
    let Some(round) = active_round(world) else {
        return false;
    };
    let tick = world.current_tick();
    let Ok(environment) = state(world) else {
        return false;
    };
    let device = transfer.device();
    if environment
        .pending_gas_transfers
        .get(&device)
        .is_some_and(|pending| pending.tick == tick)
    {
        return false;
    }
    environment.pending_gas_transfers.insert(
        device,
        PendingGasTransfer {
            transfer,
            tick,
            round,
        },
    );
    true
}

impl Environment {
    pub(super) fn due_gas_transfers(&mut self, world: &World, tick: Tick) -> Vec<GasTransfer> {
        let round = active_round(world);
        let mut vessels = BTreeSet::new();
        std::mem::take(&mut self.pending_gas_transfers)
            .into_values()
            .filter_map(|pending| {
                (pending.tick == tick
                    && round == Some(pending.round)
                    && pending
                        .transfer
                        .endpoints()
                        .all(|cell| self.cells.contains_key(&cell))
                    && pending.transfer.allowed(world)
                    && match &pending.transfer {
                        GasTransfer::Fill(transfer, _) => vessels.insert(transfer.vessel),
                        _ => true,
                    })
                .then_some(pending.transfer)
            })
            .collect()
    }
}
