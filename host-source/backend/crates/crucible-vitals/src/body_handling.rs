//! Round-scoped reservations for moving and securing physical bodies.

use std::collections::BTreeMap;

use crate::patient_storage::{self, PatientStorage};
use crate::{VitalState, Vitals, movement::update_movement_eligibility};
use crucible_access::{check_access, check_worn_access};
use crucible_ecs::{Cancellable, Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionEligibility, ActionStage, InteractionKind, InteractionRequest,
    active_hand_item, check_actor_action, check_reach,
};
use crucible_items::Item;
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundPhaseChanged};
use crucible_map::{MapGrid, Transform, Vec2 as MapVec2, get_tile, set_parent_with};
use crucible_physics::ecs::{Fixtures, Physics, to_physics};
use crucible_physics::{BodyType, InputMover, Vec2};
use crucible_players::{
    ConnectionId, NetUserId, PlayerControlled, PlayerDetached, Players, SessionStatus,
};
use crucible_replication::{ButtonState, InputCommandReceived};

const USE_RANGE: f32 = 1.5;
const TOW_RANGE: f32 = 2.0;
const TOW_DISTANCE: f32 = 0.7;
const TOW_SPEED: f32 = 2.75;
// Allow the wheeled frame to maintain walking speed after floor friction.
// Running, obstructions and the standard 2 m handle limit still separate it.
const STRETCHER_TOW_SPEED: f32 = 3.25;
const SEAT_RANGE: f32 = 0.75;
const SEAT_RELEASE_RANGE: f32 = 0.9;

#[derive(Default)]
struct Towable;
impl Component for Towable {}

#[derive(Default)]
struct Strap;
impl Component for Strap {}

#[derive(Default)]
struct Stretcher;
impl Component for Stretcher {}

#[derive(Clone, PartialEq, Eq)]
struct Control {
    user: NetUserId,
    connection: ConnectionId,
    generation: u64,
    round: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    Tow,
    Buckle {
        strap: EntityUid,
    },
    Medical {
        chamber: EntityUid,
        storage: PatientStorage,
    },
}

#[derive(Clone, PartialEq, Eq)]
struct Reservation {
    actor: EntityUid,
    control: Control,
    body_control: Option<Control>,
    hold: Hold,
}

type OnMedicalRelease = fn(&mut World, EntityUid);

struct Handling {
    // An attendant can grip the other end without taking the driver's
    // reservation. Only the driver integrates the frame, never both players.
    helpers: BTreeMap<EntityUid, (EntityUid, Control)>,
    reservations: BTreeMap<EntityUid, Reservation>,
    on_medical_release: OnMedicalRelease,
}

/// Authoritative associations only. Clients still need visibility of both ends.
pub fn stretcher_grips(
    world: &World,
) -> impl Iterator<Item = (EntityUid, EntityUid, Option<EntityUid>)> + '_ {
    world.resource::<Handling>().into_iter().flat_map(move |h| {
        h.reservations
            .iter()
            .filter(move |&(&bed, hold)| hold.hold == Hold::Tow && world.has::<Stretcher>(bed))
            .map(move |(&bed, hold)| (bed, hold.actor, h.helpers.get(&bed).map(|helper| helper.0)))
    })
}

/// Returns the current towing actor for a body.
pub fn dragged_by(world: &World, body: EntityUid) -> Option<EntityUid> {
    let reservation = world.resource::<Handling>()?.reservations.get(&body)?;
    (reservation.hold == Hold::Tow).then_some(reservation.actor)
}

pub fn towed_body(world: &World, actor: EntityUid) -> Option<EntityUid> {
    world
        .resource::<Handling>()?
        .reservations
        .iter()
        .find_map(|(&body, hold)| (hold.actor == actor && hold.hold == Hold::Tow).then_some(body))
}

pub fn handoff_towed_body(
    world: &mut World,
    actor: EntityUid,
    body: EntityUid,
    receiver: EntityUid,
) -> bool {
    let valid = world
        .resource::<Handling>()
        .and_then(|handling| handling.reservations.get(&body))
        .is_some_and(|hold| {
            hold.actor == actor
                && hold.hold == Hold::Tow
                && control(world, actor).as_ref() == Some(&hold.control)
                && control(world, body) == hold.body_control
        });
    if !valid
        || world.has::<Stretcher>(body)
            && world
                .resource::<Handling>()
                .unwrap()
                .reservations
                .values()
                .any(|r| r.hold == Hold::Buckle { strap: body })
        || !towable(world, body)
        || !within_reach(world, actor, body, TOW_RANGE)
        || set_parent_with(world, body, receiver, MapVec2::ZERO, 0.0).is_err()
    {
        return false;
    }
    release(world, body);
    true
}

