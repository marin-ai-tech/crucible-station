//! Scheduled breaker operation with synchronous, round-bound target ownership.

use std::collections::HashSet;

use crate::{PowerRelay, VoltageStep, supports_breaker_service};
use crucible_ecs::{EntityLifeStage, EntityUid, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{Map, MapGrid, Transform, Vec2, map_entity};
use crucible_players::{Players, SessionStatus};
use crucible_roles::Mind;

/// Names and coordinates from the setting that owns a scheduled breaker.
#[derive(Clone, Copy)]
pub struct BreakerPolicy {
    pub preset: &'static str,
    pub event: &'static str,
    pub rule: &'static str,
    pub relay: &'static str,
    pub position: Vec2,
    pub minimum_participants: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Error {
    WrongRound,
    UnsupportedPreset,
    InvalidTarget,
    NotEnoughParticipants,
}

fn validate(
    world: &World,
    round: u32,
    target: EntityUid,
    policy: BreakerPolicy,
) -> Result<(), Error> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .ok_or(Error::WrongRound)?;
    if phase.round != round || phase.phase != RoundPhase::InRound {
        return Err(Error::WrongRound);
    }
    if crucible_rounds::active_preset(world) != Some(policy.preset) {
        return Err(Error::UnsupportedPreset);
    }
    let meta = world.entity_meta(target).ok_or(Error::InvalidTarget)?;
    if world.terminating_or_deleted(target)
        || meta.life_stage() != EntityLifeStage::Initialized
        || meta.prototype() != Some(policy.relay)
    {
        return Err(Error::InvalidTarget);
    }
    let relay = *world
        .get::<PowerRelay>(target)
        .ok_or(Error::InvalidTarget)?;
    if relay.step != VoltageStep::MediumToLow
        || !relay.intact
        || !relay.closed
        || relay.capacity == 0
    {
        return Err(Error::InvalidTarget);
    }
    let transform = world.get::<Transform>(target).ok_or(Error::InvalidTarget)?;
    let grid = transform.grid_uid().ok_or(Error::InvalidTarget)?;
    let map = transform.map_uid().ok_or(Error::InvalidTarget)?;
    let grid_transform = world.get::<Transform>(grid).ok_or(Error::InvalidTarget)?;
    let map_component = world.get::<Map>(map).ok_or(Error::InvalidTarget)?;
    if !transform.anchored()
        || transform.parent() != Some(grid)
        || !world.has::<MapGrid>(grid)
        || world.terminating_or_deleted(grid)
        || world.terminating_or_deleted(map)
        || grid_transform.parent() != Some(map)
        || map_component.paused()
        || map_entity(world, map_component.map_id()) != Some(map)
    {
        return Err(Error::InvalidTarget);
    }
    let players = world
        .resource::<Players>()
        .ok_or(Error::NotEnoughParticipants)?;
    let participants: HashSet<_> = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| {
            world.get::<Mind>(uid).and_then(|mind| {
                let eligible = mind.round() == round
                    && mind.hub() == map
                    && mind.public_role().is_some()
                    && !world.terminating_or_deleted(uid)
                    && !world.terminating_or_deleted(mind.body())
                    && players.session(mind.user()).is_some_and(|session| {
                        session.status() == SessionStatus::InGame
                            && session.entity() == Some(mind.body())
                    });
                eligible.then(|| mind.user().clone())
            })
        })
        .collect();
    if participants.len() < policy.minimum_participants {
        return Err(Error::NotEnoughParticipants);
    }
    Ok(())
}

/// Validate and commit within one exclusive world borrow. The caller has already
/// consumed the round's sole attempt. No callback, event dispatch, scheduling or
/// other mutable access occurs between the checks and the relay write.
fn commit_now(
    world: &mut World,
    round: u32,
    target: EntityUid,
    map: EntityUid,
    grid: EntityUid,
    policy: BreakerPolicy,
) -> Result<(), Error> {
    validate(world, round, target, policy)?;
    let target_is_current = |world: &World| {
        world.resource::<ScheduledTarget>().is_some_and(|state| {
            state.round == round
                && state.map == map
                && state.grid == grid
                && state.attempted
                && state.map_entities.contains(&target)
        }) && world.get::<Transform>(target).is_some_and(|transform| {
            transform.map_uid() == Some(map)
                && transform.grid_uid() == Some(grid)
                && transform.parent() == Some(grid)
                && transform.anchored()
                && transform.local_position() == policy.position
        }) && supports_breaker_service(world, target)
    };
    if !target_is_current(world) {
        return Err(Error::InvalidTarget);
    }
    // Recheck the round, unique sessions, relay and frozen identities immediately
    // before writing. All intervening operations are immutable and do not dispatch.
    validate(world, round, target, policy)?;
    if !target_is_current(world) {
        return Err(Error::InvalidTarget);
    }
    world
        .get_mut::<PowerRelay>(target)
        .ok_or(Error::InvalidTarget)?
        .closed = false;
    record_flip(world, round, target);
    Ok(())
}

/// A breaker that a station event (the scheduled operation or the server console) opened, with
/// the round and the tick it happened in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BreakerFlip {
    pub round: u32,
    pub target: EntityUid,
    pub tick: Tick,
}

/// Breaker flips of the current round, in the order they happened.
#[derive(Default)]
struct BreakerFlips(Vec<BreakerFlip>);

