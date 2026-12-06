//! Authenticated input for transfers between an active hand and a supported worn slot.

use std::collections::BTreeMap;

use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{ACTION_INTERACT, ActionStage, Hands, check_actor_action};
use crucible_items::{
    EquipmentLocation, Item, equipment_location, equipped_item, has_inventory_slot, move_to_slot,
};
use crucible_loop::RoundRestartCleanup;
use crucible_map::Transform;
use crucible_players::{ConnectionId, NetUserId, PlayerControlled, PlayerDetached};
use crucible_replication::{
    ClientEventReceived, EventTarget, InputControl, NeutralValue as N, send_network_event,
};

use crate::bound_input_owner;

/// Bound request with `item` (entity), `slot` (string), and `wear` (bool).
pub const PREPARE: &str = "station-worn-slot-prepare";
/// Owner-only response with the selected `item` (entity) and a one-shot `token` (uint).
pub const PREPARED: &str = "station-worn-slot-prepared";
/// Bound commit carrying the response token as a uint.
pub const COMMIT: &str = "station-worn-slot-commit";

type Origin = (ConnectionId, InputControl);
type SlotPolicy = fn(&World, EntityUid) -> Option<&'static str>;

#[derive(PartialEq, Eq)]
struct Transfer {
    source: EquipmentLocation,
    destination: String,
    identity: u64,
    revision: u64,
    map: EntityUid,
    grid: Option<EntityUid>,
    actor_teleport: u32,
}

struct Prepared {
    token: u64,
    user: NetUserId,
    origin: Origin,
    item: EntityUid,
    wear: bool,
    transfer: Transfer,
}

#[derive(Default)]
struct Pending {
    next: u64,
    actors: BTreeMap<EntityUid, Prepared>,
}

fn transfer_snapshot(
    world: &World,
    actor: EntityUid,
    item: EntityUid,
    wear: bool,
    supported_slot: SlotPolicy,
) -> Option<Transfer> {
    let hand = world.get::<Hands>(actor)?.active_slot();
    let slot = supported_slot(world, item)?;
    let (from, to) = if wear { (hand, slot) } else { (slot, hand) };
    let source = equipment_location(world, item)?;
    if from == to
        || source.owner != actor
        || source.slot != from
        || equipped_item(world, actor, from) != Some(item)
        || !has_inventory_slot(world, actor, to)
        || equipped_item(world, actor, to).is_some()
    {
        return None;
    }
    let actor_pose = world.get::<Transform>(actor)?;
    let pose = world.get::<Transform>(item)?;
    let map = actor_pose.map_uid()?;
    let grid = actor_pose.grid_uid();
    if pose.parent() != Some(actor)
        || pose.map_uid() != Some(map)
        || pose.grid_uid() != grid
        || pose.anchored()
    {
        return None;
    }
    let data = world.get::<Item>(item)?;
    Some(Transfer {
        source: source.clone(),
        destination: to.to_owned(),
        identity: data.identity(),
        revision: data.location_revision(),
        map,
        grid,
        actor_teleport: actor_pose.teleport_count(),
    })
}

fn prepare(
    world: &mut World,
    actor: EntityUid,
    origin: Origin,
    value: &N,
    supported_slot: SlotPolicy,
) -> Option<()> {
    let (Some(N::Entity(net)), Some(N::Str(slot)), Some(N::Bool(wear))) = (
        value.field("item"),
        value.field("slot"),
        value.field("wear"),
    ) else {
        return None;
    };
    let user = bound_input_owner(world, actor, origin)?.clone();
    let item = world.entity_by_net(*net)?;
    if supported_slot(world, item) != Some(slot.as_ref()) {
        return None;
    }
    let transfer = transfer_snapshot(world, actor, item, *wear, supported_slot)?;
    let pending = world.resource_mut::<Pending>()?;
    let token = pending.next.checked_add(1)?;
    pending.next = token;
    pending.actors.insert(
        actor,
        Prepared {
            token,
            user: user.clone(),
            origin,
            item,
            wear: *wear,
            transfer,
        },
    );
    send_network_event(
        world,
        EventTarget::Player(user),
        PREPARED,
        N::Struct(vec![
            ("item".into(), N::Entity(*net)),
            ("token".into(), N::UInt(token)),
        ]),
    );
    Some(())
}

fn commit(
    world: &mut World,
    actor: EntityUid,
    origin: Origin,
    token: u64,
    supported_slot: SlotPolicy,
) -> Option<()> {
    let user = bound_input_owner(world, actor, origin)?;
    let expected = world.resource::<Pending>()?.actors.get(&actor)?;
    if expected.token != token || expected.origin != origin || &expected.user != user {
        return None;
    }
    let expected = world.resource_mut::<Pending>()?.actors.remove(&actor)?;
    let current = |world: &World| {
        bound_input_owner(world, actor, origin) == Some(&expected.user)
            && transfer_snapshot(world, actor, expected.item, expected.wear, supported_slot)
                .as_ref()
                == Some(&expected.transfer)
    };
    if !current(world)
        || check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_err()
        || !current(world)
    {
        return None;
    }
    move_to_slot(
        world,
        expected.item,
        Some(&expected.transfer.source),
        actor,
        &expected.transfer.destination,
    )
    .ok()?;
    world.dirty::<Hands>(actor);
    Some(())
}

struct WornSlots(SlotPolicy);

impl System for WornSlots {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let supported_slot = self.0;
        init.subscribe::<Hands, ClientEventReceived, _>(move |world, actor, input| {
            let Some(origin) = input.origin else {
                return;
            };
            match (input.event.name.as_ref(), &input.event.value) {
                (PREPARE, value) => {
                    let _ = prepare(world, actor, origin, value, supported_slot);
                }
                (COMMIT, N::UInt(token)) => {
                    let _ = commit(world, actor, origin, *token, supported_slot);
                }
                _ => {}
            }
        });
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, actor, _| {
            if let Some(pending) = world.resource_mut::<Pending>() {
                pending.actors.remove(&actor);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(pending) = world.resource_mut::<Pending>() {
                pending.actors.clear();
            }
        });
    }
}

/// Registers the transfer protocol with a server-owned allowlist of items and slots.
pub fn register(ctx: &mut RegisterContext<'_>, supported_slot: SlotPolicy) {
    ctx.resource(Pending::default())
        .system(WornSlots(supported_slot));
}
