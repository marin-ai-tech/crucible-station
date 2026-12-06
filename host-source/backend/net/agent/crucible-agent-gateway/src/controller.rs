//! Per-tick execution bound to a specific player assignment.

use std::collections::BTreeMap;
use std::sync::Arc;

use crucible_comms::{CommsRequest, SpeechMode, capture_address, enqueue};
use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::Vector2i;
use crucible_players::{ConnectionId, NetUserId, PlayerControlled, Players, SessionStatus};
use crucible_replication::{
    ButtonState, ClientEvent, InputControl, InputPayload, InputReceipt, NeutralValue, PlayerInput,
    ReplicationState,
};
use serde::{Deserialize, Serialize};

use crate::movement::{Motion, MotionStep};
use crate::observation::Observation;
use crate::registry::{
    ActionPlan, ActionRegistry, ActionReject, ActionRequest, MoveTarget, ResolvedAction, command,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionRejection {
    Form(ActionReject),
    InvalidId,
    StaleAssignment,
    /// The observation of the issued proposal no longer matches the current one: a different grid or
    /// a cell visible in the proposal is now impassable (for example, a door was locked).
    StaleObservation,
    /// The `core.move_to` point lies in a cell that was neither a visible tile nor a visible door
    /// cell in the issued proposal (for example, in a wall). The model chose a cell it did not
    /// see; the picture is not out of date.
    CellNotVisible,
    Busy,
    InputUnavailable,
    SpeechRejected,
    /// The extension rules denied access, as a human's input would be denied.
    AccessDenied,
    /// An action with a tool but no item in the active hand.
    HandEmpty,
    /// The action would disable working equipment (on the Station, it would switch off a working
    /// panel), and the character has no hidden role that allows it: the extension rules
    /// forbid such sabotage to the crew of an LLM seat. A human's input is not checked by this rule.
    WorkingEquipment,
    /// The character has no goal with this identifier right now: someone else's, stale (already done)
    /// or invented. The character's goals are computed by the extension rules ([`ActionRules::goal_step`]).
    UnknownGoal,
    /// The character lacks the tool the goal requires.
    NoTool,
    /// There is no path on the map to the cell at the goal through doors that the character's ID opens.
    NoRoute,
}

/// The next step of a goal executed by the extension rules ([`ActionRules::goal_step`]).
/// Each step is ordinary body input: the gateway checks it the same way as a model decision.
#[derive(Clone, Debug, PartialEq)]
pub enum GoalStep {
    /// Approach an observed entity using only observation-derived movement.
    Approach { target: NetEntity },
    /// One registry action with checked arguments (`resolved` is as in
    /// [`ActionRegistry::resolve`]): the gateway compares its targets with the observation, the extension rules
    /// with the body ([`ActionRules::check`]), then queues the input.
    Act {
        action: String,
        resolved: ResolvedAction,
    },
    /// Walk the cells `route` of the grid `grid` in order with ordinary movement to the center of the last one.
    /// The rules gave the cells from the authoritative map; a door on the path is opened by touch, and a body
    /// that makes no progress stops with `path_blocked`.
    Walk {
        grid: EntityUid,
        route: Vec<Vector2i>,
    },
    /// Wait `ticks` ticks: the body is doing a long task.
    Wait { ticks: u16 },
    /// The goal is done.
    Done,
    /// The goal cannot be executed.
    Stop(GoalStop),
}

/// Per-decision extension state. It must reject a target that is no longer observable and
/// return `Done` only after authoritative completion; the controller owns this state.
pub trait TargetTask: Send {
    fn visible(&self, world: &World, actor: EntityUid, observation: &Observation) -> bool;
    fn step(&mut self, world: &mut World, actor: EntityUid, observation: &Observation) -> GoalStep;
    /// Stop any extension-owned work started by this task; must be safe if already finished.
    fn cancel(&mut self, world: &mut World, actor: EntityUid);
    /// The exact non-held input sequence just queued by this task.
    fn dispatched(&mut self, _sequence: u32) {}
    /// Bind extension state to a queued input before it can be processed. A refusal
    /// interrupts the task and revokes that exact input through the controller.
    fn dispatched_bound(&mut self, _world: &mut World, _actor: EntityUid, sequence: u32) -> bool {
        self.dispatched(sequence);
        true
    }
}

/// Why the extension rules do not execute a goal. When a decision is queued it is a rejection
/// ([`DecisionRejection`]); during execution it is an interruption ([`DecisionInterruption`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalStop {
    /// The goal is not among the character's goals (during execution it disappeared without being completed).
    UnknownGoal,
    NoTool,
    NoRoute,
    /// The character's ID does not allow completing the goal.
    AccessDenied,
}

