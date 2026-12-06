//! Deltas for recipient-filtered resources on the internal Rust projection channel.

use std::collections::BTreeMap;
use std::sync::Arc;

use crucible_ecs::{EntityUid, NetEntity, Tick};
use crucible_players::{ConnectionId, NetUserId};
use crucible_replication::NeutralValue;

use super::{CapturedEntity, CapturedTile, Observation, ObservationContext, ObservationSnapshot};

#[derive(Clone, PartialEq, Eq)]
struct Scope {
    round: u32,
    user: NetUserId,
    connection: ConnectionId,
    generation: u64,
    controlled: NetEntity,
    body: EntityUid,
}

#[derive(Clone, PartialEq, Eq)]
struct Version {
    scope: Scope,
    tick: Tick,
}

impl Version {
    fn of(context: &ObservationContext) -> Self {
        Self {
            scope: Scope {
                round: context.round,
                user: context.user.clone(),
                connection: context.connection,
                generation: context.generation,
                controlled: context.controlled,
                body: context.body,
            },
            tick: context.tick,
        }
    }

    fn precedes(&self, next: &Self) -> bool {
        self.scope == next.scope && self.tick < next.tick
    }
}

#[derive(Clone)]
struct Resources {
    entities: BTreeMap<NetEntity, Arc<CapturedEntity>>,
    tiles: BTreeMap<(i32, i32), CapturedTile>,
}

struct MapDelta<K, V> {
    removed: Vec<K>,
    changed: BTreeMap<K, V>,
}

impl<K: Copy + Ord, V: Clone> MapDelta<K, V> {
    fn between(
        previous: &BTreeMap<K, V>,
        current: &BTreeMap<K, V>,
        unchanged: impl Fn(&V, &V) -> bool,
    ) -> Self {
        let removed = previous
            .keys()
            .copied()
            .filter(|key| !current.contains_key(key))
            .collect();
        let changed = current
            .iter()
            .filter(|(key, value)| !previous.get(*key).is_some_and(|old| unchanged(old, value)))
            .map(|(&key, value)| (key, value.clone()))
            .collect();
        Self { removed, changed }
    }

    fn apply(self, target: &mut BTreeMap<K, V>) {
        for key in self.removed {
            target.remove(&key);
        }
        target.extend(self.changed);
    }
}

fn same_value(left: &NeutralValue, right: &NeutralValue) -> bool {
    use NeutralValue::{F32, F64, List, Struct, Vec2};
    match (left, right) {
        (F32(left), F32(right)) => left.to_bits() == right.to_bits(),
        (F64(left), F64(right)) => left.to_bits() == right.to_bits(),
        (Vec2(left), Vec2(right)) => left.map(f32::to_bits) == right.map(f32::to_bits),
        (List(left), List(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same_value(a, b))
        }
        (Struct(left), Struct(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|((left_name, left), (right_name, right))| {
                        left_name == right_name && same_value(left, right)
                    })
        }
        _ => left == right,
    }
}

fn same_entity(left: &CapturedEntity, right: &CapturedEntity) -> bool {
    let position = |value: Option<(NetEntity, [f32; 2])>| {
        value.map(|(frame, point)| (frame, point.map(f32::to_bits)))
    };
    left.prototype == right.prototype
        && position(left.relative_position) == position(right.relative_position)
        && left.components.len() == right.components.len()
        && left.components.iter().zip(&right.components).all(|(a, b)| {
            a.name == b.name
                && a.last_modified == b.last_modified
                && a.fields == b.fields
                && (Arc::ptr_eq(&a.value, &b.value) || same_value(&a.value, &b.value))
        })
}

fn same_tile(left: &CapturedTile, right: &CapturedTile) -> bool {
    left.type_id == right.type_id
        && left.point.x.to_bits() == right.point.x.to_bits()
        && left.point.y.to_bits() == right.point.y.to_bits()
}

enum ResourceUpdate {
    Full(Arc<Resources>),
    Delta {
        from: Version,
        entities: MapDelta<NetEntity, Arc<CapturedEntity>>,
        tiles: MapDelta<(i32, i32), CapturedTile>,
    },
}

