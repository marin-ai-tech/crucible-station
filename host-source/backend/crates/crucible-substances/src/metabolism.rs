use std::collections::BTreeMap;
use std::sync::Arc;

use crucible_ecs::{
    Component, ComponentLifeStage, ComponentStartup, EntityUid, System, SystemInit, Tick, World,
};
use crucible_interaction::{ActionStage, PeriodicProcessPause, check_actor_action};
use crucible_loop::SimTime;

use crate::definitions::{Catalog, MetabolismProfile, NEED_SCALE, NeedProfile, NeedThreshold};
use crate::reaction::{solution, write_solution};
use crate::{Mixture, Quantity, SolutionWithdrawal, SubstanceError};

pub const METABOLISM_COMPONENT: &str = "SubstanceMetabolism";
pub const ACTION_CONSUME: &str = "consume";

/// Runtime activity of an opt-in metabolism between simulation steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetabolismActivity {
    Active,
    Paused,
    Inactive,
}

/// The state of a need. Internal units keep 4 decimal places.
#[derive(Debug)]
pub struct NeedState {
    profile: Arc<NeedProfile>,
    value: i64,
    rate_remainder: i64,
}

impl NeedState {
    pub fn value(&self) -> f32 {
        self.value as f32 / NEED_SCALE as f32
    }

    pub fn maximum(&self) -> f32 {
        self.profile.maximum as f32 / NEED_SCALE as f32
    }

    /// The current background rate in need units per second.
    pub fn rate(&self) -> f32 {
        self.rate_raw() as f32 / NEED_SCALE as f32
    }

    pub fn band(&self) -> Option<&str> {
        self.threshold().map(|threshold| threshold.id.as_ref())
    }

    fn threshold(&self) -> Option<&NeedThreshold> {
        self.profile
            .thresholds
            .iter()
            .find(|threshold| self.value >= threshold.minimum)
    }

    fn rate_raw(&self) -> i64 {
        self.threshold()
            .and_then(|threshold| threshold.rate)
            .unwrap_or(self.profile.rate)
    }

    fn change(&mut self, delta: i128) {
        let next = i128::from(self.value) + delta;
        self.value = next.clamp(0, i128::from(self.profile.maximum)) as i64;
    }

    fn background_tick(&mut self, tick_rate: u32) {
        let denominator = i64::from(tick_rate);
        let running = self.rate_remainder + self.rate_raw();
        self.rate_remainder = running % denominator;
        self.change(i128::from(running / denominator));
    }
}

/// Metabolism processes one shared portion buffer at each stage.
#[derive(Debug)]
pub struct Metabolism {
    pending_profile: Option<String>,
    profile: Option<Arc<MetabolismProfile>>,
    needs: BTreeMap<String, NeedState>,
    stages: Vec<StageBuffer>,
    metabolites: Mixture,
    activity: Option<fn(&World, EntityUid) -> MetabolismActivity>,
}

impl Component for Metabolism {}

#[derive(Debug, Default)]
struct StageBuffer {
    pending: Mixture,
    due: Option<Tick>,
}

impl Metabolism {
    pub fn from_profile(world: &World, id: &str) -> Result<Self, SubstanceError> {
        let definition = world
            .resource::<Arc<Catalog>>()
            .ok_or(SubstanceError::ModuleUnavailable)?
            .profiles
            .get(id)
            .cloned()
            .ok_or_else(|| SubstanceError::UnknownProfile(id.to_owned()))?;
        let needs = definition
            .needs
            .iter()
            .map(|(id, profile)| {
                (
                    id.clone(),
                    NeedState {
                        value: profile.start,
                        profile: Arc::clone(profile),
                        rate_remainder: 0,
                    },
                )
            })
            .collect();
        let stages = std::iter::repeat_with(StageBuffer::default)
            .take(definition.stages.len())
            .collect();
        Ok(Self {
            pending_profile: None,
            profile: Some(definition),
            needs,
            stages,
            metabolites: Mixture::default(),
            activity: None,
        })
    }

    pub(crate) fn pending_profile(id: String) -> Self {
        Self {
            pending_profile: Some(id),
            profile: None,
            needs: BTreeMap::new(),
            stages: Vec::new(),
            metabolites: Mixture::default(),
            activity: None,
        }
    }