impl GoalStop {
    fn rejection(self) -> DecisionRejection {
        match self {
            GoalStop::UnknownGoal => DecisionRejection::UnknownGoal,
            GoalStop::NoTool => DecisionRejection::NoTool,
            GoalStop::NoRoute => DecisionRejection::NoRoute,
            GoalStop::AccessDenied => DecisionRejection::AccessDenied,
        }
    }

    fn interruption(self) -> DecisionInterruption {
        match self {
            GoalStop::UnknownGoal => DecisionInterruption::TargetUnavailable,
            GoalStop::NoTool => DecisionInterruption::NoTool,
            GoalStop::NoRoute => DecisionInterruption::NoRoute,
            GoalStop::AccessDenied => DecisionInterruption::AccessDenied,
        }
    }
}

/// Interruption of goal execution when its step is rejected the way a model decision would be rejected.
fn step_interruption(rejection: DecisionRejection) -> DecisionInterruption {
    match rejection {
        DecisionRejection::AccessDenied => DecisionInterruption::AccessDenied,
        DecisionRejection::HandEmpty | DecisionRejection::NoTool => DecisionInterruption::NoTool,
        DecisionRejection::NoRoute => DecisionInterruption::NoRoute,
        DecisionRejection::InputUnavailable => DecisionInterruption::InputUnavailable,
        DecisionRejection::Form(_) | DecisionRejection::UnknownGoal => {
            DecisionInterruption::TargetUnavailable
        }
        _ => DecisionInterruption::NoProgress,
    }
}

/// The same goal action in a row, with no movement or wait step between, is allowed no more than this many times:
/// one more interrupts execution with the reason `no_progress` (the input changed nothing).
const MAX_GOAL_REPEATS: u32 = 3;
/// After a goal action the next step is requested after this many ticks: the body input is processed
/// on the next tick, and its result is visible in the world one tick later.
const GOAL_SETTLE_TICKS: u32 = 3;

/// Extension action rules for one controller.
///
/// With rules the controller accepts speech only as catalogue lines: free text gets
/// the rejection [`DecisionRejection::SpeechRejected`]. Without rules a catalogue line gets the same rejection,
/// and free text passes the general speech checks.
pub trait ActionRules: Send + Sync {
    /// The text of the catalogue line for the character `actor`, or a rejection.
    fn render_phrase(
        &self,
        world: &World,
        actor: EntityUid,
        mode: &SpeechMode,
        phrase: &str,
        room: Option<&str>,
    ) -> Result<String, DecisionRejection>;

    /// Check of an action before its input is queued: the same conditions as for a human with the same body
    /// and item in hand. Actions without special rules pass.
    fn check(
        &self,
        world: &mut World,
        actor: EntityUid,
        action: &str,
        plan: &ActionPlan,
    ) -> Result<(), DecisionRejection>;

    /// The next step of the goal `goal` of the character `actor` from the authoritative world state
    /// (`station.pursue_goal`, [`ActionPlan::Pursue`]). The gateway asks for it when queueing
    /// a decision and after each finished step, so the step is always recomputed: the goal
    /// executor itself notices that the tool is already in hand, the door is open or the work is under way. Without their own
    /// goals the rules treat the goal as unknown.
    fn goal_step(&self, _world: &mut World, _actor: EntityUid, _goal: &str) -> GoalStep {
        GoalStep::Stop(GoalStop::UnknownGoal)
    }

    /// Start an explicitly targeted task after the registry validated both entity references.
    fn start_target_task(
        &self,
        _world: &mut World,
        _actor: EntityUid,
        _target: NetEntity,
        _item: NetEntity,
    ) -> Result<Box<dyn TargetTask>, DecisionRejection> {
        Err(DecisionRejection::UnknownGoal)
    }

    /// Start a two-target task with the originating action name. Existing implementations
    /// remain compatible; extensions with multiple task forms can enforce name isolation.
    fn start_named_target_task(
        &self,
        world: &mut World,
        actor: EntityUid,
        _action: &str,
        target: NetEntity,
        item: NetEntity,
    ) -> Result<Box<dyn TargetTask>, DecisionRejection> {
        self.start_target_task(world, actor, target, item)
    }

