//! Neutral state serializers for core modules, shared by the client protocol adapters:
//! `Vitals`, `Damageable`, `Hands` and `Inventory`, active statuses and actions, `RoleDocument`.
//!
//! Values are neutral (core field names). Translation into client types stays in the adapters:
//! Robust attaches these serializers in its own order ([`register_status_states`] and the other
//! functions one by one), another adapter all at once ([`register_hud_states`]). Registering again changes
//! nothing: a component that already has a serializer is skipped.

use crucible_damage::Damageable;
use crucible_ecs::{Component, ComponentRegistry, Tick, World};
use crucible_interaction::Hands;
use crucible_items::{Inventory, inventory_contents};
use crucible_replication::{
    FieldSelection, NeutralValue as N, ReplicatedComponents, StateContext, StateSerializer,
};
use crucible_roles::{ROLE_DOCUMENT_COMPONENT, RoleDocument};
use crucible_status::{
    ACTIONS_COMPONENT, ACTIVE_ACTION_COMPONENT, ACTIVE_STATUS_COMPONENT, ACTIVE_STATUSES_COMPONENT,
    Actions, ActiveAction, ActiveStatus, ActiveStatuses,
};
use crucible_vitals::{VITALS_COMPONENT, VitalState, Vitals};

/// The stun status prototype.
pub const STUN_STATUS_PROTOTYPE: &str = "StatusEffectStunned";
/// Restraint statuses (handcuffs): the owner sees a restraint indicator for them.
pub const DETAINED_STATUSES: &[&str] = &["StationDetained"];

/// Installs the serializers the owner's HUD needs: statuses, `RoleDocument`, `Hands`,
/// `Inventory`, `Damageable` and `Vitals`. A component missing from the ECS registry is skipped.
pub fn register_hud_states(components: &mut ReplicatedComponents, registry: &ComponentRegistry) {
    register_status_states(components, registry);
    register_role_document(components, registry);
    register_hands(components, registry);
    register_inventory(components, registry);
    register_damageable(components, registry);
    register_vitals(components, registry);
}

/// `ActiveStatuses`, `Actions`, `ActiveStatus` and `ActiveAction`, in this order.
pub fn register_status_states(components: &mut ReplicatedComponents, registry: &ComponentRegistry) {
    register::<ActiveStatuses>(
        components,
        registry,
        ACTIVE_STATUSES_COMPONENT,
        statuses_state,
    );
    register::<Actions>(
        components,
        registry,
        ACTIONS_COMPONENT,
        |ctx, actions, _| {
            N::List(
                actions
                    .iter()
                    .map(|action| ctx.entity(Some(action)))
                    .collect(),
            )
        },
    );
    register::<ActiveStatus>(
        components,
        registry,
        ACTIVE_STATUS_COMPONENT,
        |ctx, status, _| {
            N::Struct(vec![
                ("owner".into(), ctx.entity(Some(status.owner()))),
                ("start".into(), N::UInt(status.started_at().0.into())),
                ("end".into(), N::UInt(status.ends_at().0.into())),
                ("stacks".into(), N::UInt(status.stacks().into())),
            ])
        },
    );
    register::<ActiveAction>(components, registry, ACTIVE_ACTION_COMPONENT, action_state);
}

pub fn register_role_document(components: &mut ReplicatedComponents, registry: &ComponentRegistry) {
    register::<RoleDocument>(
        components,
        registry,
        ROLE_DOCUMENT_COMPONENT,
        |_, document, _| {
            N::Struct(vec![
                (
                    "holder".into(),
                    document.holder.as_deref().map_or(N::Null, N::str),
                ),
                ("role".into(), N::str(document.role.as_str())),
                ("department".into(), N::str(document.department.as_str())),
                ("icon".into(), N::str(document.icon.as_str())),
                (
                    "title".into(),
                    N::str(document.title.as_deref().unwrap_or_default()),
                ),
            ])
        },
    );
}

pub fn register_hands(components: &mut ReplicatedComponents, registry: &ComponentRegistry) {
    register::<Hands>(components, registry, "Hands", hands_state);
}

pub fn register_inventory(components: &mut ReplicatedComponents, registry: &ComponentRegistry) {
    register::<Inventory>(components, registry, "Inventory", inventory_state);
}

pub fn register_damageable(components: &mut ReplicatedComponents, registry: &ComponentRegistry) {
    register::<Damageable>(components, registry, "Damageable", damage_state);
}

pub fn register_vitals(components: &mut ReplicatedComponents, registry: &ComponentRegistry) {
    register::<Vitals>(components, registry, VITALS_COMPONENT, vitals_state);
}

fn register<C: Component>(
    components: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
    name: &str,
    state: StateSerializer<C>,
) {
    if registry.by_type::<C>().is_some()
        && !components.names().any(|existing| existing == name)
        && let Err(error) = components.register::<C>(registry, state)
    {
        tracing::error!(target: "crucible_core_states", %name, %error, "serializer is not installed");
    }
}

