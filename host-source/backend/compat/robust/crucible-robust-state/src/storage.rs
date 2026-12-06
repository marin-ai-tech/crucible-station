//! Backpack grid and the acting users of a window (robust-protocol §19.1).

use std::sync::Arc;

use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_items::{StorageContainer, equipment_location};
use crucible_replication::{
    EntityState, FieldSelection, HidesContents, NeutralValue, PrivateContainerViewer, StateContext,
};

use crate::client_value::{BuildError, ClientValue as V};

pub(crate) const STORAGE_STATE: &str =
    "Content.Shared.Storage.EntitySystems.SharedStorageSystem+StorageComponentState";
pub(crate) const ACTORS_STATE: &str = "Robust.Shared.GameObjects.UserInterfaceActorsDeltaState";
const STORAGE_KEY: &str = "Content.Shared.Storage.StorageComponent+StorageUiKey";

pub(crate) fn snapshot(
    ctx: &StateContext<'_>,
    storage: &StorageContainer,
    _: FieldSelection,
) -> NeutralValue {
    let viewer = storage.viewer().filter(|&actor| {
        equipment_location(ctx.world(), ctx.uid()).is_some_and(|place| place.owner == actor)
    });
    let items = if storage.replicates_contents() {
        contents(storage, |item| ctx.net(item))
    } else {
        Vec::new()
    };
    storage_value(storage, ctx.entity(viewer), items)
}

fn contents(
    storage: &StorageContainer,
    net: impl Fn(EntityUid) -> Option<NetEntity>,
) -> Vec<NeutralValue> {
    storage
        .grid()
        .items()
        .filter_map(|(item, position)| {
            Some(NeutralValue::Struct(vec![
                ("item".into(), NeutralValue::Entity(net(item)?)),
                ("x".into(), NeutralValue::UInt(position.position.x.into())),
                ("y".into(), NeutralValue::UInt(position.position.y.into())),
            ]))
        })
        .collect()
}

fn storage_value(
    storage: &StorageContainer,
    viewer: NeutralValue,
    items: Vec<NeutralValue>,
) -> NeutralValue {
    let size = storage.grid().size();
    NeutralValue::Struct(vec![
        ("width".into(), NeutralValue::UInt(size.width.into())),
        ("height".into(), NeutralValue::UInt(size.height.into())),
        ("viewer".into(), viewer),
        ("items".into(), NeutralValue::List(items)),
    ])
}

/// Replace only this recipient's copy. The common snapshot stays empty even on
/// full resynchronization, and both existing container projections see the same value.
pub(crate) fn private_frame(
    world: &World,
    entity: &EntityState,
    controlled: Option<NetEntity>,
) -> Option<EntityState> {
    let component = entity
        .components
        .iter()
        .position(|state| state.name.as_ref() == "StorageContainer")?;
    let uid = world.entity_by_net(entity.entity)?;
    let grant = world.get::<PrivateContainerViewer>(uid)?;
    let viewer = world.net_entity(grant.current_actor(world)?)?;
    if controlled != Some(viewer) || !world.has::<HidesContents>(uid) {
        return None;
    }
    let storage = world.get::<StorageContainer>(uid)?;
    if storage.replicates_contents() {
        return None;
    }
    let mut frame = entity.clone();
    frame.components[component].value = Arc::new(storage_value(
        storage,
        NeutralValue::Entity(viewer),
        contents(storage, |item| world.net_entity(item)),
    ));
    Some(frame)
}

pub(crate) fn client_states(
    state: &NeutralValue,
    private_world_view: bool,
) -> Result<(V, V), BuildError> {
    let (Some(NeutralValue::UInt(width)), Some(NeutralValue::UInt(height))) =
        (state.field("width"), state.field("height"))
    else {
        return Err(BuildError("StorageContainer: no grid size".to_owned()));
    };
    let viewer = match state.field("viewer") {
        Some(NeutralValue::Entity(viewer)) => Some(*viewer),
        Some(NeutralValue::Null) => None,
        _ => return Err(BuildError("StorageContainer: no user".to_owned())),
    };
    let Some(NeutralValue::List(items)) = state.field("items") else {
        return Err(BuildError("StorageContainer: no contents".to_owned()));
    };
    let mut locations = Vec::with_capacity(items.len());
    for item in items {
        let (
            Some(NeutralValue::Entity(entity)),
            Some(NeutralValue::UInt(x)),
            Some(NeutralValue::UInt(y)),
        ) = (item.field("item"), item.field("x"), item.field("y"))
        else {
            return Err(BuildError("StorageContainer: no item position".to_owned()));
        };
        let entity = V::Int(entity.raw().into());
        locations.push((
            entity,
            V::Struct(vec![(
                "Position",
                V::Struct(vec![("X", V::UInt(*x)), ("Y", V::UInt(*y))]),
            )]),
        ));
    }
    let corner = V::Struct(vec![("X", V::UInt(*width)), ("Y", V::UInt(*height))]);
    let grid = V::Struct(vec![
        ("_right", V::UInt(*width)),
        ("_top", V::UInt(*height)),
        ("_topRight", corner),
    ]);
    let storage = V::typed(
        STORAGE_STATE,
        V::Struct(vec![
            ("Grid", V::List(vec![grid])),
            ("MaxItemSize", V::Str("Huge".to_owned())),
            ("SavedLocations", V::Map(Vec::new())),
            ("StoredItems", V::Map(locations)),
        ]),
    );
    let key = V::typed(STORAGE_KEY, V::UInt(0));
    let ui = if private_world_view {
        // A world store can have no prototype-provided storage interface. Send
        // its registration with the authorized actor, including on resync.
        crate::bound_ui::single(key, "StorageBoundUserInterface", 2.0, viewer, None)
    } else {
        let actors = viewer.into_iter().map(|actor| V::Int(actor.raw().into()));
        V::typed(
            ACTORS_STATE,
            V::Struct(vec![(
                "Actors",
                V::Map(vec![(key, V::List(actors.collect()))]),
            )]),
        )
    };
    Ok((storage, ui))
}

pub(crate) fn container_entry(state: &NeutralValue) -> (V, V) {
    let items = match state.field("items") {
        Some(NeutralValue::List(items)) => items
            .iter()
            .filter_map(|item| item.field("item").and_then(crate::status::net))
            .collect(),
        _ => Vec::new(),
    };
    (
        V::Str("storagebase".to_owned()),
        V::Struct(vec![
            ("ContainerType", V::Str("Container".to_owned())),
            ("ContainedEntities", V::List(items)),
            ("OccludesLight", V::Bool(true)),
        ]),
    )
}
