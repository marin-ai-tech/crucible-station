//! A discrete blood reserve, bleeding and server-side aid operations.

use std::collections::BTreeSet;

use crucible_damage::{
    DAMAGE_TYPE_KIND, DamageAmount, DamageChanged, DamageSpecifier, Damageable, apply_damage,
};
use crucible_ecs::{
    Component, ComponentLifeStage, ComponentStartup, EntityUid, System, SystemInit, World,
};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, Prototypes, RegisterContext};
use crucible_interaction::PeriodicProcessPause;
use crucible_items::{StackWithdrawal, consume_stacks};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{Map, Transform};
use crucible_proto::{FieldType, PrototypeSet};

use crate::{VITALS_COMPONENT, VitalState, Vitals, profile_error, read_amount};

pub const BLOOD_RESERVE_COMPONENT: &str = "BloodReserve";
const BLOODLOSS: &str = "Bloodloss";

/// An optional blood reserve. Profile values are expressed in game units.
#[derive(Debug)]
pub struct BloodReserve {
    capacity: u32,
    low_below: u32,
    step_ticks: u32,
    loss_damage: DamageAmount,
    bleeding_types: BTreeSet<String>,
    bleed_per_damage_unit: u32,
    volume: u32,
    bleed_per_step: u32,
    elapsed_ticks: u32,
    round: Option<u32>,
    applying_loss: bool,
}

impl Component for BloodReserve {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BloodStatus {
    pub volume: u32,
    pub capacity: u32,
    pub bleed_per_step: u32,
    pub step_ticks: u32,
    pub low_volume: bool,
}

/// A snapshot of the current body is available for a dead body too, until the round is cleaned up.
pub fn blood_status(world: &World, target: EntityUid) -> Option<BloodStatus> {
    let blood = current_blood(world, target)?;
    Some(BloodStatus {
        volume: blood.volume,
        capacity: blood.capacity,
        bleed_per_step: blood.bleed_per_step,
        step_ticks: blood.step_ticks,
        low_volume: blood.volume < blood.low_below,
    })
}

/// Sets an authored profile on an already created body, keeping the existing reserve.
pub fn install_blood_profile(world: &mut World, target: EntityUid, prototype: &str) -> bool {
    if !world.has::<Damageable>(target)
        || !world.has::<Vitals>(target)
        || world.has::<BloodReserve>(target)
    {
        return false;
    }
    let Some(prototypes) = world.resource::<Prototypes>() else {
        return false;
    };
    let Some(component) = prototypes
        .set
        .get("entity", prototype)
        .and_then(|profile| profile.component(BLOOD_RESERVE_COMPONENT))
    else {
        return false;
    };
    let Ok(blood) = read_blood(&ComponentData::new(
        BLOOD_RESERVE_COMPONENT,
        &component.data,
    )) else {
        return false;
    };
    world.add_component(target, blood).is_ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BloodTreatment {
    Stabilize,
    Replenish(u32),
}

impl BloodTreatment {
    /// The effect magnitude in the body's current state. Zero requires no consumption.
    pub fn effect(self, world: &World, target: EntityUid) -> Option<u32> {
        let blood = active_blood(world, target)?;
        Some(match self {
            Self::Stabilize => blood.bleed_per_step,
            Self::Replenish(amount) => amount.min(blood.capacity - blood.volume),
        })
    }

    fn commit(self, world: &mut World, target: EntityUid, applied: u32) {
        let blood = world
            .get_mut::<BloodReserve>(target)
            .expect("checked live blood reserve");
        match self {
            Self::Stabilize => blood.bleed_per_step = 0,
            Self::Replenish(_) => blood.volume += applied,
        }
    }
}

/// Stops active bleeding. Returns the loss per step that was removed, or `None` for an unavailable body.
pub fn stabilize_bleeding(world: &mut World, target: EntityUid) -> Option<u32> {
    let treatment = BloodTreatment::Stabilize;
    let applied = treatment.effect(world, target)?;
    treatment.commit(world, target, applied);
    Some(applied)
}

/// Refills the reserve up to capacity and returns the volume actually added.
pub fn replenish_blood(world: &mut World, target: EntityUid, amount: u32) -> Option<u32> {
    let treatment = BloodTreatment::Replenish(amount);
    let applied = treatment.effect(world, target)?;
    treatment.commit(world, target, applied);
    Some(applied)
}

/// Commits a non-zero effect and a cost in one call without events or a change of stack owner.
pub fn treat_blood_consuming_stack(
    world: &mut World,
    target: EntityUid,
    treatment: BloodTreatment,
    withdrawal: StackWithdrawal<'_>,
) -> Option<u32> {
    let applied = treatment.effect(world, target)?;
    if applied == 0 {
        return Some(0);
    }
    // consume_stacks validates before mutating and raises no lifecycle events.
    consume_stacks(world, &[withdrawal]).ok()?;
    treatment.commit(world, target, applied);
    Some(applied)
}

fn current_blood(world: &World, target: EntityUid) -> Option<&BloodReserve> {
    if world.terminating_or_deleted(target)
        || world.component_stage::<BloodReserve>(target)? >= ComponentLifeStage::Stopping
        || world.component_stage::<Vitals>(target)? >= ComponentLifeStage::Stopping
        || world.component_stage::<Damageable>(target)? >= ComponentLifeStage::Stopping
    {
        return None;
    }
    let blood = world.get::<BloodReserve>(target)?;
    let round = world.resource::<CurrentRoundPhase>();
    (blood.round == round.map(|current| current.round)
        && !round.is_some_and(|current| current.phase == RoundPhase::Lobby))
    .then_some(blood)
}

fn active_blood(world: &World, target: EntityUid) -> Option<&BloodReserve> {
    let blood = current_blood(world, target)?;
    if world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|current| current.phase != RoundPhase::InRound)
        || world.get::<Vitals>(target)?.state() == VitalState::Dead
        || world
            .get::<Transform>(target)
            .and_then(Transform::map_uid)
            .and_then(|map| world.get::<Map>(map))
            .is_some_and(Map::paused)
    {
        return None;
    }
    Some(blood)
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<BloodReserve>::new(BLOOD_RESERVE_COMPONENT)
            .field("capacity", FieldType::Int)
            .field("lowBelow", FieldType::Int)
            .field("stepTicks", FieldType::Int)
            .field("lossDamage", FieldType::Float)
            .field(
                "bleedingTypes",
                FieldType::List(Box::new(FieldType::Prototype(DAMAGE_TYPE_KIND.into()))),
            )
            .field("bleedPerDamageUnit", FieldType::Int)
            .from_prototype(read_blood),
    )
    .system(BloodSystem);
}

