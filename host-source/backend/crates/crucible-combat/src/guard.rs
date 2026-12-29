use std::collections::BTreeMap;

use crucible_damage::{DamageAmount, DamageModify, DamageSpecifier, apply_damage};
use crucible_ecs::{EntityUid, World};
use crucible_interaction::{ACTION_INTERACT, ActionStage, active_hand_item, check_actor_action};
use crucible_players::{PlayerControlled, Players, SessionStatus};

use crate::collision::{pose, within_arc};
use crate::intents::authorized;
use crate::profiles::Catalog;
use crate::{
    ACTION_BLOCK, AppliedDamage, AttackKind, BlockImpact, CombatGuard, CombatReject, CombatSource,
    Impact,
};
use crucible_map::Vec2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GuardChanged {
    pub item: EntityUid,
    pub previous: Option<EntityUid>,
    pub raised_by: Option<EntityUid>,
}

pub fn set_guard(
    world: &mut World,
    source: &CombatSource,
    actor: EntityUid,
    item: EntityUid,
    raised: bool,
) -> Result<(), CombatReject> {
    if !authorized(world, source, actor) {
        return Err(CombatReject::Unauthorized);
    }
    if raised {
        eligible(world, actor, ActionStage::Start)?;
    }
    if !authorized(world, source, actor) {
        return Err(CombatReject::Unauthorized);
    }
    if !held(world, actor, item) {
        return Err(CombatReject::NotHeld);
    }
    let guard = world
        .get::<CombatGuard>(item)
        .ok_or(CombatReject::NoProfile)?;
    if world
        .resource::<Catalog>()
        .is_none_or(|c| !c.guards.contains_key(&guard.profile))
    {
        return Err(CombatReject::NoProfile);
    }
    change(world, item, raised.then(|| (actor, source.clone())));
    Ok(())
}

fn change(world: &mut World, item: EntityUid, state: Option<(EntityUid, CombatSource)>) {
    let Some(guard) = world.get_mut::<CombatGuard>(item) else {
        return;
    };
    let previous = guard.raised_by();
    let changed = guard.raised != state;
    guard.raised = state;
    let raised_by = guard.raised_by();
    if changed {
        world.dirty::<CombatGuard>(item);
        world.raise_broadcast(&mut GuardChanged {
            item,
            previous,
            raised_by,
        });
    }
}

pub(crate) fn prune(world: &mut World) {
    let mut guards = world.query::<CombatGuard>().into_snapshot();
    guards.sort_unstable();
    for item in guards {
        if let Some((actor, source)) = world
            .get::<CombatGuard>(item)
            .and_then(|g| g.raised.clone())
            && (!held(world, actor, item)
                || !authorized(world, &source, actor)
                || eligible(world, actor, ActionStage::Finish).is_err())
        {
            change(world, item, None);
        }
    }
}

pub(crate) fn clear_actor(world: &mut World, actor: EntityUid) {
    let mut guards = world.query::<CombatGuard>().into_snapshot();
    guards.sort_unstable();
    for item in guards {
        if world
            .get::<CombatGuard>(item)
            .and_then(CombatGuard::raised_by)
            == Some(actor)
        {
            change(world, item, None);
        }
    }
}

fn held(world: &World, actor: EntityUid, item: EntityUid) -> bool {
    !world.terminating_or_deleted(item)
        && active_hand_item(world, actor).ok().flatten() == Some(item)
}

fn owner_available(world: &World, actor: EntityUid) -> bool {
    !world.terminating_or_deleted(actor)
        && world
            .get::<PlayerControlled>(actor)
            .is_none_or(|controlled| {
                world
                    .resource::<Players>()
                    .and_then(|players| players.session(&controlled.user))
                    .is_some_and(|session| {
                        session.status() == SessionStatus::InGame && session.entity() == Some(actor)
                    })
            })
}

