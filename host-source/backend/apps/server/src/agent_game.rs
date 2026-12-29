//! The server side of the LLM channel and per-tick input of scenario participants.
//!
//! Agent seats come from the round admission ([`AgentPermit`]): each LLM seat has its own controller,
//! binding, refusal watchdog, offer and response journal. The service receives the offers of all seats
//! over one local channel and, before the start, reports how many LLM seats its quota will sustain.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crucible_agent_gateway::controller::{
    ActionController, ActionRules, DecisionInterruption, DecisionOutcome, DecisionRejection,
    DecisionUpdate,
};
use crucible_agent_gateway::local_bridge::{BridgePeer, LocalBridge};
use crucible_agent_gateway::observation::{Observation, ObservationSnapshot, capture_observation};
use crucible_agent_gateway::policy::ScriptedPolicy;
use crucible_agent_gateway::registry::{
    ActionArguments, ActionDefinition, ActionField, ActionPlan, ActionRegistry, ActionReject,
    ActionRequest, ExtensionActions, FieldKind, MoveTarget,
};
use crucible_agent_gateway::service_protocol::{
    ActionDefinitionDto, ClientMessage, GoalDto, GoalState, HandbookEntryDto, Lease, MAX_LLM_SEATS,
    MapDto, ObservationDto, ProvenPlansMode, ServerMessage, ServiceFailure, SuccessEvidence,
};
use crucible_comms::{
    AnnouncementScope, CommsEvent, MessageAuthor, MessageKind, SpeechMode, drain_events_for,
    drain_events_for_filtered,
};
use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundFlow, RoundPhase, SimTime};
use crucible_players::NetUserId;
use crucible_replication::{InputPayload, OutgoingUpdates, PlayerUpdate, ReplicationState};
use crucible_robust_state::{AgentOoc, AgentOocQueue};
use ext_station::llm_crew::LlmCrewCatalogue;
use ext_station::{MechanicInput, PanelRestoreStatus, panel_restore_status};

use crate::agent_metrics::ModelObservationCounts;
use crate::agent_replay::{ReplayConfig, ReplayJournal, ReplayRecorder};
use crate::agent_round::AgentPermit;
use crate::agent_seats::{AgentSeat, SeatLayout, SeatPolicy};
use crate::agent_watchdog::{
    AgentBinding, AgentDeathOutcome, AgentFailure, AgentFailureReason, AgentWatchdog,
    apply_failure_death,
};

#[path = "agent_offer_projection.rs"]
mod offer_projection;
use offer_projection::{
    EventWatermark, OfferEvents, OfferProjector, ProjectedOffer, ProjectionResult,
    ProjectionSource, ProjectionStamp,
};

const RESPONSE_WINDOW: Duration = Duration::from_secs(15);
/// A seat's first offer comes 1 s after the start, then at most once per 11 s
/// (profile M2: 1, 12 and 23 s). An interval from the service plan only stretches this step.
const FIRST_OFFER_SECONDS: u32 = 1;
const OFFER_INTERVAL_SECONDS: u32 = 11;
const MESSAGES_PER_TICK: usize = 8;
const OOC_ACTION: &str = "core.ooc";
/// The decision interval that the service can confirm (net/agent/llm-service).
const MIN_PLAN_INTERVAL_MS: u64 = 10_000;
const MAX_PLAN_INTERVAL_MS: u64 = 50_000;
/// The seat's offer number takes the low 24 bits of the offer identifier.
const OFFER_COUNT_BITS: u32 = 24;

/// Extension action forms that the server passes to the gateway. The gateway enables only the set
/// of the active extension: `station.*`.
const EXTENSION_ACTIONS: &[&ExtensionActions] = &[&crate::station_agents::STATION_ACTIONS];

/// Outcomes of the seat's last decisions in the offer.
const OFFER_OUTCOMES: usize = 4;
/// Mode `stall`: this many consecutive decision refusals of a seat mean it is stuck.
const STALL_FAILURES: u32 = 2;
/// Mode `stall`: an open goal with no work started on it for longer than this means it is stuck.
const STALL_GOAL_SECONDS: u32 = 150;

/// When the server appends the next-step hint to the persona duties
/// (`--llm-hint`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HintMode {
    /// Never: the seat plans from the reference, goals and the map.
    Off,
    /// Only for a stuck seat: [`STALL_FAILURES`] consecutive refusals or an open goal for longer than
    /// [`STALL_GOAL_SECONDS`] without started work.
    #[default]
    Stall,
    /// In every offer while a hint exists (the panel repair behavior).
    Always,
}

impl HintMode {
    pub(super) fn code(self) -> &'static str {
        match self {
            HintMode::Off => "off",
            HintMode::Stall => "stall",
            HintMode::Always => "always",
        }
    }
}

impl std::str::FromStr for HintMode {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, ()> {
        match value {
            "off" => Ok(HintMode::Off),
            "stall" => Ok(HintMode::Stall),
            "always" => Ok(HintMode::Always),
            _ => Err(()),
        }
    }
}

/// Gateway parameters of the server.
pub(super) struct AgentGameSettings {
    /// Mode of the next-step hint.
    pub(super) hint: HintMode,
    pub(super) allow_ooc: bool,
    /// The active extension: its action namespace is included in the registry.
    pub(super) extension: String,
    /// Station personas and reply catalogs: LLM seats speak only with catalog replies.
    pub(super) catalogue: Option<Arc<LlmCrewCatalogue>>,
    pub(super) preset: String,
    /// LLM seats requested by the configuration (the service gets at most three).
    pub(super) requested_llm: u8,
    /// Expected round duration for the service seat plan.
    pub(super) round_seconds: u32,
    /// Offers to one seat per round; `None` means no limit.
    pub(super) offers_per_seat: Option<u32>,
    pub(super) seed: u64,
}

/// The seat plan confirmed by the service from the remainder of the daily quota.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ConfirmedSeatPlan {
    pub(super) seats: u8,
    pub(super) interval: Duration,
}

struct Outstanding {
    lease: Lease,
    observation: ObservationDto,
    /// The next-step hint for persona duties, by world state at offer
    /// creation ([`crate::station_agents::repair_hint`]) and mode [`HintMode`].
    next_step: Option<String>,
    /// Profession goals, the map and the outcomes of the last decisions at offer creation.
    goals: Vec<GoalDto>,
    map: Option<Box<MapDto>>,
    outcomes: Vec<DecisionUpdate>,
    events: EventWatermark,
    started: Instant,
    sent_to: Option<BridgePeer>,
}

impl Outstanding {
    fn is_expired(&self, now: Instant) -> bool {
        now.duration_since(self.started) >= RESPONSE_WINDOW
    }
}

struct PendingProjection {
    stamp: ProjectionStamp,
    events: EventWatermark,
}

struct Scripted {
    seat: AgentSeat,
    user: NetUserId,
    policy: ScriptedPolicy,
    controller: ActionController,
    decisions: u32,
    busy: bool,
    movement_started: Option<[f32; 2]>,
}

impl Scripted {
    fn new(seat: AgentSeat, seed: u64, start: Tick) -> Self {
        let user = seat.user();
        Self {
            controller: ActionController::new(user.clone()),
            seat,
            user,
            policy: ScriptedPolicy::new_at(seed, usize::from(seat.number), start),
            decisions: 0,
            busy: false,
            movement_started: None,
        }
    }

