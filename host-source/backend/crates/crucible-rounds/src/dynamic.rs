//! Opt-in budgeted dispatch through the ordinary round rule event.

use std::collections::BTreeSet;

use crucible_ecs::{EntityUid, Tick, World};
use crucible_loop::{CurrentRoundPhase, RngCore, RoundPhase, WorldTimeExt};

use crate::{RoundRuleInvoked, active, active_mut, director::participants};

const STREAM: &str = "dynamic-round-events";

pub struct DynamicRuleChoice {
    pub prototype: &'static str,
    pub cost: u32,
    pub enabled: bool,
    pub eligible: fn(&World, u32) -> bool,
}

struct Choice {
    ordinal: usize,
    cost: u32,
    enabled: bool,
    eligible: fn(&World, u32) -> bool,
}

struct PendingLaunch {
    invocation: RoundRuleInvoked,
    confirmed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicLaunch {
    pub invocation: RoundRuleInvoked,
    pub cost: u32,
    pub remaining: u32,
}

/// Public, participant-free projection of a configured Dynamic round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicDirectorState {
    pub preset: String,
    pub round: u32,
    pub budget: u32,
    pub spent: u32,
    pub remaining: u32,
    pub next_tick: Option<u32>,
    pub paused: bool,
    pub history: Vec<DynamicEvent>,
    pub candidates: Vec<DynamicCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicEvent {
    pub tick: u32,
    pub event: String,
    pub cost: u32,
    pub remaining: u32,
    pub outcome: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicCandidate {
    pub event: String,
    pub cost: u32,
    pub available: bool,
    pub reason: Option<&'static str>,
}

pub(crate) struct DynamicRound {
    cadence: u32,
    last_pulse: u32,
    paused: bool,
    resume_due: Option<u32>,
    skip_next: bool,
    remaining: u32,
    choices: Vec<Choice>,
    pending: Option<PendingLaunch>,
    launches: Vec<DynamicLaunch>,
    history: Vec<DynamicEvent>,
}

/// Binds the policy to declared live RoundRule entities during map preparation.
pub fn configure_dynamic(
    world: &mut World,
    round: u32,
    budget: u32,
    cadence: u32,
    choices: &[DynamicRuleChoice],
) -> Result<(), &'static str> {
    if budget == 0 || cadence == 0 {
        return Err("dynamic budget and cadence must be positive");
    }
    let preparing = world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.round == round && phase.phase == RoundPhase::PreRound);
    let state = active(world)
        .filter(|state| preparing && state.number == round && state.dynamic.is_none())
        .ok_or("no unconfigured dynamic round in preparation")?;
    if world
        .resource::<crate::prototypes::Catalog>()
        .and_then(|catalog| catalog.presets.get(&state.preset))
        .is_some_and(|preset| preset.ramping_offsets.is_some())
    {
        return Err("a ramping round cannot also use Dynamic scheduling");
    }
    let mut seen = BTreeSet::new();
    let mut bound = Vec::with_capacity(choices.len());
    for choice in choices {
        let ordinal = state
            .rules
            .iter()
            .position(|entry| {
                world
                    .entity_meta(entry.entity)
                    .and_then(|meta| meta.prototype())
                    == Some(choice.prototype)
            })
            .ok_or("dynamic choice is not a declared round rule")?;
        if choice.cost == 0 || !seen.insert(ordinal) {
            return Err("dynamic choice has zero cost or is declared twice");
        }
        bound.push(Choice {
            ordinal,
            cost: choice.cost,
            enabled: choice.enabled,
            eligible: choice.eligible,
        });
    }
    if bound.is_empty() || bound.len() != state.rules.len() {
        return Err("dynamic policy must account for every declared rule");
    }
    bound.sort_by_key(|choice| choice.ordinal);
    active_mut(world).unwrap().dynamic = Some(DynamicRound {
        cadence,
        last_pulse: 0,
        paused: false,
        resume_due: None,
        skip_next: false,
        remaining: budget,
        choices: bound,
        pending: None,
        launches: Vec::new(),
        history: Vec::new(),
    });
    Ok(())
}

