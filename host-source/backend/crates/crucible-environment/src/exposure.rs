use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crucible_damage::{DamageSpecifier, apply_damage};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_map::{Map, MapId, Transform, grids_on_map, maps};
use crucible_substances::updates_before_metabolism;
use crucible_vitals::{VitalState, Vitals, updates_before_blood};

use crate::flow::GasOperations;
use crate::gas_transfer::GasTransfer;
use crate::prototypes::Profile;
use crate::{CellKey, Environment, EnvironmentError, GasSample, GasVessel, catalog, sample_entity};

pub const ENVIRONMENT_EXPOSURE_COMPONENT: &str = "EnvironmentExposure";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RangeState {
    #[default]
    Normal,
    Low,
    High,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExposureCondition {
    pub breathless: bool,
    pub pressure: RangeState,
    pub temperature: RangeState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExposureChanged {
    pub previous: ExposureCondition,
    pub current: ExposureCondition,
    pub cell: Option<CellKey>,
}

/// Equipment effects resolved by the runtime owning the inventory. Pressure
/// protection isolates against low ambient pressure. A supply provides only breath.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExposureEquipment {
    pub low_pressure_protection: bool,
    pub personal_supply: Option<EntityUid>,
}

/// Optional authority for the actor's worn protection and connected supply.
pub struct ExposureEquipmentLookup(pub fn(&World, EntityUid) -> ExposureEquipment);

/// A finite reservoir of virtual regulated breaths of a single game substance.
#[derive(Debug)]
pub struct PersonalBreathingSupply {
    breath: String,
    remaining_breaths: u32,
}

impl Component for PersonalBreathingSupply {}

impl PersonalBreathingSupply {
    pub fn new(breath: String, remaining_breaths: u32) -> Option<Self> {
        (!breath.is_empty() && remaining_breaths > 0).then_some(Self {
            breath,
            remaining_breaths,
        })
    }

    pub fn remaining_breaths(&self) -> u32 {
        self.remaining_breaths
    }
}

#[derive(Clone, Debug)]
pub struct EnvironmentExposure {
    profile: String,
    condition: ExposureCondition,
    breathing_steps: u32,
    pressure_steps: u32,
    temperature_steps: u32,
}

impl Component for EnvironmentExposure {}

impl EnvironmentExposure {
    pub(crate) fn new(profile: String) -> Self {
        Self {
            profile,
            condition: ExposureCondition::default(),
            breathing_steps: 0,
            pressure_steps: 0,
            temperature_steps: 0,
        }
    }

    pub fn from_profile(world: &World, id: &str) -> Result<Self, EnvironmentError> {
        if !catalog(world)?.profiles.contains_key(id) {
            return Err(EnvironmentError::UnknownProfile(id.to_owned()));
        }
        Ok(Self::new(id.to_owned()))
    }

    pub fn condition(&self) -> ExposureCondition {
        self.condition
    }

    pub fn profile_id(&self) -> &str {
        &self.profile
    }
}

pub(crate) struct Observation {
    pub(crate) cell: Option<CellKey>,
    pub(crate) profile: Arc<Profile>,
    pub(crate) current: ExposureCondition,
    pub(crate) personal_breath: bool,
    actor: EntityUid,
}

pub(crate) struct EnvironmentSystem;

/// Orders the calling system after the current environment step and its observations.
pub fn updates_after_environment(init: &mut SystemInit<'_>) {
    init.updates_after::<EnvironmentSystem>();
}

impl System for EnvironmentSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        updates_before_metabolism(init);
        updates_before_blood(init);
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let tick = world.current_tick();
        if world
            .resource::<Environment>()
            .is_none_or(|env| tick < env.next_step)
        {
            return;
        }

        let paused: BTreeSet<_> = maps(world)
            .into_iter()
            .filter(|&(_, uid)| world.get::<Map>(uid).is_some_and(Map::paused))
            .flat_map(|(map_id, _)| grids_on_map(world, map_id))
            .collect();

        let mut actors = world.query::<EnvironmentExposure>().into_snapshot();
        actors.sort_unstable();
        let lookup = world
            .resource::<ExposureEquipmentLookup>()
            .map(|lookup| lookup.0);
        let mut supply_debits = BTreeMap::new();
        let mut observations: Vec<_> = actors
            .into_iter()
            .filter_map(|actor| {
                let mut observation = observe(world, actor)?;
                if let Some(lookup) = lookup {
                    apply_equipment(
                        world,
                        &mut observation,
                        lookup(world, actor),
                        &mut supply_debits,
                    );
                }
                Some(observation)
            })
            .collect();
        let mut environment = world
            .remove_resource::<Environment>()
            .expect("the environment is registered");
        environment.next_step = Tick(tick.0.saturating_add(environment.interval_ticks));
        environment.forget_deleted_grids(world);
        environment.forget_detached_seals(world);
        let catalog = catalog(world).expect("the catalogue is registered");
        let ignitions = environment.fire.due(world, tick);
        let releases = environment.due_gas_releases(world, tick);
        let transfers = environment.due_gas_transfers(world, tick);
        let vessels = transfers
            .iter()
            .filter_map(|request| {
                let GasTransfer::Fill(fill, _) = request else {
                    return None;
                };
                let vessel = world
                    .get::<GasVessel>(fill.vessel)
                    .expect("validated live vessel");
                Some((fill.vessel, vessel.clone()))
            })
            .collect();
        let gas = GasOperations {
            releases,
            transfers,
            vessels,
            cooling: environment.fire.due_cooling(world, tick),
            fire_spread: environment.fire.spread_cells(world),
        };
        let (seal_pressures, committed_step, gas_samples) =
            match environment.advance(catalog, &mut observations, &paused, tick, ignitions, gas) {
                Ok(events) => {
                    environment.last_error = None;
                    (
                        environment.committed_seal_pressures(catalog, &paused, tick),
                        Some(events),
                        environment.committed_gas_samples(world, catalog, tick),
                    )
                }
                Err(error) => {
                    environment.last_error = Some(error);
                    (Vec::new(), None, Vec::new())
                }
            };
        world.insert_resource(environment);

        if let Some(committed_step) = committed_step {
            for (entity, vessel) in committed_step.filled_vessels {
                *world
                    .get_mut::<GasVessel>(entity)
                    .expect("vessel remains live until step events") = vessel;
                world.dirty::<GasVessel>(entity);
            }
            for cooling in &committed_step.cooled {
                cooling.debit(world);
            }
            for observation in &mut observations {
                if committed_step
                    .cooled
                    .iter()
                    .any(|cooling| Some(cooling.cell) == observation.cell)
                {
                    let sample = sample_entity(world, observation.actor);
                    observation.current.temperature =
                        condition(&sample, &observation.profile).temperature;
                }
            }
            // Observations can raise events. Debit every reserved breath before dispatching them.
            for (source, count) in supply_debits {
                let supply = world
                    .get_mut::<PersonalBreathingSupply>(source)
                    .expect("the environment step does not change personal equipment");
                supply.remaining_breaths -= count;
                world.dirty::<PersonalBreathingSupply>(source);
            }
            for pressure in seal_pressures {
                pressure.publish(world);
            }
            for fire in committed_step.events {
                fire.publish(world);
            }
            for observation in observations {
                apply_observation(world, observation);
            }
            for gas_sample in gas_samples {
                gas_sample.publish(world);
            }
        }
    }
}