    fn tick(
        &mut self,
        world: &mut World,
        registry: &ActionRegistry,
        mut recorder: Option<&mut ReplayRecorder>,
    ) -> Result<(), String> {
        let tick = world.current_tick();
        // A step without movement and goals, and a policy before its tick, do not read the observation.
        let needed = self.controller.needs_observation() || self.policy.is_due(tick);
        let mut view = read_observation(world, &self.user, self.seat.policy, needed);
        let outcome = if let Some(view) = view.as_mut() {
            self.controller.advance_observation(world, view)
        } else {
            self.controller.advance(world, None)
        };
        if let Some(update) = outcome {
            if let Some(recorder) = recorder.as_deref_mut() {
                recorder
                    .record_terminal(tick, self.seat, &update)
                    .map_err(|error| error.to_string())?;
            }
            self.busy = update.outcome == DecisionOutcome::InProgress;
            if let Some([x, y]) = self.movement_started.take()
                && update.outcome == DecisionOutcome::Completed
                && let Some([after_x, after_y]) = view.as_ref().and_then(Observation::self_position)
                && (x - after_x).hypot(y - after_y) > 0.1
            {
                tracing::info!(
                    tick = world.current_tick().0,
                    user = %self.user,
                    "agent scripted movement observed",
                );
            }
        }
        if let Some(view) = view.as_ref()
            && !self.busy
            && let Some(action) = self.policy.choose(view)
        {
            self.decisions += 1;
            let id = format!("script-{}", self.decisions);
            let result = self.controller.submit(world, view, registry, &id, &action);
            if let Some(recorder) = recorder {
                recorder
                    .record_submitted(tick, self.seat, &id, &action, result)
                    .map_err(|error| error.to_string())?;
            }
            self.busy = result == DecisionOutcome::InProgress;
            if self.busy && action.name == "core.move_to" {
                self.movement_started = view.self_position();
            }
        }
        Ok(())
    }
}

/// One LLM seat: the assignment, the refusal deadline, the current offer and the response journal.
struct ModelSeat {
    seat: AgentSeat,
    user: NetUserId,
    controller: ActionController,
    binding: Option<AgentBinding>,
    watchdog: Option<AgentWatchdog>,
    pending: Option<PendingProjection>,
    events: OfferEvents,
    outstanding: Option<Outstanding>,
    /// Saved results by offer identifier: a repeated decision returns them.
    receipts: BTreeMap<u64, (String, DecisionOutcome)>,
    offers: u32,
    last_offer_tick: Option<u32>,
    /// The observation of the current tick.
    view: Option<Observation>,
    /// Consecutive decision refusals of a seat: rejected by the server, interrupted, and unusable at the service.
    failures_in_row: u32,
    /// The tick from which an open goal (by key) waits for work on it to start.
    goal_clocks: BTreeMap<String, u32>,
    restores: RestoreEvidence,
}

#[derive(Clone)]
struct RestoreDecision {
    id: String,
    goal: String,
    target: EntityUid,
    map_version: String,
}

impl RestoreDecision {
    fn from_offer(world: &World, offer: &Outstanding, plan: &ActionPlan) -> Option<Self> {
        let ActionPlan::Input(InputPayload::Command(command)) = plan else {
            return None;
        };
        let target = command.target?;
        let goal = offer.goals.iter().find(|goal| {
            goal.state == GoalState::Open
                && goal.id.starts_with("restore-panel:")
                && goal.target == Some(target.raw())
        })?;
        Some(Self {
            id: offer.lease.decision_id.clone(),
            goal: goal.id.clone(),
            target: world.entity_by_net(target)?,
            map_version: offer.map.as_ref()?.version.clone(),
        })
    }
}

struct RestoreAttempt {
    decision: RestoreDecision,
    input: MechanicInput,
    input_tick: u32,
}

#[derive(Default)]
struct RestoreEvidence {
    submitted: Option<RestoreDecision>,
    attempts: Vec<RestoreAttempt>,
    ready: BTreeMap<String, RestoreDecision>,
    /// Models are created per round. A new attachment does not reset delivered goals.
    sent: BTreeSet<String>,
}

impl RestoreEvidence {
    fn clear_assignment(&mut self) {
        self.submitted = None;
        self.attempts.clear();
        self.ready.clear();
    }

    fn advanced(
        &mut self,
        world: &World,
        binding: &AgentBinding,
        update: &DecisionUpdate,
        direct_input: Option<u32>,
    ) {
        if self
            .submitted
            .as_ref()
            .is_none_or(|item| item.id != update.id)
        {
            return;
        }
        let decision = self.submitted.take().expect("decision checked");
        if let Some(sequence) = direct_input {
            self.attempts.push(RestoreAttempt {
                decision,
                input: MechanicInput {
                    connection: binding.connection,
                    generation: binding.generation,
                    round: binding.round,
                    sequence,
                },
                input_tick: world.current_tick().0.saturating_add(1),
            });
        }
    }

    fn observe(&mut self, world: &World, binding: &AgentBinding) {
        self.attempts.retain(|attempt| {
            let RestoreAttempt {
                decision,
                input,
                input_tick,
            } = attempt;
            match panel_restore_status(world, binding.actor, decision.target, *input) {
                Some(PanelRestoreStatus::Working) => true,
                Some(PanelRestoreStatus::Committed) => {
                    if !self.sent.contains(&decision.goal) {
                        self.ready
                            .entry(decision.goal.clone())
                            .or_insert_with(|| decision.clone());
                    }
                    false
                }
                // The controller queued input for the next tick, before the game drained it.
                None => world.current_tick().0 <= *input_tick,
            }
        });
    }

    fn send(&mut self, peer: BridgePeer, bridge: &LocalBridge, seat: u8, round: u32) {
        self.ready.retain(|goal, decision| {
            let message = ServerMessage::Success {
                seat,
                round,
                goal: goal.clone(),
                evidence: SuccessEvidence::MechanicCompleted,
                decision_id: decision.id.clone(),
                map_version: decision.map_version.clone(),
            };
            if bridge.try_send(peer, message).is_ok() {
                self.sent.insert(goal.clone());
                false
            } else {
                true
            }
        });
    }
}

/// The seat goal clocks: work on a goal resets them, and a vanished goal is forgotten.
fn note_goals(clocks: &mut BTreeMap<String, u32>, goals: &[GoalDto], tick: u32) {
    clocks.retain(|key, _| goals.iter().any(|goal| &goal.id == key));
    for goal in goals {
        if goal.state == GoalState::Working {
            clocks.insert(goal.id.clone(), tick);
        } else {
            clocks.entry(goal.id.clone()).or_insert(tick);
        }
    }
}

/// The reason a seat is stuck for mode [`HintMode::Stall`], or `None`: at least
/// [`STALL_FAILURES`] consecutive refusals or an open goal that has waited for work to start for at least
/// [`STALL_GOAL_SECONDS`].
fn stall_reason(
    failures_in_row: u32,
    clocks: &BTreeMap<String, u32>,
    goals: &[GoalDto],
    tick: u32,
    tick_rate: u32,
) -> Option<&'static str> {
    if failures_in_row >= STALL_FAILURES {
        return Some("rejections");
    }
    let limit = STALL_GOAL_SECONDS.saturating_mul(tick_rate);
    goals
        .iter()
        .any(|goal| {
            goal.state == GoalState::Open
                && clocks
                    .get(&goal.id)
                    .is_some_and(|since| tick.saturating_sub(*since) >= limit)
        })
        .then_some("goal_time")
}

