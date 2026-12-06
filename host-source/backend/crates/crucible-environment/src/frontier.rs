//! A cell queue and a bounded search over the edges of the logical grid.

use std::collections::BTreeSet;

use crucible_ecs::{EntityUid, World};
use crucible_map::{MapGrid, Transform, Vector2i};

use crate::{Cell, CellKey, Direction, Edge, Environment};

impl Edge {
    pub(super) fn between(a: CellKey, b: CellKey) -> Self {
        Self::Between(a.min(b), a.max(b))
    }

    pub(super) fn incident(key: CellKey) -> impl Iterator<Item = Self> {
        Direction::ALL.into_iter().flat_map(move |side| {
            [
                Some(Self::Outside(key, side)),
                side.adjacent(key)
                    .map(|neighbor| Self::between(key, neighbor)),
            ]
            .into_iter()
            .flatten()
        })
    }

    pub(super) fn live_seal_owner(self, world: &World, owner: EntityUid) -> bool {
        let Self::Between(a, b) = self else {
            return false;
        };
        world.has::<MapGrid>(a.grid)
            && !world.terminating_or_deleted(a.grid)
            && !world.terminating_or_deleted(owner)
            && world.get::<Transform>(owner).is_some_and(|pose| {
                let position = pose.local_position();
                let tile = MapGrid::tile_indices(position);
                pose.parent() == Some(a.grid)
                    && pose.anchored()
                    && position.x.is_finite()
                    && position.y.is_finite()
                    && (tile == a.indices || tile == b.indices)
            })
    }
}

impl Environment {
    pub(super) fn seed_cell(&mut self, key: CellKey, cell: Cell) {
        if self.cells.insert(key, cell).is_none() {
            *self.cells_per_grid.entry(key.grid).or_default() += 1;
        }
        self.wake_cell(key);
        // A filled neighbouring cell closes the earlier boundary with the void.
        for side in Direction::ALL {
            if let Some(neighbor) = side.adjacent(key)
                && self
                    .edges
                    .remove(&Edge::Outside(neighbor, side.opposite()))
                    .is_some()
            {
                self.wake_cell(neighbor);
            }
        }
    }

    pub(super) fn update_edge(&mut self, edge: Edge, permeability: f64) {
        if self.edges.get(&edge).copied().unwrap_or(0.0) == permeability {
            return;
        }
        if permeability > 0.0 {
            self.edges.insert(edge, permeability);
        } else {
            self.edges.remove(&edge);
        }
        self.wake_edge(edge);
    }

    pub(super) fn update_seal(&mut self, edge: Edge, owner: EntityUid, sealed: bool) {
        let was_sealed = self.seals.contains_key(&edge);
        if sealed {
            self.seals.entry(edge).or_default().insert(owner);
        } else if let Some(owners) = self.seals.get_mut(&edge) {
            owners.remove(&owner);
            if owners.is_empty() {
                self.seals.remove(&edge);
            }
        }
        if was_sealed != self.seals.contains_key(&edge) {
            self.wake_edge(edge);
        }
    }

    pub(super) fn forget_detached_seals(&mut self, world: &World) {
        let mut opened = Vec::new();
        self.seals.retain(|&edge, owners| {
            owners.retain(|&owner| edge.live_seal_owner(world, owner));
            if owners.is_empty() {
                opened.push(edge);
            }
            !owners.is_empty()
        });
        for edge in opened {
            self.wake_edge(edge);
        }
    }

    fn wake_edge(&mut self, edge: Edge) {
        match edge {
            Edge::Between(a, b) => {
                self.wake_cell(a);
                self.wake_cell(b);
            }
            Edge::Outside(cell, _) => self.wake_cell(cell),
        }
    }

    pub(super) fn wake_cell(&mut self, key: CellKey) {
        self.frontier.entry(key.grid).or_default().insert(key);
    }

    pub(super) fn wake_all_cells(&mut self) {
        for &key in self.cells.keys() {
            self.frontier.entry(key.grid).or_default().insert(key);
        }
    }

    pub(super) fn active_cells(&self, paused: &BTreeSet<EntityUid>) -> BTreeSet<CellKey> {
        self.frontier
            .iter()
            .filter(|&(&grid, _)| !paused.contains(&grid))
            .flat_map(|(_, cells)| cells.iter().copied())
            .collect()
    }

    pub(super) fn commit_frontier(
        &mut self,
        paused: &BTreeSet<EntityUid>,
        next: impl IntoIterator<Item = CellKey>,
    ) {
        self.frontier.retain(|grid, _| paused.contains(grid));
        for key in next {
            self.wake_cell(key);
        }
    }

    pub(super) fn forget_cell(&mut self, key: CellKey) -> bool {
        if self.cells.remove(&key).is_none() {
            return false;
        }
        if let Some(active) = self.frontier.get_mut(&key.grid) {
            active.remove(&key);
            if active.is_empty() {
                self.frontier.remove(&key.grid);
            }
        }
        self.sources.remove(&key);
        self.fire.forget(key);
        self.pending_gas_releases
            .retain(|_, release| release.cell != key);
        self.pending_gas_transfers
            .retain(|_, pending| !pending.transfer.endpoints().any(|cell| cell == key));
        for edge in Edge::incident(key) {
            self.seals.remove(&edge);
            if self.edges.remove(&edge).is_some()
                && let Edge::Between(a, b) = edge
            {
                self.wake_cell(if a == key { b } else { a });
            }
        }

        let count = self
            .cells_per_grid
            .get_mut(&key.grid)
            .expect("a registered cell belongs to the tracked grid");
        *count -= 1;
        if *count == 0 {
            self.cells_per_grid.remove(&key.grid);
        }
        true
    }

    pub(super) fn forget_deleted_grids(&mut self, world: &World) {
        let deleted: Vec<_> = self
            .cells_per_grid
            .keys()
            .copied()
            .filter(|&grid| !world.has::<MapGrid>(grid) || world.terminating_or_deleted(grid))
            .collect();
        for grid in deleted {
            self.forget_grid(grid);
        }
    }

    fn forget_grid(&mut self, grid: EntityUid) {
        let first = CellKey::new(grid, Vector2i::new(i32::MIN, i32::MIN));
        let cells: Vec<_> = self
            .cells
            .range(first..)
            .map(|(&key, _)| key)
            .take_while(|key| key.grid == grid)
            .collect();
        for key in cells {
            self.forget_cell(key);
        }
    }
}
