use std::collections::BTreeSet;

use crucible_ecs::{EntityUid, Tick, World};

use crate::prototypes::Catalog;
use crate::{CellKey, Edge, Environment, owns_edge_seal};

/// Directed to each live interior seal owner after a successful step on its grid.
/// Both pressures come from the same committed step, including unchanged cells.
#[derive(Debug)]
pub struct EdgeSealPressureCommitted {
    owner: EntityUid,
    cells: [CellKey; 2],
    pressures_kpa: [f64; 2],
    tick: Tick,
    next_tick: Tick,
}

impl EdgeSealPressureCommitted {
    pub fn owner(&self) -> EntityUid {
        self.owner
    }

    pub fn cells(&self) -> [CellKey; 2] {
        self.cells
    }

    pub fn difference_kpa(&self) -> f64 {
        (self.pressures_kpa[0] - self.pressures_kpa[1]).abs()
    }

    pub fn tick(&self) -> Tick {
        self.tick
    }

    /// The next scheduled step at the time this sample was committed.
    pub fn next_tick(&self) -> Tick {
        self.next_tick
    }

    pub(super) fn publish(mut self, world: &mut World) {
        let [a, b] = self.cells;
        if owns_edge_seal(world, self.owner, a, b) {
            world.raise(self.owner, &mut self);
        }
    }
}

impl Environment {
    pub(super) fn committed_seal_pressures(
        &self,
        catalog: &Catalog,
        paused: &BTreeSet<EntityUid>,
        tick: Tick,
    ) -> Vec<EdgeSealPressureCommitted> {
        let mut readings = Vec::new();
        for (&edge, owners) in &self.seals {
            let Edge::Between(a, b) = edge else {
                continue;
            };
            if paused.contains(&a.grid) {
                continue;
            }
            let (Some(cell_a), Some(cell_b)) = (self.cells.get(&a), self.cells.get(&b)) else {
                continue;
            };
            let pressures_kpa = [cell_a.pressure_kpa(catalog), cell_b.pressure_kpa(catalog)];
            readings.extend(owners.iter().map(|&owner| EdgeSealPressureCommitted {
                owner,
                cells: [a, b],
                pressures_kpa,
                tick,
                next_tick: self.next_step,
            }));
        }
        readings
    }
}