/// A Dynamic handler must check this before acting on a rule event.
pub fn dynamic_invocation_pending(world: &World, event: &RoundRuleInvoked) -> bool {
    world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.round == event.round && phase.phase == RoundPhase::InRound)
        && state(world)
            .and_then(|state| state.pending.as_ref())
            .is_some_and(|pending| pending.invocation == *event && !pending.confirmed)
}

/// Confirms only the current dispatch and only once, after a real operation succeeds.
pub fn confirm_dynamic_launch(world: &mut World, event: &RoundRuleInvoked) -> bool {
    if !dynamic_invocation_pending(world, event) {
        return false;
    }
    state_mut(world)
        .unwrap()
        .pending
        .as_mut()
        .unwrap()
        .confirmed = true;
    true
}

pub fn dynamic_remaining_budget(world: &World) -> Option<u32> {
    state(world).map(|state| state.remaining)
}

pub fn dynamic_launches(world: &World) -> Option<&[DynamicLaunch]> {
    state(world).map(|state| state.launches.as_slice())
}

/// Applies an operator command at the current simulation tick.
pub fn dynamic_command(world: &mut World, kind: &str, rule: Option<&str>) -> Result<(), String> {
    let current = world.resource::<CurrentRoundPhase>().copied();
    let Some(active) = active(world) else {
        return Err("inactive".into());
    };
    if current
        .is_none_or(|phase| phase.phase != RoundPhase::InRound || phase.round != active.number)
        || active.snapshot.is_some()
        || active.dynamic.is_none()
    {
        return Err("inactive".into());
    }
    let tick = world.current_tick();
    let elapsed = tick
        .0
        .saturating_sub(active.started_at.map_or(tick.0, |start| start.0));
    match kind {
        "pause" => {
            let dynamic = state_mut(world).unwrap();
            if dynamic.paused {
                return Err("paused".into());
            }
            dynamic.paused = true;
            Ok(())
        }
        "resume" => {
            let dynamic = state_mut(world).unwrap();
            if !dynamic.paused {
                return Err("not-paused".into());
            }
            dynamic.paused = false;
            dynamic.last_pulse = elapsed / dynamic.cadence;
            dynamic.resume_due = Some(elapsed.saturating_add(dynamic.cadence));
            Ok(())
        }
        "skip" => {
            let dynamic = state_mut(world).unwrap();
            if dynamic.paused {
                return Err("paused".into());
            }
            if dynamic.remaining == 0 {
                return Err("unavailable: no further decision".into());
            }
            if dynamic.skip_next {
                return Err("duplicate".into());
            }
            dynamic.skip_next = true;
            Ok(())
        }
        "force" => {
            if state(world).unwrap().paused {
                return Err("paused".into());
            }
            let rule = rule.ok_or("unknown-rule")?;
            let snapshot = dynamic_director_state(world).unwrap();
            let Some(candidate) = snapshot
                .candidates
                .iter()
                .find(|candidate| candidate.event == rule)
            else {
                return Err("unknown-rule".into());
            };
            if let Some(reason) = candidate.reason {
                return Err(format!("unavailable: {reason}"));
            }
            let active = crate::active(world).unwrap();
            let choice = active
                .dynamic
                .as_ref()
                .unwrap()
                .choices
                .iter()
                .find(|choice| active.rules[choice.ordinal].rule.event == rule)
                .unwrap();
            let (ordinal, cost) = (choice.ordinal, choice.cost);
            let entry = &active.rules[ordinal];
            let mut invocation = RoundRuleInvoked {
                round: active.number,
                ordinal,
                entity: entry.entity,
                tick,
                event: rule.into(),
            };
            state_mut(world).unwrap().pending = Some(PendingLaunch {
                invocation: invocation.clone(),
                confirmed: false,
            });
            world.raise_broadcast(&mut invocation);
            let Some(active) = active_mut(world) else {
                return Err("inactive".into());
            };
            let Some(dynamic) = active.dynamic.as_mut() else {
                return Err("inactive".into());
            };
            let Some(pending) = dynamic.pending.take() else {
                return Err("inactive".into());
            };
            if !pending.confirmed {
                return Err("unavailable: rule refused".into());
            }
            active.rules[ordinal].attempted = true;
            dynamic.remaining -= cost;
            dynamic.launches.push(DynamicLaunch {
                invocation: pending.invocation,
                cost,
                remaining: dynamic.remaining,
            });
            dynamic.history.push(DynamicEvent {
                tick: tick.0,
                event: rule.into(),
                cost,
                remaining: dynamic.remaining,
                outcome: "forced",
            });
            Ok(())
        }
        _ => Err("unknown-command".into()),
    }
}

