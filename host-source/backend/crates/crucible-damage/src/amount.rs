use std::collections::BTreeMap;

/// A signed quantity in hundredths of a damage unit.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct DamageAmount(i32);

impl DamageAmount {
    pub const ZERO: Self = Self(0);

    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Parses a decimal number, truncating toward zero to hundredths.
    pub fn from_decimal(text: &str) -> Option<Self> {
        scaled_decimal(text, 2).map(Self)
    }
}

/// Quantities by registered damage type identifiers.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DamageSpecifier(BTreeMap<String, DamageAmount>);

impl DamageSpecifier {
    pub fn set(&mut self, damage_type: impl Into<String>, amount: DamageAmount) {
        self.0.insert(damage_type.into(), amount);
    }

    pub fn amount(&self, damage_type: &str) -> DamageAmount {
        self.0.get(damage_type).copied().unwrap_or_default()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, DamageAmount)> + '_ {
        self.0.iter().map(|(id, amount)| (id.as_str(), *amount))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub(crate) fn scaled_decimal(text: &str, places: i64) -> Option<i32> {
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, i64::from(exponent.parse::<i32>().ok()?)),
        None => (text, 0),
    };
    let negative = mantissa.starts_with('-');
    let digits = mantissa.strip_prefix(['-', '+']).unwrap_or(mantissa);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let digits = whole.bytes().chain(fraction.bytes());
    if (whole.is_empty() && fraction.is_empty())
        || !digits.clone().all(|digit| digit.is_ascii_digit())
    {
        return None;
    }

    let kept = i64::try_from(whole.len()).ok()? + places + exponent;
    if kept <= 0 {
        return Some(0);
    }
    let kept = usize::try_from(kept).ok()?;
    let raw = digits.take(kept).try_fold(0_i64, |raw, digit| {
        raw.checked_mul(10)?.checked_add(i64::from(digit - b'0'))
    })?;
    if raw == 0 {
        return Some(0);
    }
    let zeros = u32::try_from(kept.saturating_sub(whole.len() + fraction.len())).ok()?;
    let raw = raw.checked_mul(10_i64.checked_pow(zeros)?)?;
    i32::try_from(if negative { -raw } else { raw }).ok()
}
