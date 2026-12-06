use crucible_ecs::{Component, EntityUid, NetworkPolicy, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::active_hand_item;
use crucible_items::equipment_location;
use crucible_status::revoke_action;

use crate::{CombatGuard, CombatSource, set_guard};

#[derive(Default)]
pub struct ShieldAction {
    pub owner: Option<EntityUid>,
    pub action: Option<EntityUid>,
}

impl Component for ShieldAction {}

pub fn register_shield_action(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(
        ComponentSpec::<ShieldAction>::new(name)
            .network(NetworkPolicy::AllViewers)
            .from_default(),
    );
}

pub fn synchronize_shield_action(
    world: &mut World,
    shield: EntityUid,
    eligible_owner: impl FnOnce(&World, EntityUid) -> bool,
    grant: impl FnOnce(&mut World, EntityUid, EntityUid) -> Option<EntityUid>,
) {
    let Some(state) = world.get::<ShieldAction>(shield) else {
        return;
    };
    let owner = equipment_location(world, shield)
        .map(|slot| slot.owner)
        .filter(|&actor| {
            active_hand_item(world, actor).ok().flatten() == Some(shield)
                && eligible_owner(world, actor)
        });
    if state.owner == owner {
        return;
    }
    if let Some(action) = state.action {
        revoke_action(world, action);
    }
    let action = owner.and_then(|actor| grant(world, actor, shield));
    if let Some(state) = world.get_mut::<ShieldAction>(shield) {
        state.owner = owner;
        state.action = action;
        world.dirty::<ShieldAction>(shield);
    }
}

pub fn toggle_shield_action(
    world: &mut World,
    actor: EntityUid,
    action: EntityUid,
    source: &CombatSource,
) {
    if let Ok(Some(shield)) = active_hand_item(world, actor)
        && world
            .get::<ShieldAction>(shield)
            .is_some_and(|state| state.action == Some(action))
        && let Some(guard) = world.get::<CombatGuard>(shield)
    {
        let raised = guard.raised_by() == Some(actor);
        let _ = set_guard(world, source, actor, shield, !raised);
    }
}
