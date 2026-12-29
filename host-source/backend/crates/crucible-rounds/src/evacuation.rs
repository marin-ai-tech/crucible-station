use std::fmt;

use crucible_ecs::{EntityUid, Tick, World};
use crucible_loop::RoundPhase;
use crucible_loop::{CurrentRoundPhase, GameRule, ObjectiveOutcome, Participant, RoundEndSource};
use crucible_map::{MapGrid, Transform, Vector2i, to_local};
use crucible_players::{NetUserId, Players};
use crucible_roles::{Mind, RoleHub};
use crucible_vitals::{VitalState, Vitals};

use crate::{active, active_mut};

/// A half-open area in the local coordinates of a specific grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvacuationZone {
    pub grid: EntityUid,
    pub min: Vector2i,
    pub max: Vector2i,
}

/// Round-relative window for starting a new evacuation countdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvacuationRequestWindow {
    /// First tick that accepts a new request, relative to round start.
    pub opens_after_ticks: u32,
    /// First tick that rejects a new request, relative to round start.
    pub closes_after_ticks: u32,
}

/// An accepted server deadline, shared by all repeats of a request in this round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvacuationCountdown {
    pub round: u32,
    pub hub: EntityUid,
    pub requested_at: Tick,
    pub deadline: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvacuationOutcome {
    pub user: NetUserId,
    pub mind: EntityUid,
    pub body: EntityUid,
    pub public_role: String,
    pub evacuated: bool,
}

/// The state recorded on the deadline tick after physics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvacuationSnapshot {
    pub round: u32,
    pub hub: EntityUid,
    pub tick: Tick,
    pub outcomes: Vec<EvacuationOutcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvacuationError {
    Unavailable,
    WrongPhase,
    StaleRound,
    WrongHub,
    InvalidZones,
    AlreadyBound,
    InvalidRequestWindow,
    RequestWindowNotOpen,
    RequestWindowClosed,
    DeadlineOverflow,
    /// There is nothing to recall: the countdown of the current round is not running.
    NoCountdown,
    /// The countdown deadline has come: the result is recorded and a recall is impossible.
    DeadlineReached,
}

impl fmt::Display for EvacuationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "evacuation is not configured",
            Self::WrongPhase => "the action is unavailable in the current phase",
            Self::StaleRound => "the request belongs to another round",
            Self::WrongHub => "the hub does not match the round preset",
            Self::InvalidZones => "the zones must be non-empty and belong to the hub map",
            Self::AlreadyBound => "the round already has a bound hub",
            Self::InvalidRequestWindow => "evacuation request window must open before it closes",
            Self::RequestWindowNotOpen => "evacuation requests are not open yet",
            Self::RequestWindowClosed => "evacuation requests are closed",
            Self::DeadlineOverflow => "the evacuation deadline exceeds the tick range",
            Self::NoCountdown => "the evacuation countdown is not running",
            Self::DeadlineReached => "the evacuation deadline has already come",
        })
    }
}

impl std::error::Error for EvacuationError {}

pub(crate) struct Hub {
    pub(crate) entity: EntityUid,
    zones: Vec<EvacuationZone>,
    request_window: Option<EvacuationRequestWindow>,
    zones_open: Option<fn(&World) -> bool>,
    body_eligible: Option<fn(&World, EntityUid) -> bool>,
}

/// Binds the actually created hub and the zones to the prepared preset.
pub fn bind_hub(
    world: &mut World,
    role_hub: EntityUid,
    zones: Vec<EvacuationZone>,
) -> Result<(), EvacuationError> {
    bind_hub_inner(world, role_hub, zones, None, None, None)
}

/// Map-owned evacuation areas bound to the current round's role hub.
pub fn bound_evacuation_zones(world: &World) -> Option<&[EvacuationZone]> {
    Some(&active(world)?.hub.as_ref()?.zones)
}

/// Binds evacuation zones whose clearance must be confirmed by the owning extension.
pub fn bind_hub_with_zone_gate(
    world: &mut World,
    role_hub: EntityUid,
    zones: Vec<EvacuationZone>,
    zones_open: fn(&World) -> bool,
) -> Result<(), EvacuationError> {
    bind_hub_inner(world, role_hub, zones, None, Some(zones_open), None)
}

