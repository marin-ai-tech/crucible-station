use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crucible_ai::SightGeometry;
use crucible_comms::{CommsEvent, CommsReject, MessageAuthor, MessageKind, is_current_event};
use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_interaction::Hands;
use crucible_items::{
    GridPosition, Item, ItemLocation, StorageContainer, equipment_location, inventory_slots,
    item_location,
};
use crucible_loop::CurrentRoundPhase;
use crucible_map::{MapGrid, MapId, Transform, Vec2, to_local};
use crucible_players::{ConnectionId, NetUserId, Players, SessionStatus};
use crucible_replication::{ComponentState, NeutralValue, PlayerUpdate, Replication};
use crucible_roles::{AdmissionContext, PrivateRole, character_info};

use crate::controller::DecisionUpdate;

#[path = "observation_delta.rs"]
mod delta;
pub use delta::{ObservationBase, ObservationTransfer};

/// A player's current view, rebuilt from the neutral frame rather than an acknowledgement delta.
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub tick: Tick,
    pub round: u32,
    pub user: NetUserId,
    pub connection: ConnectionId,
    pub generation: u64,
    pub controlled: NetEntity,
    pub entities: BTreeMap<NetEntity, ObservedEntity>,
    pub grid: Option<NetEntity>,
    /// Nonempty visible cells in the controlled body's grid, keyed by (x, y).
    pub tiles: BTreeMap<(i32, i32), i32>,
    pub own_role: Option<ObservedRole>,
    pub own_inventory: ObservedInventory,
    pub events: Vec<ObservedEvent>,
    pub chat: Vec<ObservedChat>,
    pub speech_rejections: Vec<CommsReject>,
    pub(crate) decisions: Vec<DecisionUpdate>,
}

impl Observation {
    pub fn can_target(&self, entity: NetEntity) -> bool {
        self.entities.contains_key(&entity)
    }

    /// Controller results for this session as of the observation tick.
    pub fn decision_results(&self) -> &[DecisionUpdate] {
        &self.decisions
    }

    pub fn self_position(&self) -> Option<[f32; 2]> {
        self.entities.get(&self.controlled)?.position
    }

    /// Visible closed and unlocked doors of the controlled body's grid, by cell. The cell of
    /// such a door is hidden behind the door itself, yet a route may enter it: the body walks
    /// into the door as a player does, and the door opens if its ordinary access check admits
    /// the body.
    pub fn closed_doors(&self) -> BTreeMap<(i32, i32), NetEntity> {
        self.entities
            .iter()
            .filter(|(_, entity)| entity.grid.is_some() && entity.grid == self.grid)
            .filter(|(_, entity)| {
                entity.components.get(DOOR_COMPONENT).is_some_and(|door| {
                    door.field("open") == Some(&NeutralValue::Bool(false))
                        && door.field("locked") == Some(&NeutralValue::Bool(false))
                })
            })
            .filter_map(|(&net, entity)| {
                let [x, y] = entity.position?;
                let cell = MapGrid::tile_indices(Vec2::new(x, y));
                (x.is_finite() && y.is_finite()).then_some(((cell.x, cell.y), net))
            })
            .collect()
    }

    /// Whether a route may step onto the cell: a visible tile or a closed door of
    /// [`Self::closed_doors`].
    pub fn walkable(&self, cell: (i32, i32)) -> bool {
        self.tiles.contains_key(&cell) || self.closed_doors().contains_key(&cell)
    }
}

/// Door state in the neutral replication, the same name as `crucible_access::DOOR_COMPONENT`.
pub const DOOR_COMPONENT: &str = "AccessDoor";

