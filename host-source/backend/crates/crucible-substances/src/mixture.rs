use std::cmp::Reverse;
use std::collections::BTreeMap;

use crucible_ecs::Component;

use crate::SubstanceError;

pub const SOLUTION_COMPONENT: &str = "SubstanceSolution";

/// A non-negative quantity in hundredths of a volume unit.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct Quantity(u32);

impl Quantity {
    pub const ZERO: Self = Self(0);

    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// A composition in identifier order. Zero quantities are not stored.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Mixture(BTreeMap<String, u32>);

impl Mixture {
    pub fn try_from_parts<'a>(
        parts: impl IntoIterator<Item = (&'a str, Quantity)>,
    ) -> Result<Self, SubstanceError> {
        let mut contents = BTreeMap::new();
        let mut total = 0_u32;
        for (key, amount) in parts {
            let raw = amount.raw();
            if key.trim().is_empty() || raw == 0 || contents.insert(key.to_owned(), raw).is_some() {
                return Err(SubstanceError::InvalidMixture);
            }
            total = total
                .checked_add(raw)
                .ok_or(SubstanceError::QuantityOverflow)?;
        }
        Ok(Self(contents))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, Quantity)> + '_ {
        self.0
            .iter()
            .map(|(id, amount)| (id.as_str(), Quantity(*amount)))
    }

    pub fn amount(&self, id: &str) -> Quantity {
        Quantity(self.0.get(id).copied().unwrap_or(0))
    }

    pub fn volume(&self) -> Quantity {
        Quantity(self.0.values().sum())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn portion(&self, amount: Quantity) -> Self {
        let total = self.volume().raw();
        let amount = amount.raw().min(total);
        if amount == 0 {
            return Self::default();
        }
        if amount == total {
            return self.clone();
        }
        let mut portions = Vec::with_capacity(self.0.len());
        let mut remaining = amount;
        for (id, present) in &self.0 {
            let scaled = u64::from(*present) * u64::from(amount);
            let count = (scaled / u64::from(total)) as u32;
            remaining -= count;
            portions.push((id, count, scaled % u64::from(total)));
        }
        portions.sort_unstable_by_key(|(id, _, remainder)| (Reverse(*remainder), *id));
        for (_, count, _) in portions.iter_mut().take(remaining as usize) {
            *count += 1;
        }
        Self(
            portions
                .into_iter()
                .filter(|(_, count, _)| *count != 0)
                .map(|(id, count, _)| (id.clone(), count))
                .collect(),
        )
    }

    pub(crate) fn subtract(&mut self, subset: &Self) {
        for (id, amount) in &subset.0 {
            let entry = self
                .0
                .get_mut(id)
                .expect("present in the subtracted composition");
            *entry -= amount;
            if *entry == 0 {
                self.0.remove(id);
            }
        }
    }

    pub(crate) fn add(&mut self, other: &Self) -> Result<(), SubstanceError> {
        self.volume()
            .raw()
            .checked_add(other.volume().raw())
            .ok_or(SubstanceError::QuantityOverflow)?;
        for (id, amount) in &other.0 {
            *self.0.entry(id.to_owned()).or_default() += amount;
        }
        Ok(())
    }

    pub(crate) fn scaled(&self, factor: u32) -> Result<Self, SubstanceError> {
        let parts = self
            .iter()
            .map(|(id, amount)| {
                let raw = amount
                    .raw()
                    .checked_mul(factor)
                    .ok_or(SubstanceError::QuantityOverflow)?;
                Ok((id, Quantity(raw)))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Self::try_from_parts(parts)
    }
}

/// The authoritative state of one vessel.
#[derive(Clone, Debug, PartialEq)]
pub struct Solution {
    capacity: Quantity,
    pub(crate) temperature: f32,
    pub(crate) contents: Mixture,
}

impl Component for Solution {}

impl Solution {
    pub fn new(
        capacity: Quantity,
        temperature: f32,
        contents: Mixture,
    ) -> Result<Self, SubstanceError> {
        if !valid_temperature(temperature) {
            return Err(SubstanceError::InvalidTemperature);
        }
        if contents.volume() > capacity {
            return Err(SubstanceError::CapacityExceeded);
        }
        Ok(Self {
            capacity,
            temperature,
            contents,
        })
    }

    pub fn capacity(&self) -> Quantity {
        self.capacity
    }

    pub fn volume(&self) -> Quantity {
        self.contents.volume()
    }

    pub fn temperature(&self) -> f32 {
        self.temperature
    }

    pub fn contents(&self) -> &Mixture {
        &self.contents
    }
}

pub(crate) fn valid_temperature(kelvin: f32) -> bool {
    kelvin.is_finite() && kelvin >= 0.0
}
