//! A single fictional therapeutic dose from an installed cryogenic chamber.

use crucible_damage::{
    DamageAmount, DamageOutcome, DamageSpecifier, apply_damage_consuming_solution,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_environment::{
    CellKey, GasCellObserver, GasCellSampleCommitted, install_gas_cell_observer,
};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_map::{MapGrid, Transform};
use crucible_substances::{Quantity, Solution, SolutionWithdrawal};

use crucible_vitals::body_handling;

use super::{freezer as cryogenic_freezer, stasis as cryogenic_stasis};

const OXYGEN: &str = "Oxygen";
const CRYOXADONE: &str = "Cryoxadone";
const INJURY: &str = "Blunt";
const DOSE: Quantity = Quantity::from_raw(100);
const MAX_HEALING: i32 = 2_500;
const TREATMENT_KELVIN: std::ops::RangeInclusive<f64> = 240.0..=270.0;
const TREATMENT_KPA: std::ops::RangeInclusive<f64> = 50.0..=150.0;
const MIN_OXYGEN_KPA: f64 = 14.0;

struct StationCryogenicTreatment {
    radiator: EntityUid,
    cell: CellKey,
    last_sample: Option<Tick>,
    last_dose: Option<CryogenicDose>,
}

impl Component for StationCryogenicTreatment {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CryogenicDose {
    pub tick: Tick,
    pub patient: EntityUid,
    pub quantity: Quantity,
    pub healed: DamageAmount,
}

/// Binds treatment to the freezer's existing, actually observed chamber cell.
/// The chamber must already own its solution reservoir.
pub fn install_cryogenic_treatment(
    world: &mut World,
    chamber: EntityUid,
    radiator: EntityUid,
) -> bool {
    let Some(transfer) = cryogenic_freezer::chamber_transfer(world, chamber, radiator) else {
        return false;
    };
    if !world.has::<Solution>(chamber)
        || world.has::<StationCryogenicTreatment>(chamber)
        || install_gas_cell_observer(world, chamber, transfer.cold, OXYGEN).is_err()
    {
        return false;
    }
    if world
        .add_component(
            chamber,
            StationCryogenicTreatment {
                radiator,
                cell: transfer.cold,
                last_sample: None,
                last_dose: None,
            },
        )
        .is_err()
    {
        world.remove_component::<GasCellObserver>(chamber);
        return false;
    }
    true
}

pub fn last_cryogenic_dose(world: &World, chamber: EntityUid) -> Option<CryogenicDose> {
    world.get::<StationCryogenicTreatment>(chamber)?.last_dose
}

pub(crate) fn chamber_configuration(
    world: &World,
    chamber: EntityUid,
) -> Option<(EntityUid, CellKey)> {
    let machine = world.get::<StationCryogenicTreatment>(chamber)?;
    Some((machine.radiator, machine.cell))
}

pub(crate) fn conditioned_patient(
    world: &World,
    chamber: EntityUid,
    radiator: EntityUid,
    sample: &GasCellSampleCommitted,
) -> Option<EntityUid> {
    if sample.observer() != chamber
        || sample.substance() != OXYGEN
        || !TREATMENT_KPA.contains(&sample.pressure_kpa())
        || sample.partial_pressure_kpa() < MIN_OXYGEN_KPA
        || !sample
            .temperature_kelvin()
            .is_some_and(|kelvin| TREATMENT_KELVIN.contains(&kelvin))
        || cryogenic_freezer::conditioning(world, chamber, radiator) != Some(sample.cell())
    {
        return None;
    }
    let patient = body_handling::treatment_patient(world, chamber)?;
    let pose = world.get::<Transform>(patient)?;
    (pose.parent() == Some(sample.cell().grid)
        && MapGrid::tile_indices(pose.local_position()) == sample.cell().indices)
        .then_some(patient)
}

fn eligible_patient(
    world: &World,
    chamber: EntityUid,
    radiator: EntityUid,
    sample: &GasCellSampleCommitted,
) -> Option<EntityUid> {
    if !sample.is_current(world) || cryogenic_stasis::selected(world, chamber) {
        return None;
    }
    conditioned_patient(world, chamber, radiator, sample)
}

fn treat(world: &mut World, chamber: EntityUid, sample: &GasCellSampleCommitted) -> Option<()> {
    let machine = world.get::<StationCryogenicTreatment>(chamber)?;
    if machine.cell != sample.cell()
        || machine
            .last_sample
            .is_some_and(|tick| tick >= sample.tick())
    {
        return None;
    }
    let radiator = machine.radiator;
    let patient = eligible_patient(world, chamber, radiator, sample)?;
    let solution = world.get::<Solution>(chamber)?;
    let reagent = solution.contents().amount(CRYOXADONE);
    if reagent < DOSE || reagent != solution.volume() {
        return None;
    }
    world
        .get_mut::<StationCryogenicTreatment>(chamber)?
        .last_sample = Some(sample.tick());
    let mut healing = DamageSpecifier::default();
    healing.set(INJURY, DamageAmount::from_raw(-MAX_HEALING));
    let result = apply_damage_consuming_solution(
        world,
        patient,
        healing,
        SolutionWithdrawal {
            vessel: chamber,
            substance: CRYOXADONE,
            quantity: DOSE,
        },
        |world, effect| {
            let delta = effect.applied().amount(INJURY).raw();
            (-MAX_HEALING..0).contains(&delta)
                && effect.applied().iter().count() == 1
                && world
                    .get::<StationCryogenicTreatment>(chamber)
                    .is_some_and(|machine| {
                        machine.radiator == radiator
                            && machine.cell == sample.cell()
                            && machine.last_sample == Some(sample.tick())
                    })
                && eligible_patient(world, chamber, radiator, sample) == Some(patient)
        },
    );
    if let Ok(DamageOutcome::Changed(effect)) = result {
        world
            .get_mut::<StationCryogenicTreatment>(chamber)?
            .last_dose = Some(CryogenicDose {
            tick: sample.tick(),
            patient,
            quantity: DOSE,
            healed: DamageAmount::from_raw(-effect.applied().amount(INJURY).raw()),
        });
    }
    Some(())
}

struct CryogenicTreatmentSystem;

impl System for CryogenicTreatmentSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<StationCryogenicTreatment, GasCellSampleCommitted, _>(
            |world, chamber, sample| {
                let _ = treat(world, chamber, sample);
            },
        );
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<StationCryogenicTreatment>::new(
        "StationCryogenicTreatment",
    ))
    .system(CryogenicTreatmentSystem);
}
