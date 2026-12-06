use crucible_ecs::{EntityUid, World};
use crucible_loop::RoundPhase;
use crucible_players::{Players, SessionStatus};

use crate::{
    AdmissionContext, AdmissionResult, Mind, ObserverActions, PrivateRole, RoleError,
    admission::spawn_observer, assigned_mind, bind_body, current_round, is_authoritative,
    live_session, state, with_assignment_guard,
};

/// Transfers the current crew member to their hub's configured observer body.
/// Callers decide when observation is allowed for the original body.
pub fn begin_temporary_observation(
    world: &mut World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<EntityUid, RoleError> {
    with_assignment_guard(world, context, |world| {
        let (mind_uid, hub) = eligible_crew(world, context, body)?;
        let observer = spawn_observer(world, hub)?;
        let result = (|| {
            // Spawning and placing the avatar can run callbacks.
            if eligible_crew(world, context, body)? != (mind_uid, hub) {
                return Err(RoleError::MissingAssignment);
            }
            world
                .get_mut::<Mind>(mind_uid)
                .ok_or(RoleError::MissingAssignment)?
                .temporary_observer = Some(observer);
            bind_observation_target(world, context, observer)
        })();
        if result.is_err() {
            if let Some(mind) = world.get_mut::<Mind>(mind_uid)
                && mind.temporary_observer == Some(observer)
            {
                mind.temporary_observer = None;
            }
            world.delete(observer);
        }
        result.map(|()| observer)
    })
}

/// Tests whether this exact body still has a temporary observer reservation
/// in the current round. The owner may be offline or detached.
pub fn temporary_observation_is_reserved(world: &World, body: EntityUid) -> bool {
    reservation(world, body).is_some()
}

/// Finds the connected owner of this reserved body only while they control
/// the original observation avatar. Reconnection can change the context.
pub fn temporary_observer_for_body(world: &World, body: EntityUid) -> Option<AdmissionContext> {
    let mind = reservation(world, body)?;
    let connection = world
        .resource::<Players>()?
        .session(&mind.user)?
        .connection();
    let context = AdmissionContext::capture(world, &mind.user, connection).ok()?;
    observed_body_is_current(world, &context, body).then_some(context)
}

/// Checks the round, original body and current live observer binding.
pub fn observed_body_is_current(
    world: &World,
    context: &AdmissionContext,
    body: EntityUid,
) -> bool {
    current_observer(world, context, body).is_ok()
}

/// Finds the original body for the participant's exact current observation avatar.
pub fn temporary_observed_body(
    world: &World,
    context: &AdmissionContext,
    observer: EntityUid,
) -> Option<EntityUid> {
    let (_, mind) = assigned_mind(world, context).ok()?;
    let (_, current) = current_observer(world, context, mind.body).ok()?;
    (current == observer).then_some(mind.body)
}

/// Permanently leaves observation for an unowned guest body in this round.
/// The caller authorizes the offer and the original body's eligibility.
pub fn claim_guest_body(
    world: &mut World,
    context: &AdmissionContext,
    original: EntityUid,
    guest: EntityUid,
    assignment: PrivateRole,
) -> Result<AdmissionResult, RoleError> {
    transfer_observation(world, context, original, guest, |mind| {
        // The departed job's vacancy remains occupied for the rest of the round.
        mind.public_role = None;
        mind.private_roles.clear();
        mind.private_roles.insert(assignment.id.clone(), assignment);
    })
}

/// Transfers a current ordinary observer with no crew job into an unowned guest body.
/// The caller authorizes the concrete offer. No public job slot is assigned.
pub fn claim_observer_guest_body(
    world: &mut World,
    context: &AdmissionContext,
    observer: EntityUid,
    guest: EntityUid,
    assignment: PrivateRole,
) -> Result<AdmissionResult, RoleError> {
    with_assignment_guard(world, context, |world| {
        live_session(world, context)?;
        require_in_round(world)?;
        let (mind_uid, mind) = assigned_mind(world, context)?;
        if mind.body != observer
            || mind.public_role.is_some()
            || mind.temporary_observer.is_some()
            || !world.has::<ObserverActions>(observer)
            || !is_authoritative(world, context, observer)
        {
            return Err(RoleError::NotOwner);
        }
        require_unowned_body(world, context, guest)?;
        bind_observation_target(world, context, guest)?;
        let mind = world
            .get_mut::<Mind>(mind_uid)
            .ok_or(RoleError::MissingAssignment)?;
        mind.body = guest;
        mind.private_roles.clear();
        mind.private_roles.insert(assignment.id.clone(), assignment);
        let result = mind.result(mind_uid, false);
        world.delete(observer);
        Ok(result)
    })
}

/// Restores a crew participant from observation into a distinct unowned body.
/// The caller verifies that the current round permits the replacement.
pub fn replace_observed_body(
    world: &mut World,
    context: &AdmissionContext,
    original: EntityUid,
    replacement: EntityUid,
) -> Result<AdmissionResult, RoleError> {
    transfer_observation(world, context, original, replacement, |_| {})
}

fn transfer_observation(
    world: &mut World,
    context: &AdmissionContext,
    original: EntityUid,
    replacement: EntityUid,
    update_assignment: impl FnOnce(&mut Mind),
) -> Result<AdmissionResult, RoleError> {
    with_assignment_guard(world, context, |world| {
        let (mind_uid, observer) = current_observer(world, context, original)?;
        require_unowned_body(world, context, replacement)?;
        bind_observation_target(world, context, replacement)?;
        let mind = world
            .get_mut::<Mind>(mind_uid)
            .ok_or(RoleError::MissingAssignment)?;
        mind.body = replacement;
        mind.temporary_observer = None;
        update_assignment(mind);
        let result = mind.result(mind_uid, false);
        world.delete(observer);
        Ok(result)
    })
}

fn require_unowned_body(
    world: &World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<(), RoleError> {
    if world.terminating_or_deleted(body) || world.has::<ObserverActions>(body) {
        return Err(RoleError::MissingBody);
    }
    if world
        .resource::<Players>()
        .and_then(|players| players.user_of(body))
        .is_some()
        || world
            .query::<Mind>()
            .into_snapshot()
            .into_iter()
            .any(|uid| {
                world
                    .get::<Mind>(uid)
                    .is_some_and(|mind| mind.round == context.round && mind.body == body)
            })
    {
        return Err(RoleError::NotOwner);
    }
    Ok(())
}

/// Returns the current observer to their original body and releases the avatar.
/// Callers must first validate that the body is ready to be controlled.
pub fn return_from_observation(
    world: &mut World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<(), RoleError> {
    with_assignment_guard(world, context, |world| {
        let (mind_uid, observer) = current_observer(world, context, body)?;
        bind_observation_target(world, context, body)?;
        world
            .get_mut::<Mind>(mind_uid)
            .ok_or(RoleError::MissingAssignment)?
            .temporary_observer = None;
        world.delete(observer);
        Ok(())
    })
}

fn eligible_crew(
    world: &World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<(EntityUid, EntityUid), RoleError> {
    live_session(world, context)?;
    require_in_round(world)?;
    let (uid, mind) = assigned_mind(world, context)?;
    if mind.temporary_observer.is_some() {
        return Err(RoleError::AlreadyAssigned);
    }
    if mind.public_role.is_none() || !is_authoritative(world, context, body) {
        return Err(RoleError::NotOwner);
    }
    Ok((uid, mind.hub))
}

fn current_observer(
    world: &World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<(EntityUid, EntityUid), RoleError> {
    let session = live_session(world, context)?;
    require_in_round(world)?;
    let (mind_uid, mind) = assigned_mind(world, context)?;
    if mind.body != body {
        return Err(RoleError::NotOwner);
    }
    let observer = mind
        .temporary_observer
        .ok_or(RoleError::MissingAssignment)?;
    if world.terminating_or_deleted(body) || !is_observation_avatar(world, observer) {
        return Err(RoleError::MissingBody);
    }
    if session.status != SessionStatus::InGame
        || session.body != Some(observer)
        || !retains_body(world, context, observer)
    {
        return Err(RoleError::NotOwner);
    }
    Ok((mind_uid, observer))
}

fn reservation(world: &World, body: EntityUid) -> Option<&Mind> {
    let round = current_round(world).ok()?;
    if round.phase != RoundPhase::InRound || world.terminating_or_deleted(body) {
        return None;
    }
    state(world)
        .ok()?
        .minds
        .iter()
        .find_map(|((bound_round, _), &uid)| {
            if *bound_round != round.round || world.terminating_or_deleted(uid) {
                return None;
            }
            world.get::<Mind>(uid).filter(|mind| {
                mind.body == body
                    && mind
                        .temporary_observer
                        .is_some_and(|observer| is_observation_avatar(world, observer))
            })
        })
}

fn is_observation_avatar(world: &World, observer: EntityUid) -> bool {
    !world.terminating_or_deleted(observer) && world.has::<ObserverActions>(observer)
}

fn require_in_round(world: &World) -> Result<(), RoleError> {
    if current_round(world)?.phase != RoundPhase::InRound {
        return Err(RoleError::WrongPhase);
    }
    Ok(())
}

fn retains_body(world: &World, context: &AdmissionContext, body: EntityUid) -> bool {
    world.resource::<Players>().is_some_and(|players| {
        players
            .session(&context.user)
            .and_then(|session| session.entity())
            == Some(body)
            && players.user_of(body) == Some(&context.user)
    })
}

fn bind_observation_target(
    world: &mut World,
    context: &AdmissionContext,
    target: EntityUid,
) -> Result<(), RoleError> {
    let result = bind_body(world, context, target);
    // An attach callback can disconnect after the replacement has taken
    // effect. Keep the binding PlayerManager will restore on the next login.
    if result.is_err()
        && !world.terminating_or_deleted(target)
        && current_round(world)
            .is_ok_and(|phase| phase.phase == RoundPhase::InRound && phase.round == context.round)
        && retains_body(world, context, target)
    {
        return Ok(());
    }
    result
}

#[cfg(test)]
#[path = "observation_tests.rs"]
mod tests;