/// Observes the current policy without exposing an invocation entity or a participant.
pub fn dynamic_director_state(world: &World) -> Option<DynamicDirectorState> {
    let active = active(world)?;
    let dynamic = active.dynamic.as_ref()?;
    let elapsed = active
        .started_at
        .map(|start| world.current_tick().0.saturating_sub(start.0))
        .unwrap_or(0);
    let count = participants(
        world,
        active.number,
        active.hub.as_ref().map(|hub| hub.entity),
    );
    let candidates = dynamic
        .choices
        .iter()
        .map(|choice| {
            let entry = &active.rules[choice.ordinal];
            let reason = if !choice.enabled {
                Some("disabled")
            } else if choice.cost > dynamic.remaining {
                Some("unaffordable")
            } else if entry.attempted {
                Some("already launched")
            } else if entry.rule.chance == 0 {
                Some("zero chance")
            } else if entry.rule.after_ticks > elapsed {
                Some("rule delay")
            } else if entry.rule.min_participants as usize > count {
                Some("participant minimum")
            } else if world.terminating_or_deleted(entry.entity) {
                Some("rule unavailable")
            } else if !(choice.eligible)(world, active.number) {
                Some("prerequisite unavailable")
            } else {
                None
            };
            DynamicCandidate {
                event: entry.rule.event.clone(),
                cost: choice.cost,
                available: reason.is_none(),
                reason,
            }
        })
        .collect();
    let history = dynamic.history.clone();
    let spent: u32 = dynamic.launches.iter().map(|launch| launch.cost).sum();
    Some(DynamicDirectorState {
        preset: active.preset.clone(),
        round: active.number,
        budget: spent + dynamic.remaining,
        spent,
        remaining: dynamic.remaining,
        next_tick: active.started_at.and_then(|start| {
            (dynamic.remaining > 0 && !dynamic.paused).then_some(start.0.saturating_add(
                dynamic.resume_due.unwrap_or_else(|| {
                    dynamic
                        .last_pulse
                        .saturating_add(1)
                        .saturating_mul(dynamic.cadence)
                }),
            ))
        }),
        paused: dynamic.paused,
        history,
        candidates,
    })
}

fn state(world: &World) -> Option<&DynamicRound> {
    active(world)?.dynamic.as_ref()
}

fn state_mut(world: &mut World) -> Option<&mut DynamicRound> {
    active_mut(world)?.dynamic.as_mut()
}

