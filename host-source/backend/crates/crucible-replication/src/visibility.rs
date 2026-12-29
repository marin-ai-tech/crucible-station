//! Entity visibility for each player on the current tick.
//!
//!
//! This implementation follows documented Robust PVS behavior in `Robust.Server/GameStates`.
//! - Entities on the same map within the controlled entity's interest radius,
//!   found using `crucible-map` spatial queries.
//! - Entities marked [`AlwaysVisible`], corresponding to a global PVS override.
//! - The controlled entity and its equipment. Its transform descendants
//!   are visible at any radius.
//! - Each visible entity's ancestors, such as its map, grid, or container.
//!   The client needs them to position that entity in the world.
//! - A closed container ([`HidesContents`]) hides contents from all players except
//!   the player carrying or controlling the container.
//! - A sealed container ([`SealedContents`]) hides descendants even from its holder.
//!
//! [`Replication`](crate::Replication) applies the new entity budget when building frames.

use std::collections::HashMap;

use crucible_ecs::{
    Component, ComponentRegistration, EntityUid, NetworkPolicy, RegistryError, World, WorldBuilder,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{MapId, RadiusQueryCache, Transform, for_each_entity_in_radius_with_parent};
use crucible_players::{ConnectionId, PlayerControlled, Players, SessionStatus};

/// Registration source for this crate's components.
pub const SOURCE: &str = "core:replication";

/// Marks an entity visible to all players regardless of distance, even inside
/// an ordinary closed container. A sealed ancestor still hides it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AlwaysVisible;

impl Component for AlwaysVisible {}

/// Marks a closed container. Its transform descendants are visible only to the
/// player carrying or controlling it. The container module adds this marker when
/// closing a container and removes it on opening.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HidesContents;

impl Component for HidesContents {}

/// Conceals a container's descendants until game logic moves them out or removes the seal.
/// Holding the container, a private view, and a global visibility override do not expose them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SealedContents;

impl Component for SealedContents {}

/// A closed container's currently authorized viewer. Game logic grants and revokes this view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateContainerViewer {
    pub actor: EntityUid,
    pub connection: ConnectionId,
    pub generation: u64,
    pub round: u32,
}

impl Component for PrivateContainerViewer {}

impl PrivateContainerViewer {
    /// Recheck the authenticated assignment before building a recipient's state.
    pub fn current_actor(self, world: &World) -> Option<EntityUid> {
        let phase = world.resource::<CurrentRoundPhase>()?;
        if phase.phase != RoundPhase::InRound
            || phase.round != self.round
            || world.terminating_or_deleted(self.actor)
        {
            return None;
        }
        let user = &world.get::<PlayerControlled>(self.actor)?.user;
        let session = world.resource::<Players>()?.session(user)?;
        (session.status() == SessionStatus::InGame
            && session.entity() == Some(self.actor)
            && session.connection() == self.connection
            && session.control_generation() == self.generation)
            .then_some(self.actor)
    }
}

/// Registers visibility markers as server-only components.
pub fn register(builder: &mut WorldBuilder) -> Result<(), RegistryError> {
    builder.register_component(
        ComponentRegistration::new::<AlwaysVisible>("AlwaysVisible", SOURCE)
            .network(NetworkPolicy::ServerOnly),
    )?;
    builder.register_component(
        ComponentRegistration::new::<HidesContents>("HidesContents", SOURCE)
            .network(NetworkPolicy::ServerOnly),
    )?;
    builder.register_component(
        ComponentRegistration::new::<PrivateContainerViewer>("PrivateContainerViewer", SOURCE)
            .network(NetworkPolicy::ServerOnly),
    )?;
    builder.register_component(
        ComponentRegistration::new::<SealedContents>("SealedContents", SOURCE)
            .network(NetworkPolicy::ServerOnly),
    )?;
    Ok(())
}

/// An entity that may enter a player's view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Candidate {
    /// Squared distance to the player's eye, used to prioritize the visibility budget.
    pub(crate) dist2: f32,
    /// Exempt from the budget, as for the controlled entity and its ancestors.
    pub(crate) forced: bool,
}

