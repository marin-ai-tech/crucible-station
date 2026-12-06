//! Body needs governed by authored digestion profiles and committed melee outcomes.

use crate::{VitalState, Vitals};
use crucible_combat::{ACTION_ATTACK, CombatOutcome, CombatResolved};
use crucible_ecs::{Cancellable, Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, Prototypes, RegisterContext};
use crucible_interaction::ActionEligibility;
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{Map, MapId, Transform};
use crucible_proto::FieldType;
use crucible_substances::{METABOLISM_PROFILE_KIND, Metabolism, MetabolismActivity};

const COMPONENT: &str = "StationBodyNeeds";
struct BodyNeeds {
    metabolism: String,
    capacity: u32,
    melee_cost: u32,
    recovery_delay: u32,
    recovery_interval: u32,
    recovery_amount: u32,
    stamina: u32,
    remaining_wait: u32,
    last_exertion: Option<Tick>,
    round: Option<u32>,
}

impl Component for BodyNeeds {}

/// Returns whether the body needs component already owns the actor's metabolism.
pub fn has_body_needs(world: &World, actor: EntityUid) -> bool {
    world.has::<BodyNeeds>(actor)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaminaStatus {
    pub available: u32,
    pub capacity: u32,
    pub exhausted: bool,
}

pub fn stamina_status(world: &World, actor: EntityUid) -> Option<StaminaStatus> {
    let state = world.get::<BodyNeeds>(actor)?;
    (!world.terminating_or_deleted(actor)
        && state.round.is_some()
        && state.round
            == world
                .resource::<CurrentRoundPhase>()
                .map(|phase| phase.round))
    .then_some(StaminaStatus {
        available: state.stamina,
        capacity: state.capacity,
        exhausted: state.stamina == 0,
    })
}

fn body_round(world: &World, actor: EntityUid) -> Option<CurrentRoundPhase> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    let transform = world.get::<Transform>(actor)?;
    if world.terminating_or_deleted(actor)
        || world.get::<Vitals>(actor)?.state() == VitalState::Dead
        || transform.map_id() == MapId::NULLSPACE
    {
        return None;
    }
    Some(*phase)
}

fn map_paused(world: &World, actor: EntityUid) -> bool {
    world
        .get::<Transform>(actor)
        .and_then(Transform::map_uid)
        .and_then(|map| world.get::<Map>(map))
        .is_some_and(Map::paused)
}

fn activity(world: &World, actor: EntityUid) -> MetabolismActivity {
    let registered = world.get::<BodyNeeds>(actor).and_then(|state| state.round);
    let running = body_round(world, actor)
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round);
    if registered.is_none() || running != registered {
        MetabolismActivity::Inactive
    } else if map_paused(world, actor) {
        MetabolismActivity::Paused
    } else {
        MetabolismActivity::Active
    }
}

fn active(world: &World, actor: EntityUid) -> bool {
    activity(world, actor) == MetabolismActivity::Active
}

/// Explicitly installs the authored profile. Existing metabolism ownership is preserved.
pub fn install_body_needs(world: &mut World, actor: EntityUid, prototype: &str) -> bool {
    let Some(phase) = body_round(world, actor)
        .filter(|phase| matches!(phase.phase, RoundPhase::PreRound | RoundPhase::InRound))
    else {
        return false;
    };
    if world.has::<BodyNeeds>(actor) || world.has::<Metabolism>(actor) || map_paused(world, actor) {
        return false;
    }
    let state = world
        .resource::<Prototypes>()
        .and_then(|prototypes| prototypes.set.get("entity", prototype))
        .and_then(|entity| entity.component(COMPONENT))
        .and_then(|component| read_needs(&ComponentData::new(COMPONENT, &component.data)).ok());
    let Some(mut state) = state else {
        return false;
    };
    let Ok(metabolism) = Metabolism::from_profile(world, &state.metabolism) else {
        return false;
    };
    if metabolism.need("Satiety").is_none() || metabolism.need("Thirst").is_none() {
        return false;
    }
    state.round = Some(phase.round);
    if world.add_component(actor, state).is_err() {
        return false;
    }
    if world
        .add_component(actor, metabolism.with_activity(activity))
        .is_err()
    {
        world.remove_component::<BodyNeeds>(actor);
        return false;
    }
    true
}

