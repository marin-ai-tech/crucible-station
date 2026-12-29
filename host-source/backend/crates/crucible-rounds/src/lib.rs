//! Presets and authoritative round completion on top of the existing lifecycle.

pub mod chronicle;
pub mod console;
mod director;
mod dynamic;
mod evacuation;
mod prototypes;
mod ramping;
mod results;
mod role_spawn;

use crucible_ecs::{System, SystemInit, Tick, World};
use crucible_ext::{CoreModule, ExtensionPoints, Prototypes, RegisterContext, SpawnExt};
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, RoundEndSource, RoundEnded, RoundPhase,
    RoundPreparationFailure, RoundRestartCleanup, RoundStarted, RoundStarting, TickPhase,
};
use crucible_proto::PrototypeSet;

use director::{Director, RoundRule, RoundRuleInstance};
use prototypes::Catalog;

pub use director::{RoundRuleInvoked, scheduled_invocation_pending};
pub use dynamic::{
    DynamicCandidate, DynamicDirectorState, DynamicEvent, DynamicLaunch, DynamicRuleChoice,
    configure_dynamic, confirm_dynamic_launch, dynamic_command, dynamic_director_state,
    dynamic_invocation_pending, dynamic_launches, dynamic_remaining_budget,
};
pub use evacuation::{
    EvacuationCountdown, EvacuationError, EvacuationOutcome, EvacuationRecalled,
    EvacuationRequestWindow, EvacuationSnapshot, EvacuationZone, bind_hub, bind_hub_with_body_gate,
    bind_hub_with_request_window, bind_hub_with_zone_gate, bound_evacuation_zones,
    evacuation_countdown, evacuation_snapshot, recall_evacuation, request_evacuation,
};
pub use role_spawn::MapRoleSpawn;

/// Module identifier in the manifest.
pub const MODULE_ID: &str = "rounds";
/// The kind of a registered preset.
pub const ROUND_PRESET_KIND: &str = "roundPreset";

pub struct RoundsModule {
    default_preset: String,
}

impl RoundsModule {
    /// The module for an extension with a known starting preset.
    pub fn new(default_preset: impl Into<String>) -> Self {
        Self {
            default_preset: default_preset.into(),
        }
    }

    fn load_catalog(&self, set: &PrototypeSet) -> Result<Catalog, String> {
        let catalog = Catalog::read(set)?;
        if !catalog.presets.contains_key(&self.default_preset) {
            return Err(format!("unknown starting preset «{}»", self.default_preset));
        }
        Ok(catalog)
    }
}

impl CoreModule for RoundsModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["physics", "roles", "vitals"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        prototypes::register(ctx);
        ctx.resource(Rounds {
            selected: self.default_preset.clone(),
            active: None,
        })
        .resource(chronicle::RoundChronicle::default())
        .system(RoundLifecycle)
        .system(chronicle::ChronicleSystem)
        .game_rule(evacuation::Rule)
        .tick_phase(
            TickPhase::PostPhysics,
            "rounds.evacuation",
            evacuation::after_physics,
        )
        .tick_phase(
            TickPhase::PostPhysics,
            "rounds.chronicle",
            chronicle::observe,
        );
    }

    fn configure(&self, points: &mut ExtensionPoints) {
        points.set_event_director(Director);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        self.load_catalog(set).err().into_iter().collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let prototypes = world
            .resource::<Prototypes>()
            .ok_or("there is no prototype set")?;
        let catalog = self.load_catalog(&prototypes.set)?;
        let selected = &world
            .resource::<Rounds>()
            .ok_or("there is no rounds state")?
            .selected;
        if !catalog.presets.contains_key(selected) {
            return Err(format!("the selected preset «{selected}» is missing"));
        }
        world.insert_resource(catalog);
        Ok(())
    }
}

