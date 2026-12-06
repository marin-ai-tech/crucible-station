//! Explicit Station control of bounded biological stasis for one stored patient.

use crucible_access::{AccessReader, check_worn_access};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_environment::{GasCellSampleCommitted, updates_after_environment};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, PeriodicProcessPause, active_hand_item,
    check_hand_interaction, check_reach,
};
use crucible_map::{MapGrid, Transform, get_tile};
use crucible_replication::{ButtonState, InputCommandReceived};

use super::freezer::StationCryogenicFreezer;
use super::treatment::{chamber_configuration, conditioned_patient};
use crucible_roles::bound_input_owner as bound_owner;
use crucible_vitals::body_handling::{medical_chamber, treatment_patient};
use crucible_vitals::patient_storage::PatientStorage;

const RANGE: f32 = 1.5;

struct ChamberStasis(EntityUid);
impl Component for ChamberStasis {}

struct StasisSwitch {
    chamber: EntityUid,
    mount: (u64, u32),
    selected: bool,
    lease: Option<StasisLease>,
}
impl Component for StasisSwitch {}

struct StasisLease {
    patient: EntityUid,
    sample: GasCellSampleCommitted,
}

fn mount(world: &World, chamber: EntityUid, switch: EntityUid) -> Option<(u64, u32)> {
    if world.terminating_or_deleted(switch) {
        return None;
    }
    let (_, cell) = chamber_configuration(world, chamber)?;
    let storage = crucible_vitals::patient_storage::supported(world, chamber)?;
    let chamber_pose = world.get::<Transform>(chamber)?;
    let pose = world.get::<Transform>(switch)?;
    let offset = pose.local_position() - chamber_pose.local_position();
    let access = world.get::<AccessReader>(switch)?;
    (pose.anchored()
        && storage.grid == cell.grid
        && storage.cell == cell.indices
        && pose.parent() == Some(cell.grid)
        && offset.length_squared() <= RANGE * RANGE
        && get_tile(
            world,
            cell.grid,
            MapGrid::tile_indices(pose.local_position()),
        )
        .is_some_and(|tile| !tile.is_empty()))
    .then_some((access.identity(), pose.teleport_count()))
}

/// Attach a distinct, nearby mounted control to an installed cryogenic chamber.
pub fn install_cryogenic_stasis(world: &mut World, chamber: EntityUid, switch: EntityUid) -> bool {
    let Some(mount) = mount(world, chamber, switch) else {
        return false;
    };
    if world.has::<ChamberStasis>(chamber)
        || world.has::<StasisSwitch>(switch)
        || world.has::<PatientStorage>(switch)
        || world.has::<StationCryogenicFreezer>(switch)
        || crucible_vitals::body_handling::has_strap(world, switch)
    {
        return false;
    }
    if world
        .add_component(
            switch,
            StasisSwitch {
                chamber,
                mount,
                selected: false,
                lease: None,
            },
        )
        .is_err()
    {
        return false;
    }
    if world.add_component(chamber, ChamberStasis(switch)).is_err() {
        world.remove_component::<StasisSwitch>(switch);
        return false;
    }
    true
}

fn control(world: &World, chamber: EntityUid) -> Option<EntityUid> {
    let switch = world.get::<ChamberStasis>(chamber)?.0;
    let state = world.get::<StasisSwitch>(switch)?;
    (state.chamber == chamber && mount(world, chamber, switch) == Some(state.mount))
        .then_some(switch)
}

pub(crate) fn selected(world: &World, chamber: EntityUid) -> bool {
    control(world, chamber)
        .and_then(|switch| world.get::<StasisSwitch>(switch))
        .is_some_and(|state| state.selected)
}

fn reset(state: &mut StasisSwitch) {
    state.selected = false;
    state.lease = None;
}

pub(crate) fn clear(world: &mut World, chamber: EntityUid) {
    if let Some(switch) = world.get::<ChamberStasis>(chamber).map(|binding| binding.0)
        && let Some(state) = world.get_mut::<StasisSwitch>(switch)
        && state.chamber == chamber
    {
        reset(state);
    }
}

pub fn patient_in_cryogenic_stasis(world: &World, patient: EntityUid) -> bool {
    medical_chamber(world, patient)
        .is_some_and(|chamber| current_patient(world, chamber) == Some(patient))
}

fn current_patient(world: &World, chamber: EntityUid) -> Option<EntityUid> {
    let switch = control(world, chamber)?;
    let state = world.get::<StasisSwitch>(switch)?;
    let lease = state.lease.as_ref().filter(|_| state.selected)?;
    let (radiator, _) = chamber_configuration(world, chamber)?;
    (lease.sample.covers_current_interval(world)
        && conditioned_patient(world, chamber, radiator, &lease.sample) == Some(lease.patient))
    .then_some(lease.patient)
}

fn observe(world: &mut World, chamber: EntityUid, sample: &GasCellSampleCommitted) -> Option<()> {
    let switch = control(world, chamber)?;
    if !world.get::<StasisSwitch>(switch)?.selected || !sample.is_current(world) {
        return None;
    }
    let (radiator, _) = chamber_configuration(world, chamber)?;
    let lease = conditioned_patient(world, chamber, radiator, sample).map(|patient| StasisLease {
        patient,
        sample: sample.clone(),
    });
    let state = world.get_mut::<StasisSwitch>(switch)?;
    state.lease = lease;
    state.selected = state.lease.is_some();
    Some(())
}

fn toggle(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let switch = world.entity_by_net(input.target?)?;
    let chamber = world.get::<StasisSwitch>(switch)?.chamber;
    let (_, cell) = chamber_configuration(world, chamber)?;
    let request = InteractionRequest {
        actor,
        target: switch,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    if control(world, chamber) != Some(switch) || active_hand_item(world, actor) != Ok(None) {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    if bound_owner(world, actor, origin) != Some(&user)
        || control(world, chamber) != Some(switch)
        || !check_worn_access(world, actor, switch)
        || !check_worn_access(world, actor, chamber)
        || world.get::<Transform>(actor).and_then(Transform::parent) != Some(cell.grid)
        || active_hand_item(world, actor) != Ok(None)
        || check_reach(world, request).is_err()
        || treatment_patient(world, chamber).is_none()
    {
        return None;
    }
    let state = world.get_mut::<StasisSwitch>(switch)?;
    state.selected = !state.selected;
    state.lease = None;
    Some(())
}

struct CryogenicStasisSystem;

impl System for CryogenicStasisSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        updates_after_environment(init);
        init.subscribe::<ChamberStasis, GasCellSampleCommitted, _>(|world, chamber, sample| {
            let _ = observe(world, chamber, sample);
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = toggle(world, actor, input);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        for switch in world.query::<StasisSwitch>().into_snapshot() {
            let state = world.get::<StasisSwitch>(switch).unwrap();
            if state.selected && current_patient(world, state.chamber).is_none() {
                reset(world.get_mut::<StasisSwitch>(switch).unwrap());
            }
        }
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<ChamberStasis>::new("StationChamberStasis"))
        .component(ComponentSpec::<StasisSwitch>::new("StationStasisSwitch"))
        .resource(PeriodicProcessPause(patient_in_cryogenic_stasis))
        .system(CryogenicStasisSystem);
}
