//! Vital state from total damage and server-side permission of actions.

mod blood;
pub mod body_handling;
pub mod body_needs;
pub mod movement;
pub mod patient_storage;

use std::{collections::BTreeSet, num::NonZeroU32};

use crucible_damage::{DamageAmount, DamageChanged, Damageable};
use crucible_ecs::{
    Cancellable, Component, ComponentLifeStage, ComponentStartup, EntityUid, NetworkPolicy, System,
    SystemInit, World,
};
use crucible_ext::{ComponentData, ComponentSpec, CoreModule, FieldError, RegisterContext};
use crucible_interaction::ActionEligibility;
use crucible_items::{StackWithdrawal, consume_stacks};
use crucible_proto::{FieldType, PrototypeSet};

pub use blood::{
    BLOOD_RESERVE_COMPONENT, BloodReserve, BloodStatus, BloodTreatment, blood_status,
    install_blood_profile, replenish_blood, stabilize_bleeding, treat_blood_consuming_stack,
    updates_before_blood,
};

pub const MODULE_ID: &str = "vitals";
pub const VITALS_COMPONENT: &str = "Vitals";

/// Vital state, independent of how it is displayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VitalState {
    Alive,
    Critical,
    Dead,
}

/// Thresholds in damage units and allowed server-side action identifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VitalProfile {
    critical_at: DamageAmount,
    dead_at: DamageAmount,
    critical_actions: BTreeSet<String>,
    dead_actions: BTreeSet<String>,
}

impl VitalProfile {
    pub fn new(critical_at: DamageAmount, dead_at: DamageAmount) -> Option<Self> {
        (DamageAmount::ZERO < critical_at && critical_at < dead_at).then_some(Self {
            critical_at,
            dead_at,
            critical_actions: BTreeSet::new(),
            dead_actions: BTreeSet::new(),
        })
    }

    pub fn critical_at(&self) -> DamageAmount {
        self.critical_at
    }

    pub fn dead_at(&self) -> DamageAmount {
        self.dead_at
    }

    /// Computes the state from both thresholds in a single transition.
    pub fn state_for_damage(&self, total: DamageAmount) -> VitalState {
        if total >= self.dead_at {
            VitalState::Dead
        } else if total >= self.critical_at {
            VitalState::Critical
        } else {
            VitalState::Alive
        }
    }

    pub fn allows(&self, state: VitalState, action: &str) -> bool {
        match state {
            VitalState::Alive => true,
            VitalState::Critical => self.critical_actions.contains(action),
            VitalState::Dead => self.dead_actions.contains(action),
        }
    }
}

/// The current authoritative state and its profile from the entity prototype.
#[derive(Clone, Debug)]
pub struct Vitals {
    profile: VitalProfile,
    state: VitalState,
}

impl Component for Vitals {}

impl Vitals {
    pub fn new(profile: VitalProfile) -> Self {
        Self {
            profile,
            state: VitalState::Alive,
        }
    }

    pub fn profile(&self) -> &VitalProfile {
        &self.profile
    }

    pub fn state(&self) -> VitalState {
        self.state
    }
}

/// A notification on the entity after one actual transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VitalStateChanged {
    pub previous: VitalState,
    pub current: VitalState,
}

/// A death transition caused in the same authoritative combat damage operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CombatFatality {
    pub attacker: EntityUid,
    pub target: EntityUid,
    pub tick: crucible_ecs::Tick,
    pub previous: VitalState,
    pub current: VitalState,
}

/// The result of a terminal transition under a server rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeathTransition {
    Died,
    AlreadyDead,
    Unavailable,
}

/// Sets the death state under a server rule, keeping the body and accumulated damage.
/// Uses the same notification and replication as reaching the damage threshold.
pub fn kill(world: &mut World, entity: EntityUid) -> DeathTransition {
    let Some(vitals) = live_vitals(world, entity) else {
        return DeathTransition::Unavailable;
    };
    let previous = vitals.state;
    if previous == VitalState::Dead {
        return DeathTransition::AlreadyDead;
    }

    transition(world, entity, previous, VitalState::Dead);
    DeathTransition::Died
}

/// An explicit transition out of a terminal state at the decision of a server mechanic.
/// Returns `false` while damage reaches the death threshold or the entity is not dead.
pub fn revive(world: &mut World, entity: EntityUid) -> bool {
    update_state(world, entity, true)
}

/// Commits a prepared dead body's recovery and one dose before notifying observers.
/// The caller must authorize the action and capture custody of the dose first.
pub fn revive_consuming_stack(
    world: &mut World,
    entity: EntityUid,
    withdrawal: StackWithdrawal<'_>,
) -> bool {
    let Some((previous, current)) = pending_transition(world, entity, true) else {
        return false;
    };
    if withdrawal.amount != NonZeroU32::MIN || consume_stacks(world, &[withdrawal]).is_err() {
        return false;
    }
    transition(world, entity, previous, current);
    true
}

pub struct VitalsModule;

