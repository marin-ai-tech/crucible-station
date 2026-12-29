//! Core module for input at the start of the tick and frame assembly after entity deletion.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use crucible_ecs::{EntityUid, NetEntity, System, SystemInit, Tick, World};
use crucible_ext::{CoreModule, RegisterContext};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundPhaseChanged, TickPhase};
use crucible_players::{
    ConnectionId, NetUserId, PlayerControlled, PlayerDetached, Players, SessionStatus,
};

use crate::round_inputs::{Dispatch, RoundInputs};
use crate::{
    ButtonState, ClientEvent, InputCommand, InputControl, InputPayload, NetCoordinates, NetEvents,
    PlayerInput, PlayerUpdate, ReplicatedComponents, Replication, ReplicationConfig,
    register_map_states,
};

/// ID used for the replication module in an integration manifest.
pub const MODULE_ID: &str = "replication";

/// An accepted input event sent to the controlled entity.
#[derive(Clone, Debug, PartialEq)]
pub struct InputCommandReceived {
    /// Input function name.
    pub function: Arc<str>,
    /// Press or release.
    pub state: ButtonState,
    /// Network target of pointer input, when present.
    pub target: Option<NetEntity>,
    /// Fractional position within the input tick.
    pub sub_tick: u16,
    /// Client simulation tick carried by the input packet.
    pub client_tick: Tick,
    /// Command sequence number.
    pub sequence: u32,
    /// Checked connection and control evidence captured when the command was queued.
    pub origin: Option<(ConnectionId, InputControl)>,
    /// The command arrived after its client tick.
    pub late: bool,
}

/// An admitted targetless Use press carrying a coordinate relative to its network parent.
/// Consumers must validate the coordinate and the current authority for their action.
#[derive(Debug)]
pub struct FloorUseReceived {
    coordinates: NetCoordinates,
    origin: (ConnectionId, InputControl),
}

impl FloorUseReceived {
    /// Point and reference frame accepted by the adapter.
    pub fn coordinates(&self) -> NetCoordinates {
        self.coordinates
    }

    /// Session binding carried through the ordinary input queue.
    pub fn origin(&self) -> (ConnectionId, InputControl) {
        self.origin
    }
}

/// A request from an authenticated adapter before it enters the ordered input queue.
/// The game handler supplies server-owned event data and accepts it for dispatch.
pub struct BoundClientEventPreparing {
    pub event: ClientEvent,
    pub origin: (ConnectionId, InputControl),
    pub source_tick: Tick,
    pub accepted: bool,
}

/// An accepted client request sent to the controlled entity.
pub struct ClientEventReceived {
    pub event: ClientEvent,
    /// Original checked connection and control binding, present only for bound input.
    pub origin: Option<(ConnectionId, InputControl)>,
    /// True after a cooperating dispatcher claims this context selection.
    pub context_handled: bool,
}

/// Shared replication model in a world resource. Adapters submit input and acknowledgments here.
#[derive(Clone)]
pub struct ReplicationState(Arc<Mutex<Replication>>);

impl ReplicationState {
    /// Exclusive access to the model for input, acknowledgments, and configuration.
    pub fn lock(&self) -> MutexGuard<'_, Replication> {
        self.0.lock().expect("replication model lock was poisoned")
    }
}

/// Frames and events prepared in the replication phase and waiting for adapters.
#[derive(Default)]
pub struct OutgoingUpdates(Vec<PlayerUpdate>);

impl OutgoingUpdates {
    /// Takes all pending updates.
    pub fn drain(&mut self) -> Vec<PlayerUpdate> {
        std::mem::take(&mut self.0)
    }

    /// Takes a viewer's update and leaves the other updates for their adapters.
    pub fn take_latest_for(&mut self, user: &crucible_players::NetUserId) -> Option<PlayerUpdate> {
        self.0.extract_if(.., |update| &update.user == user).last()
    }
}