struct BodyNeedsSystem;

impl System for BodyNeedsSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<BodyNeeds, ActionEligibility, _>(|world, actor, request| {
            if request.action() == ACTION_ATTACK
                && (!active(world, actor)
                    || world
                        .get::<BodyNeeds>(actor)
                        .is_some_and(|state| state.stamina == 0))
            {
                request.cancel();
            }
        });
        init.subscribe_broadcast::<CombatResolved, _>(|world, outcome| {
            let actor = outcome.request.actor;
            if matches!(outcome.outcome, CombatOutcome::Melee { .. }) && active(world, actor) {
                let tick = world.current_tick();
                let state = world.get_mut::<BodyNeeds>(actor).unwrap();
                state.stamina = state.stamina.saturating_sub(state.melee_cost);
                state.remaining_wait = state.recovery_delay;
                state.last_exertion = Some(tick);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let tick = world.current_tick();
        for actor in world.query::<BodyNeeds>().into_snapshot() {
            if !active(world, actor) {
                continue;
            }
            let state = world.get_mut::<BodyNeeds>(actor).unwrap();
            if state.stamina == state.capacity || state.last_exertion == Some(tick) {
                continue;
            }
            state.remaining_wait = state.remaining_wait.saturating_sub(1);
            if state.remaining_wait == 0 {
                state.stamina = state
                    .stamina
                    .saturating_add(state.recovery_amount)
                    .min(state.capacity);
                state.remaining_wait = state.recovery_interval;
            }
        }
    }
}

fn read_needs(data: &ComponentData<'_>) -> Result<BodyNeeds, FieldError> {
    let invalid = |field: &str| FieldError {
        component: COMPONENT.into(),
        field: field.into(),
        pos: data.get(field).map(|value| value.pos),
        message: "expected a valid body needs profile value".into(),
    };
    let positive = |field: &str| {
        data.int(field)?
            .and_then(|number| u32::try_from(number).ok())
            .filter(|&number| number > 0)
            .ok_or_else(|| invalid(field))
    };
    let metabolism = data
        .string("metabolism")?
        .filter(|id| !id.is_empty())
        .ok_or_else(|| invalid("metabolism"))?;
    let capacity = positive("staminaCapacity")?;
    let melee_cost = positive("meleeCost")?;
    let recovery_amount = positive("recoveryAmount")?;
    if melee_cost > capacity {
        return Err(invalid("meleeCost"));
    }
    if recovery_amount > capacity {
        return Err(invalid("recoveryAmount"));
    }
    Ok(BodyNeeds {
        metabolism,
        capacity,
        melee_cost,
        recovery_delay: positive("recoveryDelayTicks")?,
        recovery_interval: positive("recoveryIntervalTicks")?,
        recovery_amount,
        stamina: capacity,
        remaining_wait: 0,
        last_exertion: None,
        round: None,
    })
}

/// Registers body-needs profiles and their stamina update system.
pub fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<BodyNeeds>::new(COMPONENT)
            .field(
                "metabolism",
                FieldType::Prototype(METABOLISM_PROFILE_KIND.to_owned()),
            )
            .field("staminaCapacity", FieldType::Int)
            .field("meleeCost", FieldType::Int)
            .field("recoveryDelayTicks", FieldType::Int)
            .field("recoveryIntervalTicks", FieldType::Int)
            .field("recoveryAmount", FieldType::Int)
            .from_prototype(read_needs),
    )
    .system(BodyNeedsSystem);
}