/// A bounded index for the transient desired set. The full UID is retained so
/// different generations never alias. Large or colliding indices use the map.
#[derive(Debug)]
pub(crate) struct Candidates {
    // One-based positions in rows. Iteration visits only surviving candidates
    // even when every nearby fixture has a high entity index.
    dense: Vec<u32>,
    rows: Vec<(EntityUid, Candidate)>,
    sparse: HashMap<EntityUid, Candidate>,
    dense_limit: usize,
    #[cfg(test)]
    force_sparse: bool,
}

const DENSE_LIMIT: usize = 65_536;
const MIN_DENSE_LIMIT: usize = 64;
const DENSE_SLOTS_PER_SEED: usize = 64;

impl Default for Candidates {
    fn default() -> Self {
        Self {
            dense: Vec::new(),
            rows: Vec::new(),
            sparse: HashMap::new(),
            dense_limit: DENSE_LIMIT,
            #[cfg(test)]
            force_sparse: false,
        }
    }
}

impl Candidates {
    fn for_seed_count(count: usize) -> Self {
        Self {
            dense_limit: if count <= 4 {
                MIN_DENSE_LIMIT
            } else {
                count.saturating_mul(DENSE_SLOTS_PER_SEED).min(DENSE_LIMIT)
            },
            rows: Vec::with_capacity(count.min(DENSE_LIMIT)),
            ..Self::default()
        }
    }

    fn insert(&mut self, uid: EntityUid, candidate: Candidate) {
        let index = uid.index() as usize;
        #[cfg(test)]
        let use_dense = !self.force_sparse;
        #[cfg(not(test))]
        let use_dense = true;
        if use_dense && index < self.dense_limit {
            if self.dense.len() <= index {
                self.dense.resize(index + 1, 0);
            }
            let slot = &mut self.dense[index];
            if *slot == 0 {
                // A generation that collided earlier may still be in sparse.
                if !self.sparse.contains_key(&uid) {
                    self.rows.push((uid, candidate));
                    *slot = self.rows.len() as u32;
                    return;
                }
            } else {
                let (old_uid, old) = &mut self.rows[*slot as usize - 1];
                if *old_uid == uid {
                    old.forced |= candidate.forced;
                    old.dist2 = old.dist2.min(candidate.dist2);
                    return;
                }
            }
        }
        match self.sparse.entry(uid) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let old = entry.get_mut();
                old.forced |= candidate.forced;
                old.dist2 = old.dist2.min(candidate.dist2);
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(candidate);
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len() + self.sparse.len()
    }

    pub(crate) fn contains_key(&self, uid: &EntityUid) -> bool {
        self.get(uid).is_some()
    }

    /// Remove a retained entry from this temporary set, preserving generation identity.
    pub(crate) fn remove(&mut self, uid: &EntityUid) -> bool {
        if let Some(slot) = self.dense.get_mut(uid.index() as usize)
            && *slot != 0
            && self.rows[*slot as usize - 1].0 == *uid
        {
            let row = std::mem::take(slot) as usize - 1;
            self.rows.swap_remove(row);
            if let Some((moved, _)) = self.rows.get(row) {
                self.dense[moved.index() as usize] = (row + 1) as u32;
            }
            return true;
        }
        self.sparse.remove(uid).is_some()
    }

    fn get(&self, uid: &EntityUid) -> Option<&Candidate> {
        self.dense
            .get(uid.index() as usize)
            .and_then(|&slot| slot.checked_sub(1))
            .map(|row| &self.rows[row as usize])
            .filter(|(key, _)| key == uid)
            .map(|(_, value)| value)
            .or_else(|| self.sparse.get(uid))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&EntityUid, &Candidate)> {
        self.rows
            .iter()
            .map(|(key, value)| (key, value))
            .chain(self.sparse.iter())
    }
}

#[cfg(test)]
impl PartialEq for Candidates {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .iter()
                .all(|(uid, value)| other.get(uid) == Some(value))
    }
}

/// Parent entity in the transform hierarchy.
pub(crate) fn parent_of(world: &World, uid: EntityUid) -> Option<EntityUid> {
    world.get::<Transform>(uid).and_then(Transform::parent)
}