/// Protocol-neutral replication module (`replication`).
#[derive(Clone, Copy, Default)]
pub struct ReplicationModule;

impl CoreModule for ReplicationModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &[crucible_map::MODULE_ID]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.world_builder(crate::register)
            .resource(NetEvents::default())
            .resource(OutgoingUpdates::default())
            .resource(ScopedHeldInputs::default())
            .system(ScopedInputLifecycle)
            .tick_phase(TickPhase::Input, "replication_input", input_phase)
            .tick_phase(TickPhase::Replication, "replication", replication_phase);
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let mut components = ReplicatedComponents::new();
        register_map_states(&mut components, world.registry()).map_err(|e| e.to_string())?;
        world.insert_resource(ReplicationState(Arc::new(Mutex::new(Replication::new(
            ReplicationConfig::default(),
            components,
        )))));
        Ok(())
    }

    // A reload of prototypes must not discard viewers, acknowledgements or queued input.
    fn reloaded(&self, _world: &mut World) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default)]
struct ScopedHeldInputs(BTreeMap<(NetUserId, EntityUid), BTreeSet<Arc<str>>>);

struct ScopedInputLifecycle;

impl System for ScopedInputLifecycle {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, entity, event| {
            let held = world
                .resource_mut::<ScopedHeldInputs>()
                .and_then(|state| state.0.remove(&(event.user.clone(), entity)));
            if let Some(buttons) = held {
                release_buttons(world, entity, buttons);
            }
        });
        init.subscribe_broadcast::<RoundPhaseChanged, _>(|world, event| {
            if event.from == RoundPhase::InRound {
                let held = world
                    .resource_mut::<ScopedHeldInputs>()
                    .map(|state| std::mem::take(&mut state.0))
                    .unwrap_or_default();
                for ((_, entity), buttons) in held {
                    release_buttons(world, entity, buttons);
                }
            }
        });
    }
}

fn release_buttons(world: &mut World, entity: EntityUid, buttons: BTreeSet<Arc<str>>) {
    for function in buttons {
        world.raise(
            entity,
            &mut InputCommandReceived {
                function,
                state: ButtonState::Up,
                target: None,
                sub_tick: u16::MAX,
                client_tick: world.current_tick(),
                sequence: 0,
                origin: None,
                late: false,
            },
        );
    }
}

fn track_held(world: &mut World, user: &NetUserId, entity: EntityUid, command: &InputCommand) {
    let Some(state) = world.resource_mut::<ScopedHeldInputs>() else {
        return;
    };
    let key = (user.clone(), entity);
    match command.state {
        ButtonState::Down => {
            state
                .0
                .entry(key)
                .or_default()
                .insert(command.function.clone());
        }
        ButtonState::Up => {
            if let Some(buttons) = state.0.get_mut(&key) {
                buttons.remove(&command.function);
                if buttons.is_empty() {
                    state.0.remove(&key);
                }
            }
        }
    }
}