    /// Opts this body into an activity policy. Paused ticks do not advance digestion or needs.
    pub fn with_activity(mut self, activity: fn(&World, EntityUid) -> MetabolismActivity) -> Self {
        self.activity = Some(activity);
        self
    }

    fn activity(&self, world: &World, actor: EntityUid) -> MetabolismActivity {
        self.activity
            .map_or(MetabolismActivity::Active, |activity| {
                activity(world, actor)
            })
    }

    pub fn needs(&self) -> impl Iterator<Item = (&str, &NeedState)> {
        self.needs.iter().map(|(id, state)| (id.as_str(), state))
    }

    pub fn need(&self, id: &str) -> Option<&NeedState> {
        self.needs.get(id)
    }

    pub fn metabolites(&self) -> &Mixture {
        &self.metabolites
    }

    pub fn pending_volume(&self) -> Quantity {
        Quantity::from_raw(
            self.stages
                .iter()
                .map(|stage| stage.pending.volume().raw())
                .sum(),
        )
    }

    pub fn next_update(&self) -> Option<Tick> {
        self.stages.iter().filter_map(|stage| stage.due).min()
    }

    pub fn has_stage(&self, id: &str) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|profile| profile.stages.iter().any(|stage| stage.id == id))
    }

    pub fn has_pending_substance(&self, id: &str) -> bool {
        self.stages
            .iter()
            .any(|stage| stage.pending.amount(id) != Quantity::ZERO)
    }
}

/// A notification on the actor after part of the composition is processed at one stage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MetabolismStageApplied {
    pub stage: String,
    pub processed: Mixture,
    pub metabolites: Mixture,
    pub tick: Tick,
}

/// A notification on the actor when a declared need crosses a threshold.
#[derive(Clone, Debug, PartialEq)]
pub struct NeedChanged {
    pub id: String,
    pub previous: Option<Arc<str>>,
    pub current: Option<Arc<str>>,
    pub value: f32,
    pub tick: Tick,
}

/// Accepts a portion into the first stage. The calling mechanic checks distance and ownership.
pub fn ingest(
    world: &mut World,
    actor: EntityUid,
    source: EntityUid,
    requested: Quantity,
) -> Result<Mixture, SubstanceError> {
    ingest_checked(world, actor, source, requested, |_| true)
}

/// Rechecks caller-owned source custody after action handlers and before the withdrawal.
pub fn ingest_checked(
    world: &mut World,
    actor: EntityUid,
    source: EntityUid,
    requested: Quantity,
    source_is_current: impl FnOnce(&World) -> bool,
) -> Result<Mixture, SubstanceError> {
    check_ingestion(world, actor, source, source_is_current)?;
    enqueue_intake(world, actor, source, requested, None)
}

/// Checks ordinary consumption before debiting a full pure dose. A full intake
/// buffer or a stale caller guard leaves both the source and the buffer unchanged.
pub fn ingest_exact_checked(
    world: &mut World,
    actor: EntityUid,
    withdrawal: SolutionWithdrawal<'_>,
    source_is_current: impl FnOnce(&World) -> bool,
) -> Result<Mixture, SubstanceError> {
    check_ingestion(world, actor, withdrawal.vessel, source_is_current)?;
    enqueue_intake(
        world,
        actor,
        withdrawal.vessel,
        withdrawal.quantity,
        Some(withdrawal.substance),
    )
}

fn check_ingestion(
    world: &mut World,
    actor: EntityUid,
    source: EntityUid,
    source_is_current: impl FnOnce(&World) -> bool,
) -> Result<(), SubstanceError> {
    solution(world, source)?;
    check_actor_action(world, actor, ACTION_CONSUME, ActionStage::Start)
        .map_err(SubstanceError::ConsumeRejected)?;
    if !source_is_current(world) {
        return Err(SubstanceError::Unavailable);
    }
    Ok(())
}

/// Administer one exact pure dose to a current metabolism. The calling
/// gameplay system checks the medic, patient, custody and reach.
pub fn administer_solution(
    world: &mut World,
    patient: EntityUid,
    withdrawal: SolutionWithdrawal<'_>,
) -> Result<Mixture, SubstanceError> {
    if world.terminating_or_deleted(patient) {
        return Err(SubstanceError::Unavailable);
    }
    enqueue_intake(
        world,
        patient,
        withdrawal.vessel,
        withdrawal.quantity,
        Some(withdrawal.substance),
    )
}