/// An entity's ancestors from the root downward, excluding the entity itself.
pub(crate) fn ancestors_root_first(world: &World, uid: EntityUid) -> Vec<EntityUid> {
    let mut chain = Vec::new();
    let mut cur = parent_of(world, uid);
    while let Some(p) = cur {
        if chain.contains(&p) {
            break; // Guard against an invalid hierarchy cycle.
        }
        chain.push(p);
        cur = parent_of(world, p);
    }
    chain.reverse();
    chain
}

/// Checks whether a closed container hides the entity from `viewer`.
pub(crate) fn hidden_from(world: &World, uid: EntityUid, viewer: Option<EntityUid>) -> bool {
    hidden_from_container(world, uid, viewer, true)
}

fn hidden_from_container(
    world: &World,
    uid: EntityUid,
    viewer: Option<EntityUid>,
    check_closed: bool,
) -> bool {
    if Some(uid) == viewer {
        return false;
    }
    let mut hidden = false;
    let mut cur = parent_of(world, uid);
    let mut steps = 0;
    while let Some(p) = cur {
        if world.has::<SealedContents>(p) {
            return true;
        }
        if Some(p) == viewer {
            return false; // Players can see all their own equipment.
        }
        if check_closed
            && world.has::<HidesContents>(p)
            && !world
                .get::<PrivateContainerViewer>(p)
                .and_then(|grant| grant.current_actor(world))
                .is_some_and(|granted| Some(granted) == viewer)
        {
            hidden = true;
        }
        steps += 1;
        if steps > 4096 {
            break;
        }
        cur = parent_of(world, p);
    }
    hidden
}

/// Transform descendants of an entity, visited depth first.
fn descendants(world: &World, root: EntityUid) -> Vec<EntityUid> {
    let mut out = Vec::new();
    if world.has::<SealedContents>(root) {
        return out;
    }
    let mut stack: Vec<EntityUid> = world
        .get::<Transform>(root)
        .map(|t| t.children().iter().rev().copied().collect())
        .unwrap_or_default();
    while let Some(e) = stack.pop() {
        if out.contains(&e) {
            continue;
        }
        out.push(e);
        if !world.has::<SealedContents>(e)
            && let Some(t) = world.get::<Transform>(e)
        {
            stack.extend(t.children().iter().rev().copied());
        }
    }
    out
}

/// Entities a player can see this tick before the budget is applied.
pub(crate) fn desired_view(
    world: &World,
    controlled: Option<EntityUid>,
    always_visible: &[EntityUid],
    radius: f32,
    cache: &mut RadiusQueryCache<'_>,
) -> Candidates {
    desired_view_impl::<false>(world, controlled, always_visible, radius, Some(cache))
}

#[cfg(test)]
pub(crate) fn desired_view_reference(
    world: &World,
    controlled: Option<EntityUid>,
    always_visible: &[EntityUid],
    radius: f32,
) -> Candidates {
    desired_view_impl::<true>(world, controlled, always_visible, radius, None)
}

