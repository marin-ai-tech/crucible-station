//! Opt-in Grand dispensing, formulation and metered medication.

use crucible_access::check_worn_access;
use crucible_damage::{DamageAmount, Damageable};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::{Item, item_location};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_map::{Transform, Vec2, Vector2i, anchor, get_tile, place, set_parent_with};
use crucible_players::{ConnectionId, NetUserId, PlayerDetached, Players, SessionStatus};
use crucible_power_grid::{
    FixedPowerSource, PowerCable, Side, VoltageLayer, is_load_powered_with_fixed_feeder,
};
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_roles::bound_input_owner as bound_owner;
use crucible_substances::{
    Metabolism, MetabolismStageApplied, Quantity, Solution, SolutionWithdrawal,
    administer_solution, transfer,
};
use crucible_vitals::{VitalState, Vitals};

use super::station_medication::apply_metabolized_medicine;

type Origin = (ConnectionId, InputControl);

pub(crate) struct AdditionalMedication(
    pub(crate) fn(&World, EntityUid, EntityUid, u32) -> Option<Medicine>,
);

const PORTS: [(&str, &str, Vector2i); 2] = [
    (
        "GrandMedicalBaseOutlet",
        "StationMedicalBase",
        Vector2i::new(26, 41),
    ),
    (
        "GrandMedicalReagentOutlet",
        "StationMedicalReagent",
        Vector2i::new(27, 41),
    ),
];
const PACKER: &str = "GrandMedicinePacker";
const VESSEL: &str = "GrandChemistryVessel";
const SYRINGE: &str = "GrandMeteredSyringe";
const MEDICINE: &str = "StationMedicalSolution";
const PROFILE: &str = "GrandMedicationMetabolism";
const STAGE: &str = "digestion";
const PACKER_CELL: Vector2i = Vector2i::new(28, 41);
const DOCK: Vec2 = Vec2::new(28.65, 41.5);
const RANGE: f32 = 1.5;
const REAGENT: Quantity = Quantity::from_raw(100);
const DOSE: Quantity = Quantity::from_raw(200);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GrandChemistryLab {
    pub outlets: [EntityUid; 2],
    pub packer: EntityUid,
    pub vessel: EntityUid,
    pub syringe: EntityUid,
    pub feeder: EntityUid,
    grid: EntityUid,
    round: u32,
}

pub(crate) fn current_round(world: &World) -> Option<u32> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.phase == RoundPhase::InRound
        && crucible_rounds::active_preset(world) == Some("StationGrand"))
    .then_some(phase.round)
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn mount(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
    prototype: &str,
    position: Vec2,
    anchored: bool,
) -> Result<EntityUid, String> {
    let entity = world
        .spawn_prototype(prototype)
        .map_err(|error| error.to_string())?;
    created.push(entity);
    if world.has::<Transform>(entity) {
        set_parent_with(world, entity, grid, position, 0.0).map_err(|error| error.to_string())?;
    } else {
        place(world, entity, Some(grid), position, 0.0).map_err(|error| error.to_string())?;
    }
    if anchored {
        anchor(world, entity).map_err(|error| error.to_string())?;
    }
    Ok(entity)
}

/// Adds the optional chemistry route on the authored Grand medbay deck.
pub fn install_grand_chemistry_lab(
    world: &mut World,
    grid: EntityUid,
) -> Result<GrandChemistryLab, String> {
    let round = current_round(world).ok_or("Grand chemistry needs an active StationGrand round")?;
    install_lab(world, grid, round)
}

