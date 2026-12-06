use std::collections::{BTreeMap, BTreeSet};

use crate::fire::{FireCommitted, FireTransition};
use crate::fire_cooling::DueCooling;
use crate::gas_transfer::GasTransfer;
use crate::reaction::Reaction;

use crucible_ecs::{EntityUid, Tick};

use crate::exposure::Observation;
use crate::prototypes::Catalog;
use crate::{
    BulkGasTransfer, Cell, CellHeatTransfer, CellKey, Edge, Environment, EnvironmentError,
    GasMixerTransfer, GasMixture, GasVessel, Source, VesselFillTransfer, quanta,
};

/// Always positive quantities of one balance item, in whole quanta.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BalanceTransfer {
    quantities: BTreeMap<String, u128>,
    energy_quanta: u128,
}

impl BalanceTransfer {
    pub fn substance_quanta(&self, id: &str) -> u128 {
        self.quantities.get(id).copied().unwrap_or(0)
    }

    pub fn substances(&self) -> impl Iterator<Item = (&str, u128)> + '_ {
        self.quantities
            .iter()
            .map(|(id, &amount)| (id.as_str(), amount))
    }

    pub fn energy_quanta(&self) -> u128 {
        self.energy_quanta
    }

    pub(crate) fn add(&mut self, id: &str, amount: u64, energy: u64) {
        if amount != 0 {
            *self.quantities.entry(id.to_owned()).or_default() += u128::from(amount);
        }
        self.add_energy(energy);
    }

    pub(crate) fn add_energy(&mut self, energy: u64) {
        self.energy_quanta += u128::from(energy);
    }

    fn add_mixture(&mut self, contents: &GasMixture, energy: u64) {
        for (id, &amount) in &contents.0 {
            self.add(id, amount, 0);
        }
        self.add_energy(energy);
    }
}

