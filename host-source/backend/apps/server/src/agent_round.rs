//! Pre-round admission and regular sessions of the participants of a server scenario.
//!
//! Admission of LLM players (`LlmPlayersAllowed`) is set by the `llm allow` command in the lobby and does not change
//! after the start. In a closed scenario `scripted` seats are seated even without admission: when
//! admission is off, LLM seats are not created. A service seat plan that arrives after `llm allow`
//! re-seats the seats before the start, and the console again reports the resulting number of seats.

use std::collections::BTreeMap;
use std::time::Duration;

use crucible_ext::ServerRuntime;
use crucible_loop::{RoundPhase, SimTime};
use crucible_players::{ConnectionId, DisconnectReason, NetUserId, PlayerManager, RolePriority};
use crucible_replication::ReplicationState;
use crucible_robust_state::AgentLobbyNotice;
use ext_station::llm_crew::{
    AgentSeatKind, clear_agent_crew, set_agent_crew, set_agent_crew_with_jobs,
};

use crate::agent_seats::{AgentSeat, SeatLayout, SeatPlacement, SeatPolicy};

/// Round admission and the agent seats created in the lobby of this round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AgentPermit {
    pub(super) round: u32,
    pub(super) layout: SeatLayout,
}

pub(super) struct AgentRound {
    /// The round for which admission of LLM players is on.
    llm_allowed: Option<u32>,
    /// The round and the composition of the seats created in its lobby.
    seated: Option<(u32, SeatLayout)>,
    seats: Vec<(NetUserId, ConnectionId)>,
    /// Requested seats: there can be more than three LLM seats, the extra ones become `scripted`.
    requested: SeatLayout,
    placement: Box<dyn SeatPlacement>,
    closed: bool,
    /// Consent of LLM seats to a hidden role from the operator configuration.
    hidden_role_consent: bool,
    llm_jobs: BTreeMap<u8, String>,
}

impl AgentRound {
    pub(super) fn new(
        requested: SeatLayout,
        placement: Box<dyn SeatPlacement>,
        closed: bool,
        hidden_role_consent: bool,
    ) -> Self {
        Self {
            llm_allowed: None,
            seated: None,
            seats: Vec::new(),
            requested,
            placement,
            closed,
            hidden_role_consent,
            llm_jobs: BTreeMap::new(),
        }
    }

    pub(super) fn with_llm_jobs(mut self, jobs: BTreeMap<u8, String>) -> Self {
        self.llm_jobs = jobs;
        self
    }

    pub(super) fn allowed_round(&self) -> Option<u32> {
        self.llm_allowed
    }

    /// Seats with admission on: at most three LLM seats and at most those confirmed
    /// by the service; in open mode, only LLM seats alongside humans.
    fn allowed_layout(&self, confirmed: Option<u8>) -> SeatLayout {
        let mut layout =
            SeatLayout::effective(self.requested.llm, self.requested.scripted, confirmed);
        if !self.closed {
            layout.scripted = 0;
        }
        layout
    }

    /// Seats without admission: in a closed scenario, only the `scripted` seats of the configuration.
    fn denied_layout(&self) -> SeatLayout {
        SeatLayout {
            llm: 0,
            scripted: if self.closed {
                self.requested.scripted
            } else {
                0
            },
        }
    }

    /// Turns admission of the next round on or off. `confirmed` is the number of LLM seats
    /// confirmed by the service from the remaining quota, if the plan has already been received.
    pub(super) fn set(
        &mut self,
        runtime: &mut ServerRuntime,
        allow: bool,
        confirmed: Option<u8>,
    ) -> Result<String, String> {
        if runtime.rounds().phase() != RoundPhase::Lobby {
            return Err("pre-round admission is fixed before the round starts".into());
        }
        let target = next_round(runtime)?;
        if !allow {
            self.llm_allowed = None;
            runtime
                .world_mut()
                .insert_resource(AgentLobbyNotice { llm_allowed: false });
            self.seat(runtime, target, self.denied_layout())?;
            return Ok("LLM players: disabled".into());
        }
        let layout = self.allowed_layout(confirmed);
        if self.llm_jobs.iter().any(|(seat, job)| {
            *seat == 0 || *seat > layout.llm || !ext_station::llm_crew::valid_llm_job(job)
        }) {
            // A reduced service quota must not leave previously admitted LLM seats ready.
            self.set(runtime, false, confirmed)?;
            return Err("requested LLM job seat is unavailable".into());
        }
        self.seat(runtime, target, layout)?;
        self.llm_allowed = Some(target);
        runtime
            .world_mut()
            .insert_resource(AgentLobbyNotice { llm_allowed: true });
        Ok(allowed_message(layout))
    }