pub(crate) fn update(
    world: &mut World,
    round: u32,
    tick: Tick,
    elapsed: u32,
    hub: Option<EntityUid>,
) {
    let dynamic = state_mut(world).expect("dynamic update requires a configured round");
    let pulse = elapsed / dynamic.cadence;
    let due = dynamic.resume_due.unwrap_or_else(|| {
        dynamic
            .last_pulse
            .saturating_add(1)
            .saturating_mul(dynamic.cadence)
    });
    if dynamic.paused || elapsed < due || dynamic.remaining == 0 || dynamic.pending.is_some() {
        return;
    }
    dynamic.last_pulse = pulse;
    dynamic.resume_due = dynamic
        .resume_due
        .map(|due| due.saturating_add(dynamic.cadence));
    if dynamic.skip_next {
        dynamic.skip_next = false;
        dynamic.history.push(DynamicEvent {
            tick: tick.0,
            event: "Decision skipped".into(),
            cost: 0,
            remaining: dynamic.remaining,
            outcome: "skipped",
        });
        return;
    }

    let count = participants(world, round, hub);
    let active = active(world).unwrap();
    let dynamic = active.dynamic.as_ref().unwrap();
    let choices: Vec<_> = dynamic
        .choices
        .iter()
        .filter_map(|choice| {
            let entry = &active.rules[choice.ordinal];
            (choice.enabled
                && choice.cost <= dynamic.remaining
                && !entry.attempted
                && entry.rule.chance > 0
                && entry.rule.after_ticks <= elapsed
                && entry.rule.min_participants as usize <= count
                && !world.terminating_or_deleted(entry.entity)
                && (choice.eligible)(world, round))
            .then(|| {
                (
                    choice.ordinal,
                    choice.cost,
                    entry.entity,
                    entry.rule.event.clone(),
                    entry.rule.chance,
                )
            })
        })
        .collect();
    if choices.is_empty() {
        let remaining = state(world).unwrap().remaining;
        state_mut(world).unwrap().history.push(DynamicEvent {
            tick: tick.0,
            event: "No candidates".into(),
            cost: 0,
            remaining,
            outcome: "no candidates",
        });
        return;
    }
    let rng = world.rng_stream(STREAM);
    let index = ((u64::from(rng.next_u32()) * choices.len() as u64) >> 32) as usize;
    let (ordinal, cost, entity, event, chance) = &choices[index];
    if *chance < 10_000 && ((u64::from(rng.next_u32()) * 10_000) >> 32) >= u64::from(*chance) {
        let remaining = state(world).unwrap().remaining;
        state_mut(world).unwrap().history.push(DynamicEvent {
            tick: tick.0,
            event: event.clone(),
            cost: 0,
            remaining,
            outcome: "refused",
        });
        return;
    }
    let mut invocation = RoundRuleInvoked {
        round,
        ordinal: *ordinal,
        entity: *entity,
        tick,
        event: event.clone(),
    };
    state_mut(world).unwrap().pending = Some(PendingLaunch {
        invocation: invocation.clone(),
        confirmed: false,
    });
    world.raise_broadcast(&mut invocation);

    let Some(active) = active_mut(world).filter(|state| state.number == round) else {
        return;
    };
    let Some(dynamic) = active.dynamic.as_mut() else {
        return;
    };
    let Some(pending) = dynamic.pending.take() else {
        return;
    };
    if !pending.confirmed {
        dynamic.history.push(DynamicEvent {
            tick: tick.0,
            event: pending.invocation.event,
            cost: 0,
            remaining: dynamic.remaining,
            outcome: "refused",
        });
        return;
    }
    active.rules[*ordinal].attempted = true;
    dynamic.remaining -= *cost;
    tracing::info!(round, tick = tick.0, rule = %pending.invocation.event,
        cost, remaining = dynamic.remaining, "Dynamic rule launched");
    dynamic.launches.push(DynamicLaunch {
        invocation: pending.invocation.clone(),
        cost: *cost,
        remaining: dynamic.remaining,
    });
    dynamic.history.push(DynamicEvent {
        tick: tick.0,
        event: pending.invocation.event,
        cost: *cost,
        remaining: dynamic.remaining,
        outcome: "launched",
    });
}

#[cfg(test)]
mod tests {
    use crucible_ecs::{System, SystemInit};
    use crucible_loop::SimRng;

    use crate::{
        ActiveRound, Rounds,
        director::{RoundRule, RoundRuleInstance},
    };

    use super::*;

    #[derive(Default)]
    struct Probe {
        events: Vec<String>,
        confirm: bool,
    }

    struct Recorder;

    impl System for Recorder {
        fn initialize(&mut self, init: &mut SystemInit<'_>) {
            init.subscribe_broadcast::<RoundRuleInvoked, _>(|world, event| {
                assert!(dynamic_invocation_pending(world, event));
                let probe = world.resource_mut::<Probe>().unwrap();
                probe.events.push(event.event.clone());
                if probe.confirm {
                    let mut stale = event.clone();
                    stale.round += 1;
                    assert!(!confirm_dynamic_launch(world, &stale));
                    assert!(confirm_dynamic_launch(world, event));
                    assert!(!confirm_dynamic_launch(world, event));
                }
            });
        }
    }