fn model_controller(user: &NetUserId, rules: Option<&Arc<dyn ActionRules>>) -> ActionController {
    match rules {
        Some(rules) => ActionController::with_rules(user.clone(), Arc::clone(rules)),
        None => ActionController::new(user.clone()),
    }
}

impl ModelSeat {
    fn new(seat: AgentSeat, rules: Option<&Arc<dyn ActionRules>>) -> Self {
        let user = seat.user();
        Self {
            controller: model_controller(&user, rules),
            seat,
            user,
            binding: None,
            watchdog: None,
            pending: None,
            events: OfferEvents::default(),
            outstanding: None,
            receipts: BTreeMap::new(),
            offers: 0,
            last_offer_tick: None,
            view: None,
            failures_in_row: 0,
            goal_clocks: BTreeMap::new(),
            restores: RestoreEvidence::default(),
        }
    }

    fn matches_offer(&self, offer_id: u64, decision_id: &str) -> bool {
        self.outstanding.as_ref().is_some_and(|offer| {
            offer.lease.offer_id == offer_id
                && offer.lease.decision_id == decision_id
                && offer.sent_to.is_some()
        })
    }

    /// Accounts for the outcome of a seat decision for the stall rule: an accepted decision resets
    /// the refusal count, while a refusal (other than `busy`) and an interruption increase it.
    fn note_outcome(&mut self, outcome: DecisionOutcome) {
        match outcome {
            DecisionOutcome::InProgress | DecisionOutcome::Dispatched => self.failures_in_row = 0,
            // A goal interrupted by a new seat decision is the model's choice, not a refusal.
            DecisionOutcome::Completed
            | DecisionOutcome::Rejected(DecisionRejection::Busy)
            | DecisionOutcome::Interrupted(DecisionInterruption::Replaced) => {}
            DecisionOutcome::Rejected(_) | DecisionOutcome::Interrupted(_) => {
                self.failures_in_row = self.failures_in_row.saturating_add(1);
            }
        }
    }

    /// The current outcomes of the last decisions of a seat, from old to new.
    fn recent_outcomes(&self) -> Vec<DecisionUpdate> {
        let skip = self.receipts.len().saturating_sub(OFFER_OUTCOMES);
        self.receipts
            .values()
            .skip(skip)
            .map(|(id, outcome)| DecisionUpdate {
                id: id.clone(),
                outcome: *outcome,
            })
            .collect()
    }

    fn open_offer(
        &mut self,
        world: &mut World,
        settings: &AgentGameSettings,
        projected: ProjectedOffer,
        events: EventWatermark,
        now: Instant,
    ) {
        let ProjectedOffer { stamp, view, dto } = projected;
        let tick = world.current_tick().0;
        let tick_rate = world.resource::<SimTime>().map_or(30, SimTime::tick_rate);
        let station = settings.catalogue.is_some();
        let round = stamp.binding.round;
        let seat = self.seat.number;
        if events.overflowed() {
            tracing::warn!(
                tick,
                round,
                seat,
                "agent offer addressed event buffer overflow"
            );
        }
        self.offers += 1;
        self.last_offer_tick = Some(tick);
        let offer_id = (u64::from(round) << 32)
            | (u64::from(seat) << OFFER_COUNT_BITS)
            | u64::from(self.offers);
        // Goals, the map and the hint supplement the snapshot after the binding is rechecked.
        let goals = settings
            .catalogue
            .as_deref()
            .map(|catalogue| crate::station_agents::goals(world, catalogue, &view))
            .unwrap_or_default();
        note_goals(&mut self.goal_clocks, &goals, tick);
        let reason = match settings.hint {
            HintMode::Off => None,
            HintMode::Always => Some("always"),
            HintMode::Stall => stall_reason(
                self.failures_in_row,
                &self.goal_clocks,
                &goals,
                tick,
                tick_rate,
            ),
        };
        let next_step = reason
            .filter(|_| station)
            .and_then(|_| crate::station_agents::repair_hint(world, &view));
        if let (Some(reason), Some(_)) = (reason, next_step.as_ref())
            && settings.hint == HintMode::Stall
        {
            tracing::info!(
                tick,
                seat = %self.seat,
                reason,
                failures = self.failures_in_row,
                "agent next step hint offered"
            );
        }
        let map = station
            .then(|| crate::station_agents::plan_map(world))
            .flatten()
            .map(Box::new);
        self.outstanding = Some(Outstanding {
            lease: Lease {
                seat,
                offer_id,
                decision_id: format!("{round}-{seat}-{}", self.offers),
                round,
                generation: stamp.binding.generation,
                actor: dto.actor,
                observed_tick: stamp.tick.0,
                expires_in_ms: RESPONSE_WINDOW.as_millis() as u64,
            },
            observation: dto,
            next_step,
            goals,
            map,
            outcomes: self.recent_outcomes(),
            events,
            started: now,
            sent_to: None,
        });
    }
}

pub(super) struct Recording {
    pub(super) config: ReplayConfig,
    pub(super) output: Option<PathBuf>,
    pub(super) expected: Option<ReplayJournal>,
    recorder: Option<ReplayRecorder>,
    finished: bool,
}

impl Recording {
    pub(super) fn new(
        config: ReplayConfig,
        output: Option<PathBuf>,
        expected: Option<ReplayJournal>,
    ) -> Self {
        Self {
            config,
            output,
            expected,
            recorder: None,
            finished: false,
        }
    }
}

fn proven_plans_mode(recording: Option<&Recording>) -> ProvenPlansMode {
    if recording.is_some() {
        ProvenPlansMode::Off
    } else {
        ProvenPlansMode::Allowed
    }
}

fn server_build() -> Result<String, String> {
    // The binary is immutable for this process. Fingerprint it once, outside the game tick.
    static BUILD: OnceLock<Result<String, String>> = OnceLock::new();
    BUILD
        .get_or_init(|| {
            let path =
                std::env::current_exe().map_err(|error| format!("server build path: {error}"))?;
            let hash = crate::launcher::sha256_hex(&path).map_err(|error| {
                format!("SHA-256 of the server build {}: {error}", path.display())
            })?;
            Ok(format!(
                "{}@{}",
                crucible_ext::CORE_VERSION,
                hash[..12].to_ascii_lowercase(),
            ))
        })
        .clone()
}

pub(super) struct AgentGame {
    bridge: Option<LocalBridge>,
    projector: Option<OfferProjector>,
    registry: ActionRegistry,
    /// Action rules of the LLM seats of the active extension.
    rules: Option<Arc<dyn ActionRules>>,
    advertised: Vec<ActionDefinitionDto>,
    /// The reference of declared actions, the same in all offers.
    handbook: Vec<HandbookEntryDto>,
    settings: AgentGameSettings,
    round: Option<(u32, u32)>,
    scripts: Vec<Scripted>,
    models: Vec<ModelSeat>,
    peer: Option<BridgePeer>,
    seat_request_sent: Option<BridgePeer>,
    seat_plan: Option<ConfirmedSeatPlan>,
    recording: Option<Recording>,
    failure: Option<String>,
    metrics: Option<crate::agent_metrics::AgentTickMetrics>,
    /// Shift of the gateway wall clock (refusal watchdog, lease deadlines). In production it is zero; checks
    /// shift it to live through the minutes of a field round without waiting.
    clock_offset: Duration,
}

