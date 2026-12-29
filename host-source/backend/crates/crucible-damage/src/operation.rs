use std::fmt;
use std::sync::Arc;

use crucible_ecs::{
    Cancellable, Component, ComponentLifeStage, EntityUid, System, SystemInit, World,
};
use crucible_items::{StackWithdrawal, consume_stacks, relay_equipment_event};
use crucible_substances::{SolutionWithdrawal, withdraw_pure_solution};

use crate::{DamageAmount, DamageCatalog, DamageSpecifier};

/// Accumulated damage of a target and data for resolving incoming damage.
#[derive(Debug, Default)]
pub struct Damageable {
    damage: DamageSpecifier,
    total: DamageAmount,
    modifier_set: Option<String>,
    equipment_slots: Vec<String>,
    active: Option<Arc<()>>,
}

impl Component for Damageable {}

impl Damageable {
    pub fn new(modifier_set: Option<String>, equipment_slots: Vec<String>) -> Self {
        Self {
            modifier_set,
            equipment_slots,
            ..Self::default()
        }
    }

    pub fn damage(&self) -> &DamageSpecifier {
        &self.damage
    }

    pub fn total(&self) -> DamageAmount {
        self.total
    }

    pub fn modifier_set(&self) -> Option<&str> {
        self.modifier_set.as_deref()
    }

    /// The worn slots whose items take part in incoming damage.
    pub fn equipment_slots(&self) -> &[String] {
        &self.equipment_slots
    }

    /// Makes the item worn in `slot` take part in incoming damage. False when it already does.
    pub fn relay_equipment_slot(&mut self, slot: &str) -> bool {
        if self.equipment_slots.iter().any(|known| known == slot) {
            return false;
        }
        self.equipment_slots.push(slot.to_owned());
        true
    }
}

/// An item's defence set, receiving a directed event from the equipment.
#[derive(Debug)]
pub struct DamageProtection {
    pub(crate) modifier_set: String,
}

impl Component for DamageProtection {}

/// A cancellable stage before the change is prepared.
#[derive(Debug)]
pub struct BeforeDamageChanged {
    requested: DamageSpecifier,
    cancelled: bool,
}

impl BeforeDamageChanged {
    pub fn requested(&self) -> &DamageSpecifier {
        &self.requested
    }
}

impl Cancellable for BeforeDamageChanged {
    fn cancel(&mut self) {
        self.cancelled = true;
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}

/// The working specification in the change stage. The event is directed at the target and its equipment.
#[derive(Debug)]
pub struct DamageModify {
    target: EntityUid,
    pub damage: DamageSpecifier,
    error: Option<DamageError>,
}

impl DamageModify {
    pub fn target(&self) -> EntityUid {
        self.target
    }
}

/// The change actually applied and the target's outcome after commit.
#[derive(Debug, Eq, PartialEq)]
pub struct DamageChanged {
    applied: DamageSpecifier,
    total: DamageAmount,
}

impl DamageChanged {
    pub fn applied(&self) -> &DamageSpecifier {
        &self.applied
    }

    pub fn total(&self) -> DamageAmount {
        self.total
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum DamageOutcome {
    Cancelled,
    Unchanged,
    Changed(DamageChanged),
}

#[derive(Debug, Eq, PartialEq)]
pub enum DamageError {
    TargetUnavailable,
    MissingCatalog,
    UnknownType(String),
    UnknownModifierSet(String),
    Reentrant,
    Overflow,
}

impl fmt::Display for DamageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TargetUnavailable => f.write_str("the damage target is unavailable"),
            Self::MissingCatalog => f.write_str("the damage catalogue is not loaded"),
            Self::UnknownType(id) => write!(f, "unknown damage type «{id}»"),
            Self::UnknownModifierSet(id) => write!(f, "unknown defence set «{id}»"),
            Self::Reentrant => {
                f.write_str("a damage change is already being prepared on the target")
            }
            Self::Overflow => f.write_str("the damage total is outside the i32 hundredths range"),
        }
    }
}

impl std::error::Error for DamageError {}

/// Applies signed changes to the target's current component instance.
pub fn apply_damage(
    world: &mut World,
    target: EntityUid,
    requested: DamageSpecifier,
) -> Result<DamageOutcome, DamageError> {
    apply_damage_committing(world, target, requested, |_, _| true)
}

/// Commits a change and a cost from one stack. The check receives the resulting delta
/// after modifiers. On rejection, no change, or an unavailable cost, the damage
/// and the stack are kept.
pub fn apply_damage_consuming_stack(
    world: &mut World,
    target: EntityUid,
    requested: DamageSpecifier,
    withdrawal: StackWithdrawal<'_>,
    verify: impl FnOnce(&World, &DamageChanged) -> bool,
) -> Result<DamageOutcome, DamageError> {
    apply_damage_committing(world, target, requested, |world, change| {
        verify(world, change) && consume_stacks(world, &[withdrawal]).is_ok()
    })
}

/// Commits a nonzero final damage change and one exact pure dose. All damage
/// handlers and the caller's final authorization run before either is written.
pub fn apply_damage_consuming_solution(
    world: &mut World,
    target: EntityUid,
    requested: DamageSpecifier,
    withdrawal: SolutionWithdrawal<'_>,
    verify: impl FnOnce(&World, &DamageChanged) -> bool,
) -> Result<DamageOutcome, DamageError> {
    apply_damage_committing(world, target, requested, |world, change| {
        verify(world, change) && withdraw_pure_solution(world, withdrawal)
    })
}

