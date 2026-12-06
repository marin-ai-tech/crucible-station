use std::{collections::BTreeSet, fmt, num::NonZeroU32};

use crucible_ecs::{Component, ComponentLifeStage, EntityUid, NetworkPolicy, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_proto::FieldType;

use crate::{Item, ItemLocation, item_location, prototypes::field_error};

/// A quantity of interchangeable item units and the limit of their storage.
#[derive(Debug)]
pub struct Stack {
    kind: String,
    count: u32,
    capacity: u32,
}

impl Stack {
    pub fn new(kind: impl Into<String>, count: u32, capacity: u32) -> Option<Self> {
        let kind = kind.into();
        if kind.trim().is_empty() || capacity == 0 || count > capacity {
            return None;
        }
        Some(Self {
            kind,
            count,
            capacity,
        })
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn count(&self) -> u32 {
        self.count
    }

    pub fn capacity(&self) -> u32 {
        self.capacity
    }
}

impl Component for Stack {}

/// A server-side reserve excluded from the stock stack projection.
#[derive(Default)]
pub struct ServerOnlyStack;

impl Component for ServerOnlyStack {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackError {
    SameEntity,
    MissingSource,
    MissingTarget,
    DifferentKind,
    ChangedLocation,
    Insufficient,
    DuplicateSource,
}

impl fmt::Display for StackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SameEntity => "the source and the target are the same",
            Self::MissingSource => "the source stack is unavailable",
            Self::MissingTarget => "the target stack is unavailable",
            Self::DifferentKind => "the stack kinds differ",
            Self::ChangedLocation => "the source location has changed",
            Self::Insufficient => "the source has too few units",
            Self::DuplicateSource => "the source is repeated",
        })
    }
}

/// A draw from a specific stack, checking its current owner and slot.
pub struct StackWithdrawal<'a> {
    pub source: EntityUid,
    pub location: &'a ItemLocation,
    pub location_revision: u64,
    pub kind: &'a str,
    pub amount: NonZeroU32,
}

/// First checks all sources, then reduces their quantities without changing the owner.
pub fn consume_stacks(
    world: &mut World,
    withdrawals: &[StackWithdrawal<'_>],
) -> Result<(), StackError> {
    let mut seen = BTreeSet::new();
    for withdrawal in withdrawals {
        if !seen.insert(withdrawal.source) {
            return Err(StackError::DuplicateSource);
        }
        let source = live_stack(world, withdrawal.source).ok_or(StackError::MissingSource)?;
        if item_location(world, withdrawal.source) != Some(withdrawal.location)
            || world
                .get::<Item>(withdrawal.source)
                .is_none_or(|item| item.location_revision() != withdrawal.location_revision)
        {
            return Err(StackError::ChangedLocation);
        }
        if source.kind() != withdrawal.kind {
            return Err(StackError::DifferentKind);
        }
        if source.count() < withdrawal.amount.get() {
            return Err(StackError::Insufficient);
        }
    }
    for withdrawal in withdrawals {
        world
            .get_mut::<Stack>(withdrawal.source)
            .expect("verified stack")
            .count -= withdrawal.amount.get();
        world.dirty::<Stack>(withdrawal.source);
    }
    Ok(())
}

impl std::error::Error for StackError {}

/// Moves into the target as many units as fit and returns the number moved.
/// A zero remainder is kept in the source so that the calling mechanic can decide what to do with the entity.
pub fn merge_stacks(
    world: &mut World,
    source: EntityUid,
    target: EntityUid,
) -> Result<u32, StackError> {
    if source == target {
        return Err(StackError::SameEntity);
    }
    let from = live_stack(world, source).ok_or(StackError::MissingSource)?;
    let into = live_stack(world, target).ok_or(StackError::MissingTarget)?;
    if from.kind != into.kind {
        return Err(StackError::DifferentKind);
    }
    let moved = from.count.min(into.capacity - into.count);
    if moved > 0 {
        world
            .get_mut::<Stack>(source)
            .expect("verified source")
            .count -= moved;
        world
            .get_mut::<Stack>(target)
            .expect("verified target")
            .count += moved;
        world.dirty::<Stack>(source);
        world.dirty::<Stack>(target);
    }
    Ok(moved)
}

fn live_stack(world: &World, entity: EntityUid) -> Option<&Stack> {
    if world.terminating_or_deleted(entity)
        || world.component_stage::<Stack>(entity)? >= ComponentLifeStage::Stopping
    {
        return None;
    }
    world.get::<Stack>(entity)
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<Stack>::new("Stack")
            .field("kind", FieldType::String)
            .field("count", FieldType::Int)
            .field("capacity", FieldType::Int)
            .network(NetworkPolicy::AllViewers)
            .from_prototype(read_stack),
    )
    .component(ComponentSpec::<ServerOnlyStack>::new("ServerOnlyStack").from_default());
}