    /// Start an extension-owned one-target task after registry visibility checks.
    fn start_single_target_task(
        &self,
        _world: &mut World,
        _actor: EntityUid,
        _target: NetEntity,
    ) -> Result<Box<dyn TargetTask>, DecisionRejection> {
        Err(DecisionRejection::UnknownGoal)
    }
    /// Named single-target dispatch; defaults to the legacy hook for compatibility.
    fn start_named_single_target_task(
        &self,
        world: &mut World,
        actor: EntityUid,
        _action: &str,
        target: NetEntity,
    ) -> Result<Box<dyn TargetTask>, DecisionRejection> {
        self.start_single_target_task(world, actor, target)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionInterruption {
    AssignmentChanged,
    TargetUnavailable,
    PathBlocked,
    InputUnavailable,
    /// Goal execution was interrupted by a new seat decision.
    Replaced,
    /// The goal's tool disappeared from the character during execution.
    NoTool,
    /// The path to the goal disappeared during execution (for example, the ID no longer opens the door).
    NoRoute,
    /// The character's ID did not allow the goal step.
    AccessDenied,
    /// The goal step repeated [`MAX_GOAL_REPEATS`] times without change, or it cannot be executed.
    NoProgress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub enum DecisionOutcome {
    InProgress,
    /// The input was accepted by the common pipeline. The game effect shows up in the observation.
    Dispatched,
    Completed,
    Rejected(DecisionRejection),
    Interrupted(DecisionInterruption),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionUpdate {
    pub id: String,
    pub outcome: DecisionOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    actor: EntityUid,
    controlled: NetEntity,
    connection: ConnectionId,
    generation: u64,
    round: u32,
}

impl Binding {
    fn capture(world: &World, user: &NetUserId) -> Option<Self> {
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
            actor,
            controlled: world.net_entity(actor)?,
            connection: session.connection(),
            generation: session.control_generation(),
            round: phase.round,
        })
    }

    fn matches(self, observation: &Observation, user: &NetUserId) -> bool {
        &observation.user == user
            && observation.connection == self.connection
            && observation.controlled == self.controlled
            && observation.generation == self.generation
            && observation.round == self.round
    }
}

enum Execution {
    Input(InputPayload),
    Speech {
        mode: SpeechMode,
        text: String,
    },
    Wait(Tick),
    Move(Motion),
    /// `Use` on the goal was sent if `opened`; the next step is the window button event.
    Window {
        target: NetEntity,
        target_field: &'static str,
        event: &'static str,
        opened: bool,
    },
    /// Goal execution by the extension rules, step by step.
    Goal(Box<GoalRun>),
}

/// Goal execution state: the current step (ordinary input, movement or wait execution) and
/// the repeat count of one action.
struct GoalRun {
    goal: String,
    current: Option<Execution>,
    /// Targets of the current action: while the step is running, they must stay visible.
    targets: Vec<NetEntity>,
    last_act: Option<String>,
    repeats: u32,
    target_task: Option<Box<dyn TargetTask>>,
    /// Most recently dispatched input owned by this targeted task.
    target_input: Option<u32>,
}

struct Pending {
    id: String,
    binding: Binding,
    targets: Vec<NetEntity>,
    execution: Execution,
}

/// One controller for an agent session registered by the server.
pub struct ActionController {
    user: NetUserId,
    binding: Option<Binding>,
    last_sequence: u32,
    dispatched_direct_input: Option<u32>,
    last_advanced: Option<Tick>,
    held: Option<&'static str>,
    pending: Option<Pending>,
    outcomes: BTreeMap<String, DecisionOutcome>,
    invalidated: Option<DecisionUpdate>,
    rules: Option<Arc<dyn ActionRules>>,
}

impl ActionController {
    pub fn new(user: NetUserId) -> Self {
        Self {
            user,
            binding: None,
            last_sequence: 0,
            dispatched_direct_input: None,
            last_advanced: None,
            held: None,
            pending: None,
            outcomes: BTreeMap::new(),
            invalidated: None,
            rules: None,
        }
    }

    /// A controller with extension action rules ([`ActionRules`]).
    pub fn with_rules(user: NetUserId, rules: Arc<dyn ActionRules>) -> Self {
        Self {
            rules: Some(rules),
            ..Self::new(user)
        }
    }

    pub fn submit(
        &mut self,
        world: &mut World,
        observation: &Observation,
        registry: &ActionRegistry,
        id: &str,
        request: &ActionRequest,
    ) -> DecisionOutcome {
        let Some(binding) = Binding::capture(world, &self.user) else {
            return DecisionOutcome::Rejected(DecisionRejection::StaleAssignment);
        };
        self.sync_binding(world, Some(binding));
        if !binding.matches(observation, &self.user) {
            return DecisionOutcome::Rejected(DecisionRejection::StaleAssignment);
        }
        if let Some(outcome) = self.outcomes.get(id) {
            return *outcome;
        }
        if observation.tick != world.current_tick() {
            return DecisionOutcome::Rejected(DecisionRejection::StaleObservation);
        }
        if id.trim().is_empty() {
            return DecisionOutcome::Rejected(DecisionRejection::InvalidId);
        }
        let pursuing = self
            .pending
            .as_ref()
            .and_then(|pending| match &pending.execution {
                Execution::Goal(run) => Some(run.goal.clone()),
                _ => None,
            });
        let outcome = if self.pending.is_some() && pursuing.is_none() {
            DecisionOutcome::Rejected(DecisionRejection::Busy)
        } else {
            match registry.resolve(request, binding.controlled, |entity| {
                observation.can_target(entity)
            }) {
                Ok(action) => match (&pursuing, &action.plan) {
                    // While a goal is executing, a wait and the same goal do not touch it, and speech goes alongside.
                    (Some(_), ActionPlan::Wait { .. }) => {
                        DecisionOutcome::Rejected(DecisionRejection::Busy)
                    }
                    (Some(goal), ActionPlan::Pursue { goal: next }) if goal == next => {
                        DecisionOutcome::Rejected(DecisionRejection::Busy)
                    }
                    (Some(_), ActionPlan::Speech { .. } | ActionPlan::Phrase { .. }) => {
                        match self.execution(world, binding.actor, &request.name, action.plan) {
                            Ok(Execution::Speech { mode, text }) => {
                                self.speak(world, binding, mode, text)
                            }
                            Ok(_) => DecisionOutcome::Rejected(DecisionRejection::SpeechRejected),
                            Err(reason) => DecisionOutcome::Rejected(reason),
                        }
                    }
                    _ => match self.execution(world, binding.actor, &request.name, action.plan) {
                        Ok(execution) => {
                            // Another decision interrupts the executing goal.
                            self.replace_pending(world, binding);
                            self.pending = Some(Pending {
                                id: id.to_owned(),
                                binding,
                                targets: if matches!(execution, Execution::Goal(ref run) if run.target_task.is_some())
                                {
                                    Vec::new()
                                } else {
                                    action.targets
                                },
                                execution,
                            });
                            DecisionOutcome::InProgress
                        }
                        Err(reason) => DecisionOutcome::Rejected(reason),
                    },
                },
                Err(reason) => DecisionOutcome::Rejected(DecisionRejection::Form(reason)),
            }
        };
        self.outcomes.insert(id.to_owned(), outcome);
        outcome
    }

    /// Interrupts the executing goal with a new decision: releases the movement keys, and the outcome of the previous
    /// decision is `interrupted:replaced`; it reaches the runner on the next step.
    fn replace_pending(&mut self, world: &mut World, binding: Binding) {
        let Some(mut old) = self.pending.take() else {
            return;
        };
        cancel_target_task(world, &self.user, &mut old);
        if self.held.is_some() {
            let _ = self.set_direction(world, binding, None);
        }
        let outcome = DecisionOutcome::Interrupted(DecisionInterruption::Replaced);
        self.outcomes.insert(old.id.clone(), outcome);
        self.invalidated = Some(DecisionUpdate {
            id: old.id,
            outcome,
        });
    }

    /// The seat decision is being executed (outcome `in_progress`): movement, wait, window or goal.
    pub fn in_progress(&self) -> bool {
        self.pending.is_some()
    }

    /// Execution of a checked plan: a catalogue line gets its text, and the extension rules
    /// check the action before the input is queued.
    fn execution(
        &self,
        world: &mut World,
        actor: EntityUid,
        action: &str,
        plan: ActionPlan,
    ) -> Result<Execution, DecisionRejection> {
        if let Some(rules) = &self.rules {
            rules.check(world, actor, action, &plan)?;
        }
        Ok(match plan {
            ActionPlan::MoveTo(target) => Execution::Move(Motion::new(target)),
            ActionPlan::Wait { ticks } => Execution::Wait(Tick(
                world.current_tick().0.saturating_add(u32::from(ticks)),
            )),
            ActionPlan::Input(payload) => Execution::Input(payload),
            ActionPlan::Speech { .. } if self.rules.is_some() => {
                return Err(DecisionRejection::SpeechRejected);
            }
            ActionPlan::Speech { mode, text } => Execution::Speech { mode, text },
            ActionPlan::Phrase { mode, phrase, room } => {
                let rules = self
                    .rules
                    .as_ref()
                    .ok_or(DecisionRejection::SpeechRejected)?;
                let text = rules.render_phrase(world, actor, &mode, &phrase, room.as_deref())?;
                Execution::Speech { mode, text }
            }
            ActionPlan::WindowButton {
                target,
                target_field,
                event,
            } => Execution::Window {
                target,
                target_field,
                event,
                opened: false,
            },
            // The goal must be among the character's goals now: a completed one is stale.
            ActionPlan::Pursue { goal } => {
                let rules = self.rules.as_ref().ok_or(DecisionRejection::UnknownGoal)?;
                match rules.goal_step(world, actor, &goal) {
                    GoalStep::Stop(stop) => return Err(stop.rejection()),
                    GoalStep::Done => return Err(DecisionRejection::UnknownGoal),
                    _ => Execution::Goal(Box::new(GoalRun {
                        goal,
                        current: None,
                        targets: Vec::new(),
                        last_act: None,
                        repeats: 0,
                        target_task: None,
                        target_input: None,
                    })),
                }
            }
            ActionPlan::TargetTask { target, item } => {
                let rules = self.rules.as_ref().ok_or(DecisionRejection::UnknownGoal)?;
                let task = rules.start_named_target_task(world, actor, action, target, item)?;
                Execution::Goal(Box::new(GoalRun {
                    goal: String::new(),
                    current: None,
                    targets: Vec::new(),
                    last_act: None,
                    repeats: 0,
                    target_task: Some(task),
                    target_input: None,
                }))
            }
            ActionPlan::SingleTargetTask { target } => {
                let rules = self.rules.as_ref().ok_or(DecisionRejection::UnknownGoal)?;
                let task = rules.start_named_single_target_task(world, actor, action, target)?;
                Execution::Goal(Box::new(GoalRun {
                    goal: String::new(),
                    current: None,
                    targets: Vec::new(),
                    last_act: None,
                    repeats: 0,
                    target_task: Some(task),
                    target_input: None,
                }))
            }
        })
    }

    /// Adds the result to the observation of the same assignment and tick.
    /// An interruption of the old assignment is returned to the runner and stays in its journal.
    pub fn advance_observation(
        &mut self,
        world: &mut World,
        observation: &mut Observation,
    ) -> Option<DecisionUpdate> {
        let same_observation = observation.tick == world.current_tick()
            && Binding::capture(world, &self.user)
                .is_some_and(|binding| binding.matches(observation, &self.user));
        let update = self.advance(world, Some(observation))?;
        if same_observation
            && update.outcome
                != DecisionOutcome::Interrupted(DecisionInterruption::AssignmentChanged)
        {
            observation.decisions.push(update.clone());
        }
        Some(update)
    }

    /// Whether the next step needs an observation: movement and an action with targets are checked against it,
    /// other steps finish the same way with or without an observation.
    pub fn needs_observation(&self) -> bool {
        self.pending.as_ref().is_some_and(|pending| {
            !pending.targets.is_empty()
                || matches!(pending.execution, Execution::Move(_) | Execution::Goal(_))
        })
    }

    /// Sequence of the direct input dispatched by the most recent advance, if any.
    pub fn dispatched_direct_input(&self) -> Option<u32> {
        self.dispatched_direct_input
    }

    /// Executes one step. A call without a ready decision does not block the game tick.
    pub fn advance(
        &mut self,
        world: &mut World,
        observation: Option<&Observation>,
    ) -> Option<DecisionUpdate> {
        self.dispatched_direct_input = None;
        let current = Binding::capture(world, &self.user);
        self.sync_binding(world, current);
        if let Some(update) = self.invalidated.take() {
            return Some(update);
        }
        let tick = world.current_tick();
        if self.last_advanced == Some(tick) {
            return None;
        }
        let mut pending = self.pending.take()?;
        self.last_advanced = Some(tick);
        let binding = pending.binding;
        let current_observation =
            observation.filter(|view| view.tick == tick && binding.matches(view, &self.user));

        let outcome = self.step(world, current_observation, &mut pending);
        let direct_input = (outcome == DecisionOutcome::Dispatched
            && matches!(pending.execution, Execution::Input(_)))
        .then_some(self.last_sequence);
        if outcome == DecisionOutcome::InProgress {
            self.pending = Some(pending);
            return None;
        }
        if !matches!(outcome, DecisionOutcome::Completed) {
            cancel_target_task(world, &self.user, &mut pending);
        }
        if self.held.is_some() && !self.set_direction(world, binding, None) {
            let outcome = DecisionOutcome::Interrupted(DecisionInterruption::InputUnavailable);
            self.outcomes.insert(pending.id.clone(), outcome);
            return Some(DecisionUpdate {
                id: pending.id,
                outcome,
            });
        }
        self.outcomes.insert(pending.id.clone(), outcome);
        self.dispatched_direct_input = direct_input;
        Some(DecisionUpdate {
            id: pending.id,
            outcome,
        })
    }

    fn step(
        &mut self,
        world: &mut World,
        observation: Option<&Observation>,
        pending: &mut Pending,
    ) -> DecisionOutcome {
        if !targets_visible(world, observation, &pending.targets) {
            return DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable);
        }
        self.run(world, observation, pending.binding, &mut pending.execution)
    }

    /// One execution step. Goal execution advances its current step the same way.
    fn run(
        &mut self,
        world: &mut World,
        observation: Option<&Observation>,
        binding: Binding,
        execution: &mut Execution,
    ) -> DecisionOutcome {
        match execution {
            Execution::Wait(until) if world.current_tick() >= *until => DecisionOutcome::Completed,
            Execution::Wait(_) => DecisionOutcome::InProgress,
            Execution::Move(motion) => {
                let Some(observation) = observation else {
                    return DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked);
                };
                match motion.step(world, binding.actor, observation) {
                    MotionStep::Arrived => DecisionOutcome::Completed,
                    MotionStep::Blocked => {
                        DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked)
                    }
                    MotionStep::Press(direction)
                        if self.set_direction(world, binding, Some(direction)) =>
                    {
                        DecisionOutcome::InProgress
                    }
                    MotionStep::Press(_) => {
                        DecisionOutcome::Interrupted(DecisionInterruption::InputUnavailable)
                    }
                }
            }
            Execution::Input(input) => {
                if self.queue(world, binding, input.clone(), false) {
                    DecisionOutcome::Dispatched
                } else {
                    DecisionOutcome::Rejected(DecisionRejection::InputUnavailable)
                }
            }
            Execution::Window {
                target,
                target_field,
                event,
                opened,
            } => {
                let payload = if *opened {
                    // The window context, as the protocol adapter sets it: the client input tick.
                    let source_tick = world.current_tick().0.saturating_add(1);
                    InputPayload::Event(ClientEvent {
                        name: (*event).into(),
                        value: NeutralValue::Struct(vec![
                            ("actor".into(), NeutralValue::Entity(binding.controlled)),
                            ((*target_field).into(), NeutralValue::Entity(*target)),
                            (
                                "connection".into(),
                                NeutralValue::UInt(binding.connection.0),
                            ),
                            ("round".into(), NeutralValue::UInt(binding.round.into())),
                            ("source_tick".into(), NeutralValue::UInt(source_tick.into())),
                        ]),
                    })
                } else {
                    command("Use", ButtonState::Down, Some(*target))
                };
                let queued = self.queue(world, binding, payload, false);
                match (queued, *opened) {
                    (true, false) => {
                        *opened = true;
                        DecisionOutcome::InProgress
                    }
                    (true, true) => DecisionOutcome::Dispatched,
                    (false, _) => DecisionOutcome::Rejected(DecisionRejection::InputUnavailable),
                }
            }
            Execution::Speech { mode, text } => {
                let (mode, text) = (mode.clone(), text.clone());
                self.speak(world, binding, mode, text)
            }
            Execution::Goal(run) => self.pursue(world, observation, binding, run),
        }
    }

    /// A line into the common speech pipeline from the seat session.
    fn speak(
        &self,
        world: &mut World,
        binding: Binding,
        mode: SpeechMode,
        text: String,
    ) -> DecisionOutcome {
        let delivered = capture_address(world, &self.user, binding.connection)
            .is_some_and(|source| enqueue(world, CommsRequest { source, mode, text }).is_ok());
        if delivered {
            DecisionOutcome::Dispatched
        } else {
            DecisionOutcome::Rejected(DecisionRejection::SpeechRejected)
        }
    }

    /// Goal execution step: advances the current step to the end, then asks the rules for the next one.
    /// A goal action passes the same checks as a model decision: its targets are visible in the observation, and
    /// the extension rules let the input through ([`ActionRules::check`]).
    fn pursue(
        &mut self,
        world: &mut World,
        observation: Option<&Observation>,
        binding: Binding,
        run: &mut GoalRun,
    ) -> DecisionOutcome {
        let tick = world.current_tick();
        if let Some(task) = &run.target_task {
            let Some(view) = observation else {
                return DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable);
            };
            if !task.visible(world, binding.actor, view) {
                return DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable);
            }
        }
        if let Some(mut current) = run.current.take() {
            if !targets_visible(world, observation, &run.targets) {
                return DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable);
            }
            let walking = matches!(current, Execution::Move(_));
            let input = matches!(current, Execution::Input(_));
            match self.run(world, observation, binding, &mut current) {
                DecisionOutcome::InProgress => {
                    run.current = Some(current);
                    return DecisionOutcome::InProgress;
                }
                DecisionOutcome::Dispatched => {
                    if input && run.target_task.is_some() {
                        run.target_input = Some(self.last_sequence);
                        if let Some(task) = &mut run.target_task
                            && !task.dispatched_bound(world, binding.actor, self.last_sequence)
                        {
                            return DecisionOutcome::Interrupted(
                                DecisionInterruption::InputUnavailable,
                            );
                        }
                    }
                    // The input result is not visible in the world at once: the next step comes after a pause.
                    run.targets.clear();
                    run.current = Some(Execution::Wait(Tick(
                        tick.0.saturating_add(GOAL_SETTLE_TICKS),
                    )));
                    return DecisionOutcome::InProgress;
                }
                DecisionOutcome::Completed => {
                    run.targets.clear();
                    if walking && self.held.is_some() && !self.set_direction(world, binding, None) {
                        return DecisionOutcome::Interrupted(
                            DecisionInterruption::InputUnavailable,
                        );
                    }
                }
                DecisionOutcome::Rejected(rejection) => {
                    return DecisionOutcome::Interrupted(step_interruption(rejection));
                }
                interrupted @ DecisionOutcome::Interrupted(_) => return interrupted,
            }
        }
        let Some(rules) = self.rules.clone() else {
            return DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable);
        };
        let step = if let Some(task) = &mut run.target_task {
            let Some(view) = observation else {
                return DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable);
            };
            task.step(world, binding.actor, view)
        } else {
            rules.goal_step(world, binding.actor, &run.goal)
        };
        match step {
            GoalStep::Done => DecisionOutcome::Completed,
            GoalStep::Stop(stop) => DecisionOutcome::Interrupted(stop.interruption()),
            GoalStep::Wait { ticks } => {
                run.last_act = None;
                run.current = Some(Execution::Wait(Tick(
                    tick.0.saturating_add(u32::from(ticks)),
                )));
                DecisionOutcome::InProgress
            }
            GoalStep::Walk { grid, route } => {
                run.last_act = None;
                let at = observation
                    .and_then(Observation::self_position)
                    .map(|[x, y]| Vector2i::new(x.floor() as i32, y.floor() as i32))
                    .unwrap_or_default();
                run.current = Some(Execution::Move(Motion::along(grid, route, at)));
                DecisionOutcome::InProgress
            }
            GoalStep::Approach { target } => {
                if !targets_visible(world, observation, &[target]) {
                    return DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable);
                }
                run.last_act = None;
                run.targets = vec![target];
                run.current = Some(Execution::Move(Motion::new(MoveTarget::Entity(target))));
                DecisionOutcome::InProgress
            }
            GoalStep::Act { action, resolved } => {
                if run.last_act.as_deref() == Some(action.as_str()) {
                    run.repeats += 1;
                    if run.repeats >= MAX_GOAL_REPEATS {
                        return DecisionOutcome::Interrupted(DecisionInterruption::NoProgress);
                    }
                } else {
                    run.last_act = Some(action.clone());
                    run.repeats = 0;
                }
                if !targets_visible(world, observation, &resolved.targets) {
                    return DecisionOutcome::Interrupted(DecisionInterruption::TargetUnavailable);
                }
                match self.execution(world, binding.actor, &action, resolved.plan) {
                    Ok(Execution::Window { .. }) if run.target_task.is_some() => {
                        DecisionOutcome::Interrupted(DecisionInterruption::NoProgress)
                    }
                    Ok(
                        execution @ (Execution::Input(_)
                        | Execution::Wait(_)
                        | Execution::Window { .. }),
                    ) => {
                        run.targets = resolved.targets;
                        run.current = Some(execution);
                        DecisionOutcome::InProgress
                    }
                    Ok(_) => DecisionOutcome::Interrupted(DecisionInterruption::NoProgress),
                    Err(rejection) => DecisionOutcome::Interrupted(step_interruption(rejection)),
                }
            }
        }
    }

    fn sync_binding(&mut self, world: &mut World, current: Option<Binding>) {
        if self.binding == current {
            return;
        }
        if self.binding.map(|binding| binding.connection)
            != current.map(|binding| binding.connection)
        {
            self.last_sequence = 0;
        }
        self.binding = current;
        self.last_advanced = None;
        self.held = None;
        self.outcomes.clear();
        if let Some(mut old) = self.pending.take() {
            cancel_target_task(world, &self.user, &mut old);
            self.invalidated = Some(DecisionUpdate {
                id: old.id,
                outcome: DecisionOutcome::Interrupted(DecisionInterruption::AssignmentChanged),
            });
        }
    }

    fn set_direction(
        &mut self,
        world: &World,
        binding: Binding,
        next: Option<&'static str>,
    ) -> bool {
        if self.held == next {
            return true;
        }
        if let Some(held) = self.held {
            if !self.movement_command(world, binding, held, ButtonState::Up) {
                return false;
            }
            self.held = None;
        }
        if let Some(direction) = next {
            if !self.movement_command(world, binding, direction, ButtonState::Down) {
                return false;
            }
            self.held = Some(direction);
        }
        true
    }

    fn movement_command(
        &mut self,
        world: &World,
        binding: Binding,
        direction: &'static str,
        state: ButtonState,
    ) -> bool {
        self.queue(world, binding, command(direction, state, None), true)
    }

    fn queue(
        &mut self,
        world: &World,
        binding: Binding,
        payload: InputPayload,
        track_held: bool,
    ) -> bool {
        if Binding::capture(world, &self.user) != Some(binding) {
            return false;
        }
        let Some(replication) = world.resource::<ReplicationState>() else {
            return false;
        };
        let mut replication = replication.lock();
        replication.set_input_connection(&self.user, binding.connection);
        let last = self
            .last_sequence
            .max(replication.inputs().last_processed(&self.user));
        let Some(sequence) = last.checked_add(1) else {
            return false;
        };
        self.last_sequence = sequence;
        let input = PlayerInput {
            client_tick: Tick(world.current_tick().0.saturating_add(1)),
            sub_tick: 0,
            sequence,
            payload,
        };
        let control = InputControl {
            entity: binding.actor,
            generation: binding.generation,
            round: binding.round,
            track_held,
        };
        replication.receive_bound_input(&self.user, input, control) == InputReceipt::Queued
    }
}

/// All targets of the decision are visible in the current observation and are not removed. Without targets, yes.
fn cancel_target_task(world: &mut World, user: &NetUserId, pending: &mut Pending) {
    if let Execution::Goal(run) = &mut pending.execution
        && let Some(task) = &mut run.target_task
    {
        if let Some(sequence) = run.target_input.take()
            && let Some(replication) = world.resource::<ReplicationState>()
        {
            let binding = pending.binding;
            let control = InputControl {
                entity: binding.actor,
                generation: binding.generation,
                round: binding.round,
                track_held: false,
            };
            replication
                .lock()
                .cancel_bound_input(user, binding.connection, sequence, control);
        }
        task.cancel(world, pending.binding.actor);
    }
}

fn targets_visible(
    world: &World,
    observation: Option<&Observation>,
    targets: &[NetEntity],
) -> bool {
    targets.is_empty()
        || observation.is_some_and(|view| {
            targets.iter().all(|&entity| {
                view.can_target(entity)
                    && world
                        .entity_by_net(entity)
                        .is_some_and(|uid| !world.terminating_or_deleted(uid))
            })
        })
}

#[cfg(test)]
mod tests;