fn observe(world: &World, actor: EntityUid) -> Option<Observation> {
    let transform = world.get::<Transform>(actor)?;
    if world.terminating_or_deleted(actor)
        || transform.map_id() == MapId::NULLSPACE
        || transform
            .map_uid()
            .and_then(|id| world.get::<Map>(id))
            .is_some_and(Map::paused)
        || world
            .get::<Vitals>(actor)
            .is_some_and(|vitals| vitals.state() == VitalState::Dead)
    {
        return None;
    }
    let exposure = world.get::<EnvironmentExposure>(actor)?;
    let profile = Arc::clone(catalog(world).ok()?.profiles.get(exposure.profile_id())?);
    let sample = sample_entity(world, actor);
    Some(Observation {
        cell: sample.cell,
        current: condition(&sample, &profile),
        personal_breath: false,
        profile,
        actor,
    })
}

fn apply_equipment(
    world: &World,
    observation: &mut Observation,
    equipment: ExposureEquipment,
    supply_debits: &mut BTreeMap<EntityUid, u32>,
) {
    if equipment.low_pressure_protection && observation.current.pressure == RangeState::Low {
        observation.current.pressure = RangeState::Normal;
    }
    let Some(source) = equipment.personal_supply else {
        return;
    };
    if world.terminating_or_deleted(source) {
        return;
    }
    let Some(supply) = world.get::<PersonalBreathingSupply>(source) else {
        return;
    };
    if supply.remaining_breaths == 0 || supply.breath != observation.profile.breath {
        return;
    }
    let reserved = supply_debits.entry(source).or_default();
    if *reserved < supply.remaining_breaths {
        *reserved += 1;
        observation.personal_breath = true;
        observation.current.breathless = false;
    }
}

