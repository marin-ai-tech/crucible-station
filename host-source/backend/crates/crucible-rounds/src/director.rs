use crucible_ecs::{Component, EntityUid, Tick, World};
use crucible_loop::{CurrentRoundPhase, EventDirector, RngCore, RoundPhase, WorldTimeExt};
use crucible_players::{Players, SessionStatus};
use crucible_roles::Mind;

use crate::active_mut;

#[derive(Clone)]
pub(crate) struct RoundRule {
    pub(crate) event: String,
    pub(crate) after_ticks: u32,
    pub(crate) min_participants: u32,
    pub(crate) chance: u32,
}

impl Component for RoundRule {}

pub(crate) struct RoundRuleInstance {
    pub(crate) entity: EntityUid,
    pub(crate) rule: RoundRule,
    pub(crate) attempted: bool,
}

/// A one-time rule event. The pair round and ordinal is unambiguous for a given world.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundRuleInvoked {
    pub round: u32,
    pub ordinal: usize,
    pub entity: EntityUid,
    pub tick: Tick,
    pub event: String,
}

struct ScheduledInvocation(RoundRuleInvoked);

/// Checks that the ordinary director is currently dispatching this exact rule.
pub fn scheduled_invocation_pending(world: &World, event: &RoundRuleInvoked) -> bool {
    world
        .resource::<ScheduledInvocation>()
        .is_some_and(|pending| &pending.0 == event)
}

pub(crate) struct Director;

impl EventDirector for Director {
    fn update(&mut self, world: &mut World, _: f32) {
        let Some(current) = world
            .resource::<CurrentRoundPhase>()
            .copied()
            .filter(|phase| phase.phase == RoundPhase::InRound)
        else {
            return;
        };
        let tick = world.current_tick();
        let Some(active) = active_mut(world)
            .filter(|active| active.number == current.round && active.snapshot.is_none())
        else {
            return;
        };
        let Some(started_at) = active.started_at else {
            return;
        };
        let elapsed = tick.0.saturating_sub(started_at.0);
        let hub = active.hub.as_ref().map(|hub| hub.entity);
        if active.dynamic.is_some() {
            crate::dynamic::update(world, current.round, tick, elapsed, hub);
            return;
        }
        let due: Vec<_> = active
            .rules
            .iter_mut()
            .enumerate()
            .filter(|(_, entry)| !entry.attempted && entry.rule.after_ticks <= elapsed)
            .map(|(ordinal, entry)| {
                entry.attempted = true;
                (ordinal, entry.entity, entry.rule.clone())
            })
            .collect();
        for (ordinal, entity, rule) in due {
            if world.terminating_or_deleted(entity)
                || (rule.min_participants > 0
                    && participants(world, current.round, hub) < rule.min_participants as usize)
                || !accepted(world, rule.chance)
            {
                continue;
            }
            let mut invocation = RoundRuleInvoked {
                round: current.round,
                ordinal,
                entity,
                tick,
                event: rule.event,
            };
            world.insert_resource(ScheduledInvocation(invocation.clone()));
            world.raise_broadcast(&mut invocation);
            world.remove_resource::<ScheduledInvocation>();
        }
    }
}

pub(crate) fn participants(world: &World, round: u32, hub: Option<EntityUid>) -> usize {
    let (Some(hub), Some(players)) = (hub, world.resource::<Players>()) else {
        return 0;
    };
    world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter(|&uid| {
            world.get::<Mind>(uid).is_some_and(|mind| {
                mind.round() == round
                    && mind.hub() == hub
                    && mind.public_role().is_some()
                    && !world.terminating_or_deleted(uid)
                    && !world.terminating_or_deleted(mind.body())
                    && players.session(mind.user()).is_some_and(|session| {
                        session.status() == SessionStatus::InGame
                            && session.entity() == Some(mind.body())
                    })
            })
        })
        .count()
}

fn accepted(world: &mut World, probability: u32) -> bool {
    match probability {
        0 => false,
        10_000 => true,
        _ => {
            let sample = world.rng_stream("round-events").next_u32();
            ((u64::from(sample) * 10_000) >> 32) < u64::from(probability)
        }
    }
}