/// Returns the strap currently reserved by a seated body.
pub fn buckled_to(world: &World, body: EntityUid) -> Option<EntityUid> {
    match world.resource::<Handling>()?.reservations.get(&body)?.hold {
        Hold::Buckle { strap } => Some(strap),
        Hold::Tow | Hold::Medical { .. } => None,
    }
}

pub fn has_strap(world: &World, entity: EntityUid) -> bool {
    world.has::<Strap>(entity)
}

/// Returns the patient in the chamber's current body-handling reservation.
pub fn stored_patient(world: &World, chamber: EntityUid) -> Option<EntityUid> {
    let (body, _) = medical_occupant(world, chamber)?;
    Some(body)
}

pub fn treatment_patient(world: &World, chamber: EntityUid) -> Option<EntityUid> {
    let (body, operator) = medical_occupant(world, chamber)?;
    (world.get::<Vitals>(operator)?.state() == VitalState::Alive
        && check_worn_access(world, operator, chamber))
    .then_some(body)
}

pub fn medical_chamber(world: &World, body: EntityUid) -> Option<EntityUid> {
    let Hold::Medical { chamber, .. } = world.resource::<Handling>()?.reservations.get(&body)?.hold
    else {
        return None;
    };
    Some(chamber)
}

fn medical_occupant(world: &World, chamber: EntityUid) -> Option<(EntityUid, EntityUid)> {
    let storage = patient_storage::supported(world, chamber)?;
    let hold = Hold::Medical { chamber, storage };
    world
        .resource::<Handling>()?
        .reservations
        .iter()
        .find_map(|(&body, reservation)| {
            (reservation.hold == hold
                && medical_body_current(world, body, chamber, storage, reservation))
            .then_some((body, reservation.actor))
        })
}

fn control(world: &World, actor: EntityUid) -> Option<Control> {
    if world.terminating_or_deleted(actor) {
        return None;
    }
    let phase = world.resource::<CurrentRoundPhase>()?;
    if phase.phase != RoundPhase::InRound {
        return None;
    }
    let user = &world.get::<PlayerControlled>(actor)?.user;
    let session = world.resource::<Players>()?.session(user)?;
    (session.status() == SessionStatus::InGame && session.entity() == Some(actor)).then(|| {
        Control {
            user: user.clone(),
            connection: session.connection(),
            generation: session.control_generation(),
            round: phase.round,
        }
    })
}

fn can_act(world: &mut World, actor: EntityUid) -> bool {
    !world
        .get::<Vitals>(actor)
        .is_some_and(|vitals| vitals.state() != VitalState::Alive)
        && check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_ok()
}

fn within_reach(world: &World, actor: EntityUid, target: EntityUid, range: f32) -> bool {
    check_reach(
        world,
        InteractionRequest {
            actor,
            target,
            kind: InteractionKind::Hand,
            range,
        },
    )
    .is_ok()
}

fn movable(world: &World, body: EntityUid) -> bool {
    !world.terminating_or_deleted(body)
        && !world.has::<Item>(body)
        && world.get::<Transform>(body).is_some_and(|transform| {
            !transform.anchored()
                && transform.parent().is_some()
                && (transform.parent() == transform.grid_uid()
                    || transform.parent() == transform.map_uid())
        })
        && world.get::<Physics>(body).is_some_and(|physics| {
            physics.can_collide
                && matches!(
                    physics.body_type,
                    BodyType::Dynamic | BodyType::KinematicController
                )
        })
        && world
            .get::<Fixtures>(body)
            .is_some_and(|fixtures| fixtures.fixtures.iter().any(|(_, fixture)| fixture.hard))
}

fn towable(world: &World, body: EntityUid) -> bool {
    movable(world, body)
        && match world.get::<Vitals>(body) {
            Some(vitals) => vitals.state() != VitalState::Alive,
            None => world.has::<Towable>(body),
        }
}

fn seatable(world: &World, body: EntityUid) -> bool {
    movable(world, body)
        && world
            .get::<Vitals>(body)
            .is_some_and(|vitals| vitals.state() != VitalState::Dead)
}

fn set_velocity(world: &mut World, body: EntityUid, desired: Vec2) {
    if let Some(physics) = world.get_mut::<Physics>(body)
        && physics.linear_velocity != desired
    {
        physics.linear_velocity = desired;
        world.dirty::<Physics>(body);
    }
}