impl AgentGame {
    pub(super) fn open(
        bridge: Option<(SocketAddr, &Path)>,
        settings: AgentGameSettings,
        recording: Option<Recording>,
    ) -> Result<Self, String> {
        let mut registry = ActionRegistry::for_extension(&settings.extension, EXTENSION_ACTIONS)
            .map_err(|error| format!("extension actions: {error:?}"))?;
        if settings.allow_ooc {
            registry.register(
                ActionDefinition {
                    name: OOC_ACTION,
                    fields: &[ActionField {
                        name: "text",
                        kind: FieldKind::Text,
                        required: true,
                    }],
                },
                validate_ooc,
            );
        }
        let bridge = bridge
            .map(|(address, token_file)| {
                let build = server_build()?;
                LocalBridge::listen(address, token_file, build)
                    .map_err(|error| format!("starting the local gateway: {error}"))
            })
            .transpose()?;
        if let Some(bridge) = &bridge {
            tracing::info!(address = %bridge.local_addr(), "agent bridge ready");
        }
        let projector = bridge
            .as_ref()
            .map(|_| OfferProjector::start())
            .transpose()
            .map_err(|error| format!("starting the offer projection: {error}"))?;
        let advertised = ActionDefinitionDto::from_registry(&registry);
        // The action reference names only declared actions: otherwise the launch is stopped.
        let handbook = match settings.catalogue.as_deref() {
            Some(catalogue) => {
                if let Some(error) =
                    crate::station_agents::unknown_handbook_action(catalogue, &advertised)
                {
                    return Err(format!("action reference: {error}"));
                }
                crate::station_agents::handbook(catalogue, &advertised)
            }
            None => Vec::new(),
        };
        tracing::info!(
            hint = settings.hint.code(),
            handbook = handbook.len(),
            "agent next step hint mode"
        );
        let rules = settings.catalogue.as_ref().map(|catalogue| {
            Arc::new(crate::station_agents::StationRules::new(Arc::clone(
                catalogue,
            ))) as Arc<dyn ActionRules>
        });
        Ok(Self {
            bridge,
            projector,
            registry,
            rules,
            advertised,
            handbook,
            settings,
            round: None,
            scripts: Vec::new(),
            models: Vec::new(),
            peer: None,
            seat_request_sent: None,
            seat_plan: None,
            recording,
            failure: None,
            metrics: None,
            clock_offset: Duration::ZERO,
        })
    }

    /// The number of LLM seats confirmed by the service, if the plan has already been received.
    pub(super) fn confirmed_llm_seats(&self) -> Option<u8> {
        if self.bridge.is_some() && self.projector.is_none() {
            return Some(0);
        }
        self.seat_plan.map(|plan| plan.seats)
    }

    pub(super) fn set_metrics(&mut self, metrics: Option<crate::agent_metrics::AgentTickMetrics>) {
        self.metrics = metrics;
    }

    pub(super) fn tick(&mut self, world: &mut World) {
        let started = self.metrics.as_ref().map(|_| Instant::now());
        let mut observations = started.map(|_| ModelObservationCounts::default());
        if self.failure.is_none()
            && let Err(error) = self.run_tick(world, observations.as_mut())
        {
            self.failure = Some(error);
        }
        if let (Some(metrics), Some(started), Some(observations)) =
            (&self.metrics, started, observations)
        {
            metrics.observe_gateway(world.current_tick(), started.elapsed(), observations);
        }
    }

    fn run_tick(
        &mut self,
        world: &mut World,
        mut observations: Option<&mut ModelObservationCounts>,
    ) -> Result<(), String> {
        self.poll_service_link();
        let now = Instant::now() + self.clock_offset;
        let Some((round, layout)) = active_round(world) else {
            if self.round.take().is_some() {
                self.record_round_interruptions(world)?;
                if let Some(projector) = self.projector.as_mut() {
                    projector.clear_bases();
                }
            }
            for model in &mut self.models {
                model.binding = None;
                model.watchdog = None;
                model.pending = None;
                model.events = OfferEvents::default();
                model.outstanding = None;
                model.view = None;
                model.restores.clear_assignment();
            }
            self.publish_projections(world, now, None);
            // In the lobby the service can send a seat plan; decisions of the previous round get
            // a saved result or a refusal of a stale assignment.
            let messages = self.take_messages();
            self.apply_messages(world, now, messages)?;
            return Ok(());
        };
        let tick = world.current_tick().0;
        let (_, started_tick) = *self.round.get_or_insert((round, tick));
        if self.round.is_some_and(|(active, _)| active != round) {
            self.round = None;
            return Ok(());
        }
        if started_tick == tick {
            self.start_round(world, layout)?;
        }
        for script in &mut self.scripts {
            let recorder = self
                .recording
                .as_mut()
                .and_then(|item| item.recorder.as_mut());
            script.tick(world, &self.registry, recorder)?;
        }

        let replaying = self
            .recording
            .as_ref()
            .is_some_and(|item| item.expected.is_some());
        // A snapshot of the incoming queue decides which seats need the current view. The game effects
        // of these messages run later, in the previous order after the controller step.
        let messages = if replaying {
            Vec::new()
        } else {
            self.take_messages()
        };
        let offers = OfferSchedule {
            started_tick,
            tick_rate: world.resource::<SimTime>().map_or(30, SimTime::tick_rate),
            limit: self.offer_limit(),
            interval: self.offer_interval_seconds(),
        };
        let model_tick = ModelTick {
            now,
            relative_tick: tick - started_tick,
            replaying,
            offers,
            messages: &messages,
        };
        for index in 0..self.models.len() {
            self.prepare_model(world, index, model_tick, observations.as_deref_mut())?;
        }
        if replaying {
            return Ok(());
        }
        if let (Some(bridge), Some(peer)) = (&self.bridge, self.peer) {
            for model in &mut self.models {
                model.restores.send(peer, bridge, model.seat.number, round);
            }
        }
        for model in &mut self.models {
            if model
                .outstanding
                .as_ref()
                .is_some_and(|offer| offer.is_expired(now))
            {
                model.outstanding = None;
                if let (Some(watchdog), Some(binding)) = (model.watchdog.as_mut(), &model.binding) {
                    watchdog.note_fault(binding, Some(AgentFailureReason::ProviderUnavailable));
                }
            }
        }
        self.apply_messages(world, now, messages)?;
        self.publish_projections(
            world,
            now,
            Some(OfferSchedule {
                interval: self.offer_interval_seconds(),
                ..offers
            }),
        );
        self.send_offers(world, now);
        Ok(())
    }

    /// A new service connection gets a seat plan request before any offers.
    fn poll_service_link(&mut self) {
        let Some(bridge) = self.bridge.as_ref() else {
            return;
        };
        let peer = bridge.peer();
        if peer != self.peer {
            self.peer = peer;
            self.seat_request_sent = None;
            self.seat_plan = None;
            if let Some(projector) = self.projector.as_mut() {
                projector.clear_bases();
            }
            for model in &mut self.models {
                model.pending = None;
            }
        }
        if self.projector.is_some()
            && let Some(peer) = peer
            && self.seat_request_sent != Some(peer)
        {
            let request = ServerMessage::SeatRequest {
                requested: self.settings.requested_llm.min(MAX_LLM_SEATS),
                round_seconds: self.settings.round_seconds,
                proven_plans: proven_plans_mode(self.recording.as_ref()),
            };
            if bridge.try_send(peer, request).is_ok() {
                self.seat_request_sent = Some(peer);
            }
        }
    }

