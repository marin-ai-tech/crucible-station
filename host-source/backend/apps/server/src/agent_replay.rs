//! Private journal of the closed agent round: preset, agent seats per policy and the decisions
//! of every seat. `replay` takes the preset and seats from it and needs no provider.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use crucible_agent_gateway::{ActionRequest, DecisionOutcome, DecisionUpdate};
use crucible_ecs::{NetEntity, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundEndSource, RoundPhase, RoundSummary};
use crucible_map::{Transform, to_local};
use crucible_players::{Players, SessionStatus};
use serde::{Deserialize, Serialize};

use crate::agent_seats::{AgentSeat, LlmJobChoice, SeatLayout, SeatPolicy, valid_preset_id};
use crate::agent_watchdog::AgentFailureReason;

/// Version 2 stores the preset as a registered identifier and a list of seats.
/// Version 3 adds the job of every seat and a seat without a place (no vacancy within the limit).
/// Version 4 adds the explicit, validated LLM job requests.
const FORMAT_VERSION: u32 = 4;
/// A StationExpanded round with sixteen agent seats journals about 2.2 actions per tick (some
/// 130 bytes each); the limits keep a round of up to about 15 minutes. A recorder over the limit
/// stops the server.
const MAX_REPLAY_BYTES: usize = 16 * 1024 * 1024;
const MAX_EVENTS: usize = 65_536;
const MAX_REQUEST_BYTES: usize = 4096;
const MAX_DECISION_ID_BYTES: usize = 96;
const MAX_TICK_RATE: u32 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReplayConfig {
    pub seed: u64,
    pub tick_rate: u32,
    pub round_limit_ticks: u32,
}

impl ReplayConfig {
    fn is_valid(self) -> bool {
        // The game clock requires a nonzero nanosecond interval.
        (1..=MAX_TICK_RATE).contains(&self.tick_rate) && self.round_limit_ticks != 0
    }
}