/// Selects an existing preset before preparation begins. The current round keeps its own configuration.
pub fn select_preset(world: &mut World, id: &str) -> Result<(), String> {
    if world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.phase != RoundPhase::Lobby)
    {
        return Err("the preset is selected in the lobby".into());
    }
    let catalog = world
        .resource::<Catalog>()
        .ok_or("there is no preset catalogue")?;
    if !catalog.presets.contains_key(id) {
        return Err(format!("unknown preset «{id}»"));
    }
    world
        .resource_mut::<Rounds>()
        .ok_or("there is no rounds state")?
        .selected = id.to_owned();
    Ok(())
}

/// Returns whether the validated round catalogue contains the given preset.
pub fn is_registered_preset(world: &World, id: &str) -> bool {
    world
        .resource::<Catalog>()
        .is_some_and(|catalog| catalog.presets.contains_key(id))
}

/// The ID of the preset selected for this round. Available when the map is loaded in PreRound.
pub fn active_preset(world: &World) -> Option<&str> {
    active(world).map(|round| round.preset.as_str())
}

/// The ID of the selected preset, including before the round starts in the lobby.
pub fn selected_preset(world: &World) -> Option<&str> {
    world
        .resource::<Rounds>()
        .map(|rounds| rounds.selected.as_str())
}

/// Maps authored start and arrival markers to a role hub for a round preset.
#[derive(Clone)]
pub struct MapRoleLayout {
    pub hub: String,
    pub slot_set: String,
    pub fallback: String,
}

/// Returns the configured role layout, using the active preset once preparation begins.
pub fn map_role_layout(world: &World) -> Option<&MapRoleLayout> {
    let preset = active_preset(world).or_else(|| selected_preset(world))?;
    world
        .resource::<Catalog>()?
        .presets
        .get(preset)?
        .map_roles
        .as_ref()
}

/// A preparation error in the current PreRound.
pub fn preset_preparation_error(world: &World) -> Option<&str> {
    world
        .resource::<RoundPreparationFailure>()
        .map(RoundPreparationFailure::reason)
}

struct Rounds {
    selected: String,
    active: Option<ActiveRound>,
}

struct ActiveRound {
    number: u32,
    preset: String,
    hub_key: String,
    evacuation_ticks: u32,
    started_at: Option<Tick>,
    rules: Vec<RoundRuleInstance>,
    dynamic: Option<dynamic::DynamicRound>,
    hub: Option<evacuation::Hub>,
    countdown: Option<EvacuationCountdown>,
    snapshot: Option<EvacuationSnapshot>,
    additional_objectives: std::collections::BTreeMap<String, ObjectiveOutcome>,
    objective_providers: std::collections::BTreeMap<String, Box<dyn RoundObjectiveProvider>>,
    completion: Option<fn(&World) -> Option<&'static str>>,
}

/// Sets the current preset's ordinary completion rule during preparation.
pub fn register_completion(
    world: &mut World,
    round: u32,
    check: fn(&World) -> Option<&'static str>,
) -> Result<(), &'static str> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .ok_or("round phase unavailable")?;
    if phase.phase != RoundPhase::PreRound || phase.round != round {
        return Err("stale round or wrong phase");
    }
    let active = active_mut(world)
        .filter(|active| active.number == round)
        .ok_or("active round unavailable")?;
    if active.completion.is_some() || active.hub.is_some() {
        return Err("another completion rule is installed");
    }
    active.completion = Some(check);
    Ok(())
}

/// Provides neutral objective outcomes when the round ends without an evacuation snapshot.
pub trait RoundObjectiveProvider: Send + Sync {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome>;

    /// Finalizes a recorded snapshot objective using the authoritative finish source.
    fn objective_for_snapshot_end(
        &self,
        recorded: &ObjectiveOutcome,
        _source: RoundEndSource,
    ) -> ObjectiveOutcome {
        recorded.clone()
    }
}