    fn start_round(&mut self, world: &World, layout: SeatLayout) -> Result<(), String> {
        let seed = self.settings.seed;
        let seats = layout.seats();
        let start = if self
            .recording
            .as_ref()
            .and_then(|r| r.expected.as_ref())
            .is_some_and(|journal| !journal.relative_scripted_timing())
        {
            Tick(0)
        } else {
            world.current_tick()
        };
        self.scripts = seats
            .iter()
            .filter(|seat| seat.policy == SeatPolicy::Scripted)
            .map(|&seat| Scripted::new(seat, seed, start))
            .collect();
        self.models = seats
            .iter()
            .filter(|seat| seat.policy == SeatPolicy::Llm)
            .map(|&seat| ModelSeat::new(seat, self.rules.as_ref()))
            .collect();
        if let Some(recording) = self.recording.as_mut().filter(|item| !item.finished) {
            let recorder =
                ReplayRecorder::start(world, recording.config, &self.settings.preset, layout)
                    .map_err(|error| error.to_string())?;
            if let Some(expected) = recording.expected.as_ref() {
                recorder
                    .verify_initial(expected)
                    .map_err(|error| error.to_string())?;
            }
            recording.recorder = Some(recorder);
        }
        tracing::info!(
            llm = layout.llm,
            scripted = layout.scripted,
            preset = %self.settings.preset,
            "agent round seats",
        );
        Ok(())
    }

    /// The binding, refusal deadline, observation and completed actions of one LLM seat.
    fn prepare_model(
        &mut self,
        world: &mut World,
        index: usize,
        model_tick: ModelTick<'_>,
        observations: Option<&mut ModelObservationCounts>,
    ) -> Result<(), String> {
        let ModelTick {
            now,
            relative_tick,
            replaying,
            offers,
            messages,
        } = model_tick;
        let tick = world.current_tick();
        let Self {
            models,
            recording,
            registry,
            rules,
            projector,
            peer,
            ..
        } = self;
        let model = &mut models[index];
        model.view = None;
        let binding =
            AgentBinding::capture(world, &model.user).filter(|binding| binding.is_alive(world));
        if model.binding != binding {
            model.binding = binding.clone();
            model.watchdog = binding
                .clone()
                .map(|binding| AgentWatchdog::new(binding, now));
            model.pending = None;
            model.events = OfferEvents::default();
            model.outstanding = None;
            model.receipts.clear();
            model.failures_in_row = 0;
            model.goal_clocks.clear();
            model.restores.clear_assignment();
            model.controller = model_controller(&model.user, rules.as_ref());
        }
        let Some(binding) = binding else {
            return Ok(());
        };
        model.restores.observe(world, &binding);
        let Some(watchdog) = model.watchdog.as_mut() else {
            return Ok(());
        };
        // An accepted decision is still executing (a long goal, movement): the seat is not silent, the watchdog deadline
        // runs from the end of execution. Decisions in the meantime get `busy` or speech near the goal.
        if model.controller.in_progress() {
            watchdog.accept_decision(&binding, now);
        }
        if peer.is_none() {
            watchdog.note_fault(&binding, Some(AgentFailureReason::ServiceDisconnected));
        }
        let failure = if replaying {
            recording
                .as_ref()
                .and_then(|item| {
                    item.expected
                        .as_ref()?
                        .failure_at(model.seat, relative_tick)
                })
                .map(|reason| AgentFailure {
                    binding: binding.clone(),
                    reason,
                })
        } else {
            watchdog.poll(Some(&binding), now)
        };
        let decision = if replaying {
            recording.as_ref().and_then(|item| {
                let (id, request) = item
                    .expected
                    .as_ref()?
                    .model_decision(model.seat, relative_tick)?;
                Some((id.to_owned(), request.clone()))
            })
        } else {
            None
        };
        let mut recorder = recording.as_mut().and_then(|item| item.recorder.as_mut());
        if let Some(failure) = failure {
            let outcome = apply_failure_death(world, &failure);
            if outcome == AgentDeathOutcome::Died {
                tracing::info!(
                    round = binding.round,
                    tick = tick.0,
                    seat = %model.seat,
                    reason = failure.reason.code(),
                    "agent model failed"
                );
                if let Some(recorder) = recorder {
                    recorder
                        .record_failure(tick, model.seat, failure.reason)
                        .map_err(|error| error.to_string())?;
                }
            }
            model.outstanding = None;
            model.pending = None;
            model.events = OfferEvents::default();
            model.restores.clear_assignment();
            return Ok(());
        }

        let waiting = model
            .outstanding
            .as_ref()
            .is_some_and(|offer| offer.sent_to.is_some() && !offer.is_expired(now));
        let live_decision = waiting
            && messages.iter().any(|(_, message)| match message {
                ClientMessage::Decision {
                    offer_id,
                    decision_id,
                    ..
                } => model.matches_offer(*offer_id, decision_id),
                _ => false,
            });
        // The current frame is needed by the controller and by an already arrived response to an offer.
        // A new offer needs only a snapshot with the source tick and an exact binding.
        let needed = model.controller.needs_observation() || live_decision || decision.is_some();
        let projection = projector
            .as_mut()
            .zip(*peer)
            .filter(|_| !replaying && model.pending.is_none() && offers.may_offer(model, tick.0));
        let mut snapshot = if replaying {
            read_current_snapshot(world, &model.user, model.seat.policy, needed)
        } else {
            read_model_snapshot(world, model, needed, projection.is_some())
        };
        let mut view = needed
            .then(|| snapshot.take().map(ObservationSnapshot::project))
            .flatten();
        if let Some(observations) = observations {
            observations.waiting_skipped += u64::from(waiting && !needed);
            observations.decision_projected += u64::from(live_decision && view.is_some());
            observations.decision_missing += u64::from(live_decision && view.is_none());
        }
        let advanced = if let Some(view) = view.as_mut() {
            model.controller.advance_observation(world, view)
        } else {
            model.controller.advance(world, None)
        };
        if let Some(advanced) = advanced {
            model.restores.advanced(
                world,
                &binding,
                &advanced,
                model.controller.dispatched_direct_input(),
            );
            let received = if let Some((_, outcome)) = model
                .receipts
                .values_mut()
                .find(|(id, _)| *id == advanced.id)
            {
                *outcome = advanced.outcome;
                true
            } else {
                false
            };
            if received {
                model.note_outcome(advanced.outcome);
            }
            if let Some(recorder) = recorder.as_deref_mut() {
                recorder
                    .record_terminal(tick, model.seat, &advanced)
                    .map_err(|error| error.to_string())?;
            }
        }
        if let Some((id, request)) = decision {
            let current = view
                .as_ref()
                .ok_or("no fresh observation for the replay decision")?;
            let outcome = model
                .controller
                .submit(world, current, registry, &id, &request);
            if let Some(recorder) = recorder {
                recorder
                    .record_submitted(tick, model.seat, &id, &request, outcome)
                    .map_err(|error| error.to_string())?;
            }
        }
        if let Some((projector, peer)) = projection
            && let Some(source) = view
                .take()
                .map(ProjectionSource::Current)
                .or_else(|| snapshot.map(ProjectionSource::Captured))
        {
            let stamp = ProjectionStamp {
                seat: model.seat.number,
                binding,
                peer,
                tick,
            };
            let events = model.events.through();
            if projector.submit(stamp.clone(), source, events.overflowed()) {
                model.pending = Some(PendingProjection { stamp, events });
            }
        }
        model.view = view;
        Ok(())
    }