pub(super) type Seat = AgentSeat;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InitialRound {
    preset: String,
    round: u32,
    config: ReplayConfig,
    /// Number of seats of each policy.
    policies: SeatLayout,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    llm_jobs: Vec<LlmJobChoice>,
    seats: Vec<InitialSeat>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InitialSeat {
    seat: Seat,
    /// Job of the seat's character; `None` for a seat without a place.
    job: Option<String>,
    /// Body and start position; `None` when the round had no place for the seat.
    place: Option<SeatPlace>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SeatPlace {
    body: u32,
    grid: u32,
    position: [f32; 2],
}

impl InitialSeat {
    fn capture(world: &World, players: &Players, seat: Seat) -> Result<Self, ReplayError> {
        let user = seat.user();
        let Some(body) = players
            .session(&user)
            .filter(|session| session.status() == SessionStatus::InGame)
            .and_then(|session| session.entity())
            .filter(|&body| {
                players.user_of(body) == Some(&user) && !world.terminating_or_deleted(body)
            })
        else {
            // No vacancy within the playable seat limit: the seat stays without a body.
            return Ok(Self {
                seat,
                job: None,
                place: None,
            });
        };
        let transform = world
            .get::<Transform>(body)
            .ok_or_else(|| ReplayError::new("the participant body has no position"))?;
        let grid = transform
            .grid_uid()
            .ok_or_else(|| ReplayError::new("the participant body is outside the scenario grid"))?;
        let position = to_local(world, grid, transform.world_position())
            .filter(|position| position.x.is_finite() && position.y.is_finite())
            .ok_or_else(|| ReplayError::new("invalid position of the scenario participant"))?;
        let net = |entity| {
            world
                .net_entity(entity)
                .map(NetEntity::raw)
                .ok_or_else(|| ReplayError::new("no network identifier in the initial state"))
        };
        Ok(Self {
            seat,
            job: ext_station::llm_crew::job_of(world, body),
            place: Some(SeatPlace {
                body: net(body)?,
                grid: net(grid)?,
                position: [position.x, position.y],
            }),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Trace {
    Submitted {
        tick: u32,
        seat: Seat,
        id: String,
        request: ActionRequest,
        outcome: DecisionOutcome,
    },
    Terminal {
        tick: u32,
        seat: Seat,
        id: String,
        outcome: DecisionOutcome,
    },
}

impl Trace {
    fn tick(&self) -> u32 {
        match self {
            Self::Submitted { tick, .. } | Self::Terminal { tick, .. } => *tick,
        }
    }

    fn seat(&self) -> Seat {
        match self {
            Self::Submitted { seat, .. } | Self::Terminal { seat, .. } => *seat,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Watchdog {
    tick: u32,
    seat: Seat,
    reason: FailureReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum FailureReason {
    NoUsableDecision,
    ProviderUnavailable,
    QuotaExhausted,
    InvalidDecision,
    ServiceDisconnected,
}

impl From<AgentFailureReason> for FailureReason {
    fn from(reason: AgentFailureReason) -> Self {
        match reason {
            AgentFailureReason::NoUsableDecision => Self::NoUsableDecision,
            AgentFailureReason::ProviderUnavailable => Self::ProviderUnavailable,
            AgentFailureReason::QuotaExhausted => Self::QuotaExhausted,
            AgentFailureReason::InvalidDecision => Self::InvalidDecision,
            AgentFailureReason::ServiceDisconnected => Self::ServiceDisconnected,
        }
    }
}

impl From<FailureReason> for AgentFailureReason {
    fn from(reason: FailureReason) -> Self {
        match reason {
            FailureReason::NoUsableDecision => Self::NoUsableDecision,
            FailureReason::ProviderUnavailable => Self::ProviderUnavailable,
            FailureReason::QuotaExhausted => Self::QuotaExhausted,
            FailureReason::InvalidDecision => Self::InvalidDecision,
            FailureReason::ServiceDisconnected => Self::ServiceDisconnected,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RoundOutcome {
    tick: u32,
    round: u32,
    rule: String,
    rule_fallback: Option<String>,
    end_source: EndSource,
    end_reason: String,
    duration_ticks: u32,
    participants: Vec<ParticipantOutcome>,
    objectives: Vec<ObjectiveOutcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum EndSource {
    Rule,
    Policy,
    Admin,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ParticipantOutcome {
    seat: Seat,
    role: String,
    body_created: bool,
    body: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ObjectiveOutcome {
    seat: Option<Seat>,
    objective: String,
    completed: bool,
}

impl RoundOutcome {
    fn capture(world: &World, summary: &RoundSummary, tick: u32) -> Result<Self, ReplayError> {
        let mut participants = summary
            .participants
            .iter()
            .map(|participant| {
                let seat = Seat::for_user(&participant.player).ok_or_else(|| {
                    ReplayError::new("the results participant is outside the closed scenario")
                })?;
                Ok(ParticipantOutcome {
                    seat,
                    role: participant.role.clone(),
                    body_created: participant.entity.is_some(),
                    body: participant
                        .entity
                        .and_then(|entity| world.net_entity(entity))
                        .map(NetEntity::raw),
                })
            })
            .collect::<Result<Vec<_>, ReplayError>>()?;
        participants.sort_unstable();
        let mut objectives = summary
            .objectives
            .iter()
            .map(|objective| {
                let seat = objective
                    .player
                    .as_ref()
                    .map(|player| {
                        Seat::for_user(player).ok_or_else(|| {
                            ReplayError::new("the goal owner is outside the closed scenario")
                        })
                    })
                    .transpose()?;
                Ok(ObjectiveOutcome {
                    seat,
                    objective: objective.objective.clone(),
                    completed: objective.completed,
                })
            })
            .collect::<Result<Vec<_>, ReplayError>>()?;
        objectives.sort_unstable();
        Ok(Self {
            tick,
            round: summary.round,
            rule: summary.rule.clone(),
            rule_fallback: summary.rule_fallback.clone(),
            end_source: match summary.end_reason.source {
                RoundEndSource::Rule => EndSource::Rule,
                RoundEndSource::Policy => EndSource::Policy,
                RoundEndSource::Admin => EndSource::Admin,
            },
            end_reason: summary.end_reason.text.clone(),
            duration_ticks: summary.duration_ticks,
            participants,
            objectives,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReplayJournal {
    format_version: u32,
    scenario: InitialRound,
    trace: Vec<Trace>,
    /// Model failures in tick order, at most one per LLM seat.
    failures: Vec<Watchdog>,
    outcome: RoundOutcome,
}

impl ReplayJournal {
    pub(super) fn load(path: &Path) -> Result<Self, ReplayError> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_REPLAY_BYTES as u64 {
            return Err(ReplayError::new("invalid size of the round recording file"));
        }
        let mut bytes = Vec::new();
        file.take((MAX_REPLAY_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_REPLAY_BYTES {
            return Err(ReplayError::new("invalid size of the round recording file"));
        }
        let journal: Self = serde_json::from_slice(&bytes)
            .map_err(|_| ReplayError::new("invalid round recording schema"))?;
        journal.validate()?;
        Ok(journal)
    }

    pub(super) fn write_new(&self, path: &Path) -> Result<(), ReplayError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)
            .map_err(|_| ReplayError::new("the round recording cannot be serialized"))?;
        if bytes.len() >= MAX_REPLAY_BYTES {
            return Err(ReplayError::new("the round recording exceeded the limit"));
        }
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(path)?;
        output.write_all(&bytes)?;
        output.write_all(b"\n")?;
        output.sync_all()?;
        Ok(())
    }

    pub(super) fn config(&self) -> ReplayConfig {
        self.scenario.config
    }

    pub(super) fn preset(&self) -> &str {
        &self.scenario.preset
    }

    pub(super) fn layout(&self) -> SeatLayout {
        self.scenario.policies
    }

    pub(super) fn llm_jobs(&self) -> Vec<LlmJobChoice> {
        self.scenario.llm_jobs.clone()
    }

    pub(super) fn relative_scripted_timing(&self) -> bool {
        self.format_version >= 4
    }

    pub(super) fn model_decision(
        &self,
        model: Seat,
        relative_tick: u32,
    ) -> Option<(&str, &ActionRequest)> {
        let start = self
            .trace
            .partition_point(|event| event.tick() < relative_tick);
        self.trace[start..]
            .iter()
            .take_while(|event| event.tick() == relative_tick)
            .find_map(|event| match event {
                Trace::Submitted {
                    seat, id, request, ..
                } if *seat == model => Some((id.as_str(), request)),
                _ => None,
            })
    }

    pub(super) fn failure_at(&self, model: Seat, relative_tick: u32) -> Option<AgentFailureReason> {
        self.failures
            .iter()
            .find(|failure| failure.seat == model && failure.tick == relative_tick)
            .map(|failure| failure.reason.into())
    }

    pub(super) fn verify(&self, actual: &Self) -> Result<(), ReplayError> {
        self.validate()?;
        actual.validate()?;
        if self.scenario != actual.scenario {
            return Err(ReplayError::new("the initial state of the replay differs"));
        }
        for (index, (expected, actual)) in self.trace.iter().zip(&actual.trace).enumerate() {
            if expected != actual {
                return Err(ReplayError::new(format!(
                    "action record {index} differs (expected tick {}, got {})",
                    expected.tick(),
                    actual.tick()
                )));
            }
        }
        if self.trace.len() != actual.trace.len() {
            let first_missing = self.trace.len().min(actual.trace.len());
            return Err(ReplayError::new(format!(
                "action record {first_missing} is missing"
            )));
        }
        if self.failures != actual.failures {
            return Err(ReplayError::new("the model refusal in the replay differs"));
        }
        if self.outcome != actual.outcome {
            return Err(ReplayError::new("the round result in the replay differs"));
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), ReplayError> {
        if self.format_version != FORMAT_VERSION && self.format_version != 3 {
            return Err(ReplayError::new("unsupported round recording version"));
        }
        let scenario = &self.scenario;
        let mut job_seats = BTreeSet::new();
        if (self.format_version == 3 && !scenario.llm_jobs.is_empty())
            || (!scenario.llm_jobs.is_empty() && scenario.preset != "StationExpanded")
            || scenario.llm_jobs.iter().any(|choice| {
                choice.seat == 0
                    || choice.seat > scenario.policies.llm
                    || !job_seats.insert(choice.seat)
                    || !ext_station::llm_crew::valid_llm_job(&choice.job)
            })
        {
            return Err(ReplayError::new("invalid LLM job requests in journal"));
        }
        let expected_seats = scenario.policies.seats();
        let places: Vec<_> = scenario
            .seats
            .iter()
            .filter_map(|seat| seat.place.as_ref())
            .collect();
        let unique_bodies = places
            .iter()
            .map(|place| place.body)
            .collect::<BTreeSet<_>>();
        if scenario.round == 0
            || !valid_preset_id(&scenario.preset)
            || !scenario.config.is_valid()
            || !scenario.policies.is_valid()
            || !scenario
                .seats
                .iter()
                .map(|seat| seat.seat)
                .eq(expected_seats.iter().copied())
            || unique_bodies.len() != places.len()
            || places.iter().any(|place| {
                place.body == 0
                    || place.grid == 0
                    || place.position.iter().any(|value| !value.is_finite())
            })
            || scenario.seats.iter().any(|seat| {
                seat.place.is_none() && seat.job.is_some()
                    || seat.job.as_ref().is_some_and(|job| !valid_preset_id(job))
            })
        {
            return Err(ReplayError::new("invalid initial state of the recording"));
        }
        let participants: Vec<_> = self
            .outcome
            .participants
            .iter()
            .map(|participant| participant.seat)
            .collect();
        // Participants of the round are the seats that got a place.
        let mut sorted_seats: Vec<_> = scenario
            .seats
            .iter()
            .filter(|seat| seat.place.is_some())
            .map(|seat| seat.seat)
            .collect();
        sorted_seats.sort_unstable();
        let failed: BTreeSet<_> = self.failures.iter().map(|failure| failure.seat).collect();
        if self.outcome.round != scenario.round
            || self.outcome.tick != self.outcome.duration_ticks
            || participants != sorted_seats
            || !self.outcome.objectives.is_sorted()
            || failed.len() != self.failures.len()
            || !self.failures.is_sorted_by_key(|failure| failure.tick)
            || self.failures.iter().any(|failure| {
                failure.seat.policy != SeatPolicy::Llm
                    || !expected_seats.contains(&failure.seat)
                    || failure.tick > self.outcome.tick
            })
            || self.trace.len() > MAX_EVENTS
        {
            return Err(ReplayError::new("invalid result of the recording"));
        }
        let mut active = BTreeMap::new();
        let mut last_tick = 0;
        let mut model_ticks = BTreeMap::new();
        for event in &self.trace {
            let tick = event.tick();
            if tick < last_tick || tick > self.outcome.tick {
                return Err(ReplayError::new("invalid tick order in the recording"));
            }
            last_tick = tick;
            match event {
                Trace::Submitted {
                    seat,
                    id,
                    request,
                    outcome,
                    ..
                } => {
                    validate_submission(id, request)?;
                    if !expected_seats.contains(seat) {
                        return Err(ReplayError::new("a seat decision is outside the recording"));
                    }
                    if seat.policy == SeatPolicy::Llm
                        && (*outcome != DecisionOutcome::InProgress
                            || model_ticks.insert(*seat, tick) == Some(tick)
                            || self
                                .failures
                                .iter()
                                .any(|failure| failure.seat == *seat && tick >= failure.tick))
                    {
                        return Err(ReplayError::new("invalid sequence of model decisions"));
                    }
                    if active.insert((*seat, id.as_str()), *outcome).is_some() {
                        return Err(ReplayError::new("the decision is recorded twice"));
                    }
                }
                Trace::Terminal {
                    seat, id, outcome, ..
                } => {
                    if !expected_seats.contains(seat) {
                        return Err(ReplayError::new("a seat result is outside the recording"));
                    }
                    let pending = active
                        .get_mut(&(*seat, id.as_str()))
                        .filter(|pending| **pending == DecisionOutcome::InProgress);
                    let Some(pending) = pending else {
                        return Err(ReplayError::new(
                            "a decision result without a pending action",
                        ));
                    };
                    if *outcome == DecisionOutcome::InProgress {
                        return Err(ReplayError::new("the action result is not complete yet"));
                    }
                    *pending = *outcome;
                }
            }
        }
        Ok(())
    }
}

pub(super) struct ReplayRecorder {
    start_tick: Tick,
    scenario: InitialRound,
    trace: Vec<Trace>,
    failures: Vec<Watchdog>,
}

impl ReplayRecorder {
    pub(super) fn start(
        world: &World,
        config: ReplayConfig,
        preset: &str,
        layout: SeatLayout,
    ) -> Result<Self, ReplayError> {
        let phase = world
            .resource::<CurrentRoundPhase>()
            .filter(|phase| phase.phase == RoundPhase::InRound && phase.round != 0)
            .ok_or_else(|| ReplayError::new("the closed round has not started"))?;
        let players = world
            .resource::<Players>()
            .ok_or_else(|| ReplayError::new("no game sessions"))?;
        if players.sessions().any(|session| {
            session.status() == SessionStatus::InGame && Seat::for_user(session.user()).is_none()
        }) {
            return Err(ReplayError::new(
                "the active participant is outside the closed scenario",
            ));
        }
        if !config.is_valid() {
            return Err(ReplayError::new("invalid tick rate or duration"));
        }
        if !valid_preset_id(preset) || !layout.is_valid() {
            return Err(ReplayError::new("invalid preset or seat composition"));
        }
        let seats = layout
            .seats()
            .into_iter()
            .map(|seat| InitialSeat::capture(world, players, seat))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            start_tick: world.current_tick(),
            scenario: InitialRound {
                preset: preset.to_owned(),
                round: phase.round,
                config,
                llm_jobs: ext_station::llm_crew::requested_agent_jobs(world)
                    .into_iter()
                    .filter_map(|(user, job)| {
                        let seat = AgentSeat::for_user(&user)?;
                        (seat.policy == SeatPolicy::Llm).then_some(LlmJobChoice {
                            seat: seat.number,
                            job,
                        })
                    })
                    .collect(),
                policies: layout,
                seats,
            },
            trace: Vec::new(),
            failures: Vec::new(),
        })
    }

    pub(super) fn verify_initial(&self, expected: &ReplayJournal) -> Result<(), ReplayError> {
        if self.scenario != expected.scenario {
            return Err(ReplayError::new("the initial state of the replay differs"));
        }
        Ok(())
    }

    pub(super) fn relative_tick(&self, tick: Tick) -> Result<u32, ReplayError> {
        tick.0
            .checked_sub(self.start_tick.0)
            .ok_or_else(|| ReplayError::new("the recording tick precedes the round start"))
    }

    pub(super) fn record_submitted(
        &mut self,
        tick: Tick,
        seat: Seat,
        id: &str,
        request: &ActionRequest,
        outcome: DecisionOutcome,
    ) -> Result<(), ReplayError> {
        if seat.policy == SeatPolicy::Llm && outcome != DecisionOutcome::InProgress {
            return Ok(());
        }
        validate_submission(id, request)?;
        self.append(Trace::Submitted {
            tick: self.relative_tick(tick)?,
            seat,
            id: id.to_owned(),
            request: request.clone(),
            outcome,
        })
    }

    pub(super) fn record_terminal(
        &mut self,
        tick: Tick,
        seat: Seat,
        result: &DecisionUpdate,
    ) -> Result<(), ReplayError> {
        if result.outcome == DecisionOutcome::InProgress || !valid_id(&result.id) {
            return Err(ReplayError::new("invalid decision result"));
        }
        self.append(Trace::Terminal {
            tick: self.relative_tick(tick)?,
            seat,
            id: result.id.clone(),
            outcome: result.outcome,
        })
    }

    pub(super) fn record_failure(
        &mut self,
        tick: Tick,
        seat: Seat,
        reason: AgentFailureReason,
    ) -> Result<(), ReplayError> {
        if seat.policy != SeatPolicy::Llm
            || self.failures.iter().any(|failure| failure.seat == seat)
        {
            return Err(ReplayError::new("the model refusal is already recorded"));
        }
        self.failures.push(Watchdog {
            tick: self.relative_tick(tick)?,
            seat,
            reason: reason.into(),
        });
        Ok(())
    }

    pub(super) fn finish(
        self,
        world: &World,
        summary: &RoundSummary,
    ) -> Result<ReplayJournal, ReplayError> {
        // RoundFlow measures the authoritative InRound interval before a catch-up can
        // run later PostRound ticks.
        let outcome = RoundOutcome::capture(world, summary, summary.duration_ticks)?;
        // Within a tick, decisions of different seats may arrive in any order from the service;
        // the journal keeps the seat order and each seat's own order (the sort is stable).
        let mut trace = self.trace;
        trace.sort_by_key(|event| (event.tick(), event.seat()));
        let journal = ReplayJournal {
            format_version: FORMAT_VERSION,
            scenario: self.scenario,
            trace,
            failures: self.failures,
            outcome,
        };
        journal.validate()?;
        Ok(journal)
    }

    fn append(&mut self, event: Trace) -> Result<(), ReplayError> {
        if self.trace.len() >= MAX_EVENTS {
            return Err(ReplayError::new(
                "the action limit in the recording is exceeded",
            ));
        }
        if self
            .trace
            .last()
            .is_some_and(|last| event.tick() < last.tick())
        {
            return Err(ReplayError::new("invalid tick order in the recording"));
        }
        self.trace.push(event);
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_DECISION_ID_BYTES
        && id.bytes().all(|byte| byte.is_ascii_graphic())
}

fn validate_submission(id: &str, request: &ActionRequest) -> Result<(), ReplayError> {
    if !valid_id(id) {
        return Err(ReplayError::new("invalid decision identifier"));
    }
    let bytes = serde_json::to_vec(request)
        .map_err(|_| ReplayError::new("the decision cannot be serialized"))?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(ReplayError::new("the decision exceeds the recording limit"));
    }
    Ok(())
}

#[derive(Debug)]
pub(super) struct ReplayError(String);

impl ReplayError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ReplayError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ReplayError {}

impl From<std::io::Error> for ReplayError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use crucible_ecs::EntityUid;
    use crucible_loop::{ObjectiveOutcome as Goal, Participant, RoundEndReason};
    use crucible_map::{Vec2, create_grid, create_map, spawn_at};
    use crucible_players::{ConnectionId, NetUserId, PlayerManager, PlayersSystem};

    use super::*;

    const CONFIG: ReplayConfig = ReplayConfig {
        seed: 42,
        tick_rate: 30,
        round_limit_ticks: 300,
    };
    const M2: SeatLayout = SeatLayout {
        llm: 1,
        scripted: 2,
    };
    const MIXED: SeatLayout = SeatLayout {
        llm: 3,
        scripted: 4,
    };
    const PRESET: &str = "StationM2Playtest";
    static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

    fn attach(world: &mut World, grid: EntityUid, user: &NetUserId, index: u64) -> EntityUid {
        let actor = spawn_at(world, grid, Vec2::new(index as f32, 1.5)).unwrap();
        PlayerManager::begin_connect(world, user, "fixture", ConnectionId(index), Duration::ZERO);
        PlayerManager::finish_connect(world, user).unwrap();
        PlayerManager::attach(world, user, actor).unwrap();
        PlayerManager::enter_game(world, user).unwrap();
        actor
    }

    fn world(start: u32, layout: SeatLayout) -> (World, EntityUid, RoundSummary) {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        builder.add_system(PlayersSystem);
        let (mut world, _) = builder.build().unwrap();
        world.set_current_tick(Tick(start));
        world.insert_resource(CurrentRoundPhase {
            phase: RoundPhase::InRound,
            round: 1,
        });
        let (_, map) = create_map(&mut world);
        let grid = create_grid(&mut world, map, Vec2::ZERO).unwrap();
        // Sessions join in reverse order: the journal orders seats itself.
        let participants = layout
            .seats()
            .into_iter()
            .rev()
            .enumerate()
            .map(|(index, seat)| {
                let user = seat.user();
                let actor = attach(&mut world, grid, &user, (index + 1) as u64);
                Participant {
                    player: user,
                    role: if seat == AgentSeat::scripted(0) {
                        "Captain"
                    } else {
                        "Passenger"
                    }
                    .to_owned(),
                    entity: Some(actor),
                }
            })
            .collect();
        let summary = RoundSummary {
            round: 1,
            rule: "rounds".into(),
            rule_fallback: None,
            end_reason: RoundEndReason {
                source: RoundEndSource::Policy,
                text: "synthetic end".into(),
            },
            duration_ticks: 42,
            participants,
            objectives: vec![
                Goal {
                    player: Some(AgentSeat::llm(1).user()),
                    objective: "return".into(),
                    completed: false,
                    private_role_name: None,
                    description: None,
                },
                Goal {
                    player: None,
                    objective: "evacuate".into(),
                    completed: true,
                    private_role_name: None,
                    description: None,
                },
            ],
        };
        (world, grid, summary)
    }

    fn wait() -> ActionRequest {
        ActionRequest {
            name: "core.wait".into(),
            arguments: BTreeMap::from([("ticks".to_owned(), serde_json::json!(3))]),
        }
    }

    fn completed(id: &str) -> DecisionUpdate {
        DecisionUpdate {
            id: id.to_owned(),
            outcome: DecisionOutcome::Completed,
        }
    }

    fn sample(start: u32, catch_up: u32) -> ReplayJournal {
        let (mut world, _, summary) = world(start, M2);
        let mut recorder = ReplayRecorder::start(&world, CONFIG, PRESET, M2).unwrap();
        let script = AgentSeat::scripted(0);
        let model = AgentSeat::llm(1);
        recorder
            .record_submitted(
                Tick(start),
                script,
                "script-1",
                &wait(),
                DecisionOutcome::InProgress,
            )
            .unwrap();
        recorder
            .record_terminal(Tick(start + 3), script, &completed("script-1"))
            .unwrap();
        recorder
            .record_submitted(
                Tick(start + 3),
                model,
                "1-1-1",
                &wait(),
                DecisionOutcome::InProgress,
            )
            .unwrap();
        recorder
            .record_submitted(
                Tick(start + 4),
                model,
                "rejected",
                &wait(),
                DecisionOutcome::Rejected(crucible_agent_gateway::DecisionRejection::Busy),
            )
            .unwrap();
        recorder
            .record_terminal(Tick(start + 6), model, &completed("1-1-1"))
            .unwrap();
        recorder
            .record_failure(Tick(start + 13), model, AgentFailureReason::QuotaExhausted)
            .unwrap();
        world.set_current_tick(Tick(start + summary.duration_ticks + catch_up));
        recorder.finish(&world, &summary).unwrap()
    }

    #[test]
    fn verifies_relative_trace_authoritative_end_and_ordered_synthetic_seats() {
        let recorded = sample(100, 0);
        let replayed = sample(400, 3);
        let model = AgentSeat::llm(1);
        assert_eq!(recorded.config(), CONFIG);
        assert_eq!(recorded.preset(), PRESET);
        assert_eq!(recorded.layout(), M2);
        assert_eq!(recorded.outcome.tick, 42);
        assert_eq!(recorded.model_decision(model, 3), Some(("1-1-1", &wait())));
        assert!(recorded.model_decision(model, 0).is_none());
        assert!(recorded.model_decision(model, 4).is_none());
        assert!(recorded.model_decision(AgentSeat::llm(2), 3).is_none());
        assert_eq!(
            recorded.failure_at(model, 13),
            Some(AgentFailureReason::QuotaExhausted)
        );
        assert!(recorded.failure_at(model, 12).is_none());
        let captain = recorded
            .outcome
            .participants
            .iter()
            .find(|participant| participant.seat == AgentSeat::scripted(0))
            .unwrap();
        assert_eq!(captain.role, "Captain");
        assert_eq!(recorded.outcome.objectives[0].seat, None);
        recorded.verify(&replayed).unwrap();
        let (world, _, _) = world(900, M2);
        let recorder = ReplayRecorder::start(&world, CONFIG, PRESET, M2).unwrap();
        recorder.verify_initial(&recorded).unwrap();
        assert_eq!(recorder.relative_tick(Tick(904)).unwrap(), 4);
        assert!(recorder.relative_tick(Tick(899)).is_err());
        // Another preset of the same seats is a different initial state.
        let other = ReplayRecorder::start(&world, CONFIG, "StationClassic", M2).unwrap();
        assert!(other.verify_initial(&recorded).is_err());

        let mut different = replayed;
        if let Trace::Submitted { request, .. } = &mut different.trace[0] {
            request
                .arguments
                .insert("ticks".to_owned(), serde_json::json!(4));
        }
        assert!(
            recorded
                .verify(&different)
                .unwrap_err()
                .to_string()
                .contains("0")
        );
    }

    /// Offline part of "A mixed round with several LLM agents": three LLM seats and four
    /// scripted seats, every seat's decisions and a per-seat failure survive the journal.
    #[test]
    fn mixed_round_keeps_every_seat_preset_and_policy_counts() {
        let record = |start: u32| {
            let (mut world, _, summary) = world(start, MIXED);
            let mut recorder =
                ReplayRecorder::start(&world, CONFIG, "StationClassic", MIXED).unwrap();
            for (offset, seat) in MIXED.seats().into_iter().enumerate() {
                let tick = Tick(start + offset as u32);
                let id = format!("{seat}-1");
                recorder
                    .record_submitted(tick, seat, &id, &wait(), DecisionOutcome::InProgress)
                    .unwrap();
            }
            for seat in MIXED.seats() {
                recorder
                    .record_terminal(Tick(start + 10), seat, &completed(&format!("{seat}-1")))
                    .unwrap();
            }
            recorder
                .record_failure(
                    Tick(start + 20),
                    AgentSeat::llm(3),
                    AgentFailureReason::ProviderUnavailable,
                )
                .unwrap();
            assert!(
                recorder
                    .record_failure(
                        Tick(start + 21),
                        AgentSeat::llm(3),
                        AgentFailureReason::ProviderUnavailable
                    )
                    .is_err()
            );
            assert!(
                recorder
                    .record_failure(
                        Tick(start + 21),
                        AgentSeat::scripted(0),
                        AgentFailureReason::ProviderUnavailable
                    )
                    .is_err()
            );
            world.set_current_tick(Tick(start + summary.duration_ticks));
            recorder.finish(&world, &summary).unwrap()
        };
        let recorded = record(100);
        assert_eq!(recorded.preset(), "StationClassic");
        assert_eq!(recorded.layout(), MIXED);
        assert_eq!(recorded.scenario.seats.len(), 7);
        for (offset, seat) in MIXED.seats().into_iter().enumerate() {
            if seat.policy == SeatPolicy::Llm {
                let id = format!("{seat}-1");
                assert_eq!(
                    recorded.model_decision(seat, offset as u32),
                    Some((id.as_str(), &wait()))
                );
            }
        }
        assert_eq!(
            recorded.failure_at(AgentSeat::llm(3), 20),
            Some(AgentFailureReason::ProviderUnavailable)
        );
        assert!(recorded.failure_at(AgentSeat::llm(1), 20).is_none());
        let text = serde_json::to_string(&recorded).unwrap();
        assert!(text.contains(r#""policies":{"llm":3,"scripted":4}"#));
        assert!(text.contains(r#""preset":"StationClassic""#));
        recorded.verify(&record(500)).unwrap();

        // A journal whose seats disagree with its policy counts is refused.
        let mut damaged = recorded.clone();
        damaged.scenario.policies.scripted = 3;
        assert!(damaged.validate().is_err());
        let mut damaged = recorded;
        damaged.scenario.preset = "../StationClassic".into();
        assert!(damaged.validate().is_err());
    }

    #[test]
    fn rejects_human_participation_and_unbound_terminal() {
        let (mut world, grid, summary) = world(100, M2);
        let mut recorder = ReplayRecorder::start(&world, CONFIG, PRESET, M2).unwrap();
        recorder
            .record_terminal(
                Tick(101),
                AgentSeat::scripted(1),
                &completed("never-submitted"),
            )
            .unwrap();
        assert!(recorder.finish(&world, &summary).is_err());
        let human = NetUserId::new("fixture-human");
        attach(&mut world, grid, &human, 5);
        assert!(ReplayRecorder::start(&world, CONFIG, PRESET, M2).is_err());
    }

    /// A six-minute round with sixteen seats (llm-crew 3.1): thirteen scripted seats act every
    /// twelve ticks, well over the former limit of 8192 actions, and the journal is written and
    /// loaded back.
    #[test]
    fn sixteen_seat_round_of_six_minutes_fits_the_journal() {
        const CREW: SeatLayout = SeatLayout {
            llm: 3,
            scripted: 13,
        };
        const TICKS: u32 = 6 * 60 * 30;
        let start = 100;
        let (mut world, _, mut summary) = world(start, CREW);
        summary.duration_ticks = TICKS;
        let config = ReplayConfig {
            round_limit_ticks: TICKS,
            ..CONFIG
        };
        let mut recorder = ReplayRecorder::start(&world, config, "StationExpanded", CREW).unwrap();
        for (step, tick) in (0..TICKS).step_by(12).enumerate() {
            for ordinal in 0..CREW.scripted {
                let seat = AgentSeat::scripted(ordinal);
                let id = format!("script-{}", step + 1);
                let at = Tick(start + tick);
                recorder
                    .record_submitted(at, seat, &id, &wait(), DecisionOutcome::InProgress)
                    .unwrap();
                recorder.record_terminal(at, seat, &completed(&id)).unwrap();
            }
        }
        world.set_current_tick(Tick(start + TICKS));
        let recorded = recorder.finish(&world, &summary).unwrap();
        assert_eq!(recorded.trace.len(), 23_400);
        let output = TestOutput::new();
        recorded.write_new(&output.0).unwrap();
        recorded
            .verify(&ReplayJournal::load(&output.0).unwrap())
            .unwrap();
    }

    struct TestOutput(std::path::PathBuf);

    impl TestOutput {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!(
                "crucible-agent-replay-{}-{}",
                std::process::id(),
                NEXT_FILE.fetch_add(1, Ordering::Relaxed),
            )))
        }
    }

    impl Drop for TestOutput {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn legacy_journal_and_explicit_job_versions_are_validated() {
        let mut journal = sample(100, 0);
        journal.format_version = 3;
        assert!(!journal.relative_scripted_timing());
        assert!(journal.validate().is_ok());
        let old = serde_json::to_string(&journal).unwrap();
        assert!(!old.contains("llm_jobs"));
        assert!(
            serde_json::from_str::<ReplayJournal>(&old)
                .unwrap()
                .validate()
                .is_ok()
        );
        journal.scenario.preset = "StationExpanded".into();
        journal.scenario.llm_jobs = vec![LlmJobChoice {
            seat: 1,
            job: "CargoTechnician".into(),
        }];
        assert!(
            journal.validate().is_err(),
            "legacy version must not carry job requests"
        );
        journal.format_version = FORMAT_VERSION;
        assert!(journal.relative_scripted_timing());
        assert!(journal.validate().is_ok());
        journal.scenario.llm_jobs.push(LlmJobChoice {
            seat: 1,
            job: "Janitor".into(),
        });
        assert!(
            journal.validate().is_err(),
            "duplicate seat requests must fail"
        );
    }

    #[test]
    fn saves_private_once_and_rejects_unknown_version_or_size() {
        let recorded = sample(100, 0);
        let output = TestOutput::new();
        recorded.write_new(&output.0).unwrap();
        let bytes = std::fs::read(&output.0).unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("StationM2Playtest"));
        for seat in M2.seats() {
            assert!(!text.contains(seat.user().as_str()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&output.0).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let loaded = ReplayJournal::load(&output.0).unwrap();
        recorded.verify(&loaded).unwrap();
        assert!(recorded.write_new(&output.0).is_err());
        assert_eq!(std::fs::read(&output.0).unwrap(), bytes);

        let damaged = TestOutput::new();
        let mut invalid = recorded;
        invalid.format_version += 1;
        std::fs::write(&damaged.0, serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(ReplayJournal::load(&damaged.0).is_err());
        invalid.format_version = FORMAT_VERSION;
        invalid.scenario.config.tick_rate = MAX_TICK_RATE + 1;
        std::fs::write(&damaged.0, serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(ReplayJournal::load(&damaged.0).is_err());
        let file = OpenOptions::new().write(true).open(&damaged.0).unwrap();
        file.set_len((MAX_REPLAY_BYTES + 1) as u64).unwrap();
        assert!(ReplayJournal::load(&damaged.0).is_err());
    }
}