pub(crate) fn validate(set: &PrototypeSet) -> Vec<String> {
    let mut errors = Vec::new();
    for prototype in set.iter_kind("entity").filter(|p| !p.is_abstract) {
        let Some(component) = prototype.component(BLOOD_RESERVE_COMPONENT) else {
            continue;
        };
        let error = if prototype.component(VITALS_COMPONENT).is_none() {
            Some("BloodReserve requires Vitals".into())
        } else if set.get(DAMAGE_TYPE_KIND, BLOODLOSS).is_none() {
            Some("BloodReserve requires the Bloodloss damage type".into())
        } else {
            read_blood(&ComponentData::new(
                BLOOD_RESERVE_COMPONENT,
                &component.data,
            ))
            .err()
            .map(|error| error.to_string())
        };
        if let Some(error) = error {
            errors.push(format!("{}: {}: {error}", prototype.file, prototype.id));
        }
    }
    errors
}

fn read_blood(data: &ComponentData<'_>) -> Result<BloodReserve, FieldError> {
    let positive = |field| {
        data.int(field)?
            .and_then(|value| u32::try_from(value).ok())
            .filter(|&value| value > 0)
            .ok_or_else(|| profile_error(data, field, "a positive integer is required"))
    };
    let capacity = positive("capacity")?;
    let low_below = positive("lowBelow")?;
    if low_below > capacity {
        return Err(profile_error(
            data,
            "lowBelow",
            "the threshold exceeds the capacity",
        ));
    }
    let loss_damage = read_amount(data, "lossDamage")?;
    if loss_damage <= DamageAmount::ZERO {
        return Err(profile_error(
            data,
            "lossDamage",
            "the damage must be positive",
        ));
    }
    let types = data.string_list("bleedingTypes")?.unwrap_or_default();
    let mut bleeding_types = BTreeSet::new();
    for kind in types {
        if kind == BLOODLOSS || !bleeding_types.insert(kind) {
            return Err(profile_error(
                data,
                "bleedingTypes",
                "Bloodloss and repeats are not allowed",
            ));
        }
    }
    Ok(BloodReserve {
        capacity,
        low_below,
        step_ticks: positive("stepTicks")?,
        loss_damage,
        bleeding_types,
        bleed_per_damage_unit: positive("bleedPerDamageUnit")?,
        volume: capacity,
        bleed_per_step: 0,
        elapsed_ticks: 0,
        round: None,
        applying_loss: false,
    })
}

struct BloodSystem;

/// Orders the calling system before automatic blood progression.
pub fn updates_before_blood(init: &mut SystemInit<'_>) {
    init.updates_before::<BloodSystem>();
}

impl System for BloodSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<BloodReserve, ComponentStartup, _>(|world, target, _| {
            let round = world
                .resource::<CurrentRoundPhase>()
                .map(|current| current.round);
            if let Some(blood) = world.get_mut::<BloodReserve>(target) {
                blood.round = round;
            }
        });
        init.subscribe::<BloodReserve, DamageChanged, _>(|world, target, change| {
            let Some(blood) = active_blood(world, target).filter(|blood| !blood.applying_loss)
            else {
                return;
            };
            let increase = change
                .applied()
                .iter()
                .filter(|(kind, _)| blood.bleeding_types.contains(*kind))
                .filter_map(|(_, amount)| u32::try_from(amount.raw()).ok())
                .fold(0u32, u32::saturating_add)
                .saturating_mul(blood.bleed_per_damage_unit);
            if increase > 0 {
                let blood = world
                    .get_mut::<BloodReserve>(target)
                    .expect("active blood reserve");
                blood.bleed_per_step = blood
                    .bleed_per_step
                    .saturating_add(increase)
                    .min(blood.capacity);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let mut targets = world.query::<BloodReserve>().into_snapshot();
        targets.sort_unstable();
        for target in targets {
            if active_blood(world, target).is_none() || PeriodicProcessPause::applies(world, target)
            {
                continue;
            }
            let blood = world
                .get_mut::<BloodReserve>(target)
                .expect("active blood reserve");
            if blood.bleed_per_step == 0 && blood.volume >= blood.low_below {
                blood.elapsed_ticks = 0;
                continue;
            }
            blood.elapsed_ticks += 1;
            if blood.elapsed_ticks < blood.step_ticks {
                continue;
            }
            blood.elapsed_ticks = 0;
            blood.volume = blood.volume.saturating_sub(blood.bleed_per_step);
            if blood.volume < blood.low_below {
                let mut damage = DamageSpecifier::default();
                damage.set(BLOODLOSS, blood.loss_damage);
                blood.applying_loss = true;
                let _ = apply_damage(world, target, damage);
                if let Some(blood) = world.get_mut::<BloodReserve>(target) {
                    blood.applying_loss = false;
                }
            }
        }
    }
}