/// A stun among the entity's active statuses.
pub fn stun_status<'w>(world: &'w World, statuses: &ActiveStatuses) -> Option<&'w ActiveStatus> {
    statuses.iter().find_map(|uid| {
        (world.entity_meta(uid)?.prototype() == Some(STUN_STATUS_PROTOTYPE))
            .then(|| world.get::<ActiveStatus>(uid))
            .flatten()
    })
}

/// A restraint (handcuffs) among the entity's active statuses.
pub fn detained_status<'w>(
    world: &'w World,
    statuses: &ActiveStatuses,
) -> Option<&'w ActiveStatus> {
    statuses.iter().find_map(|uid| {
        world
            .get::<ActiveStatus>(uid)
            .filter(|status| DETAINED_STATUSES.contains(&status.definition_id()))
    })
}

fn statuses_state(ctx: &StateContext<'_>, statuses: &ActiveStatuses, _: FieldSelection) -> N {
    let world = ctx.world();
    let stun = stun_status(world, statuses);
    let detained = detained_status(world, statuses);
    N::Struct(vec![
        (
            "entities".into(),
            N::List(statuses.iter().map(|uid| ctx.entity(Some(uid))).collect()),
        ),
        (
            "stun".into(),
            stun.map_or(N::Null, |stun| {
                status_window(stun.refreshed_at(), stun.ends_at())
            }),
        ),
        (
            "detained".into(),
            detained.map_or(N::Null, |status| {
                status_window(status.started_at(), status.ends_at())
            }),
        ),
    ])
}

fn action_state(ctx: &StateContext<'_>, action: &ActiveAction, _: FieldSelection) -> N {
    let cooldown = action.cooldown().map_or(N::Null, |cooldown| {
        status_window(cooldown.start, cooldown.end)
    });
    let checks = action.checks();
    N::Struct(vec![
        ("owner".into(), ctx.entity(Some(action.owner()))),
        ("cooldown".into(), cooldown),
        ("delay".into(), N::UInt(action.cooldown_ticks().into())),
        ("consciousness".into(), N::Bool(checks.consciousness)),
        ("interact".into(), N::Bool(checks.can_interact)),
        (
            "client_exclusive".into(),
            N::Bool(action.client_exclusive()),
        ),
    ])
}

/// A status or cooldown window: start and end ticks.
pub fn status_window(start: Tick, end: Tick) -> N {
    N::Struct(vec![
        ("start".into(), N::UInt(start.0.into())),
        ("end".into(), N::UInt(end.0.into())),
    ])
}

/// `Hands`: the active slot, the hand slots and their contents.
pub fn hands_state(ctx: &StateContext<'_>, hands: &Hands, _: FieldSelection) -> N {
    let slots = hands.slots().iter().map(|name| N::str(name.as_str()));
    N::Struct(vec![
        ("active".into(), N::str(hands.active_slot())),
        ("slots".into(), N::List(slots.collect())),
        ("containers".into(), slots_state(ctx)),
    ])
}

/// `Inventory`: the contents of the equipment slots.
pub fn inventory_state(ctx: &StateContext<'_>, _: &Inventory, _: FieldSelection) -> N {
    slots_state(ctx)
}

fn slots_state(ctx: &StateContext<'_>) -> N {
    let containers = inventory_contents(ctx.world(), ctx.uid())
        .into_iter()
        .map(|(slot, item)| {
            N::Struct(vec![
                ("name".into(), N::str(slot)),
                ("item".into(), ctx.entity(item)),
            ])
        })
        .collect();
    N::List(containers)
}

/// `Damageable`: damage by type, the total and the set of modifiers.
pub fn damage_state(_: &StateContext<'_>, component: &Damageable, _: FieldSelection) -> N {
    let amounts = component
        .damage()
        .iter()
        .map(|(id, amount)| (id.to_owned().into(), N::Int(amount.raw().into())))
        .collect();
    N::Struct(vec![
        ("damage".into(), N::Struct(amounts)),
        ("total".into(), N::Int(component.total().raw().into())),
        (
            "modifier_set".into(),
            component.modifier_set().map_or(N::Null, N::str),
        ),
    ])
}

/// `Vitals`: vital state and profile thresholds.
pub fn vitals_state(_: &StateContext<'_>, vitals: &Vitals, _: FieldSelection) -> N {
    let state = match vitals.state() {
        VitalState::Alive => "alive",
        VitalState::Critical => "critical",
        VitalState::Dead => "dead",
    };
    N::Struct(vec![
        ("state".into(), N::str(state)),
        (
            "critical_at".into(),
            N::Int(vitals.profile().critical_at().raw().into()),
        ),
        (
            "dead_at".into(),
            N::Int(vitals.profile().dead_at().raw().into()),
        ),
    ])
}