fn release(world: &mut World, body: EntityUid) {
    let handling = world.resource_mut::<Handling>().unwrap();
    handling.helpers.remove(&body);
    let Some(reservation) = handling.reservations.remove(&body) else {
        return;
    };
    if let Hold::Medical { chamber, .. } = reservation.hold {
        (handling.on_medical_release)(world, chamber);
    }
    if world.terminating_or_deleted(body) {
        return;
    }
    match reservation.hold {
        // Drop the tow's last velocity command as soon as its reservation expires.
        Hold::Tow => set_velocity(world, body, Vec2::ZERO),
        Hold::Buckle { .. } | Hold::Medical { .. } => {
            update_movement_eligibility(world, body);
        }
    }
}

fn toggle_tow(world: &mut World, actor: EntityUid, target: EntityUid, owner: Control) {
    if dragged_by(world, target) == Some(actor) {
        release(world, target);
        return;
    }
    let state = world.resource::<Handling>().unwrap();
    if let Some((&bed, _)) = state.helpers.iter().find(|(_, h)| h.0 == actor) {
        if bed == target {
            world
                .resource_mut::<Handling>()
                .unwrap()
                .helpers
                .remove(&bed);
        }
        return;
    }
    if actor == target || !towable(world, target) || !within_reach(world, actor, target, USE_RANGE)
    {
        return;
    }
    let held = &world.resource::<Handling>().unwrap().reservations;
    if held.contains_key(&actor)
        || world
            .resource::<Handling>()
            .unwrap()
            .helpers
            .values()
            .any(|h| h.0 == target)
        || held
            .values()
            .any(|r| r.hold == Hold::Tow && (r.actor == actor || r.actor == target))
    {
        return;
    }
    if let Some(reservation) = held.get(&target) {
        if reservation.hold == Hold::Tow && world.has::<Stretcher>(target) {
            world
                .resource_mut::<Handling>()
                .unwrap()
                .helpers
                .entry(target)
                .or_insert((actor, owner));
        }
        return;
    }
    let body_control = control(world, target);
    world
        .resource_mut::<Handling>()
        .unwrap()
        .reservations
        .insert(
            target,
            Reservation {
                actor,
                control: owner,
                body_control,
                hold: Hold::Tow,
            },
        );
}

fn use_strap(world: &mut World, actor: EntityUid, strap: EntityUid, owner: Control) {
    if !world.has::<Strap>(strap) || !within_reach(world, actor, strap, USE_RANGE) {
        return;
    }
    let hold = Hold::Buckle { strap };
    let held = &world.resource::<Handling>().unwrap().reservations;
    if let Some((&body, reservation)) = held.iter().find(|(_, r)| r.hold == hold) {
        if actor == body || actor == reservation.actor {
            release(world, body);
        }
        return;
    }

    let tow = held
        .iter()
        .find(|(_, r)| r.actor == actor && r.hold == Hold::Tow);
    let body = tow.map_or(actor, |(&body, _)| body);
    if (tow.is_none() && held.contains_key(&actor))
        || !seatable(world, body)
        || !within_reach(world, body, strap, SEAT_RANGE)
        || !within_reach(world, actor, body, TOW_RANGE)
        || tow.is_some_and(|(_, r)| {
            r.control != owner || r.body_control != control(world, body) || !towable(world, body)
        })
    {
        return;
    }
    let body_control = control(world, body);
    let held = &mut world.resource_mut::<Handling>().unwrap().reservations;
    held.insert(
        body,
        Reservation {
            actor,
            control: owner,
            body_control,
            hold,
        },
    );
    set_velocity(world, body, Vec2::ZERO);
    update_movement_eligibility(world, body);
}

fn body_supported(
    world: &World,
    body: EntityUid,
    chamber: EntityUid,
    storage: PatientStorage,
) -> bool {
    movable(world, body)
        && world.get::<Transform>(body).is_some_and(|pose| {
            pose.parent() == Some(storage.grid)
                && get_tile(
                    world,
                    storage.grid,
                    MapGrid::tile_indices(pose.local_position()),
                )
                .is_some_and(|tile| !tile.is_empty())
        })
        && within_reach(world, body, chamber, SEAT_RANGE)
}

fn medical_body_current(
    world: &World,
    body: EntityUid,
    chamber: EntityUid,
    storage: PatientStorage,
    reservation: &Reservation,
) -> bool {
    control(world, reservation.actor).as_ref() == Some(&reservation.control)
        && control(world, body) == reservation.body_control
        && body_supported(world, body, chamber, storage)
        && world
            .get::<Vitals>(body)
            .is_some_and(|vitals| storage.kind.retains(vitals.state()))
}