fn enqueue_intake(
    world: &mut World,
    actor: EntityUid,
    source: EntityUid,
    requested: Quantity,
    exact: Option<&str>,
) -> Result<Mixture, SubstanceError> {
    let now = world.current_tick();
    let catalog = world
        .resource::<Arc<Catalog>>()
        .ok_or(SubstanceError::ModuleUnavailable)?;
    let mut origin = solution(world, source)?.clone();
    catalog.check_contents(origin.contents())?;
    if world
        .component_stage::<Metabolism>(actor)
        .is_none_or(|stage| stage >= ComponentLifeStage::Stopping)
    {
        return Err(SubstanceError::Unavailable);
    }
    let metabolism = world
        .get::<Metabolism>(actor)
        .expect("the component is available");
    if metabolism.activity(world, actor) != MetabolismActivity::Active {
        return Err(SubstanceError::Unavailable);
    }
    let profile = metabolism
        .profile
        .as_ref()
        .ok_or(SubstanceError::Unavailable)?;
    let available = profile.capacity.raw() - metabolism.pending_volume().raw();
    if let Some(substance) = exact {
        let present = origin.contents().amount(substance);
        if requested == Quantity::ZERO || present != origin.volume() || present < requested {
            return Err(SubstanceError::InvalidMixture);
        }
        if requested.raw() > available {
            return Err(SubstanceError::CapacityExceeded);
        }
    }
    let taken = origin
        .contents
        .portion(requested.min(Quantity::from_raw(available)));
    if taken.is_empty() {
        return Ok(taken);
    }

    let next = metabolism.stages[0]
        .due
        .map_or_else(|| deadline(now, profile.stages[0].interval), Ok)?;
    let mut pending = metabolism.stages[0].pending.clone();
    pending.add(&taken)?;
    origin.contents.subtract(&taken);

    write_solution(world, source, origin);
    let state = world
        .get_mut::<Metabolism>(actor)
        .expect("the component is verified before the write");
    state.stages[0] = StageBuffer {
        pending,
        due: Some(next),
    };
    world.dirty::<Metabolism>(actor);
    Ok(taken)
}

pub(crate) struct MetabolismSystem;

/// Orders the calling system before regular metabolism updates.
pub fn updates_before_metabolism(init: &mut SystemInit<'_>) {
    init.updates_before::<MetabolismSystem>();
}

