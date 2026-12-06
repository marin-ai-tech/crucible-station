//! World storage uses the same item transaction as equipped storage.

use crucible_access::{check_access, check_worn_access};
use crucible_ecs::{
    Component, ComponentAdd, ComponentRemove, EntityUid, NetEntity, System, SystemInit, World,
};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_actor_action, check_reach,
};
use crucible_items::{ItemLocation, StorageContainer, TransferDestination, item_location};
use crucible_loop::TickPhase;
use crucible_map::Transform;
use crucible_players::{ConnectionId, NetUserId, PlayerControlled};
use crucible_proto::FieldType;
use crucible_replication::{
    ButtonState, ClientEventReceived, EventTarget, HidesContents, InputCommandReceived,
    InputControl, NeutralValue as N, PrivateContainerViewer, send_network_event,
};

use crate::worn_storage::relocate;

const RANGE: f32 = 2.0;
/// Wire names and component schema selected by the extension.
#[derive(Clone, Copy)]
pub struct Names {
    pub component: &'static str,
    pub tick_phase: &'static str,
    pub view: &'static str,
    pub put: &'static str,
    pub take: &'static str,
    pub close: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lease {
    seat: PrivateContainerViewer,
    token: u64,
}

struct WorldStorage {
    requires_access: bool,
    lease: Option<Lease>,
    delivery_item: Option<EntityUid>,
}

impl Component for WorldStorage {}

#[derive(Default)]
struct StorageTokens(u64);

fn player(world: &World, seat: PrivateContainerViewer) -> Option<NetUserId> {
    let actor = seat.current_actor(world)?;
    Some(world.get::<PlayerControlled>(actor)?.user.clone())
}

fn bound(
    actor: EntityUid,
    origin: Option<(ConnectionId, InputControl)>,
) -> Option<PrivateContainerViewer> {
    let (connection, binding) = origin?;
    (binding.entity == actor).then_some(PrivateContainerViewer {
        actor,
        connection,
        generation: binding.generation,
        round: binding.round,
    })
}

fn reach(world: &World, actor: EntityUid, storage: EntityUid) -> bool {
    check_reach(
        world,
        InteractionRequest {
            actor,
            target: storage,
            kind: InteractionKind::Hand,
            range: RANGE,
        },
    )
    .is_ok()
}

fn authorize(world: &mut World, seat: PrivateContainerViewer, uid: EntityUid) -> Option<NetUserId> {
    let requires_access = world.get::<WorldStorage>(uid)?.requires_access;
    player(world, seat)?;
    if !reach(world, seat.actor, uid) {
        return None;
    }
    check_actor_action(world, seat.actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if requires_access && !check_access(world, seat.actor, uid) {
        return None;
    }
    if !reach(world, seat.actor, uid)
        || world.get::<WorldStorage>(uid)?.requires_access != requires_access
        || !world.has::<StorageContainer>(uid)
        || !world.has::<HidesContents>(uid)
    {
        return None;
    }
    player(world, seat)
}

fn lease(world: &mut World, seat: PrivateContainerViewer) -> Option<Lease> {
    let tokens = world.resource_mut::<StorageTokens>()?;
    tokens.0 = tokens.0.checked_add(1)?;
    Some(Lease {
        seat,
        token: tokens.0,
    })
}

fn update_private_view(
    world: &mut World,
    storage: EntityUid,
    viewer: Option<PrivateContainerViewer>,
) {
    if world.get::<PrivateContainerViewer>(storage).copied() == viewer {
        return;
    }
    if let Some(viewer) = viewer {
        if let Some(current) = world.get_mut::<PrivateContainerViewer>(storage) {
            *current = viewer;
        } else if world.add_component(storage, viewer).is_err() {
            return;
        }
    } else {
        world.remove_component::<PrivateContainerViewer>(storage);
    }
    world.dirty::<StorageContainer>(storage);
}

fn refresh_private_views(world: &mut World) {
    for storage in world
        .query::<(WorldStorage, PrivateContainerViewer)>()
        .into_snapshot()
    {
        let Some(viewer) = world.get::<PrivateContainerViewer>(storage).copied() else {
            continue;
        };
        let valid = world.get::<WorldStorage>(storage).is_some_and(|state| {
            state.lease.is_some_and(|lease| lease.seat == viewer)
                && viewer.current_actor(world).is_some()
                && reach(world, viewer.actor, storage)
                && (!state.requires_access || check_worn_access(world, viewer.actor, storage))
        });
        if !valid {
            if let Some(state) = world.get_mut::<WorldStorage>(storage) {
                state.lease = None;
            }
            update_private_view(world, storage, None);
        }
    }
}

fn publish(
    world: &mut World,
    storage: EntityUid,
    net: NetEntity,
    lease: Lease,
    user: NetUserId,
    names: Names,
) {
    let Some(container) = world.get::<StorageContainer>(storage) else {
        return;
    };
    let private = !container.replicates_contents();
    let worn = world.get::<WorldStorage>(storage).is_some_and(|state| {
        !state.requires_access || check_worn_access(world, lease.seat.actor, storage)
    });
    let items = container
        .grid()
        .items()
        .filter_map(|(item, place)| {
            let entity = world.net_entity(item)?;
            let prototype = world.entity_meta(item).and_then(|meta| meta.prototype())?;
            Some(N::Struct(vec![
                ("item".into(), N::Entity(entity)),
                ("prototype".into(), N::str(prototype)),
                ("x".into(), N::UInt(u64::from(place.position.x))),
                ("y".into(), N::UInt(u64::from(place.position.y))),
            ]))
        })
        .collect();
    let Some(state) = world.get_mut::<WorldStorage>(storage) else {
        return;
    };
    state.lease = Some(lease);
    if private {
        update_private_view(world, storage, worn.then_some(lease.seat));
    }
    send_network_event(
        world,
        EventTarget::Player(user),
        names.view,
        N::Struct(vec![
            ("storage".into(), N::Entity(net)),
            ("token".into(), N::UInt(lease.token)),
            ("items".into(), N::List(items)),
        ]),
    );
}

fn open(world: &mut World, actor: EntityUid, input: &InputCommandReceived, names: Names) {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return;
    }
    let Some(seat) = bound(actor, input.origin) else {
        return;
    };
    let Some(net) = input.target else {
        return;
    };
    let Some(storage) = world.entity_by_net(net) else {
        return;
    };
    let Some(user) = authorize(world, seat, storage) else {
        return;
    };
    if let Some(item) = world
        .get::<WorldStorage>(storage)
        .and_then(|storage| storage.delivery_item)
    {
        claim_delivery(world, seat, storage, item);
    } else if let Some(lease) = lease(world, seat) {
        publish(world, storage, net, lease, user, names);
    }
}

/// Enable the normal world-storage interaction only after a sealed shipment arrives.
pub fn enable_cargo_handoff(world: &mut World, storage: EntityUid, item: EntityUid) -> bool {
    world.has::<StorageContainer>(storage)
        && world.has::<HidesContents>(storage)
        && !world.has::<WorldStorage>(storage)
        && world
            .add_component(
                storage,
                WorldStorage {
                    requires_access: true,
                    lease: None,
                    delivery_item: Some(item),
                },
            )
            .is_ok()
}

fn claim_delivery(
    world: &mut World,
    seat: PrivateContainerViewer,
    storage: EntityUid,
    item: EntityUid,
) {
    let actor = seat.actor;
    let Some(source) = item_location(world, item).cloned() else {
        return;
    };
    if !matches!(&source, ItemLocation::Storage(location) if location.owner == storage)
        || world.get::<Transform>(item).and_then(Transform::parent) != Some(storage)
        || active_hand_item(world, actor) != Ok(None)
        || !check_worn_access(world, actor, storage)
    {
        return;
    }
    let Some(slot) = world
        .get::<Hands>(actor)
        .map(|hands| hands.active_slot().to_owned())
    else {
        return;
    };
    let destination = TransferDestination::Equipment {
        owner: actor,
        slot: &slot,
    };
    if relocate(world, item, &source, destination, actor) {
        world.dirty::<Hands>(actor);
        world.dirty::<StorageContainer>(storage);
        tracing::info!(round = seat.round, actor = ?world.net_entity(actor),
            crate_entity = ?world.net_entity(storage), item = ?world.net_entity(item),
            "cargo shipment opened");
    }
}

fn change(world: &mut World, actor: EntityUid, input: &ClientEventReceived, names: Names) {
    let action = input.event.name.as_ref();
    if ![names.put, names.take, names.close].contains(&action) {
        return;
    }
    let value = &input.event.value;
    let (Some(N::Entity(net)), Some(N::UInt(token))) =
        (value.field("storage"), value.field("token"))
    else {
        return;
    };
    let Some(seat) = bound(actor, input.origin) else {
        return;
    };
    let Some(storage) = world.entity_by_net(*net) else {
        return;
    };
    let expected = Lease {
        seat,
        token: *token,
    };
    if world
        .get::<WorldStorage>(storage)
        .and_then(|state| state.lease)
        != Some(expected)
    {
        return;
    }
    let user = authorize(world, seat, storage);
    let Some(state) = world.get_mut::<WorldStorage>(storage) else {
        return;
    };
    if state.lease != Some(expected) {
        return;
    }
    let Some(user) = user else {
        state.lease = None;
        update_private_view(world, storage, None);
        return;
    };
    if action == names.close {
        state.lease = None;
        update_private_view(world, storage, None);
        return;
    }
    let Some(N::Entity(item_net)) = value.field("item") else {
        return;
    };
    let Some(item) = world.entity_by_net(*item_net) else {
        return;
    };
    let Some(source) = item_location(world, item).cloned() else {
        return;
    };
    let Some(hands) = world.get::<Hands>(actor) else {
        return;
    };
    let slot = hands.active_slot().to_owned();
    let (destination, parent) = match (action, &source) {
        (event, ItemLocation::Equipment(place))
            if event == names.put
                && place.owner == actor
                && active_hand_item(world, actor) == Ok(Some(item)) =>
        {
            (
                TransferDestination::Storage {
                    owner: storage,
                    position: None,
                },
                storage,
            )
        }
        (event, ItemLocation::Storage(place))
            if event == names.take
                && place.owner == storage
                && active_hand_item(world, actor) == Ok(None) =>
        {
            (
                TransferDestination::Equipment {
                    owner: actor,
                    slot: &slot,
                },
                actor,
            )
        }
        _ => return,
    };
    let Some(lease) = lease(world, seat) else {
        return;
    };
    if relocate(world, item, &source, destination, parent) {
        world.dirty::<Hands>(actor);
        world.dirty::<StorageContainer>(storage);
        publish(world, storage, *net, lease, user, names);
    }
}

struct WorldStorageSystem(Names);

impl System for WorldStorageSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<WorldStorage, ComponentAdd, _>(|world, storage, _| {
            if !world.has::<HidesContents>(storage) {
                let _ = world.add_component(storage, HidesContents);
            }
        });
        init.subscribe::<WorldStorage, ComponentRemove, _>(|world, storage, _| {
            update_private_view(world, storage, None);
        });
        let names = self.0;
        init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
            open(world, actor, input, names)
        });
        init.subscribe::<Hands, ClientEventReceived, _>(move |world, actor, input| {
            change(world, actor, input, names);
        });
    }
}

/// Registers private leases and sealed supply handoff.
pub fn register(ctx: &mut RegisterContext<'_>, names: Names) {
    ctx.component(
        ComponentSpec::<WorldStorage>::new(names.component)
            .field("requiresAccess", FieldType::Bool)
            .from_prototype(|data| {
                Ok(WorldStorage {
                    requires_access: data.bool("requiresAccess")?.unwrap_or(false),
                    lease: None,
                    delivery_item: None,
                })
            }),
    )
    .resource(StorageTokens::default())
    .system(WorldStorageSystem(names))
    .tick_phase(TickPhase::PostPhysics, names.tick_phase, |world, _| {
        refresh_private_views(world);
    });
}
