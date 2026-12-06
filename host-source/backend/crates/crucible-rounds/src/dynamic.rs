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

pub(crate) struct DynamicRound {
    cadence: u32,
    last_pulse: u32,
    remaining: u32,
    choices: Vec<Choice>,
    pending: Option<PendingLaunch>,
    launches: Vec<DynamicLaunch>,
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
        remaining: budget,
        choices: bound,
        pending: None,
        launches: Vec::new(),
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
    if pulse <= dynamic.last_pulse || dynamic.remaining == 0 || dynamic.pending.is_some() {
        return;
    }
    dynamic.last_pulse = pulse;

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
        return;
    }
    let rng = world.rng_stream(STREAM);
    let index = ((u64::from(rng.next_u32()) * choices.len() as u64) >> 32) as usize;
    let (ordinal, cost, entity, event, chance) = &choices[index];
    if *chance < 10_000 && ((u64::from(rng.next_u32()) * 10_000) >> 32) >= u64::from(*chance) {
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
    let Some(pending) = dynamic.pending.take().filter(|pending| pending.confirmed) else {
        return;
    };
    active.rules[*ordinal].attempted = true;
    dynamic.remaining -= *cost;
    tracing::info!(round, tick = tick.0, rule = %pending.invocation.event,
        cost, remaining = dynamic.remaining, "Dynamic rule launched");
    dynamic.launches.push(DynamicLaunch {
        invocation: pending.invocation,
        cost: *cost,
        remaining: dynamic.remaining,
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
                    remaining: 5,
                    choices,
                    pending: None,
                    launches: Vec::new(),
                }),
                hub: None,
                countdown: None,
                snapshot: None,
                additional_objectives: Default::default(),
                objective_providers: Default::default(),
                completion: None,
            }),
        });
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
    }
}