    fn take_messages(&self) -> Vec<(BridgePeer, ClientMessage)> {
        let Some(bridge) = &self.bridge else {
            return Vec::new();
        };
        std::iter::from_fn(|| bridge.try_recv().ok())
            .take(MESSAGES_PER_TICK)
            .collect()
    }

    fn apply_messages(
        &mut self,
        world: &mut World,
        now: Instant,
        messages: Vec<(BridgePeer, ClientMessage)>,
    ) -> Result<(), String> {
        for (sender, message) in messages {
            if Some(sender) != self.peer {
                // The service may have reconnected after this tick read the peer.
                self.poll_service_link();
            }
            if Some(sender) == self.peer {
                self.on_message(world, sender, message, now)?;
            }
        }
        Ok(())
    }

    fn publish_projections(
        &mut self,
        world: &mut World,
        now: Instant,
        offers: Option<OfferSchedule>,
    ) {
        let Some(projector) = self.projector.as_mut() else {
            return;
        };
        for _ in 0..MAX_LLM_SEATS {
            let projected = match projector.receive() {
                Ok(ProjectionResult::Ready(projected)) => *projected,
                Ok(ProjectionResult::NeedsFull(stamp)) => {
                    for model in &mut self.models {
                        if model
                            .pending
                            .take_if(|pending| pending.stamp == stamp)
                            .is_some()
                        {
                            tracing::debug!(
                                seat = stamp.seat,
                                tick = stamp.tick.0,
                                "agent observation basis unavailable"
                            );
                        }
                    }
                    continue;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    tracing::warn!(available_llm_seats = 0, "agent offer projection stopped");
                    self.projector = None;
                    self.seat_plan = None;
                    for model in &mut self.models {
                        model.pending = None;
                    }
                    return;
                }
            };
            let binding = &projected.stamp.binding;
            let Some(model) = self.models.iter_mut().find(|model| {
                model.user == binding.user && model.seat.number == projected.stamp.seat
            }) else {
                continue;
            };
            let Some(pending) = model
                .pending
                .take_if(|pending| pending.stamp == projected.stamp)
            else {
                continue;
            };
            let Some(offers) = offers else {
                continue;
            };
            let tick = world.current_tick();
            if !offers.may_offer(model, tick.0)
                || self.bridge.as_ref().and_then(LocalBridge::peer) != Some(projected.stamp.peer)
                || model.binding.as_ref() != Some(binding)
                || AgentBinding::capture(world, &binding.user).as_ref() != Some(binding)
                || !binding.is_alive(world)
                || !projected.view_matches(world.net_entity(binding.actor))
                || !projected.stamp.is_fresh(tick, offers.tick_rate)
            {
                continue;
            }
            model.open_offer(world, &self.settings, projected, pending.events, now);
        }
    }

    fn send_offers(&mut self, world: &World, now: Instant) {
        let (Some(bridge), Some(peer)) = (self.bridge.as_ref(), self.peer) else {
            return;
        };
        for model in &mut self.models {
            if let Some(offer) = model.outstanding.as_mut()
                && offer.sent_to != Some(peer)
                && model.binding.as_ref().is_some_and(|binding| {
                    AgentBinding::capture(world, &binding.user).as_ref() == Some(binding)
                        && binding.is_alive(world)
                })
            {
                let mut lease = offer.lease.clone();
                lease.expires_in_ms = RESPONSE_WINDOW
                    .saturating_sub(now.duration_since(offer.started))
                    .as_millis() as u64;
                let persona = self.settings.catalogue.as_deref().and_then(|catalogue| {
                    let job = offer.observation.role.as_ref()?.job.as_deref();
                    let body = world.entity_by_net(NetEntity::from_raw(offer.observation.actor));
                    let channels = body
                        .map(|body| crate::station_agents::transmit_channels(world, body))
                        .unwrap_or_default();
                    let access = body
                        .map(|body| crate::station_agents::own_access(world, body))
                        .unwrap_or_default();
                    crate::station_agents::persona(
                        catalogue,
                        job,
                        channels,
                        access,
                        offer.next_step.as_deref(),
                    )
                    .map(Box::new)
                });
                let message = ServerMessage::Offer {
                    lease,
                    actions: self.advertised.clone(),
                    observation: Box::new(offer.observation.clone()),
                    persona,
                    handbook: self.handbook.clone(),
                    goals: offer.goals.clone(),
                    map: offer.map.clone(),
                    outcomes: offer.outcomes.clone(),
                };
                if bridge.try_send(peer, message).is_ok() {
                    offer.sent_to = Some(peer);
                }
            }
        }
    }

    /// Limit on offers to one seat per round.
    fn offer_limit(&self) -> u32 {
        self.settings
            .offers_per_seat
            .unwrap_or(u32::MAX)
            .min((1 << OFFER_COUNT_BITS) - 1)
    }

    /// The seat offer step: at least 11 s and at least the interval from the service plan.
    fn offer_interval_seconds(&self) -> u32 {
        let planned = self.seat_plan.map_or(0, |plan| {
            u32::try_from(plan.interval.as_millis().div_ceil(1000)).unwrap_or(u32::MAX)
        });
        OFFER_INTERVAL_SECONDS.max(planned)
    }