fn condition(sample: &GasSample, profile: &Profile) -> ExposureCondition {
    let total = sample.contents.total_moles();
    let breath = sample.contents.raw_amount(&profile.breath);
    ExposureCondition {
        breathless: breath == 0
            || breath < profile.breath_moles
            || sample.contents.amount(&profile.breath) < profile.min_fraction * total
            || sample.partial_pressure_kpa(&profile.breath) < profile.min_breath_pressure,
        pressure: range(
            sample.pressure_kpa,
            profile.min_pressure,
            profile.max_pressure,
        ),
        temperature: sample
            .temperature_kelvin
            .map_or(RangeState::Normal, |temperature| {
                range(
                    temperature,
                    profile.min_temperature,
                    profile.max_temperature,
                )
            }),
    }
}

fn range(value: f64, minimum: Option<f64>, maximum: Option<f64>) -> RangeState {
    if minimum.is_some_and(|minimum| value < minimum) {
        RangeState::Low
    } else if maximum.is_some_and(|maximum| value > maximum) {
        RangeState::High
    } else {
        RangeState::Normal
    }
}

fn apply_observation(world: &mut World, observation: Observation) {
    let Observation {
        actor,
        cell,
        current,
        profile,
        personal_breath: _,
    } = observation;
    if world.terminating_or_deleted(actor) {
        return;
    }
    let Some(exposure) = world.get_mut::<EnvironmentExposure>(actor) else {
        return;
    };
    let previous = std::mem::replace(&mut exposure.condition, current);
    let breathing_due = due(
        &mut exposure.breathing_steps,
        previous.breathless != current.breathless,
        profile.interval,
    );
    let pressure_due = due(
        &mut exposure.pressure_steps,
        previous.pressure != current.pressure,
        profile.interval,
    );
    let temperature_due = due(
        &mut exposure.temperature_steps,
        previous.temperature != current.temperature,
        profile.interval,
    );
    if previous != current {
        world.dirty::<EnvironmentExposure>(actor);
        world.raise(
            actor,
            &mut ExposureChanged {
                previous,
                current,
                cell,
            },
        );
    }
    if breathing_due {
        let effect = if current.breathless {
            &profile.breath_damage
        } else {
            &profile.breath_recovery
        };
        apply(world, actor, effect);
    }
    if pressure_due {
        match current.pressure {
            RangeState::Low => apply(world, actor, &profile.low_pressure_damage),
            RangeState::High => apply(world, actor, &profile.high_pressure_damage),
            RangeState::Normal => {}
        }
    }
    if temperature_due {
        match current.temperature {
            RangeState::Low => apply(world, actor, &profile.cold_damage),
            RangeState::High => apply(world, actor, &profile.hot_damage),
            RangeState::Normal => {}
        }
    }
}

fn due(counter: &mut u32, changed: bool, interval: u32) -> bool {
    if changed {
        *counter = 0;
    }
    *counter += 1;
    if *counter >= interval {
        *counter = 0;
        true
    } else {
        false
    }
}

fn apply(world: &mut World, actor: EntityUid, damage: &DamageSpecifier) {
    if !damage.is_empty() {
        let _ = apply_damage(world, actor, damage.clone());
    }
}
