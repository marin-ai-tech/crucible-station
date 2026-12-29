use std::collections::{HashMap, HashSet};

use crucible_ecs::{EntityUid, World};
use crucible_loop::{RoundPhase, SimTime};
use crucible_players::{ConnectionId, NetUserId, PlayerManager, Players, SessionStatus};

use crate::{
    AdmissionContext, AdmissionRequest, AdmissionResult, AdmissionSelection, Mind, ObserverActions,
    PrivateRole, RoleError, RoleHub, admission::spawn_observer, assigned_mind, bind_body, catalog,
    current_round, is_authoritative, key, live_session, state, state_mut, with_assignment_guard,
};

/// Pending consent for an observer whose current transport supports medical choices.
/// Without this resource, the existing automatic return remains in force.
#[derive(Default)]
pub struct ReviveOffers {
    eligible: HashSet<(NetUserId, ConnectionId)>,
    pending: HashMap<EntityUid, ReviveOffer>,
}

#[derive(Clone, Debug)]
pub struct ReviveOffer {
    pub observer: AdmissionContext,
    pub original: EntityUid,
    pub destination: EntityUid,
    /// 0 is treatment, 1 is cloning.
    pub source: u64,
    pub expires: u32,
    pub clinician: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReviveOfferError {
    Expired,
    NoAccess,
    NoCharacter,
}

impl ReviveOffers {
    pub fn has_pending(world: &World, original: EntityUid) -> bool {
        world
            .resource::<Self>()
            .is_some_and(|offers| offers.pending.contains_key(&original))
    }

    pub fn sync(world: &mut World, eligible: HashSet<(NetUserId, ConnectionId)>) {
        if let Some(offers) = world.resource_mut::<Self>() {
            offers.eligible = eligible;
        } else {
            world.insert_resource(Self {
                eligible,
                pending: HashMap::new(),
            });
        }
    }