    /// Console step: a new lobby resets admission and seats, a closed scenario seats
    /// `scripted` seats without admission, and a new service plan re-seats the seats before the start.
    /// Returns a console line if the resulting number of seats changed.
    pub(super) fn prepare_lobby(
        &mut self,
        runtime: &mut ServerRuntime,
        confirmed: Option<u8>,
    ) -> Option<String> {
        if runtime.rounds().phase() != RoundPhase::Lobby {
            return None;
        }
        let round = runtime.rounds().round();
        let stale = |value: Option<u32>| value.is_some_and(|target| target <= round);
        if stale(self.llm_allowed) || stale(self.seated.map(|(target, _)| target)) {
            self.llm_allowed = None;
            self.clear(runtime);
            runtime
                .world_mut()
                .insert_resource(AgentLobbyNotice { llm_allowed: false });
        }
        let target = next_round(runtime).ok()?;
        if self.llm_allowed == Some(target) {
            let layout = self.allowed_layout(confirmed);
            if self.seated != Some((target, layout)) {
                return Some(match self.set(runtime, true, confirmed) {
                    Ok(message) => message,
                    Err(error) => format!("llm error: {error}"),
                });
            }
        } else if self.seated.is_none() && self.denied_layout().scripted > 0 {
            let layout = self.denied_layout();
            if let Err(error) = self.seat(runtime, target, layout) {
                tracing::warn!(%error, "scripted seats not created");
            } else {
                tracing::info!(scripted = layout.scripted, "agent scripted seats ready");
            }
        }
        None
    }

    /// Creates the sessions of seats `layout` for round `target`; the previous seats are removed.
    fn seat(
        &mut self,
        runtime: &mut ServerRuntime,
        target: u32,
        layout: SeatLayout,
    ) -> Result<(), String> {
        if layout.llm > 0
            && self.llm_jobs.iter().any(|(seat, job)| {
                *seat == 0 || *seat > layout.llm || !ext_station::llm_crew::valid_llm_job(job)
            })
        {
            return Err("requested LLM job seat is unavailable".into());
        }
        if self.seated == Some((target, layout)) {
            return Ok(());
        }
        self.clear(runtime);
        if layout.llm == 0 && layout.scripted == 0 {
            return Ok(());
        }
        let Some(replication) = runtime.world().resource::<ReplicationState>().cloned() else {
            return Err("neutral replication is disabled".into());
        };
        let mut crew = Vec::new();
        for (index, seat) in layout.seats().into_iter().enumerate() {
            let entry = self.placement.lobby_entry(seat);
            let user = seat.user();
            let now = sim_now(runtime);
            let (world, rounds) = runtime.world_and_rounds();
            let connection = ConnectionId(u64::MAX - index as u64);
            PlayerManager::begin_connect(world, &user, &entry.name, connection, now);
            self.seats.push((user.clone(), connection));
            if let Err(error) = PlayerManager::finish_connect(world, &user) {
                let message = format!("scenario participant join: {error}");
                self.clear(runtime);
                return Err(message);
            }
            let kind = match seat.policy {
                SeatPolicy::Llm => {
                    PlayerManager::set_presentation_badge(world, &user, Some("LLM"));
                    if self.hidden_role_consent {
                        // Consent applies only in a closed preset with a hidden role: each
                        // mode checks the selected preset and rejects foreign consent.
                        let _ = ext_station::classic_antagonist::set_lobby_consent(
                            world, &user, connection, true,
                        );
                        let _ = ext_station::expanded_antagonists::set_lobby_consent(
                            world, &user, connection, true,
                        );
                    }
                    AgentSeatKind::Llm
                }
                SeatPolicy::Scripted => AgentSeatKind::Scripted,
            };
            crew.push((user.clone(), kind));
            if let Some(job) = entry.preferred_job {
                crucible_roles::set_preferences(
                    world,
                    &user,
                    BTreeMap::from([(job, RolePriority::High)]),
                );
            }
            rounds.add_player(user.clone());
            rounds.set_ready(user.clone(), true);
            replication.lock().add_viewer(user);
        }
        let world = runtime.world_mut();
        if layout.llm == 0 || self.llm_jobs.is_empty() {
            set_agent_crew(world, crew);
        } else {
            let jobs = self
                .llm_jobs
                .iter()
                .map(|(&seat, job)| (AgentSeat::llm(seat).user(), job.clone()))
                .collect();
            set_agent_crew_with_jobs(world, crew, jobs).map_err(str::to_owned)?;
        }
        world.insert_resource(AgentPermit {
            round: target,
            layout,
        });
        self.seated = Some((target, layout));
        Ok(())
    }

    fn clear(&mut self, runtime: &mut ServerRuntime) {
        self.seated = None;
        let now = sim_now(runtime);
        let replica = runtime.world().resource::<ReplicationState>().cloned();
        let (world, rounds) = runtime.world_and_rounds();
        for (user, connection) in self.seats.drain(..) {
            PlayerManager::disconnect(world, &user, connection, DisconnectReason::Requested, now);
            rounds.remove_player(user.clone());
            if let Some(replica) = &replica {
                replica.lock().remove_viewer(&user);
            }
        }
        world.remove_resource::<AgentPermit>();
        clear_agent_crew(world);
    }
}

fn next_round(runtime: &ServerRuntime) -> Result<u32, String> {
    runtime
        .rounds()
        .round()
        .checked_add(1)
        .ok_or_else(|| "round numbers are exhausted".to_owned())
}

/// Console line before the start: admission and the resulting number of seats of each policy.
fn allowed_message(layout: SeatLayout) -> String {
    format!(
        "LLM players: allowed\nLLM seats: {}, scripted seats: {}",
        layout.llm, layout.scripted
    )
}

fn sim_now(runtime: &ServerRuntime) -> Duration {
    runtime
        .world()
        .resource::<SimTime>()
        .map_or(Duration::ZERO, SimTime::elapsed)
}
