//! A round-owned one-step supply, with no persistent source or replay after failure.

use crucible_ecs::{EntityUid, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};

use crate::gas_observer::mounted_map;
use crate::{CellKey, Environment, GasMixture, Source, catalog, state};

pub(super) struct PendingGasRelease {
    pub(super) cell: CellKey,
    map: EntityUid,
    round: u32,
    tick: Tick,
    supply: Source,
}

fn round(world: &World) -> Option<u32> {
    world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
}

/// Queue one labelled device's supply for the next tick only. The owner must
/// stay anchored to the same live cell in the same round. A skipped or failed
/// atmosphere tick consumes the request without installing a repeating source.
pub fn queue_next_gas_release(
    world: &mut World,
    owner: EntityUid,
    cell: CellKey,
    contents: GasMixture,
    temperature_kelvin: f64,
) -> bool {
    let Some(round) = round(world) else {
        return false;
    };
    let Some(map) = mounted_map(world, cell, owner) else {
        return false;
    };
    let Some(next) = world.current_tick().0.checked_add(1) else {
        return false;
    };
    if contents.total_raw() == 0
        || !catalog(world)
            .is_ok_and(|catalog| catalog.energy(&contents, temperature_kelvin).is_ok())
    {
        return false;
    }
    let Ok(environment) = state(world) else {
        return false;
    };
    if !environment.cells.contains_key(&cell)
        || environment.pending_gas_releases.contains_key(&owner)
    {
        return false;
    }
    environment.pending_gas_releases.insert(
        owner,
        PendingGasRelease {
            cell,
            map,
            round,
            tick: Tick(next),
            supply: Source::Supply {
                contents,
                temperature_kelvin,
            },
        },
    );
    true
}

impl Environment {
    pub(super) fn due_gas_releases(&mut self, world: &World, tick: Tick) -> Vec<(CellKey, Source)> {
        let round = round(world);
        let mut due = Vec::new();
        let pending = std::mem::take(&mut self.pending_gas_releases);
        for (owner, release) in pending {
            if release.tick < tick
                || round != Some(release.round)
                || mounted_map(world, release.cell, owner) != Some(release.map)
                || !self.cells.contains_key(&release.cell)
            {
                continue;
            }
            if release.tick == tick {
                due.push((release.cell, release.supply));
            } else {
                self.pending_gas_releases.insert(owner, release);
            }
        }
        due
    }
}
