use crucible_damage::Damageable;
use crucible_ecs::{Cancellable, Component, EntityUid, SystemInit, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_interaction::{
    AfterInteract, Hands, InteractHand, InteractionAttempt, InteractionKind, InteractionRequest,
};
use crucible_items::{equipment_location, move_to_slot, unequip};
use crucible_map::{Transform, TransformError, Vec2, set_parent_with};
use crucible_players::PlayerControlled;
use crucible_proto::FieldType;
use crucible_status::{
    STATUS_DEFINITION_KIND, StatusChange, StatusChanged, apply_status, remove_status,
};

struct Restraint {
    status: String,
    apply_ticks: u32,
    remove_ticks: u32,
    movement: f32,
}

impl Component for Restraint {}

struct WornRestraint;

impl Component for WornRestraint {}

#[derive(Clone, Copy)]
struct Detained {
    cuffs: EntityUid,
    status: EntityUid,
}

impl Component for Detained {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestraintAction {
    Apply(EntityUid),
    Remove(EntityUid),
}

pub fn restraints_of(world: &World, body: EntityUid) -> Option<EntityUid> {
    world.get::<Detained>(body).map(|detained| detained.cuffs)
}

pub fn is_restraint(world: &World, item: EntityUid) -> bool {
    world.has::<Restraint>(item)
}

/// Resolves the action and timings for a request whose hand and reach are checked by the caller.
pub fn restraint_action(
    world: &World,
    request: InteractionRequest,
) -> Option<(RestraintAction, u32, f32)> {
    if request.actor == request.target
        || !world.has::<Hands>(request.target)
        || !world.has::<Damageable>(request.target)
    {
        return None;
    }
    match request.kind {
        InteractionKind::Using { used } if restraints_of(world, request.target).is_none() => {
            let restraint = world.get::<Restraint>(used)?;
            Some((
                RestraintAction::Apply(used),
                restraint.apply_ticks,
                restraint.movement,
            ))
        }
        InteractionKind::Hand
            if world.has::<Hands>(request.actor)
                && world.has::<PlayerControlled>(request.actor)
                && restraints_of(world, request.actor).is_none() =>
        {
            let cuffs = restraints_of(world, request.target)?;
            let restraint = world.get::<Restraint>(cuffs)?;
            Some((
                RestraintAction::Remove(cuffs),
                restraint.remove_ticks,
                restraint.movement,
            ))
        }
        _ => None,
    }
}

/// Commits a completed action after the caller verifies its original input and equipment.
pub fn complete_restraint_action(
    world: &mut World,
    request: InteractionRequest,
    action: RestraintAction,
) -> bool {
    if restraint_action(world, request).is_none_or(|(current, _, _)| current != action) {
        return false;
    }
    match action {
        RestraintAction::Apply(cuffs) => {
            equip_restraint(world, request.actor, request.target, cuffs)
        }
        RestraintAction::Remove(_) => {
            let Some(detained) = world.get::<Detained>(request.target).copied() else {
                return false;
            };
            remove_status(world, detained.status)
        }
    }
}

fn equip_restraint(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    cuffs: EntityUid,
) -> bool {
    let Some(status) = world
        .get::<Restraint>(cuffs)
        .map(|restraint| restraint.status.clone())
    else {
        return false;
    };
    let Some(location) = equipment_location(world, cuffs)
        .cloned()
        .filter(|location| location.owner == actor)
    else {
        return false;
    };
    let restore = |world: &mut World| {
        let _ = move_to_slot(world, cuffs, None, actor, &location.slot);
        let _ = set_parent_with(world, cuffs, actor, Vec2::ZERO, 0.0);
        world.dirty::<Hands>(actor);
    };
    if unequip(world, cuffs, &location).is_err() {
        return false;
    }
    world.dirty::<Hands>(actor);
    if set_parent_with(world, cuffs, target, Vec2::ZERO, 0.0).is_err() {
        restore(world);
        return false;
    }
    let Ok(status) = apply_status(world, target, &status) else {
        restore(world);
        return false;
    };
    if world.add_component(cuffs, WornRestraint).is_err()
        || world
            .add_component(target, Detained { cuffs, status })
            .is_err()
    {
        world.remove_component::<WornRestraint>(cuffs);
        remove_status(world, status);
        restore(world);
        return false;
    }
    true
}

pub fn subscribe_restraint_use(
    init: &mut SystemInit<'_>,
    apply: fn(&mut World, EntityUid, &mut AfterInteract),
    remove: fn(&mut World, EntityUid, &mut InteractHand),
) {
    init.subscribe::<Restraint, AfterInteract, _>(apply);
    init.subscribe::<Detained, InteractHand, _>(remove);
}

pub fn subscribe_restraints(
    init: &mut SystemInit<'_>,
    report_drop: fn(&World, EntityUid, EntityUid, Result<(), TransformError>),
) {
    init.subscribe::<Detained, StatusChanged, _>(move |world, wearer, change| {
        if !matches!(change.kind, StatusChange::Removed | StatusChange::Expired) {
            return;
        }
        let Some(detained) = world
            .get::<Detained>(wearer)
            .copied()
            .filter(|detained| detained.status == change.status)
        else {
            return;
        };
        world.remove_component::<Detained>(wearer);
        world.remove_component::<WornRestraint>(detained.cuffs);
        let Some((parent, position)) = world
            .get::<Transform>(wearer)
            .and_then(|pose| Some((pose.parent()?, pose.local_position())))
        else {
            return;
        };
        let dropped = set_parent_with(world, detained.cuffs, parent, position, 0.0);
        report_drop(world, wearer, detained.cuffs, dropped);
    });
    init.subscribe::<WornRestraint, InteractionAttempt, _>(|_, _, attempt| attempt.cancel());
}

fn read_restraint(data: &ComponentData<'_>) -> Result<Restraint, FieldError> {
    let error = |field: &str, message: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    };
    let ticks = |field: &str| {
        data.int(field)?
            .and_then(|value| u32::try_from(value).ok())
            .filter(|&value| value > 0)
            .ok_or_else(|| error(field, "expected a positive duration in ticks"))
    };
    Ok(Restraint {
        status: data
            .string("status")?
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| error("status", "expected a restraint status"))?,
        apply_ticks: ticks("applyTicks")?,
        remove_ticks: ticks("removeTicks")?,
        movement: data
            .float("movementLimit")?
            .map(|value| value as f32)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .ok_or_else(|| {
                error(
                    "movementLimit",
                    "expected a finite movement limit in metres",
                )
            })?,
    })
}

pub fn register_restraints(
    ctx: &mut RegisterContext<'_>,
    restraint: &'static str,
    worn: &'static str,
    detained: &'static str,
) {
    ctx.component(
        ComponentSpec::<Restraint>::new(restraint)
            .field(
                "status",
                FieldType::Prototype(STATUS_DEFINITION_KIND.to_owned()),
            )
            .field("applyTicks", FieldType::Int)
            .field("removeTicks", FieldType::Int)
            .field("movementLimit", FieldType::Float)
            .from_prototype(read_restraint),
    )
    .component(ComponentSpec::<WornRestraint>::new(worn))
    .component(ComponentSpec::<Detained>::new(detained));
}