fn can_reach_chamber(
    world: &World,
    actor: EntityUid,
    chamber: EntityUid,
    storage: PatientStorage,
) -> bool {
    active_hand_item(world, actor) == Ok(None)
        && world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(storage.grid)
        && within_reach(world, actor, chamber, USE_RANGE)
}

fn use_patient_storage(world: &mut World, actor: EntityUid, chamber: EntityUid, owner: Control) {
    let Some(storage) = patient_storage::supported(world, chamber) else {
        return;
    };
    let hold = Hold::Medical { chamber, storage };
    let occupant = world
        .resource::<Handling>()
        .unwrap()
        .reservations
        .iter()
        .find_map(|(&body, reservation)| (reservation.hold == hold).then_some(body));
    if !can_reach_chamber(world, actor, chamber, storage)
        || (occupant != Some(actor) && !check_access(world, actor, chamber))
        || !can_act(world, actor)
        || control(world, actor).as_ref() != Some(&owner)
        || patient_storage::supported(world, chamber) != Some(storage)
        || !can_reach_chamber(world, actor, chamber, storage)
    {
        return;
    }

    let held = &world.resource::<Handling>().unwrap().reservations;
    let tow = held
        .iter()
        .find(|(_, reservation)| reservation.actor == actor && reservation.hold == Hold::Tow);
    if let Some((&body, _)) = held
        .iter()
        .find(|(_, reservation)| reservation.hold == hold)
    {
        if Some(body) == occupant && tow.is_none() {
            release(world, body);
        }
        return;
    }
    if occupant.is_some() {
        return;
    }
    let Some((&body, tow)) = tow else {
        return;
    };
    let body_control = control(world, body);
    if tow.control != owner
        || tow.body_control != body_control
        || !within_reach(world, actor, body, TOW_RANGE)
        || !body_supported(world, body, chamber, storage)
        || !world
            .get::<Vitals>(body)
            .is_some_and(|vitals| storage.kind.accepts(vitals.state()))
    {
        return;
    }
    world
        .resource_mut::<Handling>()
        .unwrap()
        .reservations
        .insert(
            body,
            Reservation {
                actor,
                control: owner,
                body_control,
                hold,
            },
        );
    set_velocity(world, body, Vec2::ZERO);
    update_movement_eligibility(world, body);
}

fn receive(world: &mut World, actor: EntityUid, input: &InputCommandReceived) {
    let function = input.function.as_ref();
    if input.state != ButtonState::Down || !matches!(function, "TryPullObject" | "Use") {
        return;
    }
    let Some((connection, binding)) = input.origin else {
        return;
    };
    let Some(owner) = control(world, actor) else {
        return;
    };
    if connection != owner.connection
        || binding.entity != actor
        || binding.generation != owner.generation
        || binding.round != owner.round
    {
        return;
    }
    let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
        return;
    };
    if function == "Use" && !has_strap(world, target) && !world.has::<PatientStorage>(target) {
        return;
    }
    if !can_act(world, actor) {
        return;
    }
    if function == "Use"
        && world
            .resource::<Handling>()
            .unwrap()
            .helpers
            .values()
            .any(|h| h.0 == actor)
    {
        return;
    }
    match function {
        "TryPullObject" => toggle_tow(world, actor, target, owner),
        "Use" if world.has::<PatientStorage>(target) => {
            use_patient_storage(world, actor, target, owner);
        }
        "Use" => use_strap(world, actor, target, owner),
        _ => {}
    }
}

// Keep the patient in grid space. Parenting a player to the stretcher would
// delete the player with the frame and change the client's movement reference.
// Only the frame is pulled and integrated by physics. Never bridge a gap, a
// change of grid, a blocked interaction or an expired reservation.
fn follow_stretcher(world: &mut World, body: EntityUid, strap: EntityUid) -> bool {
    if !movable(world, strap) || !world.has::<Towable>(strap) {
        return false;
    }
    let frame = world.get::<Transform>(strap).unwrap();
    let patient = world.get::<Transform>(body).unwrap();
    if patient.parent() != frame.parent() {
        return false;
    }
    let point = frame.world_position();
    if patient.world_position() != point
        && crucible_map::set_world_position(world, body, point).is_err()
    {
        return false;
    }
    set_velocity(world, body, Vec2::ZERO);
    true
}