pub(crate) fn read_stack(data: &ComponentData<'_>) -> Result<Stack, FieldError> {
    let kind = data
        .string("kind")?
        .filter(|kind| !kind.trim().is_empty())
        .ok_or_else(|| field_error(data, "kind", "specify a stack kind"))?;
    let capacity = read_amount(data, "capacity")?;
    if capacity == 0 {
        return Err(field_error(
            data,
            "capacity",
            "the capacity must be positive",
        ));
    }
    let count = read_amount(data, "count")?;
    Stack::new(kind, count, capacity)
        .ok_or_else(|| field_error(data, "count", "the quantity exceeds the capacity"))
}

fn read_amount(data: &ComponentData<'_>, field: &str) -> Result<u32, FieldError> {
    data.int(field)?
        .and_then(|count| u32::try_from(count).ok())
        .ok_or_else(|| {
            field_error(
                data,
                field,
                "the quantity must be an integer from 0 to 4294967295",
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn(world: &mut World, kind: &str, count: u32, capacity: u32) -> EntityUid {
        let entity = world.spawn();
        world
            .add_component(entity, Stack::new(kind, count, capacity).unwrap())
            .unwrap();
        entity
    }

    fn count(world: &World, entity: EntityUid) -> u32 {
        world.get::<Stack>(entity).unwrap().count()
    }

    /// Scenario "Merging keeps the remainder in the source".
    #[test]
    fn merge_fills_target_and_preserves_remainder() {
        let mut world = World::new();
        let source = spawn(&mut world, "test", 8, 10);
        let target = spawn(&mut world, "test", 7, 10);
        assert_eq!(merge_stacks(&mut world, source, target), Ok(3));
        assert_eq!((count(&world, source), count(&world, target)), (5, 10));
        assert_eq!(merge_stacks(&mut world, source, target), Ok(0));
        assert_eq!((count(&world, source), count(&world, target)), (5, 10));
    }

    #[test]
    fn invalid_transfers_preserve_both_stacks() {
        let mut world = World::new();
        let source = spawn(&mut world, "test-a", 8, 10);
        let target = spawn(&mut world, "test-b", 7, 10);
        assert_eq!(
            merge_stacks(&mut world, source, source),
            Err(StackError::SameEntity)
        );
        assert_eq!(
            merge_stacks(&mut world, source, target),
            Err(StackError::DifferentKind)
        );
        assert!(world.queue_delete(target));
        assert_eq!(
            merge_stacks(&mut world, source, target),
            Err(StackError::MissingTarget)
        );
        assert_eq!((count(&world, source), count(&world, target)), (8, 7));
    }

    #[test]
    fn capacity_stays_bounded_at_maximum_count() {
        let mut world = World::new();
        let source = spawn(&mut world, "test", 1, 1);
        let target = spawn(&mut world, "test", u32::MAX - 1, u32::MAX);
        assert_eq!(merge_stacks(&mut world, source, target), Ok(1));
        assert_eq!(
            (count(&world, source), count(&world, target)),
            (0, u32::MAX)
        );
    }
}