/// Registers an extension provider for the current round during preparation.
pub fn register_objective_provider(
    world: &mut World,
    round: u32,
    key: &str,
    provider: impl RoundObjectiveProvider + 'static,
) -> Result<(), &'static str> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .ok_or("round phase unavailable")?;
    if phase.phase != RoundPhase::PreRound || phase.round != round {
        return Err("stale round or wrong phase");
    }
    let active = active_mut(world)
        .filter(|state| state.number == round)
        .ok_or("active round unavailable")?;
    if key.is_empty() || active.objective_providers.contains_key(key) {
        return Err("objective provider key is empty or already registered");
    }
    active
        .objective_providers
        .insert(key.to_owned(), Box::new(provider));
    Ok(())
}

/// Records an extension-provided outcome at the authoritative evacuation snapshot tick.
/// Repeating the same outcome is harmless; changing an existing outcome is rejected.
pub fn record_objective(
    world: &mut World,
    round: u32,
    key: &str,
    outcome: ObjectiveOutcome,
) -> Result<(), &'static str> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .ok_or("round phase unavailable")?;
    if phase.phase != RoundPhase::InRound || phase.round != round {
        return Err("stale round or wrong phase");
    }
    let tick = world.current_tick();
    let active = active_mut(world)
        .filter(|active| active.number == round)
        .ok_or("active round unavailable")?;
    if active
        .snapshot
        .as_ref()
        .is_none_or(|snapshot| snapshot.tick != tick)
    {
        return Err("outside evacuation snapshot tick");
    }
    if key.is_empty() {
        return Err("objective key is empty");
    }
    match active.additional_objectives.get(key) {
        Some(previous) if previous == &outcome => Ok(()),
        Some(_) => Err("objective already recorded"),
        None => {
            active.additional_objectives.insert(key.to_owned(), outcome);
            Ok(())
        }
    }
}

fn active(world: &World) -> Option<&ActiveRound> {
    world.resource::<Rounds>()?.active.as_ref()
}

fn active_mut(world: &mut World) -> Option<&mut ActiveRound> {
    world.resource_mut::<Rounds>()?.active.as_mut()
}

struct RoundLifecycle;

impl System for RoundLifecycle {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarting, _>(|world, event| {
            match prepare(world, event.round) {
                Ok(round) => {
                    if let Some(state) = world.resource_mut::<Rounds>() {
                        state.active = Some(round);
                    }
                }
                Err(error) => RoundPreparationFailure::reject(world, error),
            }
        });
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| {
            let now = world.current_tick();
            if let Some(active) = active_mut(world).filter(|round| round.number == event.round) {
                active.started_at = Some(now);
            }
        });
        init.subscribe_broadcast::<RoundEnded, _>(|world, event| {
            results::log_round_results(world, &event.summary);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if let Some(state) = world.resource_mut::<Rounds>()
                && state
                    .active
                    .as_ref()
                    .is_some_and(|round| round.number == event.round)
            {
                state.active = None;
            }
        });
    }
}

fn prepare(world: &mut World, number: u32) -> Result<ActiveRound, String> {
    let id = world
        .resource::<Rounds>()
        .ok_or("there is no rounds state")?
        .selected
        .clone();
    let preset = world
        .resource::<Catalog>()
        .and_then(|catalog| catalog.presets.get(&id))
        .ok_or_else(|| format!("there is no preset «{id}»"))?
        .clone();
    let mut rules = Vec::<RoundRuleInstance>::with_capacity(preset.rules.len());
    for (ordinal, prototype) in preset.rules.into_iter().enumerate() {
        let created = world
            .spawn_prototype(&prototype)
            .map_err(|error| error.to_string())
            .and_then(|entity| {
                let Some(mut rule) = world.get::<RoundRule>(entity).cloned() else {
                    world.delete(entity);
                    return Err(format!("«{prototype}» has no RoundRule component"));
                };
                if let Some(offsets) = &preset.ramping_offsets {
                    rule.after_ticks = offsets[ordinal];
                }
                Ok(RoundRuleInstance {
                    entity,
                    rule,
                    attempted: false,
                })
            });
        match created {
            Ok(rule) => rules.push(rule),
            Err(error) => {
                for rule in rules {
                    world.delete(rule.entity);
                }
                return Err(error);
            }
        }
    }
    Ok(ActiveRound {
        number,
        preset: id,
        hub_key: preset.hub,
        evacuation_ticks: preset.evacuation_ticks,
        started_at: None,
        rules,
        dynamic: None,
        hub: None,
        countdown: None,
        snapshot: None,
        additional_objectives: std::collections::BTreeMap::new(),
        objective_providers: std::collections::BTreeMap::new(),
        completion: None,
    })
}

