use crucible_ecs::{
    Component, ComponentRegistry, EntityUid, NetworkPolicy, SystemInit, Tick, World,
};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, interact_from_hand,
};
use crucible_loop::{RoundRestartCleanup, SimTime};
use crucible_physics::ecs::StartCollide;
use crucible_proto::FieldType;
use crucible_replication::{
    ButtonState, FieldSelection, InputCommandReceived, NeutralValue, ReplicatedComponents,
    ReplicationError, StateContext,
};

use crate::{
    AccessDoor, DoorAttempt, DoorIntent, DoorLockChanged, DoorReject, DoorTransition,
    close_door_from_rule, request_door,
};

/// Power, refusal indication and automatic closing for an access-controlled door.
pub struct PoweredDoor {
    powered: bool,
    external_power: Option<bool>,
    denied_until: Option<Tick>,
    close_at: Option<Tick>,
}

impl Component for PoweredDoor {}

impl PoweredDoor {
    pub fn powered(&self) -> bool {
        self.powered && self.external_power.unwrap_or(true)
    }

    pub fn denying(&self) -> bool {
        self.denied_until.is_some()
    }
}

pub fn register_powered_door(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(
        ComponentSpec::<PoweredDoor>::new(name)
            .field("powered", FieldType::Bool)
            .network(NetworkPolicy::AllViewers)
            .from_prototype(|data| {
                Ok(PoweredDoor {
                    powered: data.bool("powered")?.unwrap_or(true),
                    external_power: None,
                    denied_until: None,
                    close_at: None,
                })
            }),
    );
}

/// Exposes the powered door state under its registered component name.
pub fn register_powered_door_replication(
    states: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) -> Result<(), ReplicationError> {
    states.register::<PoweredDoor>(registry, powered_door_state)
}

fn powered_door_state(
    ctx: &StateContext<'_>,
    state: &PoweredDoor,
    _: FieldSelection,
) -> NeutralValue {
    let door = ctx.world().get::<AccessDoor>(ctx.uid());
    NeutralValue::Struct(vec![
        ("powered".into(), NeutralValue::Bool(state.powered())),
        (
            "open".into(),
            NeutralValue::Bool(door.is_some_and(|door| door.is_open())),
        ),
        (
            "locked".into(),
            NeutralValue::Bool(door.is_some_and(|door| door.is_locked())),
        ),
        ("denying".into(), NeutralValue::Bool(state.denying())),
    ])
}

pub fn apply_door_power(world: &mut World, door: EntityUid, available: bool) {
    let Some(state) = world.get_mut::<PoweredDoor>(door) else {
        return;
    };
    let was_powered = state.powered();
    state.external_power = Some(available);
    if state.powered() != was_powered {
        world.dirty::<PoweredDoor>(door);
    }
}

pub fn subscribe_powered_door_limits(
    init: &mut SystemInit<'_>,
    welded: fn(&World, EntityUid) -> bool,
) {
    init.subscribe::<PoweredDoor, DoorAttempt, _>(move |world, door, attempt| {
        if world
            .get::<PoweredDoor>(door)
            .is_some_and(|state| !state.powered())
            || (attempt.intent() == DoorIntent::Open && welded(world, door))
        {
            attempt.block();
        }
    });
    init.subscribe::<PoweredDoor, DoorLockChanged, _>(|world, door, _| {
        world.dirty::<PoweredDoor>(door);
    });
}

pub const POWERED_DOOR_USE_RANGE: f32 = 2.0;

type ReservedUse = fn(&World, EntityUid, Option<EntityUid>) -> bool;

/// Routes the standard Use command and physical contact through door interaction.
pub fn subscribe_powered_door_inputs(init: &mut SystemInit<'_>, reserved_use: ReservedUse) {
    init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
        if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
            return;
        }
        let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
            return;
        };
        if world.has::<PoweredDoor>(target) {
            interact_with_door(world, actor, target, reserved_use);
        }
    });
    init.subscribe::<PoweredDoor, StartCollide, _>(move |world, target, contact| {
        if world
            .get::<AccessDoor>(target)
            .is_some_and(|door| !door.is_open())
            && world.has::<Hands>(contact.other_entity)
        {
            interact_with_door(world, contact.other_entity, target, reserved_use);
        }
    });
    init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
        world.remove_resource::<PoweredDoorObserver>();
    });
}

fn interact_with_door(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    reserved_use: ReservedUse,
) {
    let Ok(held) = active_hand_item(world, actor) else {
        return;
    };
    if reserved_use(world, target, held) {
        return;
    }
    let _ = interact_from_hand(
        world,
        InteractionRequest {
            actor,
            target,
            kind: held.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
                used,
            }),
            range: POWERED_DOOR_USE_RANGE,
        },
    );
}