/// Places the chemistry route for `round`, which may still be in preparation.
pub(crate) fn install_lab(
    world: &mut World,
    grid: EntityUid,
    round: u32,
) -> Result<GrandChemistryLab, String> {
    if world.resource::<GrandChemistryLab>().is_some() {
        return Err("Grand chemistry already installed".into());
    }
    let cells = [PORTS[0].2, PORTS[1].2, PACKER_CELL];
    for cell in cells {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
            || crucible_map::entities_on_tile(world, grid, cell)
                .into_iter()
                .any(|entity| {
                    world
                        .get::<PowerCable>(entity)
                        .is_some_and(|cable| cable.layer == VoltageLayer::High)
                        || world.has::<crucible_interaction::InteractionBlocker>(entity)
                })
        {
            return Err(format!("Grand chemistry site is unavailable at {cell:?}"));
        }
    }
    let mut created = Vec::new();
    let result: Result<GrandChemistryLab, String> = (|| {
        let outlets = [
            mount(
                world,
                &mut created,
                grid,
                PORTS[0].0,
                center(cells[0]),
                true,
            )?,
            mount(
                world,
                &mut created,
                grid,
                PORTS[1].0,
                center(cells[1]),
                true,
            )?,
        ];
        let packer = mount(world, &mut created, grid, PACKER, center(PACKER_CELL), true)?;
        let vessel = mount(
            world,
            &mut created,
            grid,
            VESSEL,
            Vec2::new(27.5, 41.25),
            false,
        )?;
        let syringe = mount(world, &mut created, grid, SYRINGE, DOCK, false)?;
        for (cell, directions) in cells.into_iter().zip([
            vec![Side::East],
            vec![Side::West, Side::East],
            vec![Side::West],
        ]) {
            let cable = world.spawn();
            created.push(cable);
            place(world, cable, Some(grid), center(cell), 0.0)
                .map_err(|error| error.to_string())?;
            anchor(world, cable).map_err(|error| error.to_string())?;
            world
                .add_component(
                    cable,
                    PowerCable {
                        layer: VoltageLayer::High,
                        connections: directions.into_iter().collect(),
                        intact: true,
                    },
                )
                .map_err(|error| error.to_string())?;
        }
        let supply = world.spawn();
        created.push(supply);
        place(world, supply, Some(grid), center(cells[0]), 0.0)
            .map_err(|error| error.to_string())?;
        anchor(world, supply).map_err(|error| error.to_string())?;
        world
            .add_component(
                supply,
                FixedPowerSource {
                    layer: VoltageLayer::High,
                    available: 6,
                },
            )
            .map_err(|error| error.to_string())?;
        Ok(GrandChemistryLab {
            outlets,
            packer,
            vessel,
            syringe,
            feeder: supply,
            grid,
            round,
        })
    })();
    match result {
        Ok(lab) => {
            world.insert_resource(lab);
            Ok(lab)
        }
        Err(error) => {
            for entity in created {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

fn holding(world: &World, actor: EntityUid, item: EntityUid) -> Option<(u64, u64)> {
    if world.terminating_or_deleted(item)
        || active_hand_item(world, actor) != Ok(Some(item))
        || world.get::<Transform>(item)?.parent() != Some(actor)
    {
        return None;
    }
    let item = world.get::<Item>(item)?;
    Some((item.identity(), item.location_revision()))
}

fn pure_quantity(world: &World, vessel: EntityUid, substance: &str, dose: Quantity) -> bool {
    world.get::<Solution>(vessel).is_some_and(|solution| {
        let present = solution.contents().amount(substance);
        present >= dose && present == solution.volume()
    })
}

fn free_space(world: &World, vessel: EntityUid, dose: Quantity) -> bool {
    world
        .get::<Solution>(vessel)
        .is_some_and(|solution| solution.capacity().raw() - solution.volume().raw() >= dose.raw())
}

fn dispense(world: &mut World, lab: GrandChemistryLab, target: EntityUid) -> Option<()> {
    let port = lab.outlets.iter().position(|outlet| *outlet == target)?;
    if !mounted_and_powered(world, lab, target, PORTS[port].2)
        || !pure_quantity(world, target, PORTS[port].1, REAGENT)
        || !free_space(world, lab.vessel, REAGENT)
    {
        return None;
    }
    transfer(world, target, lab.vessel, REAGENT).ok()?;
    Some(())
}

fn mounted_and_powered(
    world: &World,
    lab: GrandChemistryLab,
    entity: EntityUid,
    cell: Vector2i,
) -> bool {
    !world.terminating_or_deleted(entity)
        && !world.terminating_or_deleted(lab.feeder)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.anchored()
                && pose.parent() == Some(lab.grid)
                && pose.local_position() == center(cell)
        })
        && is_load_powered_with_fixed_feeder(world, entity, lab.feeder)
}

fn pack(world: &mut World, lab: GrandChemistryLab) -> Option<()> {
    let syringe = world.get::<Transform>(lab.syringe)?;
    if !mounted_and_powered(world, lab, lab.packer, PACKER_CELL)
        || !pure_quantity(world, lab.vessel, MEDICINE, DOSE)
        || !free_space(world, lab.syringe, DOSE)
        || item_location(world, lab.syringe).is_some()
        || syringe.parent() != Some(lab.grid)
        || syringe.local_position() != DOCK
    {
        return None;
    }
    transfer(world, lab.vessel, lab.syringe, DOSE).ok()?;
    Some(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Medicine {
    pub(crate) substance: &'static str,
    pub(crate) damage: &'static str,
}

const LAB_MEDICINE: Medicine = Medicine {
    substance: MEDICINE,
    damage: "Blunt",
};

#[derive(Clone, PartialEq, Eq)]
struct PatientBinding {
    user: NetUserId,
    connection: ConnectionId,
    generation: u64,
    round: u32,
}

struct LabCourse {
    binding: PatientBinding,
    medicine: Medicine,
}
impl Component for LabCourse {}

fn patient(world: &World, body: EntityUid) -> Option<PatientBinding> {
    if world.terminating_or_deleted(body) || world.get::<Vitals>(body)?.state() == VitalState::Dead
    {
        return None;
    }
    let round = current_round(world)?;
    let players = world.resource::<Players>()?;
    let user = players.user_of(body)?;
    let session = players.session(user)?;
    (session.status() == SessionStatus::InGame && session.entity() == Some(body)).then(|| {
        PatientBinding {
            user: user.clone(),
            connection: session.connection(),
            generation: session.control_generation(),
            round,
        }
    })
}

fn clear_course(world: &mut World, body: EntityUid) {
    if world.remove_component::<LabCourse>(body) {
        world.remove_component::<Metabolism>(body);
    }
}

fn inject(
    world: &mut World,
    syringe: EntityUid,
    body: EntityUid,
    medicine: Medicine,
    still_authorized: impl FnOnce(&World) -> bool,
) -> Option<()> {
    let binding = patient(world, body)?;
    if world.has::<Metabolism>(body) || !pure_quantity(world, syringe, medicine.substance, DOSE) {
        return None;
    }
    if medicine != LAB_MEDICINE
        && world
            .get::<Damageable>(body)?
            .damage()
            .amount(medicine.damage)
            <= DamageAmount::ZERO
    {
        return None;
    }
    let uptake = Metabolism::from_profile(world, PROFILE).ok()?;
    world.add_component(body, uptake).ok()?;
    let course = LabCourse {
        binding: binding.clone(),
        medicine,
    };
    if world.add_component(body, course).is_err() {
        world.remove_component::<Metabolism>(body);
        return None;
    }
    let dose = SolutionWithdrawal {
        vessel: syringe,
        substance: medicine.substance,
        quantity: DOSE,
    };
    if patient(world, body) != Some(binding)
        || !still_authorized(world)
        || administer_solution(world, body, dose).is_err()
    {
        clear_course(world, body);
        return None;
    }
    Some(())
}

fn medication(world: &World, syringe: EntityUid, grid: EntityUid) -> Option<Medicine> {
    let round = current_round(world)?;
    if world
        .resource::<GrandChemistryLab>()
        .is_some_and(|lab| lab.syringe == syringe && lab.grid == grid && lab.round == round)
    {
        return Some(LAB_MEDICINE);
    }
    (world.resource::<AdditionalMedication>()?.0)(world, syringe, grid, round)
}

fn use_medicine(
    world: &mut World,
    request: InteractionRequest,
    origin: Origin,
    syringe: EntityUid,
    medicine: Medicine,
    grid: EntityUid,
) -> Option<()> {
    let InteractionRequest { actor, target, .. } = request;
    if actor == target {
        return None;
    }
    let user = bound_owner(world, actor, origin)?.clone();
    let stamp = holding(world, actor, syringe)?;
    check_hand_interaction(world, request).ok()?;
    let authorized = |world: &World| {
        bound_owner(world, actor, origin) == Some(&user)
            && medication(world, syringe, grid) == Some(medicine)
            && holding(world, actor, syringe) == Some(stamp)
            && world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(grid)
            && world.get::<Transform>(target).and_then(Transform::grid_uid) == Some(grid)
            && check_worn_access(world, actor, syringe)
            && check_reach(world, request).is_ok()
    };
    if !authorized(world) {
        return None;
    }
    inject(world, syringe, target, medicine, authorized)
}

struct LabUse {
    lab: GrandChemistryLab,
    user: NetUserId,
    origin: Origin,
    request: InteractionRequest,
    held: EntityUid,
    stamp: (u64, u64),
    tick: Tick,
}

#[derive(Default)]
struct PendingLabUses(Vec<LabUse>);

fn prepare_use(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let grid = world.get::<Transform>(actor)?.grid_uid()?;
    let target = world.entity_by_net(input.target?)?;
    let held = active_hand_item(world, actor).ok()??;
    let origin = input.origin?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Using { used: held },
        range: RANGE,
    };
    if let Some(medicine) = medication(world, held, grid) {
        return use_medicine(world, request, origin, held, medicine, grid);
    }
    let lab = *world.resource::<GrandChemistryLab>()?;
    if current_round(world) != Some(lab.round)
        || grid != lab.grid
        || held != lab.vessel
        || !lab.outlets.contains(&target) && target != lab.packer
    {
        return None;
    }
    let prepared = LabUse {
        lab,
        user: bound_owner(world, actor, origin)?.clone(),
        origin,
        request,
        held,
        stamp: holding(world, actor, held)?,
        tick: world.current_tick(),
    };
    world.resource_mut::<PendingLabUses>()?.0.push(prepared);
    Some(())
}

fn commit_use(world: &mut World, prepared: LabUse) -> Option<()> {
    let LabUse {
        lab,
        user,
        origin,
        request,
        held,
        stamp,
        tick,
    } = prepared;
    let InteractionRequest { actor, target, .. } = request;
    if tick != world.current_tick()
        || current_round(world) != Some(lab.round)
        || bound_owner(world, actor, origin) != Some(&user)
    {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    if current_round(world) != Some(lab.round)
        || bound_owner(world, actor, origin) != Some(&user)
        || world.resource::<GrandChemistryLab>() != Some(&lab)
        || holding(world, actor, held) != Some(stamp)
        || world.get::<Transform>(actor)?.grid_uid() != Some(lab.grid)
        || world.get::<Transform>(target)?.grid_uid() != Some(lab.grid)
        || !check_worn_access(world, actor, target)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    if target == lab.packer {
        pack(world, lab)
    } else {
        dispense(world, lab, target)
    }
}

struct GrandChemistrySystem;

impl System for GrandChemistrySystem {
    fn update(&mut self, world: &mut World, _: f32) {
        // Both buffered input and power allocation precede the systems phase,
        // independently of registration order between the two modules.
        let pending = std::mem::take(&mut world.resource_mut::<PendingLabUses>().unwrap().0);
        for prepared in pending {
            let _ = commit_use(world, prepared);
        }
    }

    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = prepare_use(world, actor, input);
            }
        });
        init.subscribe::<LabCourse, PlayerDetached, _>(|world, body, _| clear_course(world, body));
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            world.remove_resource::<GrandChemistryLab>();
        });
        init.subscribe::<LabCourse, MetabolismStageApplied, _>(|world, body, event| {
            if let Some(course) = world.get::<LabCourse>(body)
                && event.stage == STAGE
                && event.processed.amount(course.medicine.substance) == DOSE
            {
                let medicine = course.medicine;
                if patient(world, body).as_ref() == Some(&course.binding) {
                    apply_metabolized_medicine(
                        world,
                        body,
                        medicine.substance,
                        medicine.damage,
                        DOSE.raw(),
                        event.tick,
                    );
                }
                clear_course(world, body);
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>, additional: AdditionalMedication) {
    ctx.resource(additional)
        .component(ComponentSpec::<LabCourse>::new(
            "GrandLaboratoryMedicationCourse",
        ))
        .resource(PendingLabUses::default())
        .system(GrandChemistrySystem);
}