/// Commits a nonzero damage change with a caller-owned cost or reward.
/// The callback runs after damage modifiers and immediately before the write.
/// It must leave world state unchanged on refusal and must not raise events or
/// change the target's damage component.
pub fn apply_damage_committing(
    world: &mut World,
    target: EntityUid,
    requested: DamageSpecifier,
    commit_cost: impl FnOnce(&mut World, &DamageChanged) -> bool,
) -> Result<DamageOutcome, DamageError> {
    let current = live_damageable(world, target).ok_or(DamageError::TargetUnavailable)?;
    if current.active.is_some() {
        return Err(DamageError::Reentrant);
    }
    catalog(world)?.validate_damage(&requested)?;

    let operation = Arc::new(());
    world.get_mut::<Damageable>(target).unwrap().active = Some(Arc::clone(&operation));
    let mut outcome = prepare_and_commit(world, target, requested, &operation, commit_cost);
    if let Some(component) = world
        .get_mut::<Damageable>(target)
        .filter(|component| owns_operation(component, &operation))
    {
        component.active = None;
    }
    if let Ok(DamageOutcome::Changed(event)) = &mut outcome {
        world.dirty::<Damageable>(target);
        world.raise(target, event);
    }
    outcome
}

fn prepare_and_commit(
    world: &mut World,
    target: EntityUid,
    requested: DamageSpecifier,
    operation: &Arc<()>,
    commit_cost: impl FnOnce(&mut World, &DamageChanged) -> bool,
) -> Result<DamageOutcome, DamageError> {
    let mut before = BeforeDamageChanged {
        requested,
        cancelled: false,
    };
    world.raise(target, &mut before);
    if before.is_cancelled() {
        return Ok(DamageOutcome::Cancelled);
    }
    active_damageable(world, target, operation)?;

    let mut modify = DamageModify {
        target,
        damage: before.requested,
        error: None,
    };
    world.raise(target, &mut modify);
    let component = active_damageable(world, target, operation)?;
    let current_catalog = catalog(world)?;
    current_catalog.validate_damage(&modify.damage)?;
    if let Some(set) = component.modifier_set() {
        current_catalog.apply_modifiers(set, &mut modify.damage)?;
    }

    let equipment_slots = component.equipment_slots.clone();
    let slots: Vec<_> = equipment_slots.iter().map(String::as_str).collect();
    relay_equipment_event(world, target, &slots, &mut modify);
    let component = active_damageable(world, target, operation)?;
    if let Some(error) = modify.error {
        return Err(error);
    }
    catalog(world)?.validate_damage(&modify.damage)?;

    let mut next = component.damage.clone();
    let mut applied = DamageSpecifier::default();
    let mut total = i64::from(component.total.raw());
    for (id, amount) in modify.damage.iter() {
        let previous = component.damage.amount(id).raw();
        let value = (i64::from(previous) + i64::from(amount.raw())).max(0);
        let value = i32::try_from(value).map_err(|_| DamageError::Overflow)?;
        let delta = value - previous;
        if delta != 0 {
            next.set(id, DamageAmount::from_raw(value));
            applied.set(id, DamageAmount::from_raw(delta));
            total += i64::from(delta);
        }
    }
    if applied.is_empty() {
        return Ok(DamageOutcome::Unchanged);
    }
    let total = DamageAmount::from_raw(i32::try_from(total).map_err(|_| DamageError::Overflow)?);
    let change = DamageChanged { applied, total };
    if !commit_cost(world, &change) {
        return Ok(DamageOutcome::Cancelled);
    }
    // Internal calls commit only the cost and raise no events.
    let component = world
        .get_mut::<Damageable>(target)
        .expect("verified target");
    component.damage = next;
    component.total = total;
    Ok(DamageOutcome::Changed(change))
}

fn catalog(world: &World) -> Result<&DamageCatalog, DamageError> {
    world
        .resource::<DamageCatalog>()
        .ok_or(DamageError::MissingCatalog)
}

fn live_damageable(world: &World, entity: EntityUid) -> Option<&Damageable> {
    if world.terminating_or_deleted(entity)
        || world.component_stage::<Damageable>(entity)? >= ComponentLifeStage::Stopping
    {
        return None;
    }
    world.get::<Damageable>(entity)
}

fn owns_operation(component: &Damageable, operation: &Arc<()>) -> bool {
    component
        .active
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, operation))
}

fn active_damageable<'a>(
    world: &'a World,
    entity: EntityUid,
    operation: &Arc<()>,
) -> Result<&'a Damageable, DamageError> {
    live_damageable(world, entity)
        .filter(|component| owns_operation(component, operation))
        .ok_or(DamageError::TargetUnavailable)
}

pub(crate) struct DamageSystem;

impl System for DamageSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<DamageProtection, DamageModify, _>(|world, item, event| {
            if event.error.is_none() && item != event.target {
                let protection = world.get::<DamageProtection>(item).unwrap();
                event.error = catalog(world)
                    .and_then(|catalog| {
                        catalog.apply_modifiers(&protection.modifier_set, &mut event.damage)
                    })
                    .err();
            }
        });
    }
}