fn desired_view_impl<const SORTED_REFERENCE: bool>(
    world: &World,
    controlled: Option<EntityUid>,
    always_visible: &[EntityUid],
    radius: f32,
    cache: Option<&mut RadiusQueryCache<'_>>,
) -> Candidates {
    let controlled = controlled.filter(|&c| !world.terminating_or_deleted(c));
    let eye = controlled
        .and_then(|c| world.get::<Transform>(c))
        .filter(|t| t.map_id() != MapId::NULLSPACE)
        .map(|t| (t.map_id(), t.world_position()));

    let mut seeds: Vec<(EntityUid, f32, Option<EntityUid>)> = Vec::new();
    let mut forced = Vec::new();
    if let Some(c) = controlled {
        forced.push(c);
        forced.extend(ancestors_root_first(world, c));
        for e in descendants(world, c) {
            seeds.push((e, 0.0, parent_of(world, e)));
        }
    }
    let spatial_start = seeds.len();
    if let Some((map, center)) = eye {
        // Entities with the same parent have the same container visibility for this viewer.
        // The controlled entity itself is exempt, so do not reuse its result for siblings.
        let mut parent_hidden = HashMap::new();
        let mut last_parent = None;
        let mut visit = |e, dist2, parent| {
            let hidden = if Some(e) == controlled {
                false
            } else if let Some(parent) = parent {
                match last_parent {
                    Some((last, hidden)) if !SORTED_REFERENCE && last == parent => hidden,
                    _ => {
                        let hidden = *parent_hidden
                            .entry(parent)
                            .or_insert_with(|| hidden_from(world, e, controlled));
                        last_parent = Some((parent, hidden));
                        hidden
                    }
                }
            } else {
                false
            };
            if hidden {
                return;
            }
            seeds.push((e, dist2, parent));
        };
        if SORTED_REFERENCE {
            for e in crucible_map::entities_in_radius(world, map, center, radius) {
                let p = world
                    .get::<Transform>(e)
                    .map_or(center, Transform::world_position);
                visit(e, (p - center).length_squared(), parent_of(world, e));
            }
        } else if let Some(cache) = cache {
            cache.for_each_in_radius(map, center, radius, visit);
        } else {
            for_each_entity_in_radius_with_parent(world, map, center, radius, visit);
        }
    }
    let spatial_end = seeds.len();
    for &e in always_visible {
        if hidden_from_container(world, e, controlled, false) {
            continue;
        }
        let transform = world.get::<Transform>(e);
        let dist2 = match (eye, transform) {
            (Some((map, center)), Some(t)) if t.map_id() == map => {
                (t.world_position() - center).length_squared()
            }
            _ => 0.0,
        };
        seeds.push((e, dist2, transform.and_then(Transform::parent)));
    }
    let mut out = Candidates::for_seed_count(seeds.len().saturating_add(forced.len()));
    #[cfg(test)]
    {
        out.force_sparse = SORTED_REFERENCE;
    }
    let forced_candidate = Candidate {
        dist2: 0.0,
        forced: true,
    };
    for entity in forced {
        add_candidate(world, &mut out, entity, forced_candidate);
    }
    add_seed_ancestors::<SORTED_REFERENCE>(world, &mut out, seeds, spatial_start..spatial_end);
    out
}

fn add_candidate(world: &World, out: &mut Candidates, uid: EntityUid, c: Candidate) {
    if world.terminating_or_deleted(uid) {
        return;
    }
    out.insert(uid, c);
}

fn add_seed_ancestors<const RECHECK_PARENT: bool>(
    world: &World,
    out: &mut Candidates,
    seeds: impl IntoIterator<Item = (EntityUid, f32, Option<EntityUid>)>,
    spatial: std::ops::Range<usize>,
) {
    if !RECHECK_PARENT {
        add_seed_ancestors_last_parent(world, out, seeds, spatial);
        return;
    }
    let mut ancestor_cache: HashMap<EntityUid, (Vec<EntityUid>, Option<f32>)> = HashMap::new();
    for (e, dist2, cached_parent) in seeds {
        let c = Candidate {
            dist2,
            forced: false,
        };
        add_candidate(world, out, e, c);
        let parent = if RECHECK_PARENT {
            parent_of(world, e)
        } else {
            cached_parent
        };
        if let Some(parent) = parent {
            let (ancestors, nearest) = ancestor_cache.entry(parent).or_insert_with(|| {
                let mut chain = ancestors_root_first(world, parent);
                chain.push(parent);
                (chain, None)
            });
            if ancestors.contains(&e) {
                // Preserve the cycle guard for an invalid hierarchy.
                for ancestor in ancestors_root_first(world, e) {
                    add_candidate(world, out, ancestor, c);
                }
            } else {
                *nearest = Some(nearest.map_or(dist2, |old| old.min(dist2)));
            }
        }
    }
    for (ancestors, nearest) in ancestor_cache.into_values() {
        if let Some(dist2) = nearest {
            let c = Candidate {
                dist2,
                forced: false,
            };
            for ancestor in ancestors {
                add_candidate(world, out, ancestor, c);
            }
        }
    }
}

