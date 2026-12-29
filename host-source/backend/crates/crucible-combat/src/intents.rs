use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crucible_damage::Damageable;
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_interaction::{ACTION_INTERACT, ActionStage, active_hand_item, check_actor_action};
use crucible_map::MapId;
use crucible_players::{
    NetUserId, PlayerControlled, PlayerDetached, Players, SessionStatus, SessionStatusChanged,
};

use crate::collision::{Pose, melee_contact, pose};
use crate::guard::{apply_hit, clear_actor, modify, prune};
use crate::profiles::{Catalog, MeleeProfile};
use crate::projectile::{advance, fire, firing_vector, later, shot_profile};
use crate::{
    ACTION_ATTACK, AttackKind, CombatAction, CombatIntent, CombatOutcome, CombatReject,
    CombatReply, CombatResolved, CombatSource, MeleeKind, MeleeWeapon, RangedWeapon,
};

const REPLAY_WINDOW: u64 = 256;
type Issuer = (CombatSource, EntityUid, bool);

#[derive(Default)]
struct Journal {
    highest: u64,
    replies: BTreeMap<u64, CombatReply>,
}

impl Journal {
    fn put(&mut self, id: u64, reply: CombatReply) {
        self.highest = self.highest.max(id);
        let floor = self.floor();
        self.replies.retain(|&key, _| key >= floor);
        if id >= floor {
            self.replies.insert(id, reply);
        }
    }

    fn floor(&self) -> u64 {
        self.highest.saturating_sub(REPLAY_WINDOW - 1)
    }
}

#[derive(Default)]
pub(crate) struct CombatState {
    next_order: u64,
    next_epoch: u64,
    control_epochs: BTreeMap<NetUserId, u64>,
    histories: BTreeMap<Issuer, Journal>,
    delayed: BTreeMap<(Tick, u64), Pending>,
    running: BTreeSet<EntityUid>,
}

struct Pending {
    request: CombatIntent,
    strike: Strike,
    invalidated: bool,
    epoch: u64,
}

struct Strike {
    kind: MeleeKind,
    map: MapId,
    profile: Arc<MeleeProfile>,
    targets: Vec<EntityUid>,
}

/// Enables checking the current transport and current body, even if the adapter has already parsed the command.
pub(crate) fn authorized(world: &World, source: &CombatSource, actor: EntityUid) -> bool {
    if world.terminating_or_deleted(actor) {
        return false;
    }
    match source {
        CombatSource::Server => !world.has::<PlayerControlled>(actor),
        CombatSource::Player { user, connection } => {
            world
                .get::<PlayerControlled>(actor)
                .is_some_and(|control| &control.user == user)
                && world
                    .resource::<Players>()
                    .and_then(|players| players.session(user))
                    .is_some_and(|session| {
                        session.status() == SessionStatus::InGame
                            && session.entity() == Some(actor)
                            && session.connection() == *connection
                    })
        }
    }
}

fn intrinsic_melee(request: &CombatIntent) -> bool {
    request.actor == request.weapon && matches!(request.action, CombatAction::Melee { .. })
}

pub(crate) fn active_weapon(world: &World, actor: EntityUid, weapon: EntityUid) -> bool {
    !world.terminating_or_deleted(weapon)
        && active_hand_item(world, actor).ok().flatten() == Some(weapon)
}

fn can_use_weapon(world: &World, request: &CombatIntent) -> bool {
    if intrinsic_melee(request) {
        return world.has::<MeleeWeapon>(request.actor)
            && matches!(active_hand_item(world, request.actor), Ok(None));
    }
    active_weapon(world, request.actor, request.weapon)
}

pub fn submit(world: &mut World, request: CombatIntent) -> CombatReply {
    if !authorized(world, &request.source, request.actor) {
        return reject(CombatReject::Unauthorized);
    }
    let key = issuer(&request);
    let now = world.current_tick();
    let Some(state) = world.resource_mut::<CombatState>() else {
        return reject(CombatReject::Unavailable);
    };
    let epoch = source_epoch(state, &request.source);
    let journal = state.histories.entry(key).or_default();
    if let Some(previous) = journal.replies.get(&request.id) {
        return previous.clone();
    }
    if request.id < journal.floor() {
        return reject(CombatReject::StaleRequest);
    }
    journal.put(request.id, CombatReply::Queued { resolves_at: now });
    if !state.running.insert(request.weapon) {
        return finish(world, request, CombatOutcome::Rejected(CombatReject::Busy));
    }
    let result = start(world, &request);
    world
        .resource_mut::<CombatState>()
        .unwrap()
        .running
        .remove(&request.weapon);
    match result {
        Ok(Start::Complete(outcome)) => finish(world, request, outcome),
        Ok(Start::Delay { at, strike }) => {
            let reply = CombatReply::Queued { resolves_at: at };
            let state = world.resource_mut::<CombatState>().unwrap();
            let order = state.next_order;
            state.next_order = order.wrapping_add(1);
            state
                .histories
                .entry(issuer(&request))
                .or_default()
                .put(request.id, reply.clone());
            let invalidated = epoch != source_epoch(state, &request.source);
            state.delayed.insert(
                (at, order),
                Pending {
                    request,
                    strike,
                    invalidated,
                    epoch,
                },
            );
            reply
        }
        Err(error) => finish(world, request, CombatOutcome::Rejected(error)),
    }
}

