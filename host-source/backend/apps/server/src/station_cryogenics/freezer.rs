//! A powered freezer on an explicitly installed Station cryogenic chamber.

use crucible_access::{AccessReader, check_access};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_environment::{CellHeatTransfer, CellKey, queue_cell_heat_transfer};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
};
use crucible_loop::TickPhase;
use crucible_map::{Transform, get_tile};
use crucible_power_grid::{PowerLoad, is_load_powered};
use crucible_replication::{ButtonState, InputCommandReceived};

use crucible_roles::bound_input_owner as bound_owner;
use crucible_vitals::patient_storage::{self, PatientStorage, PatientStorageKind};

const RANGE: f32 = 1.5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StationCryogenicFreezer {
    transfer: CellHeatTransfer,
    chamber: PatientStorage,
    reader: u64,
    placement: u32,
    running: bool,
}

impl Component for StationCryogenicFreezer {}

impl StationCryogenicFreezer {
    pub fn running(&self) -> bool {
        self.running
    }
}

/// Binds an existing radiator, power load and medical access reader to the
/// actual atmosphere cell of an installed cryogenic patient chamber.
pub fn install_cryogenic_freezer(world: &mut World, transfer: CellHeatTransfer) -> bool {
    let Some(chamber) = patient_storage::supported(world, transfer.cooler) else {
        return false;
    };
    let Some((reader, placement)) = radiator_scope(world, transfer) else {
        return false;
    };
    if chamber.kind != PatientStorageKind::Cryogenic
        || chamber.grid != transfer.cold.grid
        || chamber.cell != transfer.cold.indices
        || !transfer.is_configured(world)
        || world.has::<PatientStorage>(transfer.radiator)
        || crucible_vitals::body_handling::has_strap(world, transfer.radiator)
        || world
            .query::<StationCryogenicFreezer>()
            .into_snapshot()
            .into_iter()
            .any(|radiator| {
                current(world, radiator)
                    .is_some_and(|freezer| freezer.transfer.cooler == transfer.cooler)
            })
    {
        return false;
    }
    world
        .add_component(
            transfer.radiator,
            StationCryogenicFreezer {
                transfer,
                chamber,
                reader,
                placement,
                running: false,
            },
        )
        .is_ok()
}

fn radiator_scope(world: &World, transfer: CellHeatTransfer) -> Option<(u64, u32)> {
    let reader = world.get::<AccessReader>(transfer.radiator)?;
    let load = world.get::<PowerLoad>(transfer.radiator)?;
    let pose = world.get::<Transform>(transfer.radiator)?;
    (load.minimum > 0
        && load.requested >= load.minimum
        && get_tile(world, transfer.reject.grid, transfer.reject.indices)
            .is_some_and(|tile| !tile.is_empty()))
    .then_some((reader.identity(), pose.teleport_count()))
}

fn current(world: &World, radiator: EntityUid) -> Option<StationCryogenicFreezer> {
    let freezer = *world.get::<StationCryogenicFreezer>(radiator)?;
    (radiator_scope(world, freezer.transfer) == Some((freezer.reader, freezer.placement))
        && patient_storage::supported(world, freezer.transfer.cooler) == Some(freezer.chamber))
    .then_some(freezer)
}

fn may_pump(world: &World, transfer: &CellHeatTransfer) -> bool {
    current(world, transfer.radiator).is_some_and(|freezer| {
        freezer.running
            && freezer.transfer == *transfer
            && is_load_powered(world, transfer.radiator)
    })
}

pub(crate) fn chamber_transfer(
    world: &World,
    chamber: EntityUid,
    radiator: EntityUid,
) -> Option<CellHeatTransfer> {
    let transfer = current(world, radiator)?.transfer;
    (transfer.cooler == chamber && transfer.is_configured(world)).then_some(transfer)
}

pub(crate) fn conditioning(
    world: &World,
    chamber: EntityUid,
    radiator: EntityUid,
) -> Option<CellKey> {
    let transfer = chamber_transfer(world, chamber, radiator)?;
    may_pump(world, &transfer).then_some(transfer.cold)
}

fn ready_actor(world: &World, actor: EntityUid, freezer: StationCryogenicFreezer) -> bool {
    active_hand_item(world, actor) == Ok(None)
        && world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(freezer.chamber.grid)
}

fn toggle(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let radiator = world.entity_by_net(input.target?)?;
    let previous = current(world, radiator)?;
    let request = InteractionRequest {
        actor,
        target: radiator,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    if !ready_actor(world, actor, previous) || !previous.transfer.is_configured(world) {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    if !check_access(world, actor, radiator)
        || check_hand_interaction(world, request).is_err()
        || bound_owner(world, actor, origin) != Some(&user)
        || current(world, radiator) != Some(previous)
        || !ready_actor(world, actor, previous)
        || !previous.transfer.is_configured(world)
    {
        return None;
    }
    world.get_mut::<StationCryogenicFreezer>(radiator)?.running = !previous.running;
    Some(())
}

struct CryogenicFreezerSystem;

impl System for CryogenicFreezerSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = toggle(world, actor, input);
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<StationCryogenicFreezer>::new(
        "StationCryogenicFreezer",
    ))
    .system(CryogenicFreezerSystem)
    .tick_phase(TickPhase::Input, "station-cryogenic-freezer", |world, _| {
        // The extension phase runs after both the current power allocation
        // and buffered player input, before the environment solves this tick.
        for radiator in world.query::<StationCryogenicFreezer>().into_snapshot() {
            let request = world
                .get::<StationCryogenicFreezer>(radiator)
                .unwrap()
                .transfer;
            queue_cell_heat_transfer(world, request, may_pump);
        }
    });
}