/// Binds checked zones with an additional per-body requirement at the snapshot tick.
pub fn bind_hub_with_body_gate(
    world: &mut World,
    role_hub: EntityUid,
    zones: Vec<EvacuationZone>,
    zones_open: fn(&World) -> bool,
    body_eligible: fn(&World, EntityUid) -> bool,
) -> Result<(), EvacuationError> {
    bind_hub_inner(
        world,
        role_hub,
        zones,
        None,
        Some(zones_open),
        Some(body_eligible),
    )
}

/// Binds the current hub during preparation with a window for new requests.
/// Repeated calls and recall of an existing countdown follow the standard rules.
pub fn bind_hub_with_request_window(
    world: &mut World,
    role_hub: EntityUid,
    zones: Vec<EvacuationZone>,
    request_window: EvacuationRequestWindow,
) -> Result<(), EvacuationError> {
    bind_hub_inner(world, role_hub, zones, Some(request_window), None, None)
}

fn bind_hub_inner(
    world: &mut World,
    role_hub: EntityUid,
    zones: Vec<EvacuationZone>,
    request_window: Option<EvacuationRequestWindow>,
    zones_open: Option<fn(&World) -> bool>,
    body_eligible: Option<fn(&World, EntityUid) -> bool>,
) -> Result<(), EvacuationError> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .copied()
        .ok_or(EvacuationError::WrongPhase)?;
    if phase.phase != RoundPhase::PreRound {
        return Err(EvacuationError::WrongPhase);
    }
    let current = active(world)
        .filter(|state| state.number == phase.round)
        .ok_or(EvacuationError::Unavailable)?;
    if world.terminating_or_deleted(role_hub)
        || world
            .get::<RoleHub>(role_hub)
            .is_none_or(|hub| hub.key() != current.hub_key)
    {
        return Err(EvacuationError::WrongHub);
    }
    if current.hub.is_some() || current.completion.is_some() {
        return Err(EvacuationError::AlreadyBound);
    }
    if request_window.is_some_and(|window| window.opens_after_ticks >= window.closes_after_ticks) {
        return Err(EvacuationError::InvalidRequestWindow);
    }
    let map = world
        .get::<Transform>(role_hub)
        .and_then(Transform::map_uid)
        .ok_or(EvacuationError::InvalidZones)?;
    if zones.is_empty()
        || zones.iter().any(|zone| {
            zone.min.x >= zone.max.x
                || zone.min.y >= zone.max.y
                || world.terminating_or_deleted(zone.grid)
                || !world.has::<MapGrid>(zone.grid)
                || world
                    .get::<Transform>(zone.grid)
                    .and_then(Transform::map_uid)
                    != Some(map)
        })
    {
        return Err(EvacuationError::InvalidZones);
    }
    active_mut(world).ok_or(EvacuationError::Unavailable)?.hub = Some(Hub {
        entity: role_hub,
        zones,
        request_window,
        zones_open,
        body_eligible,
    });
    Ok(())
}

/// Accepts a trusted, already authorized request of the current hub.
pub fn request_evacuation(
    world: &mut World,
    expected_round: u32,
    hub: EntityUid,
) -> Result<EvacuationCountdown, EvacuationError> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .copied()
        .ok_or(EvacuationError::WrongPhase)?;
    if expected_round != phase.round {
        return Err(EvacuationError::StaleRound);
    }
    if phase.phase != RoundPhase::InRound {
        return Err(EvacuationError::WrongPhase);
    }
    let requested_at = world.current_tick();
    if world.terminating_or_deleted(hub) || !world.has::<RoleHub>(hub) {
        return Err(EvacuationError::WrongHub);
    }
    let state = active_mut(world)
        .filter(|state| state.number == expected_round)
        .ok_or(EvacuationError::Unavailable)?;
    let current_hub = state.hub.as_ref().ok_or(EvacuationError::Unavailable)?;
    if hub != current_hub.entity {
        return Err(EvacuationError::WrongHub);
    }
    if let Some(countdown) = state.countdown {
        return Ok(countdown);
    }
    if let Some(window) = current_hub.request_window {
        let elapsed = state
            .started_at
            .and_then(|started_at| requested_at.0.checked_sub(started_at.0))
            .ok_or(EvacuationError::RequestWindowNotOpen)?;
        if elapsed < window.opens_after_ticks {
            return Err(EvacuationError::RequestWindowNotOpen);
        }
        if elapsed >= window.closes_after_ticks {
            return Err(EvacuationError::RequestWindowClosed);
        }
    }
    let deadline = requested_at
        .0
        .checked_add(state.evacuation_ticks)
        .filter(|deadline| deadline.checked_add(2).is_some())
        .map(Tick)
        .ok_or(EvacuationError::DeadlineOverflow)?;
    let countdown = EvacuationCountdown {
        round: expected_round,
        hub,
        requested_at,
        deadline,
    };
    state.countdown = Some(countdown);
    Ok(countdown)
}

