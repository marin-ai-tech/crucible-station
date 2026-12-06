use crucible_ecs::{Component, EntityUid, World};
use crucible_interaction::{InteractionReject, InteractionRequest, check_reach};
use crucible_map::Transform;
use crucible_physics::{
    BodyType, Transform as PhysicsTransform,
    ecs::{Fixtures, Physics, to_physics},
};
use crucible_replication::{FieldSelection, NeutralValue, StateContext};

use crate::check_access;

pub const DOOR_COMPONENT: &str = "AccessDoor";

/// Door position and an independent lock state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessDoor {
    open: bool,
    locked: bool,
}

impl AccessDoor {
    pub fn closed(locked: bool) -> Self {
        Self {
            open: false,
            locked,
        }
    }

    pub fn is_open(self) -> bool {
        self.open
    }

    pub fn is_locked(self) -> bool {
        self.locked
    }
}

impl Component for AccessDoor {}

/// An opening physically opened or closed.
pub struct DoorStateChanged {
    pub open: bool,
}

/// One trusted, opt-in participant at the final door transition boundary.
///
/// The callback must leave the world unchanged on failure, must not emit
/// events, and must not mutate or remove the door or its physics. It is called
/// only after access, reach, lock, occupancy and component checks have passed.
/// Trusted event handlers must not replace or directly mutate a bound door,
/// its physics, fixtures, transform, or gas edge during a guarded transition.
/// Value-equivalent component replacement is not detected; arbitrary deletion,
/// lifecycle side effects, and gas edits are not rolled back. If a panic is
/// caught by an outer layer, the participant remains guarded until retirement.
/// For the bound door, lock changes requested synchronously from transition
/// callbacks (including `DoorStateChanged`) are rejected without an event.
/// A no-op callback (`old == new`) must validate without changing state.
/// This hook is not a general-purpose event or an untrusted plugin boundary.
pub struct DoorTransitionParticipant {
    target: EntityUid,
    commit: fn(&mut World, EntityUid, bool, bool) -> Result<(), ()>,
    in_progress: bool,
}

/// Install a single participant without replacing another door's coordinator.
pub fn bind_door_transition_participant(
    world: &mut World,
    target: EntityUid,
    commit: fn(&mut World, EntityUid, bool, bool) -> Result<(), ()>,
) -> bool {
    if let Some(hook) = world.resource::<DoorTransitionParticipant>()
        && world.terminating_or_deleted(hook.target)
        && !hook.in_progress
    {
        world.remove_resource::<DoorTransitionParticipant>();
    }
    if world.resource::<DoorTransitionParticipant>().is_some()
        || world.terminating_or_deleted(target)
        || !world.has::<AccessDoor>(target)
    {
        return false;
    }
    world.insert_resource(DoorTransitionParticipant {
        target,
        commit,
        in_progress: false,
    });
    true
}

/// Retire the participant only after its bound door has been deleted. A live
/// door must never escape its transition participant through this API.
pub fn unbind_door_transition_participant(world: &mut World, target: EntityUid) -> bool {
    if world
        .resource::<DoorTransitionParticipant>()
        .is_none_or(|hook| hook.target != target || hook.in_progress)
        || !world.terminating_or_deleted(target)
    {
        return false;
    }
    world.remove_resource::<DoorTransitionParticipant>();
    true
}

pub struct DoorLockChanged {
    pub locked: bool,
}

pub(crate) fn door_state(
    _: &StateContext<'_>,
    door: &AccessDoor,
    _: FieldSelection,
) -> NeutralValue {
    NeutralValue::Struct(vec![
        ("open".into(), NeutralValue::Bool(door.open)),
        ("locked".into(), NeutralValue::Bool(door.locked)),
    ])
}