impl System for MetabolismSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Metabolism, ComponentStartup, _>(|world, actor, _| {
            let Some(id) = world
                .get::<Metabolism>(actor)
                .and_then(|state| state.pending_profile.as_deref())
            else {
                return;
            };
            if let Ok(state) = Metabolism::from_profile(world, id) {
                *world
                    .get_mut::<Metabolism>(actor)
                    .expect("the started component exists") = state;
                world.dirty::<Metabolism>(actor);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(catalog) = world.resource::<Arc<Catalog>>().cloned() else {
            return;
        };
        let Some(rate) = world.resource::<SimTime>().map(SimTime::tick_rate) else {
            return;
        };
        let tick = world.current_tick();
        let mut actors = world.query::<Metabolism>().into_snapshot();
        actors.sort_unstable();
        for actor in actors {
            let activity = world
                .get::<Metabolism>(actor)
                .map_or(MetabolismActivity::Inactive, |state| {
                    state.activity(world, actor)
                });
            let paused = activity == MetabolismActivity::Paused
                || (activity == MetabolismActivity::Active
                    && PeriodicProcessPause::applies(world, actor));
            if !world.terminating_or_deleted(actor)
                && let Some(state) = world.get_mut::<Metabolism>(actor)
                && let Some(profile) = state.profile.clone()
            {
                if paused {
                    for stage in &mut state.stages {
                        if let Some(due) = &mut stage.due {
                            due.0 = due.0.saturating_add(1);
                        }
                    }
                    continue;
                }
                if activity != MetabolismActivity::Active {
                    continue;
                }
                let (dirty, stages, needs) = update_actor(state, &catalog, &profile, tick, rate);
                if dirty {
                    world.dirty::<Metabolism>(actor);
                }
                for mut event in stages {
                    world.raise(actor, &mut event);
                }
                for mut event in needs {
                    world.raise(actor, &mut event);
                }
            }
        }
    }
}

fn update_actor(
    state: &mut Metabolism,
    catalog: &Catalog,
    profile: &MetabolismProfile,
    tick: Tick,
    rate: u32,
) -> (bool, Vec<MetabolismStageApplied>, Vec<NeedChanged>) {
    let before: Vec<_> = state
        .needs
        .values()
        .map(|need| {
            (
                need.value,
                need.threshold().map(|band| Arc::clone(&band.id)),
            )
        })
        .collect();
    for need in state.needs.values_mut() {
        need.background_tick(rate);
    }
    let mut events = Vec::new();
    let mut dirty = false;
    // A late stage processes its old buffer before a new portion arrives.
    for index in (0..state.stages.len()).rev() {
        if state.stages[index].due.is_some_and(|due| tick >= due) {
            dirty = true;
            match apply_stage(state, catalog, profile, index, tick) {
                Ok(event) => events.push(event),
                Err(error) => {
                    state.stages[index].due = None;
                    tracing::error!(target: "crucible_substances", %error, stage = %profile.stages[index].id, "the metabolism stage was stopped");
                }
            }
        }
    }
    let mut changes = Vec::new();
    for ((id, state), (old_value, previous)) in state.needs.iter().zip(before) {
        dirty |= old_value != state.value;
        let current = state.threshold().map(|band| Arc::clone(&band.id));
        if previous != current {
            changes.push(NeedChanged {
                id: id.clone(),
                previous,
                current,
                value: state.value(),
                tick,
            });
        }
    }
    (dirty, events, changes)
}

fn apply_stage(
    state: &mut Metabolism,
    catalog: &Catalog,
    profile: &MetabolismProfile,
    index: usize,
    tick: Tick,
) -> Result<MetabolismStageApplied, SubstanceError> {
    let specification = &profile.stages[index];
    let stage = &state.stages[index];
    let processed = stage.pending.portion(specification.portion);
    let (needs, products) = products(catalog, &specification.id, &processed)?;
    let mut metabolites = state.metabolites.clone();
    metabolites.add(&products)?;
    let mut pending = stage.pending.clone();
    pending.subtract(&processed);
    let due = (!pending.is_empty())
        .then(|| deadline(tick, specification.interval))
        .transpose()?;

    if let Some(next) = state.stages.get_mut(index + 1) {
        let next_due = next
            .due
            .map_or_else(|| deadline(tick, profile.stages[index + 1].interval), Ok)?;
        next.pending.add(&processed)?;
        next.due = Some(next_due);
    }
    state.stages[index] = StageBuffer { pending, due };
    state.metabolites = metabolites;
    for (id, delta) in needs {
        if let Some(need) = state.needs.get_mut(id) {
            need.change(delta);
        }
    }
    Ok(MetabolismStageApplied {
        stage: specification.id.clone(),
        processed,
        metabolites: products,
        tick,
    })
}

fn deadline(now: Tick, interval: u32) -> Result<Tick, SubstanceError> {
    now.0
        .checked_add(interval)
        .map(Tick)
        .ok_or(SubstanceError::DeadlineOverflow)
}

fn products<'a>(
    catalog: &'a Catalog,
    stage: &str,
    processed: &Mixture,
) -> Result<(BTreeMap<&'a str, i128>, Mixture), SubstanceError> {
    let mut needs = BTreeMap::<&str, i128>::new();
    let mut outputs = BTreeMap::<&str, u128>::new();
    for (id, quantity) in processed.iter() {
        let effects = catalog
            .substances
            .get(id)
            .ok_or_else(|| SubstanceError::UnknownSubstance(id.to_owned()))?;
        let Some(effect) = effects.get(stage) else {
            continue;
        };
        for (need, factor) in &effect.needs {
            *needs.entry(need).or_default() += i128::from(*factor) * i128::from(quantity.raw());
        }
        for (output, factor) in effect.metabolites.iter() {
            *outputs.entry(output).or_default() +=
                u128::from(factor.raw()) * u128::from(quantity.raw());
        }
    }
    for delta in needs.values_mut() {
        *delta /= 100;
    }
    let parts = outputs
        .into_iter()
        .filter_map(|(id, amount)| (amount >= 100).then_some((id, amount / 100)))
        .map(|(id, raw)| u32::try_from(raw).map(|raw| (id, Quantity::from_raw(raw))))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| SubstanceError::QuantityOverflow)?;
    Ok((needs, Mixture::try_from_parts(parts)?))
}