fn update_hold(world: &mut World, body: EntityUid, reservation: &Reservation) {
    let actor = reservation.actor;
    if let Hold::Medical { chamber, storage } = reservation.hold {
        let valid = check_access(world, actor, chamber)
            && patient_storage::supported(world, chamber) == Some(storage)
            && medical_body_current(world, body, chamber, storage, reservation);
        if !valid
            && world
                .resource::<Handling>()
                .unwrap()
                .reservations
                .get(&body)
                == Some(reservation)
        {
            release(world, body);
        }
        return;
    }
    if control(world, actor).as_ref() != Some(&reservation.control)
        || control(world, body) != reservation.body_control
        || !can_act(world, actor)
    {
        release(world, body);
        return;
    }
    match reservation.hold {
        Hold::Tow if towable(world, body) && within_reach(world, actor, body, TOW_RANGE) => {
            let actor_point = world.get::<Transform>(actor).unwrap().world_position();
            let body_point = world.get::<Transform>(body).unwrap().world_position();
            let offset = to_physics(actor_point - body_point);
            let distance = offset.length();
            let correction = (distance - TOW_DISTANCE).max(0.0);
            let desired = if correction > 0.0 {
                let speed = if world.has::<Stretcher>(body) {
                    STRETCHER_TOW_SPEED
                } else {
                    TOW_SPEED
                };
                offset * ((correction * 4.0).min(speed) / distance)
            } else {
                Vec2::ZERO
            };
            // The physics phase integrates this world-space command through solid contacts.
            set_velocity(world, body, desired);
        }
        Hold::Buckle { strap }
            if seatable(world, body)
                && world.has::<Strap>(strap)
                && within_reach(world, body, strap, SEAT_RELEASE_RANGE) =>
        {
            if world.has::<Stretcher>(strap) && !follow_stretcher(world, body, strap) {
                release(world, body);
            }
        }
        _ => release(world, body),
    }
}

struct BodyHandlingSystem(OnMedicalRelease);

impl System for BodyHandlingSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(Handling {
            reservations: BTreeMap::new(),
            helpers: BTreeMap::new(),
            on_medical_release: self.0,
        });
        init.subscribe::<PlayerControlled, InputCommandReceived, _>(|world, actor, input| {
            receive(world, actor, input);
        });
        init.subscribe::<InputMover, ActionEligibility, _>(|world, body, request| {
            if request.action() == "move"
                && world
                    .resource::<Handling>()
                    .unwrap()
                    .reservations
                    .get(&body)
                    .is_some_and(|reservation| reservation.hold != Hold::Tow)
            {
                request.cancel();
            }
        });
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, actor, _| {
            world
                .resource_mut::<Handling>()
                .unwrap()
                .helpers
                .retain(|_, h| h.0 != actor);
            let held: Vec<_> = world
                .resource::<Handling>()
                .unwrap()
                .reservations
                .iter()
                .filter(|&(&body, reservation)| body == actor || reservation.actor == actor)
                .map(|(&body, _)| body)
                .collect();
            for body in held {
                release(world, body);
            }
        });
        init.subscribe_broadcast::<RoundPhaseChanged, _>(|world, phase| {
            if phase.from == RoundPhase::InRound && phase.to != RoundPhase::InRound {
                let held: Vec<_> = world
                    .resource::<Handling>()
                    .unwrap()
                    .reservations
                    .keys()
                    .copied()
                    .collect();
                for body in held {
                    release(world, body);
                }
            }
        });
    }

    fn update(&mut self, world: &mut World, _frame_time: f32) {
        let held = world.resource::<Handling>().unwrap();
        if held.reservations.is_empty() {
            return;
        }
        for (body, reservation) in held.reservations.clone() {
            update_hold(world, body, &reservation);
            let helper = world
                .resource::<Handling>()
                .unwrap()
                .helpers
                .get(&body)
                .cloned();
            if let Some((actor, owner)) = helper
                && (control(world, actor).as_ref() != Some(&owner)
                    || !can_act(world, actor)
                    || !within_reach(world, actor, body, TOW_RANGE)
                    || world
                        .resource::<Handling>()
                        .unwrap()
                        .reservations
                        .contains_key(&actor))
            {
                world
                    .resource_mut::<Handling>()
                    .unwrap()
                    .helpers
                    .remove(&body);
            }
        }
    }
}

/// Registers towing, seat straps and the round-scoped handling lifecycle.
pub fn register(ctx: &mut RegisterContext<'_>, on_medical_release: OnMedicalRelease) {
    ctx.component(ComponentSpec::<Towable>::new("StationTowable").from_default())
        .component(ComponentSpec::<Strap>::new("StationStrap").from_default())
        .component(ComponentSpec::<Stretcher>::new("StationStretcher").from_default())
        .system(BodyHandlingSystem(on_medical_release));
}