pub fn set_door_locked(world: &mut World, target: EntityUid, locked: bool) -> bool {
    if world.terminating_or_deleted(target)
        || world
            .resource::<DoorTransitionParticipant>()
            .is_some_and(|hook| hook.target == target && hook.in_progress)
    {
        return false;
    }
    let Some(door) = world.get_mut::<AccessDoor>(target) else {
        return false;
    };
    if door.locked != locked {
        door.locked = locked;
        world.dirty::<AccessDoor>(target);
        world.raise(target, &mut DoorLockChanged { locked });
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorIntent {
    Open,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorTransition {
    Changed,
    Unchanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorReject {
    Interaction(InteractionReject),
    MissingDoor,
    Locked,
    Conditions,
    AccessDenied,
    Occupied,
}

/// Event for power and additional door operating conditions.
pub struct DoorAttempt {
    request: InteractionRequest,
    intent: DoorIntent,
    blocked: bool,
}

impl DoorAttempt {
    pub fn request(&self) -> InteractionRequest {
        self.request
    }

    pub fn intent(&self) -> DoorIntent {
        self.intent
    }

    pub fn block(&mut self) {
        self.blocked = true;
    }
}

/// Applies a request that came from a validated server-side interaction.
pub fn request_door(
    world: &mut World,
    request: InteractionRequest,
    intent: DoorIntent,
) -> Result<DoorTransition, DoorReject> {
    let target = request.target;
    with_transition_guard(world, target, |world| {
        check_reach(world, request).map_err(DoorReject::Interaction)?;
        if !world.has::<AccessDoor>(target) {
            return Err(DoorReject::MissingDoor);
        }
        let baseline = bound_baseline(world, target)?;
        let mut attempt = DoorAttempt {
            request,
            intent,
            blocked: false,
        };
        world.raise(target, &mut attempt);
        if !restore_if_changed(world, target, baseline.as_ref()) {
            return Err(DoorReject::Conditions);
        }
        if attempt.blocked {
            return Err(DoorReject::Conditions);
        }
        let allowed = check_access(world, request.actor, target);
        if !restore_if_changed(world, target, baseline.as_ref()) {
            return Err(DoorReject::Conditions);
        }
        check_reach(world, request).map_err(DoorReject::Interaction)?;
        apply_transition(world, target, intent, allowed)
    })
}

#[derive(Clone)]
struct BoundBaseline {
    door: AccessDoor,
    physics: Physics,
}

fn bound_baseline(world: &World, target: EntityUid) -> Result<Option<BoundBaseline>, DoorReject> {
    if !world
        .resource::<DoorTransitionParticipant>()
        .is_some_and(|hook| hook.target == target)
    {
        return Ok(None);
    }
    let door = *world
        .get::<AccessDoor>(target)
        .ok_or(DoorReject::MissingDoor)?;
    let physics = world
        .get::<Physics>(target)
        .ok_or(DoorReject::MissingDoor)?;
    Ok(Some(BoundBaseline {
        door,
        physics: physics.clone(),
    }))
}

// Trusted handlers must not mutate these inputs. If a handler nevertheless
// replaced them, restore the prior component values when both still exist and
// reject. Arbitrary deletion or foreign gas mutations require lifecycle-level
// coordination and are explicitly outside this bounded recovery contract.
fn restore_if_changed(
    world: &mut World,
    target: EntityUid,
    baseline: Option<&BoundBaseline>,
) -> bool {
    let Some(baseline) = baseline else {
        return true;
    };
    let current = world.get::<AccessDoor>(target).copied();
    let physics = world.get::<Physics>(target).cloned();
    if current == Some(baseline.door) && physics.as_ref() == Some(&baseline.physics) {
        return true;
    }
    if !world.terminating_or_deleted(target) && current.is_some() && physics.is_some() {
        *world.get_mut::<AccessDoor>(target).unwrap() = baseline.door;
        *world.get_mut::<Physics>(target).unwrap() = baseline.physics.clone();
        world.dirty::<AccessDoor>(target);
        world.dirty::<Physics>(target);
    }
    false
}

/// Closes the door under a trusted server rule, for example when a timeout expires.
/// The caller confirms its own external operating conditions.
pub fn close_door_from_rule(
    world: &mut World,
    target: EntityUid,
) -> Result<DoorTransition, DoorReject> {
    with_transition_guard(world, target, |world| {
        apply_transition(world, target, DoorIntent::Close, true)
    })
}

/// Opens a door after a trusted mechanic has validated its own conditions.
pub fn open_door_from_rule(
    world: &mut World,
    target: EntityUid,
) -> Result<DoorTransition, DoorReject> {
    with_transition_guard(world, target, |world| {
        apply_transition(world, target, DoorIntent::Open, true)
    })
}

fn with_transition_guard(
    world: &mut World,
    target: EntityUid,
    transition: impl FnOnce(&mut World) -> Result<DoorTransition, DoorReject>,
) -> Result<DoorTransition, DoorReject> {
    let bound = world
        .resource::<DoorTransitionParticipant>()
        .is_some_and(|hook| hook.target == target);
    if bound {
        let hook = world.resource_mut::<DoorTransitionParticipant>().unwrap();
        if hook.in_progress {
            return Err(DoorReject::Conditions);
        }
        hook.in_progress = true;
    }
    let outcome = transition(world);
    if bound {
        let hook = world
            .resource_mut::<DoorTransitionParticipant>()
            .ok_or(DoorReject::Conditions)?;
        if hook.target != target || !hook.in_progress {
            return Err(DoorReject::Conditions);
        }
        hook.in_progress = false;
    }
    outcome
}

fn apply_transition(
    world: &mut World,
    target: EntityUid,
    intent: DoorIntent,
    allowed: bool,
) -> Result<DoorTransition, DoorReject> {
    if world.terminating_or_deleted(target) {
        return Err(DoorReject::MissingDoor);
    }
    let door = *world
        .get::<AccessDoor>(target)
        .ok_or(DoorReject::MissingDoor)?;
    if door.locked {
        return Err(DoorReject::Locked);
    }
    if !allowed {
        return Err(DoorReject::AccessDenied);
    }
    let open = intent == DoorIntent::Open;
    let commit = world
        .resource::<DoorTransitionParticipant>()
        .filter(|hook| hook.target == target)
        .map(|hook| hook.commit);
    if let Some(commit) = commit {
        let physics = world
            .get::<Physics>(target)
            .ok_or(DoorReject::MissingDoor)?;
        if physics.can_collide == door.open {
            return Err(DoorReject::Conditions);
        }
        // Validate the existing invariant even if the request is unchanged.
        commit(world, target, door.open, door.open).map_err(|()| DoorReject::Conditions)?;
    }
    if door.open == open {
        return Ok(DoorTransition::Unchanged);
    }
    let fixtures = world
        .get::<Fixtures>(target)
        .ok_or(DoorReject::MissingDoor)?;
    let transform = world
        .get::<Transform>(target)
        .ok_or(DoorReject::MissingDoor)?;
    if !world.has::<Physics>(target) || !fixtures.fixtures.iter().any(|(_, f)| f.hard) {
        return Err(DoorReject::MissingDoor);
    }
    if !open && occupies_passage(world, target, transform, fixtures) {
        return Err(DoorReject::Occupied);
    }
    if let Some(commit) = commit {
        commit(world, target, door.open, open).map_err(|()| DoorReject::Conditions)?;
    }
    world.get_mut::<AccessDoor>(target).unwrap().open = open;
    Physics::set_can_collide(world, target, !open);
    world.dirty::<AccessDoor>(target);
    world.raise(target, &mut DoorStateChanged { open });
    Ok(DoorTransition::Changed)
}

fn occupies_passage(
    world: &World,
    target: EntityUid,
    transform: &Transform,
    fixtures: &Fixtures,
) -> bool {
    let door_pose = physics_pose(transform);
    let mut bodies = world.query::<(Transform, Physics, Fixtures)>();
    while let Some(uid) = bodies.next(world) {
        if uid == target || world.terminating_or_deleted(uid) {
            continue;
        }
        let body = world.get::<Physics>(uid).unwrap();
        let pose = world.get::<Transform>(uid).unwrap();
        if !body.can_collide
            || body.body_type == BodyType::Static
            || pose.map_id() != transform.map_id()
        {
            continue;
        }
        let other_fixtures = world.get::<Fixtures>(uid).unwrap();
        let other_pose = physics_pose(pose);
        if fixtures.fixtures.iter().any(|(_, door)| {
            door.hard
                && other_fixtures.fixtures.iter().any(|(_, other)| {
                    other.hard
                        && door.layers_overlap(other)
                        && door
                            .shape
                            .aabb(door_pose)
                            .overlaps(&other.shape.aabb(other_pose))
                })
        }) {
            return true;
        }
    }
    false
}

fn physics_pose(transform: &Transform) -> PhysicsTransform {
    PhysicsTransform::new(
        to_physics(transform.world_position()),
        transform.world_rotation() as f32,
    )
}