/// A broadcast event about a countdown recall. Published once per cancelled countdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvacuationRecalled {
    pub round: u32,
    pub hub: EntityUid,
    /// The tick of the accepted recall.
    pub tick: Tick,
    /// The tick the cancelled call was accepted.
    pub requested_at: Tick,
    /// The deadline that will no longer come.
    pub deadline: Tick,
}

/// Cancels the countdown of the current round on a trusted, already authorized recall before the deadline.
/// On the deadline tick a recall is rejected regardless of call order: the cutoff outranks the recall.
/// After a recall, a new call assigns the full deadline.
pub fn recall_evacuation(
    world: &mut World,
    expected_round: u32,
    hub: EntityUid,
) -> Result<EvacuationRecalled, EvacuationError> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .copied()
        .ok_or(EvacuationError::WrongPhase)?;
    if expected_round != phase.round {
        return Err(EvacuationError::StaleRound);
    }
    if phase.phase != RoundPhase::InRound {
        return Err(EvacuationError::WrongPhase);
    }
    let tick = world.current_tick();
    if world.terminating_or_deleted(hub) || !world.has::<RoleHub>(hub) {
        return Err(EvacuationError::WrongHub);
    }
    let state = active_mut(world)
        .filter(|state| state.number == expected_round)
        .ok_or(EvacuationError::Unavailable)?;
    let current_hub = state.hub.as_ref().ok_or(EvacuationError::Unavailable)?;
    if hub != current_hub.entity {
        return Err(EvacuationError::WrongHub);
    }
    if state.snapshot.is_some() {
        return Err(EvacuationError::DeadlineReached);
    }
    let countdown = state.countdown.ok_or(EvacuationError::NoCountdown)?;
    if tick >= countdown.deadline {
        return Err(EvacuationError::DeadlineReached);
    }
    state.countdown = None;
    let mut recalled = EvacuationRecalled {
        round: countdown.round,
        hub: countdown.hub,
        tick,
        requested_at: countdown.requested_at,
        deadline: countdown.deadline,
    };
    world.raise_broadcast(&mut recalled);
    Ok(recalled)
}

pub fn evacuation_countdown(world: &World) -> Option<EvacuationCountdown> {
    active(world)?.countdown
}

pub fn evacuation_snapshot(world: &World) -> Option<&EvacuationSnapshot> {
    active(world)?.snapshot.as_ref()
}

pub(crate) fn after_physics(world: &mut World, _: f32) {
    let Some(state) = active(world).filter(|state| state.snapshot.is_none()) else {
        return;
    };
    let (Some(countdown), Some(hub)) = (state.countdown, state.hub.as_ref()) else {
        return;
    };
    let tick = world.current_tick();
    if countdown.deadline != tick
        || world.resource::<CurrentRoundPhase>().is_none_or(|phase| {
            phase.round != countdown.round || phase.phase != RoundPhase::InRound
        })
    {
        return;
    }
    let zones_open = hub.zones_open.is_none_or(|gate| gate(world));
    let mut outcomes: Vec<_> = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| {
            let mind = world.get::<Mind>(uid)?;
            let public_role = mind.public_role()?;
            if mind.round() != countdown.round
                || mind.hub() != hub.entity
                || world.terminating_or_deleted(uid)
            {
                return None;
            }
            Some(EvacuationOutcome {
                user: mind.user().clone(),
                mind: uid,
                body: mind.body(),
                public_role: public_role.to_owned(),
                evacuated: zones_open
                    && hub
                        .body_eligible
                        .is_none_or(|gate| gate(world, mind.body()))
                    && evacuates(world, mind, &hub.zones),
            })
        })
        .collect();
    outcomes.sort_by(|a, b| a.user.cmp(&b.user));
    if let Some(state) = active_mut(world) {
        state.snapshot = Some(EvacuationSnapshot {
            round: countdown.round,
            hub: countdown.hub,
            tick,
            outcomes,
        });
    }
}