    fn command_world() -> World {
        let mut builder = World::builder();
        builder.add_system(Recorder);
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(Probe {
            events: Vec::new(),
            confirm: true,
        });
        world.insert_resource(SimRng::new(84));
        world.insert_resource(CurrentRoundPhase {
            round: 1,
            phase: RoundPhase::InRound,
        });
        let rules = ["available", "delayed"]
            .into_iter()
            .map(|event| RoundRuleInstance {
                entity: world.spawn(),
                rule: RoundRule {
                    event: event.into(),
                    after_ticks: if event == "delayed" { 100 } else { 0 },
                    min_participants: 0,
                    chance: 10_000,
                },
                attempted: false,
            })
            .collect();
        world.insert_resource(Rounds {
            selected: "dynamic-test".into(),
            active: Some(ActiveRound {
                number: 1,
                preset: "dynamic-test".into(),
                hub_key: "test".into(),
                evacuation_ticks: 1,
                started_at: Some(Tick::ZERO),
                rules,
                dynamic: Some(DynamicRound {
                    cadence: 10,
                    last_pulse: 0,
                    paused: false,
                    resume_due: None,
                    skip_next: false,
                    remaining: 5,
                    choices: (0..2)
                        .map(|ordinal| Choice {
                            ordinal,
                            cost: 2,
                            enabled: true,
                            eligible: |_, _| true,
                        })
                        .collect(),
                    pending: None,
                    launches: Vec::new(),
                    history: Vec::new(),
                }),
                hub: None,
                countdown: None,
                snapshot: None,
                additional_objectives: Default::default(),
                objective_providers: Default::default(),
                completion: None,
            }),
        });
        world
    }

    #[test]
    fn pause_resume_and_skip_control_decision_cadence_without_spending() {
        let mut world = command_world();
        world.set_current_tick(Tick(1));
        assert_eq!(dynamic_command(&mut world, "pause", None), Ok(()));
        for tick in [10, 20, 30] {
            world.set_current_tick(Tick(tick));
            update(&mut world, 1, Tick(tick), tick, None);
        }
        assert!(dynamic_director_state(&world).unwrap().history.is_empty());
        assert_eq!(dynamic_remaining_budget(&world), Some(5));
        world.set_current_tick(Tick(31));
        assert_eq!(dynamic_command(&mut world, "resume", None), Ok(()));
        assert_eq!(dynamic_director_state(&world).unwrap().next_tick, Some(41));
        assert_eq!(dynamic_command(&mut world, "skip", None), Ok(()));
        update(&mut world, 1, Tick(40), 40, None);
        assert!(dynamic_director_state(&world).unwrap().history.is_empty());
        update(&mut world, 1, Tick(41), 41, None);
        assert_eq!(
            dynamic_director_state(&world).unwrap().history[0].outcome,
            "skipped"
        );
        assert_eq!(dynamic_remaining_budget(&world), Some(5));
        assert!(dynamic_launches(&world).unwrap().is_empty());
    }

    #[test]
    fn force_only_available_candidate_charges_and_records_forced() {
        let mut world = command_world();
        world.set_current_tick(Tick(1));
        assert_eq!(
            dynamic_command(&mut world, "force", Some("missing")),
            Err("unknown-rule".into())
        );
        assert_eq!(
            dynamic_command(&mut world, "force", Some("delayed")),
            Err("unavailable: rule delay".into())
        );
        assert_eq!(
            dynamic_command(&mut world, "force", Some("available")),
            Ok(())
        );
        let state = dynamic_director_state(&world).unwrap();
        assert_eq!((state.remaining, state.spent), (3, 2));
        assert_eq!(state.history[0].outcome, "forced");
        assert_eq!(dynamic_launches(&world).unwrap().len(), 1);
        assert_eq!(
            dynamic_command(&mut world, "force", Some("available")),
            Err("unavailable: already launched".into())
        );
        assert_eq!(dynamic_remaining_budget(&world), Some(3));
        state_mut(&mut world).unwrap().remaining = 0;
        assert_eq!(
            dynamic_command(&mut world, "skip", None),
            Err("unavailable: no further decision".into())
        );
    }