/// Sums over all cells for one rule on a confirmed step.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReactionBalance {
    pub batches: u128,
    pub consumed: BalanceTransfer,
    pub produced: BalanceTransfer,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StepBalance {
    pub tick: Tick,
    pub supplied: BalanceTransfer,
    pub sunk: BalanceTransfer,
    pub vacuum: BalanceTransfer,
    pub inhaled: BalanceTransfer,
    pub exhaled: BalanceTransfer,
    pub exterior_inhaled: BalanceTransfer,
    pub exterior_exhaled: BalanceTransfer,
    pub fire_cooling: BalanceTransfer,
    /// Heat moved between cells, indexed by the radiator that requested it.
    pub heat_transfers: BTreeMap<EntityUid, HeatTransferBalance>,
    /// Exact batches committed by mounted mixers, indexed by the mixer device.
    pub gas_mixes: BTreeMap<EntityUid, GasMixerBalance>,
    /// Actual additions to a portable vessel, indexed by pump.
    pub vessel_fills: BTreeMap<EntityUid, VesselFillBalance>,
    pub reactions: BTreeMap<String, ReactionBalance>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeatTransferBalance {
    pub cold: CellKey,
    pub reject: CellKey,
    pub energy_quanta: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GasMixerBalance {
    pub inlets: [CellKey; 2],
    pub outlet: CellKey,
    pub feeds: [BalanceTransfer; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VesselFillBalance {
    pub inlet: CellKey,
    pub vessel: EntityUid,
    pub delivered: BalanceTransfer,
}

/// The number of candidates processed on a confirmed step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnvironmentStepWork {
    pub active_cells: usize,
    pub edges: usize,
    pub reaction_cells: usize,
}

#[derive(Clone)]
struct Donor {
    contents: GasMixture,
    energy: u64,
    temperature: f64,
}

struct Step<'a> {
    catalog: &'a Catalog,
    initial: &'a BTreeMap<CellKey, Cell>,
    changed: BTreeMap<CellKey, Cell>,
    donors: BTreeMap<CellKey, Donor>,
    balance: StepBalance,
}

pub(crate) struct GasOperations {
    pub(crate) releases: Vec<(CellKey, Source)>,
    pub(crate) transfers: Vec<GasTransfer>,
    pub(super) vessels: BTreeMap<EntityUid, GasVessel>,
    pub(super) cooling: Vec<DueCooling>,
    pub(super) fire_spread: BTreeSet<CellKey>,
}

pub(super) struct CommittedStep {
    pub(super) events: Vec<FireCommitted>,
    pub(super) cooled: Vec<DueCooling>,
    pub(super) filled_vessels: Vec<(EntityUid, GasVessel)>,
}

impl Environment {
    pub(crate) fn advance(
        &mut self,
        catalog: &Catalog,
        observations: &mut [Observation],
        paused: &BTreeSet<EntityUid>,
        tick: Tick,
        mut fire_cells: BTreeSet<CellKey>,
        mut gas: GasOperations,
    ) -> Result<CommittedStep, EnvironmentError> {
        fire_cells.extend(&self.fire.burning);
        fire_cells.retain(|cell| !paused.contains(&cell.grid));
        let mut spread = Vec::new();
        for &burning in self.fire.burning.intersection(&gas.fire_spread) {
            if paused.contains(&burning.grid) {
                continue;
            }
            for edge in Edge::incident(burning) {
                let Edge::Between(a, b) = edge else {
                    continue;
                };
                let neighbor = if a == burning { b } else { a };
                if gas.fire_spread.contains(&neighbor)
                    && !self.fire.burning.contains(&neighbor)
                    && self.edges.get(&edge).is_some_and(|&open| open > 0.0)
                    && !self.seals.contains_key(&edge)
                {
                    spread.push((burning, neighbor));
                }
            }
        }
        let mut active = self.active_cells(paused);
        active.extend(&fire_cells);
        active.extend(spread.iter().map(|&(_, neighbor)| neighbor));
        active.extend(gas.releases.iter().map(|(cell, _)| *cell));
        active.extend(gas.transfers.iter().flat_map(GasTransfer::endpoints));
        let edges: BTreeMap<_, _> = active
            .iter()
            .flat_map(|&key| Edge::incident(key))
            .filter(|edge| self.seals.is_empty() || !self.seals.contains_key(edge))
            .filter_map(|edge| {
                self.edges
                    .get(&edge)
                    .map(|&permeability| (edge, permeability))
            })
            .collect();
        let mut work = EnvironmentStepWork {
            active_cells: active.len(),
            edges: edges.len(),
            ..EnvironmentStepWork::default()
        };
        let mut step = Step {
            catalog,
            initial: &self.cells,
            changed: BTreeMap::new(),
            donors: BTreeMap::new(),
            balance: StepBalance {
                tick,
                ..StepBalance::default()
            },
        };

        for (edge, permeability) in edges {
            match edge {
                Edge::Between(a, b) => {
                    step.diffuse(a, b, permeability)?;
                }
                Edge::Outside(cell, _) => {
                    let snapshot = &self.cells[&cell];
                    for (id, &amount) in &snapshot.contents.0 {
                        let planned = requested(amount as f64 * permeability);
                        let (amount, energy) = step.take(cell, id, planned);
                        step.balance.vacuum.add(id, amount, energy);
                    }
                }
            }
        }
        let mut sourced = Vec::new();
        for &cell in &active {
            if let Some(sources) = self.sources.get(&cell) {
                sourced.push(cell);
                for source in sources.values() {
                    step.apply_source(cell, source)?;
                }
            }
        }
        for (cell, supply) in gas.releases {
            step.apply_source(cell, &supply)?;
        }
        let mut filled_vessels = Vec::new();
        for transfer in &gas.transfers {
            match transfer {
                GasTransfer::Selective(transfer, _) => {
                    let (quantity, energy) =
                        step.take(transfer.inlet, &transfer.substance, transfer.limit_quanta);
                    step.put(transfer.outlet, &transfer.substance, quantity, energy)?;
                }
                GasTransfer::Bulk(transfer, _) => step.vent(transfer)?,
                GasTransfer::Mixer(transfer, _) => step.mix(transfer)?,
                GasTransfer::Fill(transfer, _) => {
                    let vessel = gas
                        .vessels
                        .remove(&transfer.vessel)
                        .expect("validated vessel snapshot");
                    if let Some(filled) = step.fill_vessel(*transfer, vessel)? {
                        filled_vessels.push((transfer.vessel, filled));
                    }
                }
                GasTransfer::Heat(..) => {}
            }
        }
        for observation in observations {
            step.breathe(observation, self.ambient.as_ref())?;
        }
        // Reactions also see changes in cells woken by the current step.
        if !catalog.reactions.is_empty() {
            active.extend(step.changed.keys().copied());
            work.reaction_cells = active.len();
            for key in active {
                step.react(key)?;
            }
        }
        let mut transitions = Vec::new();
        let mut cooled = Vec::new();
        for cooling in gas.cooling {
            if !paused.contains(&cooling.cell.grid) && step.cool_fire(cooling)? {
                cooled.push(cooling);
            }
        }
        fire_cells.extend(
            spread
                .into_iter()
                .filter(|&(origin, _)| !cooled.iter().any(|entry| entry.cell == origin))
                .map(|(_, neighbor)| neighbor),
        );
        if let Some(rule) = &catalog.combustion {
            for key in fire_cells {
                let batches = step.apply_rule(key, rule)?;
                let was_burning = self.fire.burning.contains(&key);
                if batches > 0 && !was_burning {
                    transitions.push((
                        key,
                        FireTransition::Started {
                            rule: rule.id.clone(),
                            batches,
                        },
                    ));
                } else if batches == 0 && was_burning {
                    transitions.push((key, FireTransition::Ended));
                }
            }
        }
        // Apply heat to the resulting gas inventories. Donor budgets used by gas
        // transport and breathing still describe the pre-pump enthalpy.
        for transfer in gas.transfers {
            if let GasTransfer::Heat(transfer, _) = transfer {
                step.pump_heat(transfer)?;
            }
        }
        for cell in step.changed.values() {
            cell.validate(catalog)?;
        }
        let Step {
            changed, balance, ..
        } = step;
        // A changed donor also wakes the edges that its supply was not enough for.
        self.commit_frontier(paused, changed.keys().copied().chain(sourced));
        self.cells.extend(changed);
        self.last_balance = Some(balance);
        self.last_work = Some(work);
        Ok(CommittedStep {
            events: self.fire.commit(tick, transitions),
            cooled,
            filled_vessels,
        })
    }
}

impl Step<'_> {
    fn pump_heat(&mut self, request: CellHeatTransfer) -> Result<(), EnvironmentError> {
        let CellHeatTransfer { cold, reject, .. } = request;
        let cold_cell = self.changed.get(&cold).unwrap_or(&self.initial[&cold]);
        let radiator_cell = self.changed.get(&reject).unwrap_or(&self.initial[&reject]);
        if cold_cell.contents.total_raw() == 0 || radiator_cell.contents.total_raw() == 0 {
            return Ok(());
        }
        let minimum = f64::from(request.minimum_millikelvin) / 1000.0;
        let floor = quanta(cold_cell.heat_capacity(self.catalog) * minimum)?;
        let energy_quanta = cold_cell
            .energy
            .saturating_sub(floor)
            .min(request.heat_limit);
        if energy_quanta == 0 {
            return Ok(());
        }
        let warmed = radiator_cell
            .energy
            .checked_add(energy_quanta)
            .ok_or(EnvironmentError::Overflow)?;
        self.changed(cold).energy -= energy_quanta;
        self.changed(reject).energy = warmed;
        self.balance.heat_transfers.insert(
            request.radiator,
            HeatTransferBalance {
                cold,
                reject,
                energy_quanta,
            },
        );
        Ok(())
    }

    fn cool_fire(&mut self, cooling: DueCooling) -> Result<bool, EnvironmentError> {
        let catalog = self.catalog;
        let cell = self.changed(cooling.cell);
        let floor = quanta(cell.heat_capacity(catalog) * cooling.minimum_temperature)?;
        let withdrawn = cell.energy.saturating_sub(floor).min(cooling.heat_limit);
        cell.energy -= withdrawn;
        self.balance.fire_cooling.add_energy(withdrawn);
        Ok(withdrawn > 0)
    }

    fn apply_source(&mut self, cell: CellKey, source: &Source) -> Result<(), EnvironmentError> {
        match source {
            Source::Supply {
                contents,
                temperature_kelvin,
            } => {
                let energy = self.catalog.energy(contents, *temperature_kelvin)?;
                let target = self.changed(cell);
                for (id, &amount) in &contents.0 {
                    target.contents.add(id, amount)?;
                }
                target.energy = target
                    .energy
                    .checked_add(energy)
                    .ok_or(EnvironmentError::Overflow)?;
                self.balance.supplied.add_mixture(contents, energy);
            }
            Source::Sink(contents) => {
                for (id, &planned) in &contents.0 {
                    let (amount, energy) = self.take(cell, id, planned);
                    self.balance.sunk.add(id, amount, energy);
                }
            }
        }
        Ok(())
    }

    fn changed(&mut self, key: CellKey) -> &mut Cell {
        self.changed
            .entry(key)
            .or_insert_with(|| self.initial[&key].clone())
    }

    fn react(&mut self, key: CellKey) -> Result<(), EnvironmentError> {
        let catalog = self.catalog;
        for rule in &catalog.reactions {
            self.apply_rule(key, rule)?;
        }
        Ok(())
    }

    fn apply_rule(&mut self, key: CellKey, rule: &Reaction) -> Result<u64, EnvironmentError> {
        let candidate = self.changed.get(&key).unwrap_or(&self.initial[&key]);
        let batches = rule.batches(candidate, self.catalog);
        if batches > 0 {
            let cell = self
                .changed
                .entry(key)
                .or_insert_with(|| self.initial[&key].clone());
            rule.apply(cell, batches, &mut self.balance.reactions)
                .and_then(|()| cell.validate(self.catalog))
                .map_err(|cause| EnvironmentError::ReactionFailed {
                    cell: key,
                    reaction: rule.id.clone(),
                    cause: Box::new(cause),
                })?;
        }
        Ok(batches)
    }

    fn diffuse(
        &mut self,
        a: CellKey,
        b: CellKey,
        permeability: f64,
    ) -> Result<(), EnvironmentError> {
        let lhs = &self.initial[&a];
        let rhs = &self.initial[&b];
        // The temperature of gas that arrives in an empty cell equals the donor temperature on this step.
        let lhs_temp = lhs.temperature(self.catalog);
        let rhs_temp = rhs.temperature(self.catalog);
        let lhs_weight = lhs_temp.or(rhs_temp).unwrap_or(0.0) / lhs.volume_liters;
        let rhs_weight = rhs_temp.or(lhs_temp).unwrap_or(0.0) / rhs.volume_liters;
        let scale = lhs_weight.max(rhs_weight);
        if scale == 0.0 {
            return Ok(());
        }
        let lhs_weight = lhs_weight / scale;
        let rhs_weight = rhs_weight / scale;
        let denominator = lhs_weight + rhs_weight;
        let species: BTreeSet<_> = lhs.contents.0.keys().chain(rhs.contents.0.keys()).collect();
        for id in species {
            let diff = lhs.contents.raw_amount(id) as f64 * lhs_weight
                - rhs.contents.raw_amount(id) as f64 * rhs_weight;
            let (from, to) = if diff >= 0.0 { (a, b) } else { (b, a) };
            let planned = requested(diff.abs() / denominator * permeability);
            let (amount, energy) = self.take(from, id, planned);
            self.put(to, id, amount, energy)?;
        }
        Ok(())
    }

    fn vent(&mut self, transfer: &BulkGasTransfer) -> Result<(), EnvironmentError> {
        let BulkGasTransfer { inlet, outlet, .. } = *transfer;
        let pressure_limit = f64::from(transfer.outlet_limit_milli_kpa) / 1000.0;
        let outlet_state = self.changed.get(&outlet).unwrap_or(&self.initial[&outlet]);
        if outlet_state.pressure_kpa(self.catalog) >= pressure_limit {
            return Ok(());
        }

        // Apportion the batch from the donor's remaining budget. Gas injected
        // into it during this step is not available until the next step.
        let gas = self.remaining_gas(inlet);
        let total = gas.total_raw();
        if total == 0 {
            return Ok(());
        }
        let amount = u128::from(transfer.limit_quanta).min(total);
        let amounts = apportion(gas, total, amount)?;

        let cells_before = [inlet, outlet].map(|cell| self.changed.get(&cell).cloned());
        let donor_before = self.donors.get(&inlet).cloned();
        for (species, planned) in amounts {
            let (quantity, energy) = self.take(inlet, &species, planned);
            self.put(outlet, &species, quantity, energy)?;
        }
        if self.changed[&outlet].pressure_kpa(self.catalog) > pressure_limit {
            // Preserve other changes already staged in this successful step.
            for (cell, before) in [inlet, outlet].into_iter().zip(cells_before) {
                if let Some(before) = before {
                    self.changed.insert(cell, before);
                } else {
                    self.changed.remove(&cell);
                }
            }
            if let Some(before) = donor_before {
                self.donors.insert(inlet, before);
            } else {
                self.donors.remove(&inlet);
            }
        }
        Ok(())
    }

    fn remaining_gas(&self, cell: CellKey) -> &GasMixture {
        self.donors
            .get(&cell)
            .map_or(&self.initial[&cell].contents, |donor| &donor.contents)
    }

    fn mix(&mut self, transfer: &GasMixerTransfer) -> Result<(), EnvironmentError> {
        let [left, right] = transfer.feeds;
        let outlet = transfer.outlet;
        let limit = f64::from(transfer.outlet_limit_milli_kpa) / 1000.0;
        let output = self.changed.get(&outlet).unwrap_or(&self.initial[&outlet]);
        let totals = transfer
            .feeds
            .map(|feed| self.remaining_gas(feed.cell).total_raw());
        if output.pressure_kpa(self.catalog) >= limit
            || transfer
                .feeds
                .iter()
                .zip(totals)
                .any(|(feed, total)| total < u128::from(feed.take_quanta))
        {
            return Ok(());
        }

        // Draft only the touched inventories and budgets. Refusing the blend
        // preserves earlier work in this step, including other device transfers.
        let mut draft = Step {
            initial: self.initial,
            catalog: self.catalog,
            changed: [left.cell, right.cell, outlet]
                .into_iter()
                .filter_map(|cell| self.changed.get(&cell).cloned().map(|state| (cell, state)))
                .collect(),
            donors: [left.cell, right.cell]
                .into_iter()
                .filter_map(|cell| self.donors.get(&cell).cloned().map(|donor| (cell, donor)))
                .collect(),
            balance: StepBalance::default(),
        };
        let mut feeds = [BalanceTransfer::default(), BalanceTransfer::default()];
        for ((feed, total), receipt) in transfer.feeds.into_iter().zip(totals).zip(&mut feeds) {
            let gas = self.remaining_gas(feed.cell);
            for (species, planned) in apportion(gas, total, u128::from(feed.take_quanta))? {
                let (amount, energy) = draft.take(feed.cell, &species, planned);
                draft.put(outlet, &species, amount, energy)?;
                receipt.add(&species, amount, energy);
            }
        }
        if draft.changed[&outlet].pressure_kpa(self.catalog) > limit {
            return Ok(());
        }
        self.changed.extend(draft.changed);
        self.donors.extend(draft.donors);
        self.balance.gas_mixes.insert(
            transfer.mixer,
            GasMixerBalance {
                inlets: [left.cell, right.cell],
                outlet,
                feeds,
            },
        );
        Ok(())
    }

    fn fill_vessel(
        &mut self,
        transfer: VesselFillTransfer,
        mut vessel: GasVessel,
    ) -> Result<Option<GasVessel>, EnvironmentError> {
        let VesselFillTransfer {
            pump,
            inlet,
            vessel: entity,
            limit_quanta,
        } = transfer;
        let available = self.remaining_gas(inlet);
        let total = available.total_raw();
        let limit = f64::from(vessel.pressure_limit_milli_kpa) / 1000.0;
        if total == 0 || vessel.inventory.pressure_kpa(self.catalog) >= limit {
            return Ok(None);
        }
        let portions = apportion(available, total, total.min(u128::from(limit_quanta)))?;
        let mut draft = Step {
            initial: self.initial,
            catalog: self.catalog,
            changed: self
                .changed
                .get(&inlet)
                .cloned()
                .map(|cell| (inlet, cell))
                .into_iter()
                .collect(),
            donors: self
                .donors
                .get(&inlet)
                .cloned()
                .map(|donor| (inlet, donor))
                .into_iter()
                .collect(),
            balance: StepBalance::default(),
        };
        let mut delivered = BalanceTransfer::default();
        for (species, planned) in portions {
            let (amount, energy) = draft.take(inlet, &species, planned);
            Self::put_in_inventory(&mut vessel.inventory, &species, amount, energy)?;
            delivered.add(&species, amount, energy);
        }
        vessel.inventory.validate(self.catalog)?;
        if vessel.inventory.pressure_kpa(self.catalog) > limit {
            return Ok(None);
        }
        self.changed.extend(draft.changed);
        self.donors.extend(draft.donors);
        self.balance.vessel_fills.insert(
            pump,
            VesselFillBalance {
                inlet,
                vessel: entity,
                delivered,
            },
        );
        Ok(Some(vessel))
    }

    fn take(&mut self, key: CellKey, id: &str, planned: u64) -> (u64, u64) {
        if planned == 0 {
            return (0, 0);
        }
        let donor = self.donors.entry(key).or_insert_with(|| {
            let cell = &self.initial[&key];
            Donor {
                contents: cell.contents.clone(),
                energy: cell.energy,
                temperature: cell.temperature(self.catalog).unwrap_or(0.0),
            }
        });
        let amount = planned.min(donor.contents.raw_amount(id));
        if amount == 0 {
            return (0, 0);
        }
        donor.contents.subtract(id, amount);
        let remaining = self.catalog.heat_capacity(&donor.contents) * donor.temperature;
        let energy = donor.energy - quanta(remaining).unwrap_or(donor.energy).min(donor.energy);
        donor.energy -= energy;
        let cell = self.changed(key);
        cell.contents.subtract(id, amount);
        cell.energy -= energy;
        (amount, energy)
    }

    fn put(
        &mut self,
        key: CellKey,
        id: &str,
        amount: u64,
        energy: u64,
    ) -> Result<(), EnvironmentError> {
        if amount != 0 {
            Self::put_in_inventory(self.changed(key), id, amount, energy)?;
        }
        Ok(())
    }

    fn put_in_inventory(
        cell: &mut Cell,
        id: &str,
        amount: u64,
        energy: u64,
    ) -> Result<(), EnvironmentError> {
        if amount != 0 {
            cell.contents.add(id, amount)?;
            cell.energy = cell
                .energy
                .checked_add(energy)
                .ok_or(EnvironmentError::Overflow)?;
        }
        Ok(())
    }

    fn breathe(
        &mut self,
        observation: &mut Observation,
        ambient: Option<&Cell>,
    ) -> Result<(), EnvironmentError> {
        let profile = &observation.profile;
        if observation.personal_breath
            || observation.current.breathless
            || profile.breath_moles == 0
        {
            return Ok(());
        }
        let Some(cell) = observation.cell else {
            if let Some(ambient) = ambient {
                let temperature = ambient.temperature(self.catalog).unwrap_or(0.0);
                let energy = quanta(
                    profile.breath_moles as f64 / crate::SCALE
                        * self.catalog.specific_heat(&profile.breath)
                        * temperature,
                )?;
                self.balance
                    .exterior_inhaled
                    .add(&profile.breath, profile.breath_moles, energy);
                if let Some(exhale) = &profile.exhale {
                    self.balance
                        .exterior_exhaled
                        .add(exhale, profile.breath_moles, energy);
                }
            }
            return Ok(());
        };
        // A breath is taken as one whole portion from the source supply that has not yet been written off.
        let remaining = self
            .donors
            .get(&cell)
            .map_or(&self.initial[&cell].contents, |donor| &donor.contents);
        if remaining.raw_amount(&profile.breath) < profile.breath_moles {
            observation.current.breathless = true;
            return Ok(());
        }
        let (amount, energy) = self.take(cell, &profile.breath, profile.breath_moles);
        self.balance.inhaled.add(&profile.breath, amount, energy);
        if let Some(exhale) = &profile.exhale {
            self.put(cell, exhale, amount, energy)?;
            self.balance.exhaled.add(exhale, amount, energy);
        }
        Ok(())
    }
}

fn apportion(
    gas: &GasMixture,
    total: u128,
    amount: u128,
) -> Result<Vec<(String, u64)>, EnvironmentError> {
    let mut prefix = 0_u128;
    let mut already = 0_u128;
    let mut amounts = Vec::with_capacity(gas.0.len());
    for (species, &available) in &gas.0 {
        prefix += u128::from(available);
        let apportioned = prefix
            .checked_mul(amount)
            .ok_or(EnvironmentError::Overflow)?
            / total;
        let part = u64::try_from(apportioned - already).map_err(|_| EnvironmentError::Overflow)?;
        amounts.push((species.clone(), part));
        already = apportioned;
    }
    Ok(amounts)
}

fn requested(raw: f64) -> u64 {
    // Flows smaller than a quantum stay in the cell; rounding does not carry over extra fractions.
    raw.floor() as u64
}