fn evacuates(world: &World, mind: &Mind, zones: &[EvacuationZone]) -> bool {
    let body = mind.body();
    if world.terminating_or_deleted(body)
        || world
            .resource::<Players>()
            .and_then(|players| players.user_of(body))
            != Some(mind.user())
        || world
            .get::<Vitals>(body)
            .is_some_and(|vitals| vitals.state() == VitalState::Dead)
    {
        return false;
    }
    let Some(transform) = world.get::<Transform>(body) else {
        return false;
    };
    zones.iter().any(|zone| {
        transform.grid_uid() == Some(zone.grid)
            && !world.terminating_or_deleted(zone.grid)
            && to_local(world, zone.grid, transform.world_position()).is_some_and(|point| {
                let (x, y) = (f64::from(point.x), f64::from(point.y));
                x >= f64::from(zone.min.x)
                    && x < f64::from(zone.max.x)
                    && y >= f64::from(zone.min.y)
                    && y < f64::from(zone.max.y)
            })
    })
}

pub(crate) struct Rule;

impl GameRule for Rule {
    fn id(&self) -> &str {
        crate::MODULE_ID
    }

    fn check_end(&mut self, world: &World) -> Option<String> {
        if let Some(check) = active(world).and_then(|active| active.completion) {
            return check(world).map(str::to_owned);
        }
        evacuation_snapshot(world).map(|_| "Evacuation complete".to_owned())
    }

    fn allows_end_policy(&self, world: &World) -> bool {
        evacuation_countdown(world).is_none()
    }

    fn objectives(&self, world: &World, participants: &[Participant]) -> Vec<ObjectiveOutcome> {
        self.objectives_for_end(world, participants, RoundEndSource::Rule)
    }

    fn objectives_for_end(
        &self,
        world: &World,
        _participants: &[Participant],
        source: RoundEndSource,
    ) -> Vec<ObjectiveOutcome> {
        let Some(snapshot) = evacuation_snapshot(world) else {
            return active(world)
                .map(|state| {
                    state
                        .objective_providers
                        .values()
                        .flat_map(|provider| provider.objectives(world))
                        .collect()
                })
                .unwrap_or_default();
        };
        let mut outcomes: Vec<_> = snapshot
            .outcomes
            .iter()
            .map(|entry| ObjectiveOutcome {
                player: Some(entry.user.clone()),
                objective: "evacuated".to_owned(),
                completed: entry.evacuated,
                private_role_name: None,
                description: None,
            })
            .collect();
        if let Some(state) = active(world) {
            outcomes.extend(state.additional_objectives.iter().map(|(key, outcome)| {
                state.objective_providers.get(key).map_or_else(
                    || outcome.clone(),
                    |provider| provider.objective_for_snapshot_end(outcome, source),
                )
            }));
        }
        outcomes
    }
}

#[cfg(test)]
mod recall_tests {
    use std::collections::BTreeMap;

    use crucible_ecs::{ComponentRegistration, System, SystemInit};

    use super::*;
    use crate::{ActiveRound, Rounds};

    const ROUND: u32 = 2;
    const EVACUATION_TICKS: u32 = 10;

    #[derive(Default)]
    struct Recalls(Vec<EvacuationRecalled>);

    struct RecallLog;

    impl System for RecallLog {
        fn initialize(&mut self, init: &mut SystemInit<'_>) {
            init.subscribe_broadcast::<EvacuationRecalled, _>(|world, event| {
                if let Some(log) = world.resource_mut::<Recalls>() {
                    log.0.push(*event);
                }
            });
        }
    }

    fn round_with_hub() -> (World, EntityUid) {
        let mut builder = World::builder();
        builder
            .register_component(ComponentRegistration::new::<RoleHub>("RoleHub", "test"))
            .unwrap()
            .register_component(ComponentRegistration::new::<Mind>("Mind", "test"))
            .unwrap();
        builder
            .insert_resource(Recalls::default())
            .add_system(RecallLog);
        let (mut world, _) = builder.build().unwrap();
        let hub = world.spawn();
        world
            .add_component(hub, RoleHub::new("hub", "slots"))
            .unwrap();
        world.set_current_tick(Tick(10));
        world.insert_resource(CurrentRoundPhase {
            phase: RoundPhase::InRound,
            round: ROUND,
        });
        world.insert_resource(Rounds {
            selected: "demo".into(),
            active: Some(ActiveRound {
                number: ROUND,
                preset: "demo".into(),
                hub_key: "hub".into(),
                evacuation_ticks: EVACUATION_TICKS,
                started_at: Some(Tick(1)),
                rules: Vec::new(),
                dynamic: None,
                hub: Some(Hub {
                    entity: hub,
                    zones: Vec::new(),
                    request_window: None,
                    zones_open: None,
                    body_eligible: None,
                }),
                countdown: None,
                snapshot: None,
                additional_objectives: BTreeMap::new(),
                objective_providers: BTreeMap::new(),
                completion: None,
            }),
        });
        (world, hub)
    }

