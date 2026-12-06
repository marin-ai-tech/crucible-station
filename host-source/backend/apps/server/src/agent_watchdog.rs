//! Server-side decision deadline for the current assignment of an LLM player.

use std::time::{Duration, Instant};

use crucible_ecs::{EntityUid, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_players::{
    ConnectionId, NetUserId, PlayerControlled, PlayerManager, Players, SessionStatus,
};
use crucible_vitals::{DeathTransition, VitalState, Vitals, kill};

pub(crate) const FAILURE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentBinding {
    pub(crate) round: u32,
    pub(crate) user: NetUserId,
    pub(crate) connection: ConnectionId,
    pub(crate) generation: u64,
    pub(crate) actor: EntityUid,
}

impl AgentBinding {
    pub(crate) fn capture(world: &World, user: &NetUserId) -> Option<Self> {
        let phase = world.resource::<CurrentRoundPhase>()?;
        let players = world.resource::<Players>()?;
        let session = players.session(user)?;
        let actor = session.entity()?;
        if phase.phase != RoundPhase::InRound
            || session.status() != SessionStatus::InGame
            || players.user_of(actor) != Some(user)
            || world.terminating_or_deleted(actor)
            || !world
                .get::<PlayerControlled>(actor)
                .is_some_and(|control| &control.user == user)
        {
            return None;
        }

        Some(Self {
            round: phase.round,
            user: user.clone(),
            connection: session.connection(),
            generation: session.control_generation(),
            actor,
        })
    }

    pub(crate) fn is_alive(&self, world: &World) -> bool {
        world
            .get::<Vitals>(self.actor)
            .is_some_and(|vitals| vitals.state() != VitalState::Dead)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentFailureReason {
    NoUsableDecision,
    ProviderUnavailable,
    QuotaExhausted,
    InvalidDecision,
    ServiceDisconnected,
}

impl AgentFailureReason {
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::NoUsableDecision => "no_usable_decision",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::QuotaExhausted => "quota_exhausted",
            Self::InvalidDecision => "invalid_decision",
            Self::ServiceDisconnected => "service_disconnected",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentFailure {
    pub(crate) binding: AgentBinding,
    pub(crate) reason: AgentFailureReason,
}

pub(crate) struct AgentWatchdog {
    binding: AgentBinding,
    last_accepted: Option<Instant>,
    fault: Option<AgentFailureReason>,
}

impl AgentWatchdog {
    pub(crate) fn new(binding: AgentBinding, now: Instant) -> Self {
        Self {
            binding,
            last_accepted: Some(now),
            fault: None,
        }
    }

    pub(crate) fn is_active_for(&self, binding: &AgentBinding, now: Instant) -> bool {
        &self.binding == binding
            && self.last_accepted.is_some_and(|accepted| {
                now.checked_duration_since(accepted)
                    .is_some_and(|elapsed| elapsed < FAILURE_TIMEOUT)
            })
    }

    /// Called after the gateway first accepts a decision. A repeat uses the response journal.
    pub(crate) fn accept_decision(&mut self, binding: &AgentBinding, now: Instant) -> bool {
        if !self.is_active_for(binding, now) {
            return false;
        }

        self.last_accepted = Some(now);
        self.fault = None;
        true
    }

    pub(crate) fn note_fault(
        &mut self,
        binding: &AgentBinding,
        reason: Option<AgentFailureReason>,
    ) {
        if &self.binding == binding && self.last_accepted.is_some() {
            self.fault = reason;
        }
    }

    pub(crate) fn disarm(&mut self) {
        self.last_accepted = None;
        self.fault = None;
    }

    pub(crate) fn poll(
        &mut self,
        current: Option<&AgentBinding>,
        now: Instant,
    ) -> Option<AgentFailure> {
        if current != Some(&self.binding) {
            self.disarm();
            return None;
        }

        let elapsed = now.checked_duration_since(self.last_accepted?)?;
        if elapsed < FAILURE_TIMEOUT {
            return None;
        }

        let reason = self.fault.unwrap_or(AgentFailureReason::NoUsableDecision);
        self.disarm();
        Some(AgentFailure {
            binding: self.binding.clone(),
            reason,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentDeathOutcome {
    Died,
    AlreadyDead,
    Unavailable,
    BindingChanged,
}

/// Carries out both a live refusal and a recorded refusal on its tick during replay.
pub(crate) fn apply_failure_death(world: &mut World, failure: &AgentFailure) -> AgentDeathOutcome {
    let binding = &failure.binding;
    if AgentBinding::capture(world, &binding.user).as_ref() != Some(binding) {
        return AgentDeathOutcome::BindingChanged;
    }

    match kill(world, binding.actor) {
        DeathTransition::Died => {
            // A vital-state event may have changed the binding. Only the previous one is cleared.
            if AgentBinding::capture(world, &binding.user).as_ref() == Some(binding) {
                PlayerManager::detach(world, &binding.user);
            }
            AgentDeathOutcome::Died
        }
        DeathTransition::AlreadyDead => AgentDeathOutcome::AlreadyDead,
        DeathTransition::Unavailable => AgentDeathOutcome::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use crucible_ecs::Tick;
    use crucible_physics::{InputMover, MoveButtons, ecs::MOVE_RIGHT};
    use crucible_replication::{
        ButtonState, InputCommand, InputControl, InputPayload, InputReceipt, PlayerInput,
        ReplicationState,
    };

    use super::*;

    fn binding() -> AgentBinding {
        AgentBinding {
            round: 1,
            user: NetUserId::new("watchdog-agent"),
            connection: ConnectionId(5),
            generation: 2,
            actor: World::new().spawn(),
        }
    }

    #[test]
    fn accepted_after_ten_seconds_extends_the_deadline() {
        let now = Instant::now();
        let binding = binding();
        let mut watchdog = AgentWatchdog::new(binding.clone(), now);
        watchdog.note_fault(&binding, Some(AgentFailureReason::ProviderUnavailable));

        let decision_time = now + Duration::from_secs(10);
        assert_eq!(watchdog.poll(Some(&binding), decision_time), None);
        assert!(watchdog.accept_decision(&binding, decision_time));
        assert_eq!(watchdog.poll(Some(&binding), now + FAILURE_TIMEOUT), None);

        let expiry = decision_time + FAILURE_TIMEOUT;
        assert!(!watchdog.accept_decision(&binding, expiry));
        assert_eq!(
            watchdog.poll(Some(&binding), expiry).unwrap().reason,
            AgentFailureReason::NoUsableDecision
        );
        assert_eq!(watchdog.poll(Some(&binding), expiry), None);
    }

    #[test]
    fn outage_and_quota_exhaustion_expire_once_with_distinct_causes() {
        let now = Instant::now();
        let binding = binding();
        for (reason, code) in [
            (
                AgentFailureReason::ProviderUnavailable,
                "provider_unavailable",
            ),
            (AgentFailureReason::QuotaExhausted, "quota_exhausted"),
            (AgentFailureReason::InvalidDecision, "invalid_decision"),
            (
                AgentFailureReason::ServiceDisconnected,
                "service_disconnected",
            ),
        ] {
            assert_eq!(reason.code(), code);
            let mut watchdog = AgentWatchdog::new(binding.clone(), now);
            watchdog.note_fault(&binding, Some(reason));

            let expiry = now + FAILURE_TIMEOUT;
            assert_eq!(
                watchdog.poll(Some(&binding), expiry - Duration::from_millis(1)),
                None
            );
            assert_eq!(
                watchdog.poll(Some(&binding), expiry),
                Some(AgentFailure {
                    binding: binding.clone(),
                    reason,
                })
            );
            watchdog.note_fault(&binding, None);
            let late = expiry + Duration::from_secs(1);
            assert!(!watchdog.accept_decision(&binding, late));
            assert_eq!(watchdog.poll(Some(&binding), late), None);
        }
    }

    #[test]
    fn station_timeout_applies_normal_death_and_releases_held_input() {
        let mut runtime = ext_station::launcher_with_round_preset("StationM2Playtest")
            .launch(ext_station::config())
            .unwrap();
        let user = NetUserId::new("watchdog-station-agent");
        let world = runtime.world_mut();
        PlayerManager::begin_connect(world, &user, "Agent", ConnectionId(1), Duration::ZERO);
        PlayerManager::finish_connect(world, &user).unwrap();
        runtime.rounds_mut().add_player(user.clone());
        runtime.rounds_mut().set_ready(user.clone(), true);
        runtime.rounds_mut().request_start();
        runtime.tick();

        let world = runtime.world();
        let binding = AgentBinding::capture(world, &user).unwrap();
        assert!(binding.is_alive(world));
        let actor = binding.actor;
        let body = world.net_entity(actor).unwrap();
        {
            let mut replication = world.resource::<ReplicationState>().unwrap().lock();
            replication.set_input_connection(&user, binding.connection);
            let command = InputPayload::Command(InputCommand {
                function: MOVE_RIGHT.into(),
                state: ButtonState::Down,
                coordinates: None,
                target: None,
            });
            for sequence in 1..=2 {
                let input = PlayerInput {
                    client_tick: Tick(world.current_tick().0 + sequence),
                    sub_tick: 0,
                    sequence,
                    payload: command.clone(),
                };
                let control = InputControl {
                    entity: actor,
                    generation: binding.generation,
                    round: binding.round,
                    track_held: true,
                };
                assert_eq!(
                    replication.receive_bound_input(&user, input, control),
                    InputReceipt::Queued
                );
            }
        }

        runtime.tick();
        let mover = runtime.world().get::<InputMover>(actor).unwrap();
        assert!(mover.held_move_buttons().contains(MoveButtons::RIGHT));

        let now = Instant::now();
        let mut watchdog = AgentWatchdog::new(binding.clone(), now);
        watchdog.note_fault(&binding, Some(AgentFailureReason::QuotaExhausted));
        let failure = watchdog
            .poll(Some(&binding), now + FAILURE_TIMEOUT)
            .unwrap();

        assert_eq!(
            apply_failure_death(runtime.world_mut(), &failure),
            AgentDeathOutcome::Died
        );
        assert_eq!(
            apply_failure_death(runtime.world_mut(), &failure),
            AgentDeathOutcome::BindingChanged
        );
        runtime.tick();

        let world = runtime.world();
        assert_eq!(world.entity_by_net(body), Some(actor));
        assert_eq!(
            world.get::<Vitals>(actor).unwrap().state(),
            VitalState::Dead
        );
        assert!(!world.has::<PlayerControlled>(actor));
        let mover = world.get::<InputMover>(actor).unwrap();
        assert_eq!(mover.held_move_buttons(), MoveButtons::NONE);
        assert!(!mover.can_move);
    }

    #[test]
    fn old_fault_cannot_follow_a_new_control_generation() {
        let now = Instant::now();
        let original = binding();
        let rebound = AgentBinding {
            generation: original.generation + 1,
            ..original.clone()
        };
        let mut watchdog = AgentWatchdog::new(original.clone(), now);
        watchdog.note_fault(&rebound, Some(AgentFailureReason::QuotaExhausted));
        assert!(!watchdog.accept_decision(&rebound, now));
        assert_eq!(watchdog.poll(Some(&rebound), now), None);
        assert_eq!(watchdog.poll(Some(&original), now + FAILURE_TIMEOUT), None);

        let mut watchdog = AgentWatchdog::new(rebound.clone(), now);
        watchdog.note_fault(&original, Some(AgentFailureReason::ServiceDisconnected));
        assert_eq!(
            watchdog
                .poll(Some(&rebound), now + FAILURE_TIMEOUT)
                .unwrap()
                .reason,
            AgentFailureReason::NoUsableDecision
        );
    }
}