    #[test]
    fn dynamic_excludes_disabled_ineligible_and_unaffordable_rules_and_charges_after_confirmation()
    {
        let mut builder = World::builder();
        builder.add_system(Recorder);
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(Probe::default());
        world.insert_resource(SimRng::new(84));
        world.insert_resource(CurrentRoundPhase {
            round: 1,
            phase: RoundPhase::InRound,
        });
        let rules = ["disabled", "ineligible", "expensive", "zero_chance", "real"]
            .into_iter()
            .map(|event| RoundRuleInstance {
                entity: world.spawn(),
                rule: RoundRule {
                    event: event.into(),
                    after_ticks: 0,
                    min_participants: 0,
                    chance: if event == "zero_chance" { 0 } else { 10_000 },
                },
                attempted: false,
            })
            .collect();
        let choices = (0..5)
            .map(|ordinal| Choice {
                ordinal,
                cost: if ordinal == 2 { 6 } else { 3 },
                enabled: ordinal != 0,
                eligible: if ordinal == 1 {
                    |_, _| false
                } else {
                    |_, _| true
                },
            })
            .collect();
        world.insert_resource(Rounds {
            selected: "dynamic-test".into(),
            active: Some(ActiveRound {
                number: 1,
                preset: "dynamic-test".into(),
                hub_key: "test".into(),
                evacuation_ticks: 1,
                started_at: Some(Tick::ZERO),
                rules,
                dynamic: Some(DynamicRound {
                    cadence: 10,
                    last_pulse: 0,
                    paused: false,
                    resume_due: None,
                    skip_next: false,
                    remaining: 5,
                    choices,
                    pending: None,
                    launches: Vec::new(),
                    history: Vec::new(),
                }),
                hub: None,
                countdown: None,
                snapshot: None,
                additional_objectives: Default::default(),
                objective_providers: Default::default(),
                completion: None,
            }),
        });
        assert!(
            dynamic_director_state(&world)
                .unwrap()
                .candidates
                .iter()
                .any(|choice| choice.reason == Some("prerequisite unavailable"))
        );
        update(&mut world, 1, Tick(10), 10, None);
        update(&mut world, 1, Tick(10), 10, None);
        assert_eq!(world.resource::<Probe>().unwrap().events, ["real"]);
        assert_eq!(dynamic_remaining_budget(&world), Some(5));
        assert!(dynamic_launches(&world).unwrap().is_empty());

        world.resource_mut::<Probe>().unwrap().confirm = true;
        update(&mut world, 1, Tick(20), 20, None);
        update(&mut world, 1, Tick(30), 30, None);
        assert_eq!(world.resource::<Probe>().unwrap().events, ["real", "real"]);
        assert_eq!(dynamic_remaining_budget(&world), Some(2));
        let history = dynamic_launches(&world).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].invocation.tick, Tick(20));
        assert_eq!(history[0].cost, 3);
        let snapshot = dynamic_director_state(&world).unwrap();
        assert_eq!(
            (snapshot.budget, snapshot.spent, snapshot.remaining),
            (5, 3, 2)
        );
        assert_eq!(snapshot.next_tick, Some(40));
        assert!(
            snapshot
                .candidates
                .iter()
                .any(|choice| choice.reason == Some("disabled"))
        );
        assert!(
            snapshot
                .candidates
                .iter()
                .any(|choice| choice.reason == Some("unaffordable"))
        );
        assert!(
            snapshot
                .history
                .iter()
                .any(|event| event.outcome == "refused")
        );

        let second = state_mut(&mut world).unwrap();
        second.choices[1].cost = 2;
        second.choices[1].eligible = |_, _| true;
        update(&mut world, 1, Tick(40), 40, None);
        let snapshot = dynamic_director_state(&world).unwrap();
        assert_eq!(
            (snapshot.budget, snapshot.spent, snapshot.remaining),
            (5, 5, 0)
        );
        assert_eq!(snapshot.history.last().unwrap().event, "ineligible");
        assert_eq!(snapshot.history.last().unwrap().remaining, 0);
    }
}