impl CoreModule for VitalsModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["damage", "interaction"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(
            ComponentSpec::<Vitals>::new(VITALS_COMPONENT)
                .field("criticalAt", FieldType::Float)
                .field("deadAt", FieldType::Float)
                .field(
                    "criticalActions",
                    FieldType::List(Box::new(FieldType::String)),
                )
                .field("deadActions", FieldType::List(Box::new(FieldType::String)))
                .network(NetworkPolicy::AllViewers)
                .from_prototype(read_vitals),
        )
        .system(VitalsSystem);
        blood::register(ctx);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let mut errors = blood::validate(set);
        for prototype in set.iter_kind("entity").filter(|p| !p.is_abstract) {
            let Some(vitals) = prototype.component(VITALS_COMPONENT) else {
                continue;
            };
            if prototype.component("Damageable").is_none() {
                errors.push(format!(
                    "{}: {}: Vitals requires Damageable",
                    prototype.file, prototype.id
                ));
            }
            if let Err(error) = read_vitals(&ComponentData::new(VITALS_COMPONENT, &vitals.data)) {
                errors.push(format!("{}: {}: {error}", prototype.file, prototype.id));
            }
        }
        errors
    }
}

fn read_vitals(data: &ComponentData<'_>) -> Result<Vitals, FieldError> {
    let critical_at = read_amount(data, "criticalAt")?;
    let dead_at = read_amount(data, "deadAt")?;
    let mut profile = VitalProfile::new(critical_at, dead_at).ok_or_else(|| {
        profile_error(
            data,
            "deadAt",
            "thresholds must satisfy 0 < criticalAt < deadAt",
        )
    })?;
    profile.critical_actions = read_actions(data, "criticalActions")?;
    profile.dead_actions = read_actions(data, "deadActions")?;
    Ok(Vitals::new(profile))
}

fn read_amount(data: &ComponentData<'_>, field: &str) -> Result<DamageAmount, FieldError> {
    data.get(field)
        .and_then(crucible_proto::Node::as_str)
        .and_then(|text| {
            let amount = DamageAmount::from_decimal(text)?;
            (text.parse::<f64>().ok() == Some(f64::from(amount.raw()) / 100.0)).then_some(amount)
        })
        .ok_or_else(|| {
            profile_error(
                data,
                field,
                "the threshold is not representable in hundredths of damage",
            )
        })
}

fn read_actions(data: &ComponentData<'_>, field: &str) -> Result<BTreeSet<String>, FieldError> {
    let actions = data.string_list(field)?.unwrap_or_default();
    if actions.iter().any(|action| action.trim().is_empty()) {
        return Err(profile_error(data, field, "an empty action identifier"));
    }
    Ok(actions.into_iter().collect())
}

fn profile_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    }
}

struct VitalsSystem;

impl System for VitalsSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Vitals, ComponentStartup, _>(|world, entity, _| {
            update_state(world, entity, false);
        });
        init.subscribe::<Vitals, DamageChanged, _>(|world, entity, _| {
            let previous = world.get::<Vitals>(entity).map(Vitals::state);
            if update_state(world, entity, false)
                && previous.is_some_and(|state| state != VitalState::Dead)
                && world
                    .get::<Vitals>(entity)
                    .is_some_and(|vitals| vitals.state() == VitalState::Dead)
                && let Some(attacker) = crucible_combat::applying_hit_actor(world, entity)
            {
                let tick = world.current_tick();
                world.raise_broadcast(&mut CombatFatality {
                    attacker,
                    target: entity,
                    tick,
                    previous: previous.expect("checked living state"),
                    current: VitalState::Dead,
                });
            }
        });
        init.subscribe::<Vitals, ActionEligibility, _>(|world, entity, attempt| {
            if let Some(vitals) = world.get::<Vitals>(entity)
                && !vitals.profile.allows(vitals.state, attempt.action())
            {
                attempt.cancel();
            }
        });
    }
}

fn live_vitals(world: &World, entity: EntityUid) -> Option<&Vitals> {
    if world.terminating_or_deleted(entity)
        || world.component_stage::<Vitals>(entity)? >= ComponentLifeStage::Stopping
        || !world.has::<Damageable>(entity)
    {
        return None;
    }
    world.get::<Vitals>(entity)
}

fn update_state(world: &mut World, entity: EntityUid, reviving: bool) -> bool {
    let Some((previous, current)) = pending_transition(world, entity, reviving) else {
        return false;
    };
    transition(world, entity, previous, current);
    true
}

fn pending_transition(
    world: &World,
    entity: EntityUid,
    reviving: bool,
) -> Option<(VitalState, VitalState)> {
    let vitals = live_vitals(world, entity)?;
    let previous = vitals.state;
    if (previous == VitalState::Dead) != reviving {
        return None;
    }
    let total = world.get::<Damageable>(entity)?.total();
    let current = vitals.profile.state_for_damage(total);
    (previous != current).then_some((previous, current))
}

fn transition(world: &mut World, entity: EntityUid, previous: VitalState, current: VitalState) {
    world.get_mut::<Vitals>(entity).unwrap().state = current;
    world.dirty::<Vitals>(entity);
    world.raise(entity, &mut VitalStateChanged { previous, current });
}