enum Start {
    Complete(CombatOutcome),
    Delay { at: Tick, strike: Strike },
}

fn start(world: &mut World, request: &CombatIntent) -> Result<Start, CombatReject> {
    let origin = validate(world, request, ActionStage::Start)?;
    let occupied = world
        .resource::<CombatState>()
        .unwrap()
        .delayed
        .values()
        .any(|pending| !pending.invalidated && pending.request.weapon == request.weapon);
    if occupied {
        return Err(CombatReject::Busy);
    }
    match request.action {
        CombatAction::Melee { kind, target } => {
            let profile = melee_profile(world, request.weapon, kind)?;
            if kind == MeleeKind::Light
                && target.is_some_and(|id| {
                    pose(world, id).is_none_or(|p| p.map != origin.map) || id == request.actor
                })
            {
                return Err(CombatReject::InvalidAim);
            }
            let candidates: Vec<_> = match kind {
                MeleeKind::Light => target.into_iter().collect(),
                MeleeKind::Heavy => {
                    let mut all = world
                        .query::<(Damageable, crucible_map::Transform)>()
                        .into_snapshot();
                    all.sort_unstable();
                    all
                }
            };
            // Starting the windup keeps only the candidates available now. Each is checked again on resolution.
            let targets = candidates
                .into_iter()
                .filter(|&id| {
                    melee_contact(world, request.actor, request.weapon, id, origin, &profile)
                        .is_some()
                })
                .collect();
            let at = later(world.current_tick(), profile.windup_ticks)?;
            let strike = Strike {
                kind,
                map: origin.map,
                profile,
                targets,
            };
            if at == world.current_tick() {
                resolve_strike(world, request, strike).map(Start::Complete)
            } else {
                Ok(Start::Delay { at, strike })
            }
        }
        CombatAction::Shoot { map, point } => {
            let profile = shot_profile(world, request.weapon)?;
            firing_vector(origin, map, point, profile.aim_range)?;
            let current = validate(world, request, ActionStage::Finish)?;
            fire(world, request, current, map, point).map(Start::Complete)
        }
    }
}

fn validate(
    world: &mut World,
    request: &CombatIntent,
    stage: ActionStage,
) -> Result<Pose, CombatReject> {
    for action in [ACTION_INTERACT, ACTION_ATTACK] {
        check_actor_action(world, request.actor, action, stage)
            .map_err(|_| CombatReject::Incapacitated)?;
    }
    if !authorized(world, &request.source, request.actor) {
        return Err(CombatReject::Unauthorized);
    }
    if !can_use_weapon(world, request) {
        return Err(CombatReject::NotHeld);
    }
    if world
        .get::<MeleeWeapon>(request.weapon)
        .is_some_and(|w| w.ready_at > world.current_tick())
        || world
            .get::<RangedWeapon>(request.weapon)
            .is_some_and(|w| w.ready_at > world.current_tick())
    {
        return Err(CombatReject::Cooldown);
    }
    pose(world, request.actor).ok_or(CombatReject::InvalidAim)
}

pub(crate) fn set_ready(world: &mut World, weapon: EntityUid, at: Tick) {
    if let Some(component) = world.get_mut::<MeleeWeapon>(weapon) {
        component.ready_at = at;
        world.dirty::<MeleeWeapon>(weapon);
    }
    if let Some(component) = world.get_mut::<RangedWeapon>(weapon) {
        component.ready_at = at;
        world.dirty::<RangedWeapon>(weapon);
    }
}

pub(crate) fn melee_profile(
    world: &World,
    weapon: EntityUid,
    kind: MeleeKind,
) -> Result<Arc<MeleeProfile>, CombatReject> {
    let id = world
        .get::<MeleeWeapon>(weapon)
        .and_then(|w| w.profile(kind))
        .ok_or(CombatReject::NoProfile)?;
    world
        .resource::<Catalog>()
        .and_then(|c| c.melee.get(id))
        .cloned()
        .ok_or(CombatReject::NoProfile)
}