    pub fn for_user<'a>(world: &'a World, user: &NetUserId) -> Option<&'a ReviveOffer> {
        world.resource::<Self>()?.pending.values().find(|offer| {
            &offer.observer.user == user
                && world.current_tick().0 < offer.expires
                && observed_body_is_current(world, &offer.observer, offer.original)
        })
    }

    pub fn begin(
        world: &mut World,
        observer: &AdmissionContext,
        original: EntityUid,
        destination: EntityUid,
        source: u64,
        clinician: String,
    ) -> bool {
        let Some(offers) = world.resource::<Self>() else {
            return false;
        };
        if !offers
            .eligible
            .contains(&(observer.user.clone(), observer.connection))
            || offers.pending.contains_key(&original)
            || !observed_body_is_current(world, observer, original)
        {
            return false;
        }
        let Some(rate) = world.resource::<SimTime>().map(SimTime::tick_rate) else {
            return false;
        };
        let Some(expires) = rate
            .checked_mul(30)
            .and_then(|span| world.current_tick().0.checked_add(span))
        else {
            return false;
        };
        let clinician = clinician
            .chars()
            .scan(0, |bytes, character| {
                *bytes += character.len_utf8();
                (*bytes <= 96).then_some(character)
            })
            .collect();
        let offer = ReviveOffer {
            observer: observer.clone(),
            original,
            destination,
            source,
            expires,
            clinician,
        };
        world
            .resource_mut::<Self>()
            .unwrap()
            .pending
            .insert(original, offer);
        true
    }

    pub fn choice(
        world: &mut World,
        user: &NetUserId,
        connection: ConnectionId,
        body: u32,
        accept: bool,
    ) -> Result<Option<ReviveOffer>, ReviveOfferError> {
        let original = world
            .resource::<Self>()
            .and_then(|offers| {
                offers.pending.keys().copied().find(|&entity| {
                    world
                        .net_entity(entity)
                        .is_some_and(|net| net.raw() == body)
                })
            })
            .ok_or(ReviveOfferError::Expired)?;
        let offer = world
            .resource::<Self>()
            .and_then(|offers| offers.pending.get(&original))
            .cloned()
            .ok_or(ReviveOfferError::Expired)?;
        if offer.observer.user != *user {
            return Err(ReviveOfferError::NoAccess);
        }
        if world.current_tick().0 >= offer.expires {
            Self::finish(world, original);
            return Err(ReviveOfferError::Expired);
        }
        let context = AdmissionContext::capture(world, user, connection)
            .map_err(|_| ReviveOfferError::NoCharacter)?;
        if context != offer.observer || !observed_body_is_current(world, &context, original) {
            return Err(ReviveOfferError::NoAccess);
        }
        if !accept {
            Self::finish(world, original);
            return Ok(None);
        }
        Ok(Some(offer))
    }

    pub fn finish(world: &mut World, original: EntityUid) {
        if let Some(offers) = world.resource_mut::<Self>() {
            offers.pending.remove(&original);
        }
    }

    pub fn expire(world: &mut World) {
        let expired = world
            .resource::<Self>()
            .map(|offers| {
                offers
                    .pending
                    .iter()
                    .filter_map(|(&body, offer)| {
                        (world.current_tick().0 >= offer.expires
                            || !observed_body_is_current(world, &offer.observer, body))
                        .then_some(body)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for body in expired {
            Self::finish(world, body);
        }
    }
}

/// Admits a participant of the running round who has no body as an observer: the observer body of
/// the only live hub whose slot set describes
/// one, bound to the session without a public role and without a vacancy. A repeated call returns
/// the same body. Without such a hub: [`RoleError::ObserverUnavailable`]; with several:
/// [`RoleError::AmbiguousHub`]. A later late join of the same participant removes the observer
/// body and runs the ordinary admission ([`crate::admit`]).
pub fn admit_observer(
    world: &mut World,
    context: &AdmissionContext,
) -> Result<EntityUid, RoleError> {
    live_session(world, context)?;
    require_in_round(world)?;
    let hub = observer_hub(world)?;
    let request = AdmissionRequest {
        context: context.clone(),
        hub,
        tick: world.current_tick(),
        selection: AdmissionSelection::Observe,
    };
    crate::admit(world, &request).map(|admission| admission.body)
}

/// Whether [`admit_observer`] has a hub to admit to: exactly one live hub describes an observer
/// body.
pub fn observer_available(world: &World) -> bool {
    observer_hub(world).is_ok()
}

/// The observer body of `user` admitted by [`admit_observer`] in the current round, if the user
/// is still a plain observer (no role, no temporary observation).
pub fn admitted_observer(world: &World, user: &NetUserId) -> Option<EntityUid> {
    let round = current_round(world).ok()?.round;
    let uid = *state(world).ok()?.minds.get(&(round, user.clone()))?;
    if world.terminating_or_deleted(uid) {
        return None;
    }
    let mind = world.get::<Mind>(uid)?;
    (is_plain_observer(world, mind) && !world.terminating_or_deleted(mind.body))
        .then_some(mind.body)
}

/// The only live hub whose slot set has an observer body.
fn observer_hub(world: &World) -> Result<EntityUid, RoleError> {
    let catalog = catalog(world)?;
    let mut hubs = world
        .query::<RoleHub>()
        .into_snapshot()
        .into_iter()
        .filter(|&uid| !world.terminating_or_deleted(uid))
        .filter_map(|uid| {
            let hub = world.get::<RoleHub>(uid)?;
            catalog
                .slot_sets
                .get(hub.slot_set())
                .and_then(|slots| slots.observer.as_ref())
                .filter(|observer| catalog.observers.contains_key(*observer))
                .map(|_| (uid, hub.key().to_owned()))
        });
    let (uid, key) = hubs.next().ok_or(RoleError::ObserverUnavailable)?;
    if hubs.next().is_some() {
        return Err(RoleError::AmbiguousHub(key));
    }
    Ok(uid)
}

/// Whether the participant's mind is a plain observer admitted by [`admit_observer`]: no public
/// role, no private role, no temporary observation, and its body is an observer body.
pub(crate) fn is_plain_observer(world: &World, mind: &Mind) -> bool {
    mind.public_role.is_none()
        && mind.temporary_observer.is_none()
        && mind.private_roles.is_empty()
        && world.has::<ObserverActions>(mind.body)
}

/// Removes the plain observer of the participant before a late join: the session leaves the
/// observer body, the body and the mind are deleted. The caller has checked
/// [`is_plain_observer`].
pub(crate) fn release_observer(
    world: &mut World,
    context: &AdmissionContext,
    mind_uid: EntityUid,
) -> Result<(), RoleError> {
    let body = world
        .get::<Mind>(mind_uid)
        .ok_or(RoleError::MissingAssignment)?
        .body;
    if live_session(world, context)?.status == SessionStatus::InGame {
        PlayerManager::leave_game(world, &context.user)
            .map_err(|error| RoleError::Player(error.to_string()))?;
    } else {
        PlayerManager::detach(world, &context.user);
    }
    state_mut(world)?.minds.remove(&key(context));
    world.delete(body);
    world.delete(mind_uid);
    Ok(())
}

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