struct PoweredDoorObserver {
    actor: EntityUid,
    door: EntityUid,
    observation: Option<PoweredDoorObservation>,
}

/// Bounded, world-local receipt for operations on one selected actor and door.
#[derive(Clone, Copy)]
pub struct PoweredDoorObservation {
    pub attempts: u32,
    pub opening: bool,
    pub result: Result<DoorTransition, DoorReject>,
    pub first_denial: Option<Tick>,
}

/// Arms a diagnostic observation after the actor and door are known.
pub fn observe_powered_door(world: &mut World, actor: EntityUid, door: EntityUid) {
    world.insert_resource(PoweredDoorObserver {
        actor,
        door,
        observation: None,
    });
}

pub fn observed_powered_door(
    world: &World,
    actor: EntityUid,
    door: EntityUid,
) -> Option<PoweredDoorObservation> {
    let observer = world.resource::<PoweredDoorObserver>()?;
    (observer.actor == actor && observer.door == door)
        .then_some(observer.observation)
        .flatten()
}

/// Runs the ordinary access check and schedules closing after a successful opening.
pub fn toggle_powered_door(
    world: &mut World,
    request: InteractionRequest,
) -> Option<Result<DoorTransition, DoorReject>> {
    let door = request.target;
    world.get::<PoweredDoor>(door)?;
    let opening = !world.get::<AccessDoor>(door)?.is_open();
    let intent = if opening {
        DoorIntent::Open
    } else {
        DoorIntent::Close
    };
    let result = request_door(world, request, intent);
    world.get::<PoweredDoor>(door)?;
    match result {
        Ok(DoorTransition::Changed) => record_powered_transition(world, door, opening),
        Err(DoorReject::AccessDenied | DoorReject::Conditions | DoorReject::Locked) if opening => {
            let until = Tick(
                world
                    .current_tick()
                    .0
                    .saturating_add(tick_rate(world).div_ceil(2)),
            );
            world.get_mut::<PoweredDoor>(door)?.denied_until = Some(until);
            world.dirty::<PoweredDoor>(door);
        }
        _ => {}
    }

    let tick = world.current_tick();
    if let Some(observer) = world.resource_mut::<PoweredDoorObserver>()
        && observer.actor == request.actor
        && observer.door == door
    {
        let observation = observer.observation.get_or_insert(PoweredDoorObservation {
            attempts: 0,
            opening,
            result,
            first_denial: None,
        });
        observation.attempts = observation.attempts.saturating_add(1);
        observation.opening = opening;
        observation.result = result;
        if result == Err(DoorReject::AccessDenied) {
            observation.first_denial.get_or_insert(tick);
        }
    }
    Some(result)
}

pub fn record_powered_transition(world: &mut World, door: EntityUid, open: bool) {
    let wait = tick_rate(world).saturating_mul(5);
    let close_at = open.then(|| Tick(world.current_tick().0.saturating_add(wait)));
    if let Some(state) = world.get_mut::<PoweredDoor>(door) {
        state.denied_until = None;
        state.close_at = close_at;
        world.dirty::<PoweredDoor>(door);
    }
}

pub fn update_powered_doors(world: &mut World) {
    let now = world.current_tick();
    let mut doors = world.query::<PoweredDoor>();
    while let Some(door) = doors.next(world) {
        let state = world
            .get::<PoweredDoor>(door)
            .expect("query matched powered door");
        if state.denied_until.is_some_and(|until| until <= now) {
            world.get_mut::<PoweredDoor>(door).unwrap().denied_until = None;
            world.dirty::<PoweredDoor>(door);
        }
        let state = world.get::<PoweredDoor>(door).unwrap();
        if !state.powered() || state.close_at.is_none_or(|at| at > now) {
            continue;
        }
        let next_attempt = Tick(now.0.saturating_add(tick_rate(world).div_ceil(4)));
        let outcome = close_door_from_rule(world, door);
        if let Some(state) = world.get_mut::<PoweredDoor>(door) {
            state.close_at = match outcome {
                Err(DoorReject::Occupied | DoorReject::Locked) => Some(next_attempt),
                _ => None,
            };
            if outcome == Ok(DoorTransition::Changed) {
                world.dirty::<PoweredDoor>(door);
            }
        }
    }
}

fn tick_rate(world: &World) -> u32 {
    world.resource::<SimTime>().map_or(30, SimTime::tick_rate)
}