fn add_seed_ancestors_last_parent(
    world: &World,
    out: &mut Candidates,
    seeds: impl IntoIterator<Item = (EntityUid, f32, Option<EntityUid>)>,
    spatial: std::ops::Range<usize>,
) {
    let mut cache: HashMap<EntityUid, (Vec<EntityUid>, Option<f32>)> = HashMap::new();
    let mut last: Option<(EntityUid, Vec<EntityUid>, Option<f32>)> = None;
    for (index, (entity, dist2, parent)) in seeds.into_iter().enumerate() {
        let candidate = Candidate {
            dist2,
            forced: false,
        };
        if spatial.contains(&index) {
            // The spatial query checked liveness in this same immutable world.
            out.insert(entity, candidate);
        } else {
            add_candidate(world, out, entity, candidate);
        }
        let Some(parent) = parent else { continue };
        if last.as_ref().is_none_or(|(id, _, _)| *id != parent) {
            if let Some((id, ancestors, nearest)) = last.take() {
                cache.insert(id, (ancestors, nearest));
            }
            let (ancestors, nearest) = cache.remove(&parent).unwrap_or_else(|| {
                let mut ancestors = ancestors_root_first(world, parent);
                ancestors.push(parent);
                (ancestors, None)
            });
            last = Some((parent, ancestors, nearest));
        }
        let (_, ancestors, nearest) = last.as_mut().expect("parent was just cached");
        if ancestors.contains(&entity) {
            for ancestor in ancestors_root_first(world, entity) {
                add_candidate(world, out, ancestor, candidate);
            }
        } else {
            *nearest = Some(nearest.map_or(dist2, |old| old.min(dist2)));
        }
    }
    for (ancestors, nearest) in cache.into_values().chain(last.map(|(_, a, n)| (a, n))) {
        if let Some(dist2) = nearest {
            for ancestor in ancestors {
                add_candidate(
                    world,
                    out,
                    ancestor,
                    Candidate {
                        dist2,
                        forced: false,
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_map::{Vec2, create_grid, create_map, set_parent, spawn_at};

    // Reference: update ancestors for each seed independently, before aggregation.
    fn reference(
        world: &World,
        out: &mut HashMap<EntityUid, Candidate>,
        seeds: &[(EntityUid, f32)],
    ) {
        for &(entity, dist2) in seeds {
            let candidate = Candidate {
                dist2,
                forced: false,
            };
            let mut add = |uid| {
                if !world.terminating_or_deleted(uid) {
                    out.entry(uid)
                        .and_modify(|old| {
                            old.forced |= candidate.forced;
                            old.dist2 = old.dist2.min(candidate.dist2);
                        })
                        .or_insert(candidate);
                }
            };
            add(entity);
            for ancestor in ancestors_root_first(world, entity) {
                add(ancestor);
            }
        }
    }

    #[test]
    fn aggregated_ancestors_match_per_seed_reference() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        let (map, map_id) = create_map(&mut world);
        let grid_a = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let grid_b = create_grid(&mut world, map_id, Vec2::new(20.0, 0.0)).unwrap();
        let container = spawn_at(&mut world, grid_a, Vec2::new(1.0, 0.0)).unwrap();
        world.add_component(container, HidesContents).unwrap();
        let a = spawn_at(&mut world, container, Vec2::ZERO).unwrap();
        let b = spawn_at(&mut world, container, Vec2::ZERO).unwrap();
        let c = spawn_at(&mut world, grid_b, Vec2::ZERO).unwrap();
        for parent in [grid_a, grid_b] {
            set_parent(&mut world, b, parent).unwrap();
            let seeds = [
                (a, 9.0),
                (a, 2.0),
                (a, 3.0),
                (b, 1.0),
                (c, 4.0),
                (container, 16.0),
                (a, 0.25),
                (c, 8.0),
                (a, 5.0),
                (map, 6.0),
            ];
            let initial = HashMap::from([(
                map,
                Candidate {
                    dist2: 0.0,
                    forced: true,
                },
            )]);
            let mut expected = initial.clone();
            reference(&world, &mut expected, &seeds);
            for spatial in [0..0, 0..seeds.len(), 2..7] {
                let mut actual = Candidates::default();
                for (&uid, &candidate) in &initial {
                    actual.insert(uid, candidate);
                }
                add_seed_ancestors::<false>(
                    &world,
                    &mut actual,
                    seeds.map(|(e, d)| (e, d, parent_of(&world, e))),
                    spatial,
                );
                assert_eq!(
                    actual
                        .iter()
                        .map(|(&u, &c)| (u, c))
                        .collect::<HashMap<_, _>>(),
                    expected
                );
            }
        }
    }

    #[test]
    fn candidates_match_hashmap_for_generations_and_sparse_indices() {
        let mut world = World::new();
        let old = world.spawn();
        world.delete(old);
        let newer = world.spawn();
        assert_eq!(old.index(), newer.index());
        assert_ne!(old.generation(), newer.generation());
        let mut high = newer;
        for _ in 0..=DENSE_LIMIT {
            high = world.spawn();
        }
        assert!(high.index() as usize >= DENSE_LIMIT);
        let mut candidates = Candidates::default();
        let mut reference = HashMap::<EntityUid, Candidate>::new();
        for (uid, dist2, forced) in [
            (old, 7.0, false),
            (newer, 5.0, false),
            (old, 2.0, true),
            (newer, 1.0, false),
            (high, 10.0, false),
            (high, 3.0, true),
        ] {
            let candidate = Candidate { dist2, forced };
            candidates.insert(uid, candidate);
            reference
                .entry(uid)
                .and_modify(|entry| {
                    entry.forced |= forced;
                    entry.dist2 = entry.dist2.min(dist2);
                })
                .or_insert(candidate);
        }
        assert_eq!(candidates.len(), reference.len());
        for uid in [old, newer, high] {
            assert!(candidates.contains_key(&uid));
        }
        assert_eq!(
            candidates
                .iter()
                .map(|(&u, &c)| (u, c))
                .collect::<HashMap<_, _>>(),
            reference
        );
        assert!(candidates.dense.len() <= DENSE_LIMIT);
        let mut guarded = Candidates::for_seed_count(2);
        for (&uid, &candidate) in &reference {
            guarded.insert(uid, candidate);
        }
        assert_eq!(guarded.len(), reference.len());
        assert_eq!(
            guarded
                .iter()
                .map(|(&u, &c)| (u, c))
                .collect::<HashMap<_, _>>(),
            reference
        );
        // Removing the dense generation must not hide a colliding sparse one.
        assert!(guarded.remove(&old));
        assert!(guarded.contains_key(&newer));
        guarded.insert(
            newer,
            Candidate {
                dist2: 0.5,
                forced: true,
            },
        );
        assert_eq!(guarded.len(), 2);
        assert_eq!(guarded.get(&newer).unwrap().dist2, 0.5);
        assert!(guarded.remove(&newer));
        assert!(candidates.remove(&newer));
        assert!(!candidates.remove(&newer));
        reference.remove(&newer);
        assert!(candidates.contains_key(&old));
        assert!(candidates.remove(&high));
        reference.remove(&high);
        assert_eq!(candidates.len(), reference.len());
        assert_eq!(
            candidates
                .iter()
                .map(|(&u, &c)| (u, c))
                .collect::<HashMap<_, _>>(),
            reference
        );
    }

    #[test]
    fn sparse_seed_count_bounds_dense_allocation() {
        let mut world = World::new();
        let ids: Vec<_> = (0..=DENSE_LIMIT).map(|_| world.spawn()).collect();
        let below_old_limit = ids[DENSE_LIMIT - 1];
        let at_old_limit = ids[DENSE_LIMIT];
        let value = Candidate {
            dist2: 3.0,
            forced: false,
        };
        let mut candidates = Candidates::for_seed_count(2);
        candidates.insert(below_old_limit, value);
        candidates.insert(at_old_limit, value);
        assert_eq!(candidates.dense_limit, MIN_DENSE_LIMIT);
        assert_eq!(candidates.dense.len(), 0);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates.get(&below_old_limit), Some(&value));
        assert_eq!(candidates.get(&at_old_limit), Some(&value));
        assert_eq!(
            Candidates::for_seed_count(usize::MAX).dense_limit,
            DENSE_LIMIT
        );
    }

    #[test]
    fn sparse_high_ids_match_original_visibility() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        let filler: Vec<_> = (0..1_000).map(|_| world.spawn()).collect();
        for uid in filler {
            world.delete(uid);
        }
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let viewer = spawn_at(&mut world, grid, Vec2::ZERO).unwrap();
        let item = spawn_at(&mut world, grid, Vec2::new(1.0, 0.0)).unwrap();
        assert!(item.index() >= 64);
        let mut cache = RadiusQueryCache::new(&world);
        let actual = desired_view(&world, Some(viewer), &[], 5.0, &mut cache);
        let reference = desired_view_reference(&world, Some(viewer), &[], 5.0);
        assert_eq!(actual, reference);
        assert!(actual.contains_key(&item));
        assert!(actual.dense.len() <= actual.dense_limit);
        assert!(actual.dense_limit < item.index() as usize);
    }

    #[test]
    fn sealed_contents_stay_hidden_through_ownership_and_global_visibility() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        let (_, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let holder = spawn_at(&mut world, grid, Vec2::ZERO).unwrap();
        let bystander = spawn_at(&mut world, grid, Vec2::new(1.0, 0.0)).unwrap();
        let bag = spawn_at(&mut world, holder, Vec2::ZERO).unwrap();
        world.add_component(bag, HidesContents).unwrap();
        let ordinary = spawn_at(&mut world, bag, Vec2::ZERO).unwrap();
        let sealed = spawn_at(&mut world, bag, Vec2::ZERO).unwrap();
        world.add_component(sealed, SealedContents).unwrap();
        let inner = spawn_at(&mut world, sealed, Vec2::ZERO).unwrap();
        let payload = spawn_at(&mut world, inner, Vec2::ZERO).unwrap();
        world.add_component(payload, AlwaysVisible).unwrap();

        for viewer in [holder, bystander] {
            assert!(hidden_from(&world, payload, Some(viewer)));
            let mut cache = RadiusQueryCache::new(&world);
            let actual = desired_view(&world, Some(viewer), &[payload], 5.0, &mut cache);
            assert_eq!(
                actual,
                desired_view_reference(&world, Some(viewer), &[payload], 5.0)
            );
            assert!(!actual.contains_key(&payload));
            assert!(!actual.contains_key(&inner));
            assert_eq!(actual.contains_key(&ordinary), viewer == holder);
            assert_eq!(actual.contains_key(&sealed), viewer == holder);
        }
        set_parent(&mut world, payload, holder).unwrap();
        let mut cache = RadiusQueryCache::new(&world);
        assert!(
            desired_view(&world, Some(holder), &[payload], 5.0, &mut cache).contains_key(&payload)
        );
        assert!(world.remove_component::<SealedContents>(sealed));
        let mut cache = RadiusQueryCache::new(&world);
        assert!(desired_view(&world, Some(holder), &[], 5.0, &mut cache).contains_key(&inner));
    }

    #[test]
    fn unordered_radius_matches_sorted_visibility() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        let (map, map_id) = create_map(&mut world);
        let grid_a = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let grid_b = create_grid(&mut world, map_id, Vec2::new(12.0, 0.0)).unwrap();
        let viewer = spawn_at(&mut world, grid_a, Vec2::ZERO).unwrap();
        let bag = spawn_at(&mut world, grid_a, Vec2::new(1.0, 0.0)).unwrap();
        world.add_component(bag, HidesContents).unwrap();
        let item = spawn_at(&mut world, bag, Vec2::ZERO).unwrap();
        for i in 0..64 {
            let parent = if i % 2 == 0 { bag } else { grid_a };
            spawn_at(&mut world, parent, Vec2::new(0.01 * i as f32, 0.0)).unwrap();
        }
        let far = spawn_at(&mut world, grid_b, Vec2::ZERO).unwrap();
        let victim = spawn_at(&mut world, grid_a, Vec2::new(2.0, 0.0)).unwrap();
        let always = [far, item, victim];
        let compare = |world: &World| {
            let mut cache = RadiusQueryCache::new(world);
            for controlled in [Some(viewer), Some(item), None] {
                for radius in [0.0, 5.0, 25.0] {
                    assert_eq!(
                        desired_view_impl::<false>(
                            world,
                            controlled,
                            &always,
                            radius,
                            Some(&mut cache)
                        ),
                        desired_view_impl::<true>(world, controlled, &always, radius, None)
                    );
                }
            }
        };
        compare(&world);
        set_parent(&mut world, item, grid_b).unwrap();
        compare(&world);
        world.queue_delete(victim);
        compare(&world);
        world.queue_delete(far);
        compare(&world);
        world.end_tick();
        compare(&world);
        let _ = map;
    }
}