    fn round_with_request_window() -> (World, EntityUid) {
        let (mut world, hub) = round_with_hub();
        active_mut(&mut world)
            .unwrap()
            .hub
            .as_mut()
            .unwrap()
            .request_window = Some(EvacuationRequestWindow {
            opens_after_ticks: 10,
            closes_after_ticks: 13,
        });
        (world, hub)
    }

    #[test]
    fn request_window_opens_inclusively_and_closes_exclusively() {
        let (mut world, hub) = round_with_request_window();
        assert_eq!(
            request_evacuation(&mut world, ROUND, hub),
            Err(EvacuationError::RequestWindowNotOpen)
        );
        assert_eq!(evacuation_countdown(&world), None);

        world.set_current_tick(Tick(11));
        assert_eq!(
            request_evacuation(&mut world, ROUND - 1, hub),
            Err(EvacuationError::StaleRound)
        );
        let first = request_evacuation(&mut world, ROUND, hub).unwrap();
        assert_eq!(first.requested_at, Tick(11));
        assert_eq!(first.deadline, Tick(11 + EVACUATION_TICKS));

        world.set_current_tick(Tick(12));
        assert_eq!(request_evacuation(&mut world, ROUND, hub), Ok(first));
        recall_evacuation(&mut world, ROUND, hub).unwrap();

        world.set_current_tick(Tick(13));
        let last = request_evacuation(&mut world, ROUND, hub).unwrap();
        assert_eq!(last.requested_at, Tick(13));
        assert_eq!(last.deadline, Tick(13 + EVACUATION_TICKS));

        world.set_current_tick(Tick(14));
        assert_eq!(request_evacuation(&mut world, ROUND, hub), Ok(last));
        recall_evacuation(&mut world, ROUND, hub).unwrap();
        assert_eq!(
            request_evacuation(&mut world, ROUND, hub),
            Err(EvacuationError::RequestWindowClosed)
        );
        assert_eq!(evacuation_countdown(&world), None);
        assert!(Rule.allows_end_policy(&world));
    }

    #[test]
    fn request_window_rejects_an_invalid_binding() {
        let (mut world, hub) = round_with_hub();
        world.insert_resource(CurrentRoundPhase {
            phase: RoundPhase::PreRound,
            round: ROUND,
        });
        active_mut(&mut world).unwrap().hub = None;

        assert_eq!(
            bind_hub_with_request_window(
                &mut world,
                hub,
                Vec::new(),
                EvacuationRequestWindow {
                    opens_after_ticks: 10,
                    closes_after_ticks: 10,
                },
            ),
            Err(EvacuationError::InvalidRequestWindow)
        );
        assert!(active(&world).unwrap().hub.is_none());
    }

    fn recalls(world: &World) -> &[EvacuationRecalled] {
        &world.resource::<Recalls>().unwrap().0
    }

    /// Scenario: "A recall before the deadline cancels the countdown"
    #[test]
    fn recall_before_deadline_removes_countdown_and_announces_once() {
        let (mut world, hub) = round_with_hub();
        let countdown = request_evacuation(&mut world, ROUND, hub).unwrap();
        assert!(!Rule.allows_end_policy(&world));
        world.set_current_tick(Tick(12));

        let recalled = recall_evacuation(&mut world, ROUND, hub).unwrap();

        let expected = EvacuationRecalled {
            round: ROUND,
            hub,
            tick: Tick(12),
            requested_at: countdown.requested_at,
            deadline: countdown.deadline,
        };
        assert_eq!(recalled, expected);
        assert_eq!(recalls(&world), [expected]);
        assert_eq!(evacuation_countdown(&world), None);
        assert!(Rule.allows_end_policy(&world));
        world.set_current_tick(countdown.deadline);
        after_physics(&mut world, 0.0);
        assert_eq!(evacuation_snapshot(&world), None);
        assert_eq!(Rule.check_end(&world), None);
    }

