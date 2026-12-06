use crucible_ecs::{EntityUid, World};
use crucible_ext::{ComponentData, FieldError};
use crucible_items::StackWithdrawal;

use crate::{
    DamageAmount, DamageChanged, DamageOutcome, DamageSpecifier, Damageable,
    apply_damage_consuming_stack,
};

pub fn read_healing_amount(data: &ComponentData<'_>) -> Result<DamageAmount, FieldError> {
    let amount = data
        .int("amount")?
        .and_then(|value| i32::try_from(value).ok())
        .filter(|&value| value > 0)
        .ok_or_else(|| field_error(data, "amount", "expected a positive amount in hundredths"))?;
    Ok(DamageAmount::from_raw(-amount))
}

pub fn read_healing_damage(
    data: &ComponentData<'_>,
    amount: DamageAmount,
) -> Result<DamageSpecifier, FieldError> {
    let mut change = DamageSpecifier::default();
    for kind in data.string_list("types")?.unwrap_or_default() {
        if change.amount(&kind) != DamageAmount::ZERO {
            return Err(field_error(
                data,
                "types",
                "damage type occurs more than once",
            ));
        }
        change.set(kind, amount);
    }
    if change.is_empty() {
        return Err(field_error(
            data,
            "types",
            "expected at least one damage type",
        ));
    }
    Ok(change)
}

fn field_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|value| value.pos),
        message: message.to_owned(),
    }
}

pub fn has_treatable_damage(
    world: &World,
    patient: EntityUid,
    change: &DamageSpecifier,
) -> Option<bool> {
    let damage = world.get::<Damageable>(patient)?.damage();
    Some(
        change
            .iter()
            .any(|(kind, _)| damage.amount(kind) != DamageAmount::ZERO),
    )
}

/// Applies and pays for treatment only after all changes are reductions and the caller revalidates the request.
pub fn heal_consuming_stack(
    world: &mut World,
    patient: EntityUid,
    change: DamageSpecifier,
    withdrawal: StackWithdrawal<'_>,
    authorized: impl FnOnce(&World) -> bool,
) -> Option<DamageChanged> {
    match apply_damage_consuming_stack(world, patient, change, withdrawal, |world, change| {
        authorized(world) && change.applied().iter().all(|(_, amount)| amount.raw() < 0)
    })
    .ok()?
    {
        DamageOutcome::Changed(change) => Some(change),
        _ => None,
    }
}
