//! Neutral component states of the core physics that the v1 client needs for prediction:
//! `Physics` (velocity, body type), `InputMover` (held buttons) and `MovementSpeedModifier`
//! (the mob's ready-made speeds, acceleration and friction): the "prediction components".
//!
//! The client does not derive `MovementSpeedModifier` from its prototype: the ready-made acceleration and friction of an
//! entity created from the server state stay zero, and prediction does not move the mob,
//! it only carries over the server velocity (the `robust-predict` run). The reference sends this
//! component in the first state of a mob (the `walk` capture).
//!
//! The core `physics` module registers the components themselves with the "everyone who sees it" policy, but
//! does not add serializers to the replication model. The adapter attaches them on first access to the
//! world ([`ensure_core_states`]), just as the "Station" extension attaches its own. The values are
//! neutral (core field names), the translation into client types is in [`crate::game_state`]. The serializers of
//! statuses, `RoleDocument`, `Hands`, `Inventory`, `Damageable` and `Vitals` are shared by the adapters and live in
//! `crucible-core-states`; the registration order here is unchanged, so Robust frames do not change.

use crucible_ecs::{NetworkedComponent, World};
use crucible_interaction::DoAfterProgress;
use crucible_items::{Stack, StorageContainer};
use crucible_physics::ecs::Physics;
use crucible_physics::{InputMover, MovementSpeedModifier};
use crucible_replication::{
    FieldSelection, NeutralValue, ReplicationState, StateContext, StructWriter,
};

pub use crucible_physics::ecs::{body_type_name, physics_state};

/// `InputMover`: held buttons (a replicated field) and "can move".
pub fn input_mover_state(
    _: &StateContext<'_>,
    m: &InputMover,
    selection: FieldSelection,
) -> NeutralValue {
    let mut w = StructWriter::new(InputMover::FIELD_NAMES, selection);
    w.field("heldMoveButtons", || {
        NeutralValue::UInt(u64::from(m.held_move_buttons().0))
    });
    w.field("can_move", || NeutralValue::Bool(m.can_move));
    w.finish()
}

/// `MovementSpeedModifier`: ready-made core values (speeds, modifiers, acceleration, friction).
pub fn movement_speed_state(
    _: &StateContext<'_>,
    s: &MovementSpeedModifier,
    _: FieldSelection,
) -> NeutralValue {
    NeutralValue::Struct(vec![
        (
            "base_walk_speed".into(),
            NeutralValue::F32(s.base_walk_speed),
        ),
        (
            "base_sprint_speed".into(),
            NeutralValue::F32(s.base_sprint_speed),
        ),
        (
            "walk_speed_modifier".into(),
            NeutralValue::F32(s.walk_speed_modifier),
        ),
        (
            "sprint_speed_modifier".into(),
            NeutralValue::F32(s.sprint_speed_modifier),
        ),
        ("acceleration".into(), NeutralValue::F32(s.acceleration)),
        ("friction".into(), NeutralValue::F32(s.friction)),
        (
            "friction_no_input".into(),
            NeutralValue::F32(s.friction_no_input),
        ),
    ])
}

/// Attaches the `Physics`, `InputMover` and `MovementSpeedModifier` serializers to the world's replication model
/// if they are not there yet. Without a replication module or without physics components in the registry, it does nothing.
pub fn ensure_core_states(world: &World) {
    let Some(state) = world.resource::<ReplicationState>() else {
        return;
    };
    let mut model = state.lock();
    let registry = world.registry();
    crate::light::ensure_replicated(model.components_mut(), registry);
    crucible_core_states::register_status_states(model.components_mut(), registry);
    crate::substances::ensure_replicated(model.components_mut(), registry);
    crucible_core_states::register_role_document(model.components_mut(), registry);
    let present: Vec<String> = model.components().names().map(str::to_owned).collect();
    if !present.iter().any(|n| n == "Physics")
        && registry.by_type::<Physics>().is_some()
        && let Err(error) = model
            .components_mut()
            .register_networked::<Physics>(registry, physics_state)
    {
        tracing::error!(target: "crucible_robust", %error, "Physics serializer not attached");
    }
    if !present.iter().any(|n| n == "InputMover")
        && registry.by_type::<InputMover>().is_some()
        && let Err(error) = model
            .components_mut()
            .register_networked::<InputMover>(registry, input_mover_state)
    {
        tracing::error!(target: "crucible_robust", %error, "InputMover serializer not attached");
    }
    if !present.iter().any(|n| n == "MovementSpeedModifier")
        && registry.by_type::<MovementSpeedModifier>().is_some()
        && let Err(error) = model
            .components_mut()
            .register::<MovementSpeedModifier>(registry, movement_speed_state)
    {
        tracing::error!(target: "crucible_robust", %error, "MovementSpeedModifier serializer not attached");
    }
    if !present.iter().any(|n| n == "Hands") {
        crucible_core_states::register_hands(model.components_mut(), registry);
    }
    if !present.iter().any(|n| n == "StorageContainer")
        && registry.by_type::<StorageContainer>().is_some()
        && let Err(error) = model
            .components_mut()
            .register::<StorageContainer>(registry, crate::storage::snapshot)
    {
        tracing::error!(target: "crucible_robust", %error, "StorageContainer serializer not attached");
    }
    if !present.iter().any(|n| n == "Inventory") {
        crucible_core_states::register_inventory(model.components_mut(), registry);
    }
    if !present.iter().any(|n| n == "Stack")
        && registry.by_type::<Stack>().is_some()
        && let Err(error) = model
            .components_mut()
            .register::<Stack>(registry, crate::crafting::stack_snapshot)
    {
        tracing::error!(target: "crucible_robust", %error, "Stack serializer not attached");
    }
    if !present.iter().any(|n| n == "DoAfterProgress")
        && registry.by_type::<DoAfterProgress>().is_some()
        && let Err(error) = model
            .components_mut()
            .register::<DoAfterProgress>(registry, crate::do_after::snapshot)
    {
        tracing::error!(target: "crucible_robust", %error, "DoAfterProgress serializer not attached");
    }
    if !present.iter().any(|n| n == "Damageable") {
        crucible_core_states::register_damageable(model.components_mut(), registry);
    }
    if !present
        .iter()
        .any(|n| n == crucible_vitals::VITALS_COMPONENT)
    {
        crucible_core_states::register_vitals(model.components_mut(), registry);
    }
}