/// Retained version of the admitted resources of one recipient.
#[derive(Clone)]
pub struct ObservationBase {
    version: Version,
    resources: Arc<Resources>,
}

/// Data transferred to a projection worker. Authorization, geometry and ephemeral
/// recipient data always come from this capture, regardless of resource reuse.
pub struct ObservationTransfer {
    context: ObservationContext,
    update: ResourceUpdate,
}

impl ObservationSnapshot {
    /// Computes a transfer and its producer basis. Publish the basis only when the transfer
    /// was queued. With no valid basis, the transfer carries its complete admitted resources.
    pub fn into_transfer(
        self,
        previous: Option<&ObservationBase>,
    ) -> (ObservationTransfer, ObservationBase) {
        let Self {
            context,
            entities,
            tiles,
        } = self;
        let version = Version::of(&context);
        let previous = previous.filter(|base| base.version.precedes(&version));
        let entities = entities
            .into_iter()
            .map(|entity| {
                let id = entity.id;
                let row = previous
                    .and_then(|base| base.resources.entities.get(&id))
                    .filter(|old| same_entity(old, &entity))
                    .cloned()
                    .unwrap_or_else(|| Arc::new(entity));
                (id, row)
            })
            .collect();
        let tiles = tiles.into_iter().map(|tile| (tile.cell, tile)).collect();
        let resources = Arc::new(Resources { entities, tiles });
        let update = match previous {
            Some(previous) => ResourceUpdate::Delta {
                from: previous.version.clone(),
                entities: MapDelta::between(
                    &previous.resources.entities,
                    &resources.entities,
                    Arc::ptr_eq,
                ),
                tiles: MapDelta::between(&previous.resources.tiles, &resources.tiles, same_tile),
            },
            None => ResourceUpdate::Full(Arc::clone(&resources)),
        };
        (
            ObservationTransfer { context, update },
            ObservationBase { version, resources },
        )
    }
}

impl ObservationTransfer {
    /// A delta without its exact basis cannot produce an observation. The caller can then
    /// request a full transfer from a new capture.
    pub fn resolve(
        self,
        previous: Option<&ObservationBase>,
    ) -> Option<(Observation, ObservationBase)> {
        let Self { context, update } = self;
        let version = Version::of(&context);
        let resources = match update {
            ResourceUpdate::Full(resources) => {
                if previous.is_some_and(|base| {
                    base.version.scope == version.scope && !base.version.precedes(&version)
                }) {
                    return None;
                }
                resources
            }
            ResourceUpdate::Delta {
                from,
                entities,
                tiles,
            } => {
                let previous =
                    previous.filter(|base| base.version == from && from.precedes(&version))?;
                let mut resources = previous.resources.as_ref().clone();
                entities.apply(&mut resources.entities);
                tiles.apply(&mut resources.tiles);
                Arc::new(resources)
            }
        };
        if !resources.entities.keys().eq(context.visible.iter()) {
            return None;
        }
        let entities = resources
            .entities
            .iter()
            .map(|(&id, entity)| (id, entity.project_shared(&context.visible)))
            .collect();
        let view = context.project(entities, resources.tiles.values().copied());
        Some((view, ObservationBase { version, resources }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_keeps_unchanged_rows_in_its_basis() {
        let previous = BTreeMap::from([(1, "unchanged"), (2, "before"), (3, "removed")]);
        let current = BTreeMap::from([(1, "unchanged"), (2, "after"), (4, "added")]);
        let delta = MapDelta::between(&previous, &current, PartialEq::eq);
        assert_eq!(delta.removed, [3]);
        assert_eq!(delta.changed, BTreeMap::from([(2, "after"), (4, "added")]));
        let mut restored = previous;
        delta.apply(&mut restored);
        assert_eq!(restored, current);
    }

    #[test]
    fn reuse_requires_matching_numeric_bits_inside_a_value() {
        let row = |zero| {
            NeutralValue::Struct(vec![(
                "sample".into(),
                NeutralValue::List(vec![NeutralValue::Vec2([zero, 0.0])]),
            )])
        };
        assert!(same_value(&row(0.0), &row(0.0)));
        assert!(!same_value(&row(0.0), &row(-0.0)));
    }
}