    fn record_round_interruptions(&mut self, world: &mut World) -> Result<(), String> {
        let tick = world.current_tick();
        let mut recorder = self
            .recording
            .as_mut()
            .and_then(|item| item.recorder.as_mut());
        for script in &mut self.scripts {
            if let Some(update) = script.controller.advance(world, None)
                && let Some(recorder) = recorder.as_deref_mut()
            {
                recorder
                    .record_terminal(tick, script.seat, &update)
                    .map_err(|error| error.to_string())?;
            }
        }
        for model in &mut self.models {
            if let Some(update) = model.controller.advance(world, None)
                && let Some(recorder) = recorder.as_deref_mut()
            {
                recorder
                    .record_terminal(tick, model.seat, &update)
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    fn on_message(
        &mut self,
        world: &mut World,
        peer: BridgePeer,
        message: ClientMessage,
        now: Instant,
    ) -> Result<(), String> {
        match message {
            ClientMessage::Hello { .. } => {}
            // This server has no helper and asks it nothing.
            ClientMessage::HelperReady { .. } | ClientMessage::HelperAnswer { .. } => {}
            ClientMessage::SeatPlan { seats, interval_ms } => {
                self.accept_seat_plan(seats, interval_ms);
            }
            ClientMessage::Health {
                offer_id,
                decision_id,
                reason,
            } => {
                if let Some(model) = self
                    .models
                    .iter_mut()
                    .find(|model| model.matches_offer(offer_id, &decision_id))
                {
                    let offer = model.outstanding.take().expect("matched offer");
                    model.events.acknowledge(offer.events);
                    let reason = match reason {
                        ServiceFailure::ProviderUnavailable => {
                            AgentFailureReason::ProviderUnavailable
                        }
                        ServiceFailure::QuotaExhausted => AgentFailureReason::QuotaExhausted,
                        ServiceFailure::InvalidDecision => AgentFailureReason::InvalidDecision,
                    };
                    if reason == AgentFailureReason::InvalidDecision {
                        model.failures_in_row = model.failures_in_row.saturating_add(1);
                    }
                    if let (Some(watchdog), Some(binding)) =
                        (model.watchdog.as_mut(), model.binding.as_ref())
                    {
                        watchdog.note_fault(binding, Some(reason));
                    }
                    tracing::info!(
                        offer_id,
                        seat = %model.seat,
                        reason = reason.code(),
                        "agent service status"
                    );
                }
            }
            ClientMessage::Decision {
                offer_id,
                decision_id,
                request,
            } => {
                let seat = u8::try_from((offer_id >> OFFER_COUNT_BITS) & 0xff).unwrap_or(0);
                let index = self
                    .models
                    .iter()
                    .position(|model| model.seat == AgentSeat::llm(seat));
                let outcome = match index {
                    Some(index) => {
                        self.decide(world, index, offer_id, &decision_id, &request, now)?
                    }
                    None => DecisionOutcome::Rejected(DecisionRejection::StaleAssignment),
                };
                if let Some(bridge) = &self.bridge {
                    let _ = bridge.try_send(
                        peer,
                        ServerMessage::Result {
                            offer_id,
                            decision_id,
                            outcome,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    fn accept_seat_plan(&mut self, seats: u8, interval_ms: u64) {
        let valid = seats <= MAX_LLM_SEATS
            && (seats == 0 || (MIN_PLAN_INTERVAL_MS..=MAX_PLAN_INTERVAL_MS).contains(&interval_ms));
        if !valid {
            tracing::warn!(seats, interval_ms, "agent service seat plan rejected");
            return;
        }
        self.seat_plan = Some(ConfirmedSeatPlan {
            seats,
            interval: Duration::from_millis(interval_ms),
        });
        tracing::info!(
            requested = self.settings.requested_llm.min(MAX_LLM_SEATS),
            seats,
            interval_ms,
            "agent service seat plan"
        );
    }

    /// A repeated decision returns the saved result; a new decision is checked against the current
    /// offer of the seat (safe-retry: the result is saved before the response to the service).
    fn decide(
        &mut self,
        world: &mut World,
        index: usize,
        offer_id: u64,
        decision_id: &str,
        request: &ActionRequest,
        now: Instant,
    ) -> Result<DecisionOutcome, String> {
        let Self {
            models,
            registry,
            recording,
            ..
        } = self;
        let model = &mut models[index];
        if let Some((recorded, outcome)) = model.receipts.get(&offer_id)
            && recorded == decision_id
        {
            return Ok(*outcome);
        }
        if !model.matches_offer(offer_id, decision_id) {
            return Ok(DecisionOutcome::Rejected(
                DecisionRejection::StaleAssignment,
            ));
        }
        let offer = model.outstanding.take().expect("matched request");
        model.events.acknowledge(offer.events);
        let outcome = apply_decision(
            world,
            model,
            registry,
            &offer,
            request,
            now,
            proven_plans_mode(recording.as_ref()) == ProvenPlansMode::Allowed,
        );
        model.note_outcome(outcome);
        if let Some(recorder) = recording.as_mut().and_then(|item| item.recorder.as_mut()) {
            recorder
                .record_submitted(
                    world.current_tick(),
                    model.seat,
                    decision_id,
                    request,
                    outcome,
                )
                .map_err(|error| error.to_string())?;
        }
        model
            .receipts
            .insert(offer_id, (decision_id.to_owned(), outcome));
        tracing::info!(
            offer_id,
            seat = %model.seat,
            latency_ms = now.duration_since(offer.started).as_millis() as u64,
            ?outcome,
            "agent decision received",
        );
        Ok(outcome)
    }

    pub(super) fn finish_if_ready(
        &mut self,
        world: &World,
        rounds: &RoundFlow,
    ) -> Result<(), String> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        if rounds.phase() != RoundPhase::PostRound {
            return Ok(());
        }
        let Some(recording) = self.recording.as_mut() else {
            return Ok(());
        };
        let Some(recorder) = recording.recorder.take() else {
            return Ok(());
        };
        let summary = rounds
            .last_summary()
            .ok_or("no result of the recorded round")?;
        let journal = recorder
            .finish(world, summary)
            .map_err(|error| error.to_string())?;
        if let Some(path) = &recording.output {
            journal.write_new(path).map_err(|error| error.to_string())?;
            tracing::info!("agent journal written");
        }
        if let Some(expected) = &recording.expected {
            expected
                .verify(&journal)
                .map_err(|error| error.to_string())?;
            tracing::info!("agent replay verified");
        }
        recording.finished = true;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct ModelTick<'a> {
    now: Instant,
    relative_tick: u32,
    replaying: bool,
    offers: OfferSchedule,
    messages: &'a [(BridgePeer, ClientMessage)],
}

/// The deadline of the tick offers, known before service messages are received.
#[derive(Clone, Copy)]
struct OfferSchedule {
    started_tick: u32,
    tick_rate: u32,
    limit: u32,
    interval: u32,
}

impl OfferSchedule {
    /// Whether the seat is ready for a new offer with the agreed interval.
    fn may_offer(self, model: &ModelSeat, tick: u32) -> bool {
        let due = match model.last_offer_tick {
            None => self
                .started_tick
                .saturating_add(FIRST_OFFER_SECONDS.saturating_mul(self.tick_rate)),
            Some(last) => last.saturating_add(self.interval.saturating_mul(self.tick_rate)),
        };
        model.outstanding.is_none() && model.offers < self.limit && tick >= due
    }
}

fn apply_decision(
    world: &mut World,
    model: &mut ModelSeat,
    registry: &ActionRegistry,
    offer: &Outstanding,
    request: &ActionRequest,
    now: Instant,
    confirm_plan_success: bool,
) -> DecisionOutcome {
    let (Some(view), Some(binding)) = (model.view.as_ref(), model.binding.clone()) else {
        return DecisionOutcome::Rejected(DecisionRejection::StaleObservation);
    };
    let Some(watchdog) = model
        .watchdog
        .as_mut()
        .filter(|watchdog| watchdog.is_active_for(&binding, now))
    else {
        return DecisionOutcome::Rejected(DecisionRejection::StaleAssignment);
    };
    let resolved = registry.resolve(request, view.controlled, |target| {
        offer.observation.can_target(target) && view.can_target(target)
    });
    let mut restore = None;
    let outcome = match resolved {
        Ok(action) => match allowed_plan(&action.plan, &offer.observation, view) {
            Ok(()) if request.name == OOC_ACTION => queue_ooc(world, &binding, action.plan),
            Ok(()) => {
                if confirm_plan_success && request.name == crate::station_agents::USE_TOOL {
                    restore = RestoreDecision::from_offer(world, offer, &action.plan);
                }
                model
                    .controller
                    .submit(world, view, registry, &offer.lease.decision_id, request)
            }
            Err(rejection) => DecisionOutcome::Rejected(rejection),
        },
        Err(reason) => DecisionOutcome::Rejected(DecisionRejection::Form(reason)),
    };
    if matches!(
        outcome,
        DecisionOutcome::InProgress | DecisionOutcome::Dispatched
    ) {
        if outcome == DecisionOutcome::InProgress {
            model.restores.submitted = restore;
        }
        watchdog.accept_decision(&binding, now);
    } else if outcome != DecisionOutcome::Rejected(DecisionRejection::Busy) {
        watchdog.note_fault(&binding, Some(AgentFailureReason::InvalidDecision));
    }
    outcome
}

fn validate_ooc(args: &ActionArguments, _actor: NetEntity) -> Result<ActionPlan, ActionReject> {
    let text = args.text("text").ok_or(ActionReject::InvalidArguments)?;
    Ok(ActionPlan::Speech {
        mode: SpeechMode::Say,
        text: text.to_owned(),
    })
}

fn queue_ooc(world: &mut World, binding: &AgentBinding, plan: ActionPlan) -> DecisionOutcome {
    let ActionPlan::Speech { text, .. } = plan else {
        return DecisionOutcome::Rejected(DecisionRejection::SpeechRejected);
    };
    let queued = world.resource_mut::<AgentOocQueue>().is_some_and(|queue| {
        queue.enqueue(AgentOoc {
            user: binding.user.clone(),
            connection: binding.connection,
            generation: binding.generation,
            round: binding.round,
            text,
        })
    });
    if queued {
        DecisionOutcome::Dispatched
    } else {
        DecisionOutcome::Rejected(DecisionRejection::SpeechRejected)
    }
}

fn active_round(world: &World) -> Option<(u32, SeatLayout)> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    let allowed = world.resource::<AgentPermit>()?;
    (phase.phase == RoundPhase::InRound && phase.round == allowed.round)
        .then_some((phase.round, allowed.layout))
}

/// A `core.move_to` point is valid in the grid of both observations if its cell is a visible tile or
/// the cell of a visible closed unlocked door ([`Observation::walkable`]) both in the issued
/// offer and in the current observation. A closed door cell is not visible as a tile: in the issued
/// offer the door itself must stand on that cell.
///
/// The refusal distinguishes the cause. A cell that the issued offer had neither as a tile nor as
/// the cell of a visible door (a wall, a cell behind a wall) is [`DecisionRejection::CellNotVisible`]:
/// the model chose something it did not see. A different grid, or a cell visible in the offer but
/// impassable now (the door was locked, the tile vanished), is [`DecisionRejection::StaleObservation`].
fn allowed_plan(
    plan: &ActionPlan,
    issued: &ObservationDto,
    current: &Observation,
) -> Result<(), DecisionRejection> {
    match plan {
        ActionPlan::MoveTo(MoveTarget::Position([x, y])) => {
            let tile = (x.floor() as i32, y.floor() as i32);
            if issued.grid.is_none() || issued.grid != current.grid.map(|grid| grid.raw()) {
                return Err(DecisionRejection::StaleObservation);
            }
            if !issued.has_tile(tile.0, tile.1) && !issued_door_at(issued, tile) {
                return Err(DecisionRejection::CellNotVisible);
            }
            ((issued.has_tile(tile.0, tile.1) || issued_door_cell(issued, current, tile))
                && current.walkable(tile))
            .then_some(())
            .ok_or(DecisionRejection::StaleObservation)
        }
        ActionPlan::Speech { text, .. } => (!text.trim().is_empty()
            && text.chars().count() <= 160
            && !text.chars().any(char::is_control))
        .then_some(())
        .ok_or(DecisionRejection::StaleObservation),
        _ => Ok(()),
    }
}

/// In the issued offer a visible door (in any state) stands on cell `tile` of its grid.
fn issued_door_at(issued: &ObservationDto, tile: (i32, i32)) -> bool {
    issued.entities.iter().any(|entity| {
        entity.door.is_some()
            && entity.grid.is_some()
            && entity.grid == issued.grid
            && entity
                .position
                .is_some_and(|[x, y]| (x.floor() as i32, y.floor() as i32) == tile)
    })
}

/// A closed unlocked door of cell `tile` of the current observation is in the issued offer on
/// the same cell of the same grid.
fn issued_door_cell(issued: &ObservationDto, current: &Observation, tile: (i32, i32)) -> bool {
    let Some(door) = current.closed_doors().get(&tile).map(|door| door.raw()) else {
        return false;
    };
    issued.entities.iter().any(|entity| {
        entity.entity == door
            && entity.grid.is_some()
            && entity.grid == issued.grid
            && entity
                .position
                .is_some_and(|[x, y]| (x.floor() as i32, y.floor() as i32) == tile)
    })
}

/// Takes the seat frame and replies of the current tick and acknowledges the frame. The observation is built
/// only if `project`: the same frame gives the same observation, and a skipped one is read by no one.
pub(super) fn read_observation(
    world: &mut World,
    user: &NetUserId,
    policy: SeatPolicy,
    project: bool,
) -> Option<Observation> {
    read_current_snapshot(world, user, policy, project).map(ObservationSnapshot::project)
}

fn read_current_snapshot(
    world: &mut World,
    user: &NetUserId,
    policy: SeatPolicy,
    project: bool,
) -> Option<ObservationSnapshot> {
    let update = world
        .resource_mut::<OutgoingUpdates>()?
        .take_latest_for(user)?;
    let events = drain_seat_comms(world, user, policy);
    capture_and_acknowledge(world, &update, &events, project)
}

fn read_model_snapshot(
    world: &mut World,
    model: &mut ModelSeat,
    current_needed: bool,
    offer_due: bool,
) -> Option<ObservationSnapshot> {
    let mut events = drain_seat_comms(world, &model.user, SeatPolicy::Llm);
    model.events.record_comms(events.iter().cloned());
    let mut update = world
        .resource_mut::<OutgoingUpdates>()?
        .take_latest_for(&model.user)?;
    let binding = model.binding.as_ref()?;
    if update.frame.to_tick == world.current_tick()
        && update.controlled == world.net_entity(binding.actor)
        && update.authority().is_some_and(|authority| {
            authority.connection == binding.connection
                && authority.generation == binding.generation
                && authority.round == binding.round
        })
    {
        model.events.record_feedback(&update.events);
    }
    if offer_due {
        model.events.frame_events(&mut update.events);
        events = model.events.comms();
    }
    capture_and_acknowledge(world, &update, &events, current_needed || offer_due)
}

fn drain_seat_comms(world: &mut World, user: &NetUserId, policy: SeatPolicy) -> Vec<CommsEvent> {
    if policy != SeatPolicy::Llm {
        return drain_events_for(world, user);
    }
    // Models see agent replies and public announcements of Station incidents.
    let incident_source = ext_station::expanded_incidents::SOURCE;
    drain_events_for_filtered(world, user, |delivery, origin| match &delivery.author {
        MessageAuthor::Player { source, .. } => AgentSeat::for_user(&source.user).is_some(),
        MessageAuthor::Server { .. } | MessageAuthor::ConsoleAnnouncement(_) => {
            delivery.kind == MessageKind::Announcement
                && origin.is_some_and(|origin| {
                    origin.is_from(incident_source, incident_source, AnnouncementScope::Round)
                })
        }
    })
}

fn capture_and_acknowledge(
    world: &World,
    update: &PlayerUpdate,
    events: &[CommsEvent],
    project: bool,
) -> Option<ObservationSnapshot> {
    let mut model = world.resource::<ReplicationState>()?.lock();
    let snapshot = project
        .then(|| capture_observation(world, &model, update, events))
        .flatten();
    model.acknowledge(&update.user, update.frame.to_tick);
    snapshot
}

#[cfg(test)]
#[path = "agent_game_tests.rs"]
mod tests;