fn record_flip(world: &mut World, round: u32, target: EntityUid) {
    let flip = BreakerFlip {
        round,
        target,
        tick: world.current_tick(),
    };
    if world.resource::<BreakerFlips>().is_none() {
        world.insert_resource(BreakerFlips::default());
    }
    let flips = world
        .resource_mut::<BreakerFlips>()
        .expect("inserted above");
    flips.0.retain(|known| known.round == round);
    flips.0.push(flip);
}

/// The breaker flips of the running round. A record only says that the event opened the breaker;
/// whether it is still open is the relay's own state.
pub fn breaker_flips(world: &World) -> Vec<BreakerFlip> {
    let Some(round) = world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
    else {
        return Vec::new();
    };
    world
        .resource::<BreakerFlips>()
        .map(|flips| {
            flips
                .0
                .iter()
                .filter(|flip| flip.round == round)
                .copied()
                .collect()
        })
        .unwrap_or_default()
}

/// The server console's breaker flip: opens the main breaker of an installed serviceable APC in
/// the running round, as the scheduled operation does, without its preset, schedule and
/// participant threshold, and records it as a breaker flip of the round.
pub fn flip_from_console(world: &mut World, target: EntityUid) -> Result<(), &'static str> {
    let round = world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
        .ok_or("no round is running")?;
    if !supports_breaker_service(world, target) {
        return Err("not a serviceable APC");
    }
    let relay = world
        .get_mut::<PowerRelay>(target)
        .ok_or("not a serviceable APC")?;
    if !relay.intact {
        return Err("the APC relay is damaged");
    }
    if !relay.closed {
        return Err("the breaker is already off");
    }
    relay.closed = false;
    record_flip(world, round, target);
    Ok(())
}

struct ScheduledTarget {
    round: u32,
    map: EntityUid,
    grid: EntityUid,
    map_entities: Vec<EntityUid>,
    attempted: bool,
}

/// Binds eligible relay entities from the map source for the current round.
pub fn install(
    world: &mut World,
    loaded: &crucible_map::LoadedMap,
    grid: EntityUid,
    round: u32,
    policy: BreakerPolicy,
) -> Result<(), String> {
    let candidates: Vec<_> = loaded
        .entities
        .iter()
        .map(|(_, uid)| uid)
        .filter(|&uid| {
            world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(policy.relay)
                && world.get::<Transform>(uid).is_some_and(|t| {
                    t.parent() == Some(grid)
                        && t.local_position() == policy.position
                        && t.anchored()
                })
                && supports_breaker_service(world, uid)
        })
        .collect();
    if candidates.len() != 1 {
        return Err(format!(
            "{} requires a single authored serviceable breaker",
            policy.preset
        ));
    }
    let map_entities = loaded.entities.iter().map(|(_, uid)| uid).collect();
    world.insert_resource(ScheduledTarget {
        round,
        map: loaded.map_uid,
        grid,
        map_entities,
        attempted: false,
    });
    Ok(())
}

fn invoke(world: &mut World, event: &crucible_rounds::RoundRuleInvoked, policy: BreakerPolicy) {
    if event.event != policy.event
        || event.ordinal != 0
        || world
            .entity_meta(event.entity)
            .and_then(|meta| meta.prototype())
            != Some(policy.rule)
        || crucible_rounds::active_preset(world) != Some(policy.preset)
        || event.tick != world.current_tick()
    {
        return;
    }
    let Some(state) = world.resource::<ScheduledTarget>() else {
        return;
    };
    if state.round != event.round || state.attempted {
        return;
    }
    let (map, grid, map_entities) = (state.map, state.grid, state.map_entities.clone());
    // The director fires at most once; also reject duplicate or reentrant delivery.
    world
        .resource_mut::<ScheduledTarget>()
        .expect("checked state")
        .attempted = true;
    let candidates: Vec<_> = map_entities
        .into_iter()
        .filter(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(policy.relay)
                && world.get::<Transform>(entity).is_some_and(|t| {
                    t.map_uid() == Some(map)
                        && t.parent() == Some(grid)
                        && t.grid_uid() == Some(grid)
                        && t.local_position() == policy.position
                        && t.anchored()
                })
                && supports_breaker_service(world, entity)
        })
        .collect();
    let [entity] = candidates.as_slice() else {
        tracing::warn!(
            round = event.round,
            "Scheduled breaker target unavailable or ambiguous"
        );
        return;
    };
    let entity = *entity;
    // This job has no stored handle and cannot cross a reentrant or tick boundary.
    match commit_now(world, event.round, entity, map, grid, policy) {
        Ok(()) => tracing::info!(
            round = event.round,
            ?entity,
            "Scheduled breaker event committed"
        ),
        Err(error) => tracing::warn!(
            round = event.round,
            ?entity,
            ?error,
            "Scheduled breaker event rejected"
        ),
    }
}

struct BreakerEvents(BreakerPolicy);
impl crucible_ecs::System for BreakerEvents {
    fn initialize(&mut self, init: &mut crucible_ecs::SystemInit<'_>) {
        let policy = self.0;
        init.subscribe_broadcast::<crucible_rounds::RoundRuleInvoked, _>(move |world, event| {
            invoke(world, event, policy)
        });
        init.subscribe_broadcast::<crucible_loop::RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<ScheduledTarget>()
                .is_some_and(|state| state.round == event.round)
            {
                world.remove_resource::<ScheduledTarget>();
            }
        });
    }
}

/// Enables the scheduled operation for one explicit preset and round-rule event.
pub fn register(ctx: &mut crucible_ext::RegisterContext<'_>, policy: BreakerPolicy) {
    ctx.system(BreakerEvents(policy));
}