fn input_phase(world: &mut World, _dt: f32) {
    let Some(model) = world.resource::<ReplicationState>().cloned() else {
        return;
    };
    let due = model.lock().take_due_for_dispatch(world.current_tick());
    if let Some(entries) = RoundInputs::playback_tick(world, !due.is_empty()) {
        for entry in entries {
            match entry.resolve(world) {
                Ok(dispatch) => apply_input(world, dispatch),
                Err(error) => {
                    RoundInputs::reject_replayed_input(world, error);
                    break;
                }
            }
        }
        return;
    }
    for (input, assignment_connection) in due {
        let entity: Option<EntityUid> = world
            .resource::<Players>()
            .and_then(|players| players.session(&input.user))
            .filter(|session| {
                session.status() == SessionStatus::InGame
                    && input.connection.is_none_or(|id| session.connection() == id)
                    && input.assignment.is_none_or(|assignment| {
                        session.entity() == Some(assignment.entity)
                            && session.control_generation() == assignment.generation
                            && !world.terminating_or_deleted(assignment.entity)
                            && world
                                .resource::<CurrentRoundPhase>()
                                .map(|phase| phase.round)
                                == assignment.round
                    })
                    && input.control.is_none_or(|control| {
                        session.entity() == Some(control.entity)
                            && session.control_generation() == control.generation
                            && !world.terminating_or_deleted(control.entity)
                            && world.resource::<CurrentRoundPhase>().is_some_and(|phase| {
                                phase.phase == RoundPhase::InRound && phase.round == control.round
                            })
                    })
            })
            .and_then(|session| session.entity());
        let Some(entity) = entity else {
            continue;
        };
        // The session, entity, generation and round matched the captured
        // assignment above. A connection added after enqueue grants no origin.
        let origin = input.connection.zip(input.control).or_else(|| {
            let (assignment, connection) = input.assignment.zip(assignment_connection)?;
            let round = assignment.round?;
            let phase = world.resource::<CurrentRoundPhase>()?;
            if input.connection != Some(connection) || phase.phase != RoundPhase::InRound {
                return None;
            }
            Some((
                connection,
                InputControl {
                    entity: assignment.entity,
                    generation: assignment.generation,
                    round,
                    track_held: false,
                },
            ))
        });
        let view_delay_ms = crate::ViewDelays::get(world, &input.user);
        let dispatch = Dispatch {
            user: input.user,
            actor: entity,
            input: input.input,
            origin,
            late: input.late,
            track_held: input.control.is_some_and(|control| control.track_held),
            view_delay_ms,
        };
        RoundInputs::record(world, &dispatch);
        apply_input(world, dispatch);
    }
}

fn apply_input(world: &mut World, dispatch: Dispatch) {
    let Dispatch {
        user,
        actor,
        input,
        origin,
        late,
        track_held: hold,
        view_delay_ms,
    } = dispatch;
    // The rules that target a moving entity may look at it where this player saw it.
    let view = view_delay_ms.map(|delay_ms| crate::InputView {
        actor,
        client_tick: input.client_tick,
        delay_ms,
    });
    crate::with_input_view(world, view, |world| {
        dispatch_payload(world, &user, actor, input, origin, late, hold);
    });
}

fn dispatch_payload(
    world: &mut World,
    user: &NetUserId,
    actor: EntityUid,
    input: PlayerInput,
    origin: Option<(ConnectionId, InputControl)>,
    late: bool,
    hold: bool,
) {
    match input.payload {
        InputPayload::Command(command) => {
            if hold {
                track_held(world, user, actor, &command);
            }
            let floor_use = origin.zip(command.coordinates).filter(|_| {
                command.function.as_ref() == "Use"
                    && command.state == ButtonState::Down
                    && command.target.is_none_or(|target| target.raw() == 0)
            });
            world.raise(
                actor,
                &mut InputCommandReceived {
                    function: command.function,
                    state: command.state,
                    target: command.target,
                    sub_tick: input.sub_tick,
                    client_tick: input.client_tick,
                    sequence: input.sequence,
                    origin,
                    late,
                },
            );
            if let Some((origin, coordinates)) = floor_use
                && !world.terminating_or_deleted(actor)
            {
                world.raise(
                    actor,
                    &mut FloorUseReceived {
                        coordinates,
                        origin,
                    },
                );
            }
        }
        InputPayload::Event(event) => world.raise(
            actor,
            &mut ClientEventReceived {
                event,
                origin,
                context_handled: false,
            },
        ),
    }
}

fn replication_phase(world: &mut World, _dt: f32) {
    let Some(model) = world.resource::<ReplicationState>().cloned() else {
        return;
    };
    let mut model = model.lock();
    if let Some(players) = world.resource::<Players>() {
        model.sync_with_players(players);
    }
    let updates = model.update(world);
    if let Some(outgoing) = world.resource_mut::<OutgoingUpdates>() {
        outgoing.0.extend(updates);
    }
}