    /// Scenario: "A new call after a recall assigns the full deadline"
    #[test]
    fn request_after_recall_starts_fresh_full_countdown() {
        let (mut world, hub) = round_with_hub();
        let first = request_evacuation(&mut world, ROUND, hub).unwrap();
        world.set_current_tick(Tick(15));
        recall_evacuation(&mut world, ROUND, hub).unwrap();
        world.set_current_tick(Tick(17));

        let second = request_evacuation(&mut world, ROUND, hub).unwrap();

        assert_eq!(second.requested_at, Tick(17));
        assert_eq!(second.deadline, Tick(17 + EVACUATION_TICKS));
        assert_ne!(second.deadline, first.deadline);
        assert_eq!(evacuation_countdown(&world), Some(second));
        world.set_current_tick(first.deadline);
        after_physics(&mut world, 0.0);
        assert_eq!(evacuation_snapshot(&world), None);
        world.set_current_tick(second.deadline);
        after_physics(&mut world, 0.0);
        assert_eq!(evacuation_snapshot(&world).unwrap().tick, second.deadline);
    }

    /// Scenario: "A recall outside an active countdown is rejected"
    #[test]
    fn recall_is_rejected_without_countdown_for_stale_round_wrong_phase_or_hub() {
        let (mut world, hub) = round_with_hub();
        assert_eq!(
            recall_evacuation(&mut world, ROUND, hub),
            Err(EvacuationError::NoCountdown)
        );
        let countdown = request_evacuation(&mut world, ROUND, hub).unwrap();
        world.set_current_tick(Tick(11));
        assert_eq!(
            recall_evacuation(&mut world, ROUND - 1, hub),
            Err(EvacuationError::StaleRound)
        );
        let other = world.spawn();
        world
            .add_component(other, RoleHub::new("other", "slots"))
            .unwrap();
        assert_eq!(
            recall_evacuation(&mut world, ROUND, other),
            Err(EvacuationError::WrongHub)
        );
        world.insert_resource(CurrentRoundPhase {
            phase: RoundPhase::PostRound,
            round: ROUND,
        });
        assert_eq!(
            recall_evacuation(&mut world, ROUND, hub),
            Err(EvacuationError::WrongPhase)
        );
        assert_eq!(evacuation_countdown(&world), Some(countdown));
        assert!(recalls(&world).is_empty());
    }

    /// Scenario: "Two recalls on the same tick"
    #[test]
    fn second_recall_on_same_tick_is_rejected_without_second_event() {
        let (mut world, hub) = round_with_hub();
        request_evacuation(&mut world, ROUND, hub).unwrap();
        world.set_current_tick(Tick(13));

        let first = recall_evacuation(&mut world, ROUND, hub);
        let second = recall_evacuation(&mut world, ROUND, hub);

        assert!(first.is_ok());
        assert_eq!(second, Err(EvacuationError::NoCountdown));
        assert_eq!(recalls(&world).len(), 1);
        assert_eq!(evacuation_countdown(&world), None);
    }

    /// Scenario: "A recall and the cutoff on the same tick"
    #[test]
    fn deadline_wins_over_recall_on_the_same_tick() {
        let (mut world, hub) = round_with_hub();
        let countdown = request_evacuation(&mut world, ROUND, hub).unwrap();
        world.set_current_tick(countdown.deadline);

        assert_eq!(
            recall_evacuation(&mut world, ROUND, hub),
            Err(EvacuationError::DeadlineReached)
        );
        assert_eq!(evacuation_countdown(&world), Some(countdown));
        after_physics(&mut world, 0.0);
        assert_eq!(
            evacuation_snapshot(&world).unwrap().tick,
            countdown.deadline
        );
        assert_eq!(
            recall_evacuation(&mut world, ROUND, hub),
            Err(EvacuationError::DeadlineReached)
        );
        world.set_current_tick(Tick(countdown.deadline.0 + 1));
        assert_eq!(
            recall_evacuation(&mut world, ROUND, hub),
            Err(EvacuationError::DeadlineReached)
        );
        assert!(Rule.check_end(&world).is_some());
        assert!(recalls(&world).is_empty());
    }
}
