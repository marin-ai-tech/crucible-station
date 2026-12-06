//! Discrete environment reactions with an authoritative balance of substance and energy.
//! Inputs and products are given in moles per batch, heat exchange in joules per batch.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet, parse_bool};

use crate::flow::ReactionBalance;
use crate::prototypes::{Catalog, diagnostic, numeric};
use crate::{Cell, EnvironmentError, GasMixture, quanta};

pub const ENVIRONMENT_REACTION_KIND: &str = "environmentReaction";

pub(crate) fn kind() -> KindDef {
    use FieldType::{Bool, Float, Int, Map};
    KindDef::plain(
        ENVIRONMENT_REACTION_KIND,
        vec![
            FieldDef::new("priority", Int),
            FieldDef::new("inputs", Map(Box::new(Float))),
            FieldDef::new("products", Map(Box::new(Float))),
            FieldDef::new("minTemperature", Float),
            FieldDef::new("maxTemperature", Float),
            FieldDef::new("maxBatchesPerStep", Int),
            FieldDef::new("heatPerBatch", Float),
            FieldDef::new("combustion", Bool),
        ],
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Heat {
    Released(u64),
    Absorbed(u64),
}

#[derive(PartialEq)]
pub(crate) struct Reaction {
    pub(crate) id: String,
    pub(crate) combustion: bool,
    priority: i32,
    inputs: GasMixture,
    products: GasMixture,
    min_temperature: Option<f64>,
    max_temperature: Option<f64>,
    max_batches: u64,
    heat: Heat,
}

impl Reaction {
    pub(crate) fn read_all(set: &PrototypeSet, catalog: &Catalog) -> Result<Vec<Self>, String> {
        let mut rules = set
            .iter_kind(ENVIRONMENT_REACTION_KIND)
            .map(|proto| Self::read(proto, catalog).map_err(|error| diagnostic(proto, error)))
            .collect::<Result<Vec<_>, _>>()?;
        rules.sort_unstable_by(|a, b| {
            (Reverse(a.priority), &a.id).cmp(&(Reverse(b.priority), &b.id))
        });
        Ok(rules)
    }

    fn read(proto: &Prototype, catalog: &Catalog) -> Result<Self, String> {
        let inputs = mixture(proto, "inputs", catalog)?;
        let products = mixture(proto, "products", catalog)?;
        let min_temperature = numeric(proto, "minTemperature")?;
        let max_temperature = numeric(proto, "maxTemperature")?;
        if min_temperature
            .zip(max_temperature)
            .is_some_and(|(lower, upper)| lower > upper)
        {
            return Err("invalid reaction temperature bounds".to_owned());
        }
        let priority = proto
            .field("priority")
            .and_then(Node::as_str)
            .unwrap_or("0")
            .parse()
            .map_err(|_| "priority is outside the i32 range")?;
        let max_batches = proto
            .field("maxBatchesPerStep")
            .filter(|node| !node.is_null())
            .map(|node| {
                node.as_str()
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|count| *count > 0)
                    .ok_or("maxBatchesPerStep must be a positive integer")
            })
            .transpose()?
            .unwrap_or(u64::MAX);
        let heat = proto
            .field("heatPerBatch")
            .and_then(Node::as_str)
            .unwrap_or("0")
            .parse::<f64>()
            .map_err(|_| "a finite number is required in heatPerBatch")?;
        let magnitude =
            quanta(heat.abs()).map_err(|_| "heatPerBatch is outside the energy range")?;
        let heat = if heat < 0.0 && magnitude > 0 {
            Heat::Absorbed(magnitude)
        } else {
            Heat::Released(magnitude)
        };
        let combustion = proto
            .field("combustion")
            .and_then(Node::as_str)
            .and_then(parse_bool)
            .unwrap_or(false);
        if combustion
            && (inputs.0.len() < 2
                || min_temperature.is_none_or(|temperature| temperature <= 0.0)
                || !matches!(heat, Heat::Released(amount) if amount > 0))
        {
            return Err(
                "combustion needs two inputs, a positive temperature threshold and heat release"
                    .to_owned(),
            );
        }
        Ok(Self {
            combustion,
            id: proto.id.to_string(),
            priority,
            inputs,
            products,
            min_temperature,
            max_temperature,
            max_batches,
            heat,
        })
    }

    pub(crate) fn batches(&self, cell: &Cell, catalog: &Catalog) -> u64 {
        let from_inputs = self
            .inputs
            .0
            .iter()
            .map(|(id, &amount)| cell.contents.raw_amount(id) / amount)
            .min()
            .expect("the rule contains input substances");
        let mut batches = self.max_batches.min(from_inputs);
        if let Heat::Absorbed(per_batch) = self.heat {
            // Preserving positive energy in a non-empty mixture.
            batches = batches.min(cell.energy.saturating_sub(1) / per_batch);
        }
        if batches == 0 {
            return 0;
        }
        if self.min_temperature.is_some() || self.max_temperature.is_some() {
            let Some(temperature) = cell.temperature(catalog) else {
                return 0;
            };
            if self.min_temperature.is_some_and(|min| temperature < min)
                || self.max_temperature.is_some_and(|max| temperature > max)
            {
                return 0;
            }
        }
        batches
    }

    pub(crate) fn apply(
        &self,
        cell: &mut Cell,
        batches: u64,
        balances: &mut BTreeMap<String, ReactionBalance>,
    ) -> Result<(), EnvironmentError> {
        let balance = balances.entry(self.id.clone()).or_default();
        balance.batches += u128::from(batches);
        for (id, &per_batch) in &self.inputs.0 {
            // The number of batches is already limited by the remainder of each input substance.
            let amount = per_batch * batches;
            cell.contents.subtract(id, amount);
            balance.consumed.add(id, amount, 0);
        }
        for (id, &per_batch) in &self.products.0 {
            let amount = per_batch
                .checked_mul(batches)
                .ok_or(EnvironmentError::Overflow)?;
            cell.contents.add(id, amount)?;
            balance.produced.add(id, amount, 0);
        }
        match self.heat {
            Heat::Released(per_batch) => {
                let heat = per_batch
                    .checked_mul(batches)
                    .ok_or(EnvironmentError::Overflow)?;
                cell.energy = cell
                    .energy
                    .checked_add(heat)
                    .ok_or(EnvironmentError::Overflow)?;
                balance.produced.add_energy(heat);
            }
            Heat::Absorbed(per_batch) => {
                // The energy limit is computed together with the substance limit.
                let heat = per_batch * batches;
                cell.energy -= heat;
                balance.consumed.add_energy(heat);
            }
        }
        Ok(())
    }
}

fn mixture(proto: &Prototype, field: &str, catalog: &Catalog) -> Result<GasMixture, String> {
    let parts = proto
        .field(field)
        .and_then(Node::as_map)
        .filter(|parts| !parts.is_empty())
        .ok_or_else(|| format!("a non-empty mapping {field} is required"))?;
    let parts = parts
        .iter()
        .map(|(name, value)| {
            let name = name
                .as_str()
                .ok_or_else(|| format!("a substance name is required in {field}"))?;
            let moles = value
                .as_str()
                .and_then(|value| value.parse::<f64>().ok())
                .ok_or_else(|| format!("a quantity of {name} is required in {field}"))?;
            Ok((name, moles))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mixture = GasMixture::try_from_moles(parts).map_err(|error| format!("{field}: {error}"))?;
    catalog
        .validate_mixture(&mixture)
        .map_err(|error| format!("{field}: {error}"))?;
    Ok(mixture)
}