#[derive(Clone, Debug, PartialEq)]
pub struct ObservedEntity {
    /// Position relative to the referenced grid.
    pub position: Option<[f32; 2]>,
    pub grid: Option<NetEntity>,
    pub prototype: Option<Arc<str>>,
    pub components: BTreeMap<Arc<str>, NeutralValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedRole {
    pub job: Option<String>,
    pub private_roles: Vec<PrivateRole>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObservedInventory {
    pub active_hand: Option<String>,
    pub slots: BTreeMap<String, Option<NetEntity>>,
    pub storages: BTreeMap<NetEntity, ObservedStorage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedStorage {
    pub open: bool,
    pub items: BTreeMap<NetEntity, GridPosition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObservedEvent {
    pub name: Arc<str>,
    pub value: NeutralValue,
    pub tick: Option<Tick>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedChat {
    pub kind: MessageKind,
    pub author: Arc<str>,
    /// A sender's entity is present only when visible to this recipient.
    pub sender: Option<NetEntity>,
    pub text: Arc<str>,
}

struct CapturedEntity {
    id: NetEntity,
    prototype: Option<Arc<str>>,
    components: Vec<ComponentState>,
    relative_position: Option<(NetEntity, [f32; 2])>,
}

impl CapturedEntity {
    fn project_owned(self, visible: &BTreeSet<NetEntity>) -> ObservedEntity {
        Self::project(
            self.relative_position,
            self.prototype,
            self.components
                .into_iter()
                .map(|state| (state.name, state.value)),
            visible,
        )
    }

    fn project_shared(&self, visible: &BTreeSet<NetEntity>) -> ObservedEntity {
        Self::project(
            self.relative_position,
            self.prototype.clone(),
            self.components
                .iter()
                .map(|state| (Arc::clone(&state.name), &state.value)),
            visible,
        )
    }

    fn project(
        relative_position: Option<(NetEntity, [f32; 2])>,
        prototype: Option<Arc<str>>,
        components: impl IntoIterator<Item = (Arc<str>, impl AsRef<NeutralValue>)>,
        visible: &BTreeSet<NetEntity>,
    ) -> ObservedEntity {
        let components = components
            .into_iter()
            .filter_map(|(name, value)| {
                let value = redact(value.as_ref(), &|net| visible.contains(&net))?;
                Some((name, value))
            })
            .collect();
        ObservedEntity {
            grid: relative_position.map(|(grid, _)| grid),
            position: relative_position.map(|(_, position)| position),
            prototype,
            components,
        }
    }
}

#[derive(Clone, Copy)]
struct CapturedTile {
    cell: (i32, i32),
    type_id: i32,
    point: Vec2,
}

/// An owned recipient capture from one world tick. It can be projected without the world or a
/// replication lock. Its projected version always belongs to the original control assignment.
pub struct ObservationSnapshot {
    context: ObservationContext,
    entities: Vec<CapturedEntity>,
    tiles: Vec<CapturedTile>,
}

struct ObservationContext {
    tick: Tick,
    round: u32,
    user: NetUserId,
    connection: ConnectionId,
    generation: u64,
    controlled: NetEntity,
    body: EntityUid,
    origin: Vec2,
    grid: Option<NetEntity>,
    sight: SightGeometry,
    visible: BTreeSet<NetEntity>,
    own_role: Option<ObservedRole>,
    own_inventory: ObservedInventory,
    events: Vec<ObservedEvent>,
    chat: Vec<ObservedChat>,
    speech_rejections: Vec<CommsReject>,
}

impl ObservationSnapshot {
    pub fn project(self) -> Observation {
        let visible = &self.context.visible;
        let entities = self
            .entities
            .into_iter()
            .map(|entity| (entity.id, entity.project_owned(visible)))
            .collect();
        self.context.project(entities, self.tiles)
    }
}

impl ObservationContext {
    fn project(
        self,
        entities: BTreeMap<NetEntity, ObservedEntity>,
        tiles: impl IntoIterator<Item = CapturedTile>,
    ) -> Observation {
        let tiles = tiles
            .into_iter()
            .filter(|tile| self.sight.visible(self.body, None, self.origin, tile.point))
            .map(|tile| (tile.cell, tile.type_id))
            .collect();
        Observation {
            tick: self.tick,
            round: self.round,
            user: self.user,
            connection: self.connection,
            generation: self.generation,
            controlled: self.controlled,
            entities,
            grid: self.grid,
            tiles,
            own_role: self.own_role,
            own_inventory: self.own_inventory,
            events: self.events,
            chat: self.chat,
            speech_rejections: self.speech_rejections,
            decisions: Vec::new(),
        }
    }
}

/// Projects the neutral update and the comms batch from the same simulation tick.
pub fn project_observation(
    world: &World,
    replication: &Replication,
    update: &PlayerUpdate,
    comms: &[CommsEvent],
) -> Option<Observation> {
    capture_observation(world, replication, update, comms).map(ObservationSnapshot::project)
}

/// Captures the neutral components and sight inputs admitted to this recipient. Only this phase
/// reads mutable simulation and replication state.
pub fn capture_observation(
    world: &World,
    replication: &Replication,
    update: &PlayerUpdate,
    comms: &[CommsEvent],
) -> Option<ObservationSnapshot> {
    let tick = world.current_tick();
    let authority = update.authority()?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    let players = world.resource::<Players>()?;
    let session = players.session(&update.user)?;
    if update.frame.to_tick != tick
        || phase.round == 0
        || authority.round != phase.round
        || session.status() != SessionStatus::InGame
        || session.connection() != authority.connection
        || session.control_generation() != authority.generation
    {
        return None;
    }
    let body = session.entity()?;
    let controlled = world.net_entity(body)?;
    if update.controlled != Some(controlled)
        || replication.controlled_entity(&update.user) != Some(body)
        || players.user_of(body) != Some(&update.user)
        || world.terminating_or_deleted(body)
    {
        return None;
    }
    let transform = world.get::<Transform>(body)?;
    let map = transform.map_id();
    let origin = transform.world_position();
    let radius = replication.config().view_radius;
    if map == MapId::NULLSPACE || !finite(origin) || !radius.is_finite() || radius < 0.0 {
        return None;
    }
    let sight = SightGeometry::new(world, map);
    let attached = own_hierarchy(world, body);
    let states = replication.visible_snapshot(
        world,
        &update.user,
        |uid| {
            if in_foreign_storage(world, uid, body) {
                return false;
            }
            if attached.contains(&uid) {
                return true;
            }
            world.get::<Transform>(uid).is_some_and(|target| {
                let point = target.world_position();
                target.map_id() == map
                    && in_range(origin, point, radius)
                    && sight.visible(body, Some(uid), origin, point)
            })
        },
        // This serializer includes every chunk of the grid. Tiles are projected separately.
        |component| component != "MapGrid",
    )?;
    let visible: BTreeSet<_> = states.iter().map(|(_, state)| state.entity).collect();
    let can_see = |net| visible.contains(&net);
    if !can_see(controlled) {
        return None;
    }
    let grid_uid = transform
        .grid_uid()
        .filter(|&uid| world.net_entity(uid).is_some_and(can_see));
    let grid = grid_uid.and_then(|uid| world.net_entity(uid));
    let tiles = grid_uid
        .map(|uid| capture_tiles(world, uid, origin, radius))
        .unwrap_or_default();
    let entities = states
        .into_iter()
        .map(|(uid, state)| {
            let relative_position = world.get::<Transform>(uid).and_then(|transform| {
                let grid_uid = transform.grid_uid()?;
                let grid = world.net_entity(grid_uid).filter(|&net| can_see(net))?;
                let position = to_local(world, grid_uid, transform.world_position())?;
                finite(position).then_some((grid, [position.x, position.y]))
            });
            CapturedEntity {
                id: state.entity,
                prototype: state.prototype,
                components: state.components,
                relative_position,
            }
        })
        .collect();
    let context = AdmissionContext {
        user: update.user.clone(),
        connection: authority.connection,
        round: authority.round,
    };
    let own_role = character_info(world, &context, body)
        .ok()
        .map(|info| ObservedRole {
            job: info.job,
            private_roles: info.private_roles,
        });
    let events = update
        .events
        .iter()
        .filter_map(|outgoing| {
            if outgoing.audience_entity.is_some_and(|net| !can_see(net)) {
                return None;
            }
            let event = &outgoing.event;
            let value = redact(&event.value, &can_see)?;
            Some(ObservedEvent {
                name: Arc::clone(&event.name),
                value,
                tick: event.tick,
            })
        })
        .collect();
    let mut chat = Vec::new();
    let mut speech_rejections = Vec::new();
    for event in comms {
        let recipient = match event {
            CommsEvent::Delivery(delivery) => &delivery.recipient,
            CommsEvent::Rejected { recipient, .. } => recipient,
        };
        if recipient.user != update.user
            || recipient.connection != authority.connection
            || recipient.round != authority.round
            || recipient.body != Some(body)
            || !is_current_event(world, event)
        {
            continue;
        }
        match event {
            CommsEvent::Delivery(delivery) => {
                let (author, sender) = match &delivery.author {
                    MessageAuthor::Player { body, name, .. } => (
                        Arc::clone(name),
                        world.net_entity(*body).filter(|&net| can_see(net)),
                    ),
                    MessageAuthor::Server { label } => (Arc::clone(label), None),
                    MessageAuthor::ConsoleAnnouncement(author) => (Arc::clone(&author.name), None),
                };
                chat.push(ObservedChat {
                    kind: delivery.kind.clone(),
                    author,
                    sender,
                    text: Arc::clone(&delivery.text),
                });
            }
            CommsEvent::Rejected { reason, .. } if *reason != CommsReject::Stale => {
                speech_rejections.push(*reason);
            }
            CommsEvent::Rejected { .. } => {}
        }
    }
    let own_inventory = own_inventory(world, body, &can_see);
    Some(ObservationSnapshot {
        entities,
        tiles,
        context: ObservationContext {
            tick,
            round: authority.round,
            user: update.user.clone(),
            connection: authority.connection,
            generation: authority.generation,
            controlled,
            body,
            origin,
            sight,
            visible,
            grid,
            own_role,
            own_inventory,
            events,
            chat,
            speech_rejections,
        },
    })
}

fn own_hierarchy(world: &World, body: EntityUid) -> BTreeSet<EntityUid> {
    let mut attached = BTreeSet::from([body]);
    let mut pending = vec![body];
    while let Some(uid) = pending.pop() {
        if let Some(transform) = world.get::<Transform>(uid) {
            for &child in transform.children() {
                if attached.insert(child) {
                    pending.push(child);
                }
            }
        }
    }
    let mut current = body;
    while let Some(parent) = world.get::<Transform>(current).and_then(Transform::parent) {
        if !attached.insert(parent) {
            break;
        }
        current = parent;
    }
    attached
}

fn in_foreign_storage(world: &World, entity: EntityUid, body: EntityUid) -> bool {
    let mut current = entity;
    let mut seen = BTreeSet::new();
    let mut stored = false;
    while seen.insert(current) {
        if current == body {
            return false;
        }
        // Authoritative item transfers can establish ownership between transform updates.
        let parent = match item_location(world, current) {
            Some(ItemLocation::Storage(location)) => {
                stored = true;
                Some(location.owner)
            }
            Some(ItemLocation::Equipment(location)) => Some(location.owner),
            None => world.get::<Transform>(current).and_then(Transform::parent),
        };
        let Some(parent) = parent else {
            return stored;
        };
        stored |= world.has::<StorageContainer>(parent);
        current = parent;
    }
    // An inconsistent location graph cannot establish ownership.
    true
}

fn own_inventory(
    world: &World,
    body: EntityUid,
    visible: &impl Fn(NetEntity) -> bool,
) -> ObservedInventory {
    let visible_net = |uid| world.net_entity(uid).filter(|&net| visible(net));
    let active_hand = world
        .get::<Hands>(body)
        .map(|hands| hands.active_slot().to_owned());
    // `equipped_item` returns the first item in query order whose checked location is the slot.
    // One pass finds that item for every slot of the body.
    let mut equipped = BTreeMap::new();
    let mut items = world.query::<Item>();
    while let Some(item) = items.next(world) {
        if let Some(ItemLocation::Equipment(location)) = item_location(world, item)
            && location.owner == body
        {
            equipped.entry(location.slot.as_str()).or_insert(item);
        }
    }
    let slots: BTreeMap<_, _> = inventory_slots(world, body)
        .map(|slot| {
            (
                slot.to_owned(),
                equipped.get(slot).copied().and_then(visible_net),
            )
        })
        .collect();
    let mut storages = BTreeMap::new();
    let mut pending: Vec<_> = slots.values().filter_map(|&net| net).collect();
    while let Some(net) = pending.pop() {
        if storages.contains_key(&net) {
            continue;
        }
        let Some(uid) = world.entity_by_net(net) else {
            continue;
        };
        let Some(storage) = world.get::<StorageContainer>(uid) else {
            continue;
        };
        let open = storage.viewer() == Some(body)
            && equipment_location(world, uid).is_some_and(|location| location.owner == body);
        let items: BTreeMap<_, _> = storage
            .grid()
            .items()
            .filter_map(|(item, state)| Some((visible_net(item)?, state.position)))
            .collect();
        pending.extend(items.keys().copied());
        storages.insert(net, ObservedStorage { open, items });
    }
    ObservedInventory {
        active_hand,
        slots,
        storages,
    }
}

fn finite(point: Vec2) -> bool {
    point.x.is_finite() && point.y.is_finite()
}

fn in_range(origin: Vec2, point: Vec2, radius: f32) -> bool {
    let x = f64::from(origin.x) - f64::from(point.x);
    let y = f64::from(origin.y) - f64::from(point.y);
    x * x + y * y <= f64::from(radius).powi(2)
}

fn capture_tiles(
    world: &World,
    grid_uid: EntityUid,
    origin: Vec2,
    radius: f32,
) -> Vec<CapturedTile> {
    let (Some(grid), Some(frame)) = (
        world.get::<MapGrid>(grid_uid),
        world.get::<Transform>(grid_uid),
    ) else {
        return Vec::new();
    };
    let position = frame.world_position();
    let rotation = frame.world_rotation();
    grid.tiles()
        .filter_map(|(tile, value)| {
            let center = Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5);
            let point = position + center.rotated(rotation);
            in_range(origin, point, radius).then_some(CapturedTile {
                cell: (tile.x, tile.y),
                type_id: value.type_id,
                point,
            })
        })
        .collect()
}

/// Filters hidden entity references and records describing them. Opaque payloads cannot be
/// projected safely without a typed serializer.
fn redact(value: &NeutralValue, visible: &impl Fn(NetEntity) -> bool) -> Option<NeutralValue> {
    match value {
        NeutralValue::Entity(net) if !visible(*net) => None,
        NeutralValue::Bytes(_) => None,
        NeutralValue::List(values) => Some(NeutralValue::List(
            values
                .iter()
                .filter_map(|value| redact(value, visible))
                .collect(),
        )),
        NeutralValue::Struct(fields) => {
            if fields
                .iter()
                .any(|(_, value)| matches!(value, NeutralValue::Entity(net) if !visible(*net)))
            {
                return None;
            }
            Some(NeutralValue::Struct(
                fields
                    .iter()
                    .filter_map(|(name, value)| Some((name.clone(), redact(value, visible)?)))
                    .collect(),
            ))
        }
        value => Some(value.clone()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crucible_comms::{CommsDelivery, CommsModule, capture_address};
    use crucible_ext::{
        Extension, ExtensionPoints, Launcher, ManifestSource, RegisterContext, ServerRuntime,
        SpawnExt,
    };
    use crucible_interaction::InteractionBlocker;
    use crucible_items::{TransferDestination, move_to_slot, transfer};
    use crucible_loop::{RoundPhase, RoundPhaseMachine};
    use crucible_map::{
        MapModule, Tile, Vector2i, create_grid, create_map, place, set_local_position, set_tile,
        spawn_at,
    };
    use crucible_physics::{
        BodyType, Fixture, Shape,
        ecs::{Fixtures, Physics, PhysicsModule, tile_fields},
    };
    use crucible_players::PlayerManager;
    use crucible_replication::{
        AlwaysVisible, EventTarget, HidesContents, NetEvents, NetworkEvent, ReplicationModule,
        ReplicationState,
    };
    use crucible_roles::{AdmissionRequest, AdmissionSelection, admit, grant_private_role};

    use super::*;

    struct ObservationFixture;

    impl Extension for ObservationFixture {
        fn manifest(&self) -> ManifestSource {
            let mut source = ext_testbed::Testbed.manifest();
            source.text = source
                .text
                .replace(r#""crafting", "roles""#, r#""crafting", "roles", "comms""#)
                .into();
            source
        }

        fn register(&self, ctx: &mut RegisterContext<'_>) {
            ext_testbed::Testbed.register(ctx);
        }

        fn configure(&self, points: &mut ExtensionPoints) {
            ext_testbed::Testbed.configure(points);
        }
    }

    fn fixture() -> (ServerRuntime, EntityUid, EntityUid) {
        let base = Launcher::new()
            .module(MapModule::new().with_tile_fields(tile_fields()))
            .module(PhysicsModule)
            .module(ReplicationModule);
        let mut server = ext_testbed::with_testbed_modules(base)
            .module(CommsModule::allow_unconfigured())
            .extension(ObservationFixture)
            .launch(ext_testbed::config())
            .unwrap();
        let world = server.world_mut();
        let mut phases = RoundPhaseMachine::new();
        phases.transition(world, RoundPhase::PreRound).unwrap();
        phases.transition(world, RoundPhase::InRound).unwrap();
        world.set_current_tick(Tick(1));
        let (_, map) = create_map(world);
        let grid = create_grid(world, map, Vec2::ZERO).unwrap();
        for x in 1..7 {
            for y in 1..5 {
                set_tile(world, grid, Vector2i::new(x, y), Tile::new(1)).unwrap();
            }
        }
        let hub = world.spawn_prototype("TestRolesHub").unwrap();
        place(world, hub, Some(grid), Vec2::new(2.5, 2.5), 0.0).unwrap();
        let spawn = world.spawn_prototype("TestRolesLate").unwrap();
        place(world, spawn, Some(grid), Vec2::new(2.5, 3.5), 0.0).unwrap();
        (server, grid, hub)
    }

    fn player(
        world: &mut World,
        name: &str,
        connection: u64,
        hub: EntityUid,
        position: Vec2,
    ) -> (AdmissionContext, EntityUid) {
        let user = NetUserId::new(name);
        let connection = ConnectionId(connection);
        PlayerManager::begin_connect(world, &user, name, connection, Duration::ZERO);
        PlayerManager::finish_connect(world, &user).unwrap();
        let context = AdmissionContext::capture(world, &user, connection).unwrap();
        let admitted = admit(
            world,
            &AdmissionRequest {
                context: context.clone(),
                hub,
                tick: world.current_tick(),
                selection: AdmissionSelection::LateJoin {
                    role: "TestVisitor".into(),
                },
            },
        )
        .unwrap();
        set_local_position(world, admitted.body, position).unwrap();
        (context, admitted.body)
    }

    fn updates(
        world: &mut World,
        replication: &mut Replication,
    ) -> BTreeMap<NetUserId, PlayerUpdate> {
        replication.sync_with_players(world.resource::<Players>().unwrap());
        replication
            .update(world)
            .into_iter()
            .map(|update| (update.user.clone(), update))
            .collect()
    }

    #[test]
    fn projection_limits_roles_inventories_entities_tiles_and_delivery() {
        let (mut server, grid, hub) = fixture();
        let world = server.world_mut();
        let (a, left_body) = player(world, "left", 1, hub, Vec2::new(1.5, 1.5));
        let (b, right_body) = player(world, "right", 2, hub, Vec2::new(1.5, 2.5));
        let assignment = PrivateRole {
            id: "test-briefing".into(),
            briefing: "Return a test signal".into(),
            objectives: vec!["Find the test badge".into()],
        };
        grant_private_role(world, &b, assignment.clone()).unwrap();

        let wall = spawn_at(world, grid, Vec2::new(3.5, 1.5)).unwrap();
        world
            .add_component(wall, Physics::new(BodyType::Static))
            .unwrap();
        let fixture =
            Fixture::new(Shape::circle(0.45, crucible_physics::Vec2::ZERO)).with_collision(1, 0);
        world
            .add_component(wall, Fixtures::single("wall", fixture))
            .unwrap();
        let behind = spawn_at(world, grid, Vec2::new(4.5, 1.5)).unwrap();
        let closed = spawn_at(world, grid, Vec2::new(1.5, 3.5)).unwrap();
        world.add_component(closed, HidesContents).unwrap();
        let hidden = spawn_at(world, closed, Vec2::ZERO).unwrap();
        world.add_component(hidden, AlwaysVisible).unwrap();
        let own_closed = spawn_at(world, left_body, Vec2::ZERO).unwrap();
        world.add_component(own_closed, HidesContents).unwrap();
        let own_item = spawn_at(world, own_closed, Vec2::ZERO).unwrap();

        let own_net = world.net_entity(left_body).unwrap();
        let peer_net = world.net_entity(right_body).unwrap();
        let behind_net = world.net_entity(behind).unwrap();
        let hidden_net = world.net_entity(hidden).unwrap();
        let own_item_net = world.net_entity(own_item).unwrap();
        let events = world.resource_mut::<NetEvents>().unwrap();
        events.send(
            EventTarget::Player(a.user.clone()),
            NetworkEvent::new(
                "addressed",
                NeutralValue::Struct(vec![(
                    "entities".into(),
                    NeutralValue::List(vec![
                        NeutralValue::Entity(own_net),
                        NeutralValue::Entity(behind_net),
                        NeutralValue::Entity(hidden_net),
                        NeutralValue::Struct(vec![
                            ("item".into(), NeutralValue::Entity(hidden_net)),
                            ("name".into(), NeutralValue::str("closed-container item")),
                        ]),
                    ]),
                )]),
            ),
        );
        events.send(
            EventTarget::ViewersOf(behind),
            NetworkEvent::new("behind-wall", NeutralValue::Null),
        );
        let recipient = capture_address(world, &a.user, a.connection).unwrap();
        let chat = [
            CommsEvent::Delivery(CommsDelivery {
                recipient: recipient.clone(),
                kind: MessageKind::Say,
                author: MessageAuthor::Player {
                    body: right_body,
                    name: Arc::from("right"),
                    source: capture_address(world, &b.user, b.connection).unwrap(),
                },
                text: Arc::from("hello"),
            }),
            CommsEvent::Rejected {
                recipient: recipient.clone(),
                reason: CommsReject::RateLimited,
            },
            CommsEvent::Rejected {
                recipient,
                reason: CommsReject::Stale,
            },
        ];

        let replication = world.resource::<ReplicationState>().unwrap().clone();
        let mut replication = replication.lock();
        let initial = updates(world, &mut replication);
        assert!(replication.is_visible(&a.user, behind));
        assert!(replication.is_visible(&a.user, hidden));
        assert!(
            initial[&a.user]
                .events
                .iter()
                .any(|outgoing| outgoing.event.name.as_ref() == "behind-wall")
        );

        let first = capture_observation(world, &replication, &initial[&a.user], &chat).unwrap();
        let second = capture_observation(world, &replication, &initial[&b.user], &chat).unwrap();
        let (first, second) = std::thread::spawn(move || (first.project(), second.project()))
            .join()
            .unwrap();
        assert_eq!(first.self_position(), Some([1.5, 1.5]));
        assert!(first.can_target(peer_net));
        assert!(
            !first.entities[&peer_net]
                .components
                .contains_key("RoleMind")
        );
        assert!(first.own_role.as_ref().unwrap().private_roles.is_empty());
        assert_eq!(second.own_role.unwrap().private_roles, [assignment]);
        assert!(!first.can_target(behind_net));
        assert!(!first.can_target(hidden_net));
        assert!(first.can_target(own_item_net));
        let grid_net = world.net_entity(grid).unwrap();
        assert_eq!(first.grid, Some(grid_net));
        assert!(!first.entities[&grid_net].components.contains_key("MapGrid"));
        assert!(first.tiles.contains_key(&(2, 1)));
        assert!(!first.tiles.contains_key(&(4, 1)));
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.events[0].name.as_ref(), "addressed");
        assert_eq!(
            first.events[0].value.field("entities"),
            Some(&NeutralValue::List(vec![NeutralValue::Entity(own_net)]))
        );
        assert!(
            second
                .events
                .iter()
                .all(|event| event.name.as_ref() != "addressed")
        );
        assert_eq!(first.chat[0].sender, Some(peer_net));
        assert_eq!(first.speech_rejections, [CommsReject::RateLimited]);
        assert!(second.chat.is_empty());
        assert!(second.speech_rejections.is_empty());

        world.set_current_tick(Tick(2));
        world.remove_component::<Physics>(wall);
        world
            .add_component(wall, InteractionBlocker::new(0.45).unwrap())
            .unwrap();
        let marked = updates(world, &mut replication);
        assert!(project_observation(world, &replication, &initial[&a.user], &[]).is_none());
        let marked = project_observation(world, &replication, &marked[&a.user], &[]).unwrap();
        assert!(!marked.can_target(behind_net));
        assert!(!marked.tiles.contains_key(&(4, 1)));

        world.set_current_tick(Tick(3));
        world.remove_component::<InteractionBlocker>(wall);
        let opened = updates(world, &mut replication);
        let opened = project_observation(world, &replication, &opened[&a.user], &[]).unwrap();
        assert!(opened.can_target(behind_net));
        assert!(opened.tiles.contains_key(&(4, 1)));
    }

    #[test]
    fn captured_sight_geometry_stays_immutable_and_can_run_off_thread() {
        let (mut server, grid, hub) = fixture();
        let world = server.world_mut();
        let (_, body) = player(world, "observer", 1, hub, Vec2::new(1.5, 1.5));
        let marker = spawn_at(world, grid, Vec2::new(3.5, 1.5)).unwrap();
        world
            .add_component(marker, InteractionBlocker::new(0.45).unwrap())
            .unwrap();
        let map = world.get::<Transform>(body).unwrap().map_id();
        let from = Vec2::new(1.5, 1.5);
        let to = Vec2::new(4.5, 1.5);
        let captured = SightGeometry::new(world, map);
        assert!(!captured.visible(body, None, from, to));

        // The world changes after capture, while the worker retains the old geometry.
        world.remove_component::<InteractionBlocker>(marker);
        assert!(SightGeometry::new(world, map).visible(body, None, from, to));
        let old_visible = std::thread::spawn(move || captured.visible(body, None, from, to))
            .join()
            .unwrap();
        assert!(!old_visible);
    }

    #[test]
    fn worn_storage_is_observable_only_by_its_owner() {
        let (mut server, _, hub) = fixture();
        let world = server.world_mut();
        let (peer, _) = player(world, "peer", 1, hub, Vec2::new(1.5, 1.5));
        let (wearer, body) = player(world, "wearer", 2, hub, Vec2::new(1.5, 2.5));

        let bag = world.spawn_prototype("TestRoleBadge").unwrap();
        world
            .add_component(bag, StorageContainer::new(2, 2).unwrap())
            .unwrap();
        move_to_slot(world, bag, None, body, "badge").unwrap();
        place(world, bag, Some(body), Vec2::ZERO, 0.0).unwrap();
        let item = world.spawn_prototype("TestRoleTool").unwrap();
        transfer(
            world,
            item,
            None,
            TransferDestination::Storage {
                owner: bag,
                position: None,
            },
        )
        .unwrap();
        place(world, item, Some(bag), Vec2::ZERO, 0.0).unwrap();
        assert!(!world.has::<HidesContents>(bag));

        let bag_net = world.net_entity(bag).unwrap();
        let item_net = world.net_entity(item).unwrap();
        let replication = world.resource::<ReplicationState>().unwrap().clone();
        let mut replication = replication.lock();
        let closed = updates(world, &mut replication);
        assert!(
            replication.is_visible(&peer.user, item),
            "control: the ordinary PVS admits the hidden item"
        );

        let foreign = project_observation(world, &replication, &closed[&peer.user], &[]).unwrap();
        let own = project_observation(world, &replication, &closed[&wearer.user], &[]).unwrap();
        assert!(foreign.can_target(bag_net));
        assert!(!foreign.can_target(item_net));
        assert!(foreign.own_inventory.storages.is_empty());
        assert!(own.can_target(item_net));
        assert_eq!(own.own_inventory.slots["badge"], Some(bag_net));
        let contents = &own.own_inventory.storages[&bag_net];
        assert_eq!(
            contents.items,
            BTreeMap::from([(item_net, GridPosition { x: 0, y: 0 })])
        );
        assert!(!contents.open);

        world.set_current_tick(Tick(2));
        world
            .get_mut::<StorageContainer>(bag)
            .unwrap()
            .set_viewer(Some(body));
        let opened = updates(world, &mut replication);
        let foreign = project_observation(world, &replication, &opened[&peer.user], &[]).unwrap();
        let own = project_observation(world, &replication, &opened[&wearer.user], &[]).unwrap();
        assert!(!foreign.can_target(item_net));
        assert!(own.own_inventory.storages[&bag_net].open);
    }

    #[test]
    fn unobserved_frame_from_same_body_reconnect_is_rejected() {
        let (mut server, _, hub) = fixture();
        let world = server.world_mut();
        let (context, body) = player(world, "player", 1, hub, Vec2::new(1.5, 1.5));
        let replication = world.resource::<ReplicationState>().unwrap().clone();
        let mut replication = replication.lock();
        let before = updates(world, &mut replication);
        let old = &before[&context.user];
        assert!(project_observation(world, &replication, old, &[]).is_some());

        PlayerManager::begin_connect(
            world,
            &context.user,
            "player",
            ConnectionId(2),
            Duration::from_secs(1),
        );
        PlayerManager::finish_connect(world, &context.user).unwrap();
        let session = world
            .resource::<Players>()
            .unwrap()
            .session(&context.user)
            .unwrap();
        assert_eq!(session.entity(), Some(body));
        assert_ne!(
            session.control_generation(),
            old.authority().unwrap().generation
        );
        assert!(project_observation(world, &replication, old, &[]).is_none());

        let after = updates(world, &mut replication);
        let fresh = project_observation(world, &replication, &after[&context.user], &[]).unwrap();
        assert_eq!(Some(fresh.controlled), old.controlled);
        assert_eq!(fresh.connection, ConnectionId(2));
    }

    #[test]
    fn snapshot_projects_its_original_recipient_after_round_and_world_change() {
        let (mut server, grid, hub) = fixture();
        let world = server.world_mut();
        let (recipient, body) = player(world, "observer", 1, hub, Vec2::new(1.5, 1.5));
        let visible = spawn_at(world, grid, Vec2::new(2.5, 1.5)).unwrap();
        let visible_net = world.net_entity(visible).unwrap();
        let replication = world.resource::<ReplicationState>().unwrap().clone();
        let mut replication = replication.lock();
        let before = updates(world, &mut replication);
        let update = &before[&recipient.user];
        let baseline = project_observation(world, &replication, update, &[]).unwrap();
        let snapshot = capture_observation(world, &replication, update, &[]).unwrap();
        assert!(baseline.can_target(visible_net));
        assert_eq!(baseline.tiles.get(&(2, 1)), Some(&1));

        world.set_current_tick(Tick(2));
        world.resource_mut::<CurrentRoundPhase>().unwrap().round += 1;
        set_local_position(world, body, Vec2::new(2.5, 2.5)).unwrap();
        world.delete(visible);
        set_tile(world, grid, Vector2i::new(2, 1), Tile::new(2)).unwrap();
        PlayerManager::begin_connect(
            world,
            &recipient.user,
            "observer",
            ConnectionId(2),
            Duration::from_secs(1),
        );
        PlayerManager::finish_connect(world, &recipient.user).unwrap();
        assert!(capture_observation(world, &replication, update, &[]).is_none());
        let current = updates(world, &mut replication);
        let observed = project_observation(world, &replication, &current[&recipient.user], &[])
            .expect("new assignment has a current observation");
        assert_ne!(observed.round, baseline.round);
        assert_ne!(observed.generation, baseline.generation);
        assert_eq!(observed.connection, ConnectionId(2));
        assert!(!observed.can_target(visible_net));
        assert_ne!(observed.tiles.get(&(2, 1)), baseline.tiles.get(&(2, 1)));
        drop(replication);
        drop(server);

        let projected = std::thread::spawn(move || snapshot.project())
            .join()
            .unwrap();
        assert_eq!(projected, baseline);
    }

    #[test]
    fn deltas_remove_hidden_resources_and_reset_a_broken_basis() {
        let (mut server, grid, hub) = fixture();
        let world = server.world_mut();
        let (recipient, body) = player(world, "observer", 1, hub, Vec2::new(1.5, 1.5));
        let body_net = world.net_entity(body).unwrap();
        let closed = spawn_at(world, grid, Vec2::new(1.5, 3.5)).unwrap();
        world.add_component(closed, HidesContents).unwrap();
        let loose = spawn_at(world, grid, Vec2::new(2.5, 2.5)).unwrap();
        world.add_component(loose, AlwaysVisible).unwrap();
        let loose_net = world.net_entity(loose).unwrap();
        let marker = spawn_at(world, grid, Vec2::new(3.5, 1.5)).unwrap();
        let behind = spawn_at(world, grid, Vec2::new(4.5, 1.5)).unwrap();
        let behind_net = world.net_entity(behind).unwrap();
        let deleted = spawn_at(world, grid, Vec2::new(2.5, 1.5)).unwrap();
        let deleted_net = world.net_entity(deleted).unwrap();
        let replication = world.resource::<ReplicationState>().unwrap().clone();
        let mut replication = replication.lock();
        let capture =
            |world: &World, model: &Replication, frames: &BTreeMap<NetUserId, PlayerUpdate>| {
                let mut capture =
                    capture_observation(world, model, &frames[&recipient.user], &[]).unwrap();
                // An unchanged neutral field referring to the loose item must be redacted after
                // the item disappears from this recipient's visible set.
                capture
                    .entities
                    .iter_mut()
                    .find(|entity| entity.id == body_net)
                    .unwrap()
                    .components
                    .push(ComponentState {
                        name: Arc::from("fixture reference"),
                        last_modified: Tick(1),
                        fields: None,
                        value: Arc::new(NeutralValue::Entity(loose_net)),
                    });
                capture
            };
        let first = updates(world, &mut replication);
        let (full, sent_first) = capture(world, &replication, &first).into_transfer(None);
        let (initial, first_base) = full.resolve(None).unwrap();
        assert!(initial.can_target(loose_net));
        assert!(initial.can_target(behind_net));
        assert!(initial.can_target(deleted_net));
        assert_eq!(
            initial.entities[&body_net].components["fixture reference"],
            NeutralValue::Entity(loose_net)
        );

        world.set_current_tick(Tick(2));
        crucible_map::set_parent_with(world, loose, closed, Vec2::ZERO, 0.0).unwrap();
        world
            .add_component(marker, InteractionBlocker::new(0.45).unwrap())
            .unwrap();
        world.delete(deleted);
        set_tile(world, grid, Vector2i::new(2, 2), Tile::new(2)).unwrap();
        let second = updates(world, &mut replication);
        let expected = capture(world, &replication, &second).project();
        let (delta, sent_second) =
            capture(world, &replication, &second).into_transfer(Some(&sent_first));
        let (after, second_base) = delta.resolve(Some(&first_base)).unwrap();
        assert_eq!(after, expected);
        assert!(!after.can_target(loose_net));
        assert!(!after.can_target(behind_net));
        assert!(!after.can_target(deleted_net));
        assert!(
            !after.entities[&body_net]
                .components
                .contains_key("fixture reference")
        );
        assert_eq!(after.tiles.get(&(2, 2)), Some(&2));
        assert!(!after.tiles.contains_key(&(4, 1)));

        world.set_current_tick(Tick(4));
        let third = updates(world, &mut replication);
        let (delta, sent_third) =
            capture(world, &replication, &third).into_transfer(Some(&sent_second));
        assert!(delta.resolve(Some(&first_base)).is_none());
        let (delta, _) = capture(world, &replication, &third).into_transfer(Some(&sent_second));
        assert!(delta.resolve(None).is_none());
        let (delta, _) = capture(world, &replication, &third).into_transfer(Some(&sent_second));
        let (after, third_base) = delta.resolve(Some(&second_base)).unwrap();
        assert_eq!(after, capture(world, &replication, &third).project());
        let (repeated, _) = capture(world, &replication, &third).into_transfer(Some(&sent_second));
        assert!(repeated.resolve(Some(&third_base)).is_none());

        world.set_current_tick(Tick(5));
        PlayerManager::begin_connect(
            world,
            &recipient.user,
            "observer",
            ConnectionId(2),
            Duration::from_secs(1),
        );
        PlayerManager::finish_connect(world, &recipient.user).unwrap();
        let reconnected = updates(world, &mut replication);
        let (fresh, _) =
            capture(world, &replication, &reconnected).into_transfer(Some(&sent_third));
        let (after, _) = fresh.resolve(None).unwrap();
        assert_eq!(after, capture(world, &replication, &reconnected).project());
        assert_eq!(after.connection, ConnectionId(2));
        assert_ne!(after.generation, initial.generation);
    }
}
