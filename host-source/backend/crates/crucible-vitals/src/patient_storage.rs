//! Opt-in patient custody on supported, access-controlled Station equipment.

use crate::VitalState;
use crucible_access::AccessReader;
use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{MapGrid, Transform, Vector2i, get_tile};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatientStorageKind {
    Cryogenic,
    Morgue,
}

impl PatientStorageKind {
    pub(crate) fn accepts(self, state: VitalState) -> bool {
        matches!(
            (self, state),
            (Self::Cryogenic, VitalState::Critical) | (Self::Morgue, VitalState::Dead)
        )
    }

    pub(crate) fn retains(self, state: VitalState) -> bool {
        self.accepts(state) || (self == Self::Cryogenic && state == VitalState::Alive)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PatientStorage {
    pub kind: PatientStorageKind,
    pub grid: EntityUid,
    pub cell: Vector2i,
    round: u32,
    reader: u64,
    placement: u32,
}

impl Component for PatientStorage {}

fn in_round(world: &World) -> Option<u32> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.phase == RoundPhase::InRound).then_some(phase.round)
}

fn mount(world: &World, chamber: EntityUid) -> Option<(EntityUid, Vector2i, u32)> {
    if world.terminating_or_deleted(chamber) {
        return None;
    }
    let pose = world.get::<Transform>(chamber)?;
    let grid = pose.grid_uid()?;
    let cell = MapGrid::tile_indices(pose.local_position());
    (pose.anchored()
        && pose.parent() == Some(grid)
        && !world.terminating_or_deleted(grid)
        && get_tile(world, grid, cell).is_some_and(|tile| !tile.is_empty()))
    .then_some((grid, cell, pose.teleport_count()))
}

pub fn supported(world: &World, chamber: EntityUid) -> Option<PatientStorage> {
    let storage = *world.get::<PatientStorage>(chamber)?;
    let reader = world.get::<AccessReader>(chamber)?;
    (in_round(world) == Some(storage.round)
        && mount(world, chamber) == Some((storage.grid, storage.cell, storage.placement))
        && reader.identity() == storage.reader)
        .then_some(storage)
}

/// Binds existing anchored equipment and its access reader for this active round.
/// No placement, power, atmosphere, or treatment resources are created here.
pub fn install_patient_storage(
    world: &mut World,
    chamber: EntityUid,
    kind: PatientStorageKind,
) -> bool {
    let Some(round) = in_round(world) else {
        return false;
    };
    let Some((grid, cell, placement)) = mount(world, chamber) else {
        return false;
    };
    let Some(reader) = world
        .get::<AccessReader>(chamber)
        .map(AccessReader::identity)
    else {
        return false;
    };
    if crate::body_handling::has_strap(world, chamber) {
        return false;
    }
    world
        .add_component(
            chamber,
            PatientStorage {
                kind,
                grid,
                cell,
                round,
                reader,
                placement,
            },
        )
        .is_ok()
}

pub fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<PatientStorage>::new(
        "StationPatientStorage",
    ));
}