#[cfg(test)]
mod objective_tests {
    use super::*;
    use crucible_loop::GameRule;
    use std::collections::BTreeMap;

    #[test]
    fn objective_is_fixed_at_snapshot_tick_and_scoped_to_round() {
        let (mut world, _) = World::builder().build().unwrap();
        let hub = world.spawn();
        world.set_current_tick(Tick(10));
        world.insert_resource(CurrentRoundPhase {
            phase: RoundPhase::InRound,
            round: 2,
        });
        world.insert_resource(Rounds {
            selected: "demo".into(),
            active: Some(ActiveRound {
                number: 2,
                preset: "demo".into(),
                hub_key: "demo".into(),
                evacuation_ticks: 1,
                started_at: Some(Tick(1)),
                rules: Vec::new(),
                dynamic: None,
                hub: None,
                countdown: None,
                snapshot: Some(EvacuationSnapshot {
                    round: 2,
                    hub,
                    tick: Tick(10),
                    outcomes: Vec::new(),
                }),
                additional_objectives: BTreeMap::new(),
                objective_providers: BTreeMap::new(),
                completion: None,
            }),
        });
        let outcome = ObjectiveOutcome {
            player: None,
            objective: "demo".into(),
            completed: true,
            private_role_name: None,
            description: None,
        };
        assert!(record_objective(&mut world, 1, "demo", outcome.clone()).is_err());
        record_objective(&mut world, 2, "demo", outcome.clone()).unwrap();
        record_objective(&mut world, 2, "demo", outcome.clone()).unwrap();
        let changed = ObjectiveOutcome {
            completed: false,
            ..outcome
        };
        assert!(record_objective(&mut world, 2, "demo", changed.clone()).is_err());
        world.set_current_tick(Tick(11));
        assert!(record_objective(&mut world, 2, "late", changed).is_err());
        assert_eq!(active(&world).unwrap().additional_objectives.len(), 1);
        let summary = evacuation::Rule.objectives(&world, &[]);
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].objective, "demo");
        assert!(summary[0].completed);
        let admin = evacuation::Rule.objectives_for_end(&world, &[], RoundEndSource::Admin);
        assert_eq!(admin, summary);

        struct NormalFinishOnly;
        impl RoundObjectiveProvider for NormalFinishOnly {
            fn objectives(&self, _: &World) -> Vec<ObjectiveOutcome> {
                Vec::new()
            }

            fn objective_for_snapshot_end(
                &self,
                recorded: &ObjectiveOutcome,
                source: RoundEndSource,
            ) -> ObjectiveOutcome {
                ObjectiveOutcome {
                    completed: recorded.completed && source == RoundEndSource::Rule,
                    ..recorded.clone()
                }
            }
        }
        active_mut(&mut world)
            .unwrap()
            .objective_providers
            .insert("demo".into(), Box::new(NormalFinishOnly));
        let admin = evacuation::Rule.objectives_for_end(&world, &[], RoundEndSource::Admin);
        assert!(!admin[0].completed);
        assert!(evacuation::Rule.objectives(&world, &[])[0].completed);
        assert!(active(&world).unwrap().additional_objectives["demo"].completed);
    }
}