fn eligible(world: &mut World, actor: EntityUid, stage: ActionStage) -> Result<(), CombatReject> {
    for action in [ACTION_INTERACT, ACTION_BLOCK] {
        check_actor_action(world, actor, action, stage).map_err(|_| CombatReject::Incapacitated)?;
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct GuardPending(BTreeMap<EntityUid, GuardContext>);

struct GuardContext {
    actor: EntityUid,
    kind: AttackKind,
    offset: Vec2,
    handled: bool,
    item_damage: Option<(EntityUid, bool, DamageSpecifier)>,
}

pub(crate) fn apply_hit(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    kind: AttackKind,
    offset: Vec2,
    damage: &DamageSpecifier,
) -> Impact {
    let entries = &mut world
        .resource_mut::<GuardPending>()
        .expect("the combat module is registered")
        .0;
    if entries.contains_key(&target) {
        return Impact {
            target,
            damage: AppliedDamage::Rejected,
            block: None,
        };
    }
    entries.insert(
        target,
        GuardContext {
            actor,
            kind,
            offset,
            handled: false,
            item_damage: None,
        },
    );
    let applied = AppliedDamage::from_damage(apply_damage(world, target, damage.clone()));
    let context = world
        .resource_mut::<GuardPending>()
        .expect("the combat module is registered")
        .0
        .remove(&target);
    let block = match applied {
        AppliedDamage::Changed(_) | AppliedDamage::Unchanged => context
            .and_then(|c| c.item_damage)
            .map(|(item, raised, damage)| {
                let item_damage = if damage.is_empty() {
                    AppliedDamage::Unchanged
                } else {
                    AppliedDamage::from_damage(apply_damage(world, item, damage))
                };
                BlockImpact {
                    item,
                    raised,
                    item_damage,
                }
            }),
        _ => None,
    };
    Impact {
        target,
        damage: applied,
        block,
    }
}

/// The attacker of the damage operation currently being applied to `target`.
/// This is available to the synchronous vital transition caused by that operation.
pub(crate) fn applying_hit_actor(world: &World, target: EntityUid) -> Option<EntityUid> {
    world
        .resource::<GuardPending>()?
        .0
        .get(&target)
        .map(|hit| hit.actor)
}

pub(crate) fn modify(world: &mut World, target: EntityUid, event: &mut DamageModify) {
    let Some(context) = world
        .resource_mut::<GuardPending>()
        .and_then(|p| p.0.get_mut(&target))
    else {
        return;
    };
    if context.handled {
        return;
    }
    context.handled = true;
    let (kind, offset) = (context.kind, context.offset);
    if !owner_available(world, target) || eligible(world, target, ActionStage::Finish).is_err() {
        return;
    }
    let Some(pose) = pose(world, target) else {
        return;
    };
    let Some(item) = active_hand_item(world, target)
        .ok()
        .flatten()
        .filter(|&id| held(world, target, id))
    else {
        return;
    };
    let Some(guard) = world.get::<CombatGuard>(item) else {
        return;
    };
    let Some(profile) = world
        .resource::<Catalog>()
        .and_then(|c| c.guards.get(&guard.profile))
    else {
        return;
    };
    if !profile.kinds.contains(&kind) {
        return;
    }
    let raised = guard
        .raised
        .as_ref()
        .is_some_and(|(owner, source)| *owner == target && authorized(world, source, target))
        && within_arc(pose.angle, offset, profile.arc);
    let (reduction, item_scale) = if raised {
        (&profile.raised_reduction, profile.raised_item_permille)
    } else {
        (&profile.passive_reduction, profile.passive_item_permille)
    };
    let mut adjusted = DamageSpecifier::default();
    let mut item_damage = DamageSpecifier::default();
    let mut affected = false;
    for (id, raw) in event.damage.iter() {
        let amount = raw.raw();
        let protected = amount.min(reduction.amount(id).raw()).max(0);
        let remainder = amount - protected;
        if remainder != 0 {
            adjusted.set(id, DamageAmount::from_raw(remainder));
        }
        if amount > 0 && item_scale > 0 {
            let item_raw = i64::from(amount) * i64::from(item_scale) / 1000;
            if item_raw != 0 {
                item_damage.set(id, DamageAmount::from_raw(item_raw as i32));
            }
        }
        affected |= protected != 0;
    }
    if affected || !item_damage.is_empty() {
        event.damage = adjusted;
        if let Some(entry) = world
            .resource_mut::<GuardPending>()
            .and_then(|p| p.0.get_mut(&target))
        {
            entry.item_damage = Some((item, raised, item_damage));
        }
    }
}
