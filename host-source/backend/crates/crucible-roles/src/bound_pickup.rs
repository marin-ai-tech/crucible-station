//! Extra authority and floor checks for items that opt into bound pickup/drop.

use crucible_ecs::{EntityUid, SystemInit, World};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, GroundPickup, Hands, InteractionKind, InteractionRequest,
    active_hand_item, check_actor_action, check_hand_interaction, interact_from_hand,
    pickup_to_hand,
};
use crucible_items::{Item, item_location};
use crucible_map::{MapGrid, Transform, Vec2, get_tile};
use crucible_players::ConnectionId;
use crucible_replication::{ButtonState, InputCommandReceived, InputControl, ReplicationState};

use crate::bound_input_owner;

type Origin = (ConnectionId, InputControl);

pub fn requires_bound_input(world: &World, item: EntityUid) -> bool {
    world
        .get::<GroundPickup>(item)
        .is_some_and(GroundPickup::requires_bound_input)
}

/// Routes ordinary ground pickup and applies bound-only rules where the item requires them.
pub fn subscribe_use(
    init: &mut SystemInit<'_>,
    range: f32,
    sight_clear: fn(&World, EntityUid, EntityUid) -> bool,
) {
    init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
        if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
            return;
        }
        let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
            return;
        };
        let Some(pickup) = world.get::<GroundPickup>(target) else {
            return;
        };
        let request = InteractionRequest {
            actor,
            target,
            kind: InteractionKind::Hand,
            range,
        };
        if pickup.requires_bound_input() {
            let _ = pick_up(world, request, input.origin, sight_clear);
        } else {
            let _ = interact_from_hand(world, request);
        }
    });
}

#[derive(PartialEq)]
struct Floor {
    map: EntityUid,
    grid: EntityUid,
    at: Vec2,
}

impl Floor {
    fn at(world: &World, pose: &Transform) -> Option<Self> {
        let map = pose.map_uid()?;
        let grid = pose.grid_uid()?;
        let at = pose.local_position();
        if pose.parent() != Some(grid) || !at.x.is_finite() || !at.y.is_finite() {
            return None;
        }
        (!get_tile(world, grid, MapGrid::tile_indices(at))?.is_empty()).then_some(Self {
            map,
            grid,
            at,
        })
    }
}

#[derive(PartialEq)]
struct Custody {
    floor: Floor,
    identity: u64,
    revision: u64,
}

fn custody(world: &World, item: EntityUid, floor: Floor) -> Option<Custody> {
    if world.terminating_or_deleted(item) || !requires_bound_input(world, item) {
        return None;
    }
    let data = world.get::<Item>(item)?;
    Some(Custody {
        floor,
        identity: data.identity(),
        revision: data.location_revision(),
    })
}

fn on_ground(world: &World, item: EntityUid) -> Option<Custody> {
    let pose = world.get::<Transform>(item)?;
    if pose.anchored() || item_location(world, item).is_some() {
        return None;
    }
    custody(world, item, Floor::at(world, pose)?)
}

/// Takes a visible floor item after validating the bound actor and its unchanged custody.
pub fn pick_up(
    world: &mut World,
    request: InteractionRequest,
    origin: Option<Origin>,
    sight_clear: impl FnOnce(&World, EntityUid, EntityUid) -> bool,
) -> Option<()> {
    let origin = origin?;
    let actor = request.actor;
    let item = request.target;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let hand = world.get::<Hands>(actor)?.active_slot().to_owned();
    let before = on_ground(world, item)?;
    let replication = world.resource::<ReplicationState>()?.lock();
    if replication.controlled_entity(&user) != Some(actor) || !replication.is_visible(&user, item) {
        return None;
    }
    drop(replication);
    check_hand_interaction(world, request).ok()?;
    if bound_input_owner(world, actor, origin) != Some(&user)
        || on_ground(world, item).as_ref() != Some(&before)
        || world.get::<Hands>(actor)?.active_slot() != hand
    {
        return None;
    }
    let actor_pose = world.get::<Transform>(actor)?;
    if actor_pose.map_uid() != Some(before.floor.map)
        || actor_pose.grid_uid() != Some(before.floor.grid)
        || !sight_clear(world, actor, item)
    {
        return None;
    }
    pickup_to_hand(world, actor, item).then_some(())
}

fn held_above_floor(world: &World, actor: EntityUid, item: EntityUid) -> Option<Custody> {
    if active_hand_item(world, actor) != Ok(Some(item)) {
        return None;
    }
    let floor = Floor::at(world, world.get::<Transform>(actor)?)?;
    let pose = world.get::<Transform>(item)?;
    if pose.anchored()
        || pose.parent() != Some(actor)
        || pose.map_uid() != Some(floor.map)
        || pose.grid_uid() != Some(floor.grid)
    {
        return None;
    }
    custody(world, item, floor)
}

/// Drops a ground item from the active hand using the item's declared authority rules.
pub fn drop_ground_item(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
    release: impl FnOnce(&mut World, EntityUid, EntityUid, EntityUid, Vec2) -> bool,
) -> Option<EntityUid> {
    let item = active_hand_item(world, actor).ok().flatten()?;
    if world.get::<GroundPickup>(item)?.requires_bound_input() {
        return drop_held(world, actor, item, input, release).map(|()| item);
    }
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    let transform = world.get::<Transform>(actor)?;
    let position = transform.local_position();
    let parent = transform.parent()?;
    release(world, actor, item, parent, position).then_some(item)
}

/// Releases a bound held item after rechecking the actor, floor, and item custody.
pub fn drop_held(
    world: &mut World,
    actor: EntityUid,
    item: EntityUid,
    input: &InputCommandReceived,
    release: impl FnOnce(&mut World, EntityUid, EntityUid, EntityUid, Vec2) -> bool,
) -> Option<()> {
    let origin = input.origin?;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let before = held_above_floor(world, actor, item)?;
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if bound_input_owner(world, actor, origin) != Some(&user)
        || held_above_floor(world, actor, item).as_ref() != Some(&before)
    {
        return None;
    }
    let Floor { grid, at, .. } = before.floor;
    release(world, actor, item, grid, at).then_some(())
}