fn resolve_strike(
    world: &mut World,
    req: &CombatIntent,
    strike: Strike,
) -> Result<CombatOutcome, CombatReject> {
    let origin = validate(world, req, ActionStage::Finish)?;
    if origin.map != strike.map {
        return Err(CombatReject::InvalidAim);
    }
    if !Arc::ptr_eq(
        &melee_profile(world, req.weapon, strike.kind)?,
        &strike.profile,
    ) {
        return Err(CombatReject::NoProfile);
    }
    let ready_at = later(world.current_tick(), strike.profile.interval_ticks)?;
    let contacts: Vec<_> = strike
        .targets
        .into_iter()
        .filter_map(|id| {
            melee_contact(world, req.actor, req.weapon, id, origin, &strike.profile)
                .map(|p| (id, p))
        })
        .collect();
    // An allowed miss also starts the cooldown. Damage events follow it.
    set_ready(world, req.weapon, ready_at);
    let kind = match strike.kind {
        MeleeKind::Light => AttackKind::Light,
        MeleeKind::Heavy => AttackKind::Heavy,
    };
    let contacts = contacts
        .into_iter()
        .map(|(id, p)| {
            apply_hit(
                world,
                req.actor,
                id,
                kind,
                origin.point - p.point,
                &strike.profile.damage,
            )
        })
        .collect();
    Ok(CombatOutcome::Melee {
        kind: strike.kind,
        contacts,
        ready_at,
    })
}

fn issuer(request: &CombatIntent) -> Issuer {
    // Intrinsic input can arrive through a different numbered stream from held weapons.
    (
        request.source.clone(),
        request.actor,
        intrinsic_melee(request),
    )
}

fn reject(error: CombatReject) -> CombatReply {
    CombatReply::Resolved(CombatOutcome::Rejected(error))
}

fn finish(world: &mut World, request: CombatIntent, outcome: CombatOutcome) -> CombatReply {
    let reply = CombatReply::Resolved(outcome.clone());
    if let Some(journal) = world
        .resource_mut::<CombatState>()
        .and_then(|s| s.histories.get_mut(&issuer(&request)))
    {
        journal.put(request.id, reply.clone());
    }
    world.raise_broadcast(&mut CombatResolved { request, outcome });
    reply
}

fn source_epoch(state: &CombatState, source: &CombatSource) -> u64 {
    match source {
        CombatSource::Player { user, .. } => state.control_epochs.get(user).copied().unwrap_or(0),
        CombatSource::Server => 0,
    }
}

fn invalidate(world: &mut World, user: &NetUserId, actor: Option<EntityUid>) {
    let state = world
        .resource_mut::<CombatState>()
        .expect("the combat module is registered");
    let from = |source: &CombatSource| matches!(source,CombatSource::Player { user: from, .. } if from == user);
    for value in state.delayed.values_mut() {
        if from(&value.request.source) && actor.is_none_or(|id| id == value.request.actor) {
            value.invalidated = true;
        }
    }
    if actor.is_some() {
        state.next_epoch = state.next_epoch.wrapping_add(1);
        state.control_epochs.insert(user.clone(), state.next_epoch);
    } else {
        state.control_epochs.remove(user);
        state.histories.retain(|(source, _, _), _| !from(source));
    }
}

pub(crate) struct CombatSystem;

impl System for CombatSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Damageable, crucible_damage::DamageModify, _>(modify);
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, actor, event| {
            invalidate(world, &event.user, Some(actor));
            clear_actor(world, actor);
        });
        init.subscribe_broadcast::<SessionStatusChanged, _>(|world, event| {
            if event.new != SessionStatus::InGame {
                invalidate(world, &event.user, None);
            }
        });
    }
}

pub(crate) fn combat_step(world: &mut World, frame_time: f32) {
    let tick = world.current_tick();
    prune(world);
    while let Some(pending) = take_due(world, tick) {
        let request = pending.request;
        let epoch = source_epoch(world.resource::<CombatState>().unwrap(), &request.source);
        let result = if pending.invalidated
            || epoch != pending.epoch
            || !authorized(world, &request.source, request.actor)
        {
            Err(CombatReject::Unauthorized)
        } else {
            let inserted = world
                .resource_mut::<CombatState>()
                .unwrap()
                .running
                .insert(request.weapon);
            if inserted {
                let result = resolve_strike(world, &request, pending.strike);
                world
                    .resource_mut::<CombatState>()
                    .unwrap()
                    .running
                    .remove(&request.weapon);
                result
            } else {
                Err(CombatReject::Busy)
            }
        };
        finish(
            world,
            request,
            result.unwrap_or_else(CombatOutcome::Rejected),
        );
    }
    advance(world, frame_time);
    let stale: Vec<_> = world
        .resource::<CombatState>()
        .unwrap()
        .histories
        .keys()
        .filter(|(source, actor, _)| !authorized(world, source, *actor))
        .cloned()
        .collect();
    let state = world.resource_mut::<CombatState>().unwrap();
    for key in stale {
        state.histories.remove(&key);
    }
}

fn take_due(world: &mut World, tick: Tick) -> Option<Pending> {
    let entry = world.resource_mut::<CombatState>()?.delayed.first_entry()?;
    // The remaining requests are available to owner-change handlers during the events of the current strike.
    (entry.key().0 <= tick).then(|| entry.remove())
}
