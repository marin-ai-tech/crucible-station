//! Round-scoped procurement with one order and an authoritative cargo handoff.

use std::sync::Arc;

use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, ENTITY_KIND, Prototypes, RegisterContext, SpawnExt};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, check_actor_action,
    check_reach,
};
use crucible_items::{ItemLocation, TransferDestination, item_location, transfer};
use crucible_loop::{CurrentRoundPhase, RoundPhase, TickPhase};
use crucible_map::{
    Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place, set_parent_with,
    teleport_world_position, to_world,
};
use crucible_players::{ConnectionId, PlayerControlled, Players, SessionStatus};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype};
use crucible_replication::{
    AuthoritativeStaticPhysics, ButtonState, HidesContents, InputCommandReceived, InputControl,
    PresentationName, PrototypeOverride,
};
use crucible_roles::{round_role, world_storage::enable_cargo_handoff};
use crucible_rounds::active_preset;

const KIND: &str = "supplyOrder";

pub struct Appearance {
    pub chassis: Option<String>,
    pub label: String,
}

pub struct Fixture {
    pub prototype: String,
    pub cell: Vector2i,
    pub appearance: Option<Appearance>,
}

pub struct Route {
    pub presets: Vec<String>,
    pub department: String,
    pub request_roles: Vec<String>,
    pub approval_role: String,
    pub request: Fixture,
    pub approval: Fixture,
    pub load: Fixture,
    pub receive: Fixture,
    pub shipment: String,
    pub item: String,
    pub shipment_appearance: Option<Appearance>,
    pub item_appearance: Option<Appearance>,
    pub budget: u32,
    pub cost: u32,
    pub transit_ticks: u32,
    pub retry_ticks: u32,
    pub range: f32,
}

#[derive(Clone, Copy)]
pub struct Pad {
    pub entity: EntityUid,
    pub cell: Vector2i,
}

impl Pad {
    /// Checks that the original pad is still mounted and its tile is clear.
    pub fn available(self, world: &World, grid: EntityUid) -> bool {
        at_cell(world, self.entity, grid, self.cell)
            && get_tile(world, grid, self.cell).is_some_and(|tile| !tile.is_empty())
            && entities_on_tile(world, grid, self.cell)
                .into_iter()
                .all(|entity| entity == self.entity)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shipment {
    pub crate_entity: EntityUid,
    pub item: EntityUid,
    pub due: Tick,
    pub expires: Tick,
}

// The single department contract has one stable order number per Grand cargo round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Available,
    Requested { requester: EntityUid },
    Preparing,
    InTransit(Shipment),
    Delivered,
    Failed,
}

pub struct CargoOffice {
    pub round: u32,
    pub grid: EntityUid,
    route: Arc<Route>,
    pub request: EntityUid,
    pub approve: EntityUid,
    pub load: Pad,
    pub receive: Pad,
    pub balance: u32,
    pub order: Order,
    pub delivered_item: Option<EntityUid>,
}

impl Component for CargoOffice {}

impl CargoOffice {
    /// Prototype of the physical item requested by this route.
    pub fn item_prototype(&self) -> &str {
        &self.route.item
    }
}

pub fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub fn at_cell(world: &World, entity: EntityUid, grid: EntityUid, cell: Vector2i) -> bool {
    !world.terminating_or_deleted(entity)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.parent() == Some(grid) && pose.local_position() == center(cell)
        })
}

pub fn present(
    world: &mut World,
    entity: EntityUid,
    stock_prototype: Option<&str>,
    name: &str,
) -> Result<(), String> {
    world
        .add_component(entity, PrototypeOverride(stock_prototype.map(Into::into)))
        .map_err(|error| error.to_string())?;
    world
        .add_component(entity, PresentationName(name.into()))
        .map_err(|error| error.to_string())
}

/// Mounts a complete supply route before the round admits players.
pub fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
    route: Route,
) -> Result<(), String> {
    if world.has::<CargoOffice>(map) {
        return Err("this map already has a supply office".into());
    }
    let route = Arc::new(route);
    let locations = [&route.request, &route.approval, &route.load, &route.receive];
    for fixture in locations {
        let cell = fixture.cell;
        if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "supply route needs a free tile for {} at {cell:?}",
                fixture.prototype
            ));
        }
    }
    let mut created = Vec::with_capacity(locations.len());
    let result = (|| {
        for fixture in locations {
            let entity = world
                .spawn_prototype(&fixture.prototype)
                .map_err(|error| error.to_string())?;
            created.push(entity);
            set_parent_with(world, entity, grid, center(fixture.cell), 0.0)
                .map_err(|error| error.to_string())?;
            anchor(world, entity).map_err(|error| error.to_string())?;
            if let Some(view) = &fixture.appearance {
                present(world, entity, view.chassis.as_deref(), &view.label)?;
            }
        }
        world
            .add_component(
                map,
                CargoOffice {
                    round,
                    grid,
                    balance: route.budget,
                    request: created[0],
                    approve: created[1],
                    load: Pad {
                        entity: created[2],
                        cell: route.load.cell,
                    },
                    receive: Pad {
                        entity: created[3],
                        cell: route.receive.cell,
                    },
                    order: Order::Available,
                    delivered_item: None,
                    route: Arc::clone(&route),
                },
            )
            .map_err(|error| error.to_string())
    })();
    if result.is_err() {
        for entity in created {
            world.delete(entity);
        }
    }
    result
}

/// Cleans up the installed fixtures when another part of round preparation fails.
pub fn remove(world: &mut World, map: EntityUid) {
    let Some(office) = world.get::<CargoOffice>(map) else {
        return;
    };
    let fixtures = [
        office.request,
        office.approve,
        office.load.entity,
        office.receive.entity,
    ];
    world.remove_component::<CargoOffice>(map);
    for entity in fixtures {
        world.delete(entity);
    }
}

pub fn bound_player(
    world: &World,
    actor: EntityUid,
    origin: (ConnectionId, InputControl),
    round: u32,
) -> bool {
    let (connection, control) = origin;
    let Some(session) = world
        .get::<PlayerControlled>(actor)
        .and_then(|player| world.resource::<Players>()?.session(&player.user))
    else {
        return false;
    };
    !world.terminating_or_deleted(actor)
        && control.entity == actor
        && control.round == round
        && session.status() == SessionStatus::InGame
        && session.entity() == Some(actor)
        && session.connection() == connection
        && session.control_generation() == control.generation
}

fn console_order(world: &mut World, actor: EntityUid, command: &mut InputCommandReceived) {
    if command.function.as_ref() != "Use" || command.state != ButtonState::Down {
        return;
    }
    let (Some(origin), Some(console)) = (
        command.origin,
        command.target.and_then(|net| world.entity_by_net(net)),
    ) else {
        return;
    };

    let Some(map) = world.get::<Transform>(console).and_then(Transform::map_uid) else {
        return;
    };
    let Some(office) = current_office(world, map) else {
        return;
    };
    if console != office.request && console != office.approve {
        return;
    }
    let request = InteractionRequest {
        actor,
        target: console,
        kind: InteractionKind::Hand,
        range: office.route.range,
    };
    if !bound_player(world, actor, origin, office.round)
        || check_reach(world, request).is_err()
        || check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_err()
        || check_reach(world, request).is_err()
        || !check_worn_access(world, actor, console)
    {
        return;
    }
    let Some(office) = current_office(world, map) else {
        return;
    };
    if !bound_player(world, actor, origin, office.round)
        || world.get::<Transform>(console).and_then(Transform::parent) != Some(office.grid)
    {
        return;
    }

    let role = round_role(world, actor);
    let round = office.round;
    let route = Arc::clone(&office.route);
    match office.order {
        Order::Available
            if console == office.request
                && role.as_deref().is_some_and(|role| {
                    route.request_roles.iter().any(|allowed| allowed == role)
                }) =>
        {
            world.get_mut::<CargoOffice>(map).unwrap().order =
                Order::Requested { requester: actor };
            tracing::info!(round, order = 1, section = %route.department, price = route.cost,
                requester = ?world.net_entity(actor), "cargo order requested");
        }
        Order::Requested { requester }
            if console == office.approve
                && role.as_deref() == Some(route.approval_role.as_str()) =>
        {
            approve(world, map, requester, actor, origin);
        }
        _ => {}
    }
}

fn approve(
    world: &mut World,
    map: EntityUid,
    requester: EntityUid,
    approver: EntityUid,
    origin: (ConnectionId, InputControl),
) {
    let office = world.get::<CargoOffice>(map).unwrap();
    let (grid, load, round, route) = (
        office.grid,
        office.load,
        office.round,
        Arc::clone(&office.route),
    );
    if office.balance < route.cost || !load.available(world, grid) {
        return;
    }
    world.get_mut::<CargoOffice>(map).unwrap().order = Order::Preparing;
    let shipment = prepare_shipment(world, grid, load.cell, &route);
    let can_commit = current_office(world, map).is_some_and(|office| {
        office.order == Order::Preparing
            && office.balance >= route.cost
            && bound_player(world, approver, origin, office.round)
            && check_worn_access(world, approver, office.approve)
    });
    let Some(shipment) = shipment.filter(|_| can_commit) else {
        if let Some(shipment) = shipment {
            delete_shipment(world, shipment);
        }
        if let Some(office) = world.get_mut::<CargoOffice>(map)
            && office.order == Order::Preparing
        {
            office.order = Order::Requested { requester };
        }
        return;
    };
    let office = world.get_mut::<CargoOffice>(map).unwrap();
    office.balance -= route.cost;
    office.order = Order::InTransit(shipment);
    let balance = office.balance;
    tracing::info!(round, order = 1, debit = route.cost, balance,
        approver = ?world.net_entity(approver), crate_entity = ?world.net_entity(shipment.crate_entity),
        item = ?world.net_entity(shipment.item), due = shipment.due.0, "cargo order approved");
}

fn prepare_shipment(
    world: &mut World,
    grid: EntityUid,
    cell: Vector2i,
    route: &Route,
) -> Option<Shipment> {
    let crate_entity = world.spawn_prototype(&route.shipment).ok()?;
    let Ok(item) = world.spawn_prototype(&route.item) else {
        world.delete(crate_entity);
        return None;
    };
    let now = world.current_tick().0;
    let shipment = Shipment {
        crate_entity,
        item,
        due: Tick(now.saturating_add(route.transit_ticks)),
        expires: Tick(now.saturating_add(route.transit_ticks.saturating_add(route.retry_ticks))),
    };
    let shipment_visible = route.shipment_appearance.as_ref().is_none_or(|view| {
        world
            .add_component(crate_entity, AuthoritativeStaticPhysics)
            .is_ok()
            && present(world, crate_entity, view.chassis.as_deref(), &view.label).is_ok()
    });
    let item_visible = route
        .item_appearance
        .as_ref()
        .is_none_or(|view| present(world, item, view.chassis.as_deref(), &view.label).is_ok());
    let stored = shipment_visible
        && item_visible
        && set_parent_with(world, crate_entity, grid, center(cell), 0.0).is_ok()
        && world.add_component(crate_entity, HidesContents).is_ok()
        && place(world, item, Some(crate_entity), Vec2::ZERO, 0.0).is_ok()
        && transfer(
            world,
            item,
            None,
            TransferDestination::Storage {
                owner: crate_entity,
                position: None,
            },
        )
        .is_ok();
    if stored {
        Some(shipment)
    } else {
        delete_shipment(world, shipment);
        None
    }
}

fn delete_shipment(world: &mut World, shipment: Shipment) {
    world.delete(shipment.item);
    world.delete(shipment.crate_entity);
}

fn advance_delivery(world: &mut World, _: f32) {
    for map in world.query::<CargoOffice>().into_snapshot() {
        let Some(office) = current_office(world, map) else {
            continue;
        };
        let Order::InTransit(shipment) = office.order else {
            continue;
        };
        let now = world.current_tick();
        if now < shipment.due {
            continue;
        }

        let (grid, source, destination, round, cost) = (
            office.grid,
            office.load,
            office.receive,
            office.round,
            office.route.cost,
        );
        let cargo_intact = at_cell(world, shipment.crate_entity, grid, source.cell)
            && at_cell(world, source.entity, grid, source.cell)
            && matches!(item_location(world, shipment.item),
                Some(ItemLocation::Storage(location)) if location.owner == shipment.crate_entity)
            && world
                .get::<Transform>(shipment.item)
                .and_then(Transform::parent)
                == Some(shipment.crate_entity);

        let delivered = cargo_intact
            && now < shipment.expires
            && destination.available(world, grid)
            && to_world(world, grid, center(destination.cell)).is_some_and(|position| {
                teleport_world_position(world, shipment.crate_entity, position).is_ok()
            })
            && enable_cargo_handoff(world, shipment.crate_entity, shipment.item);

        if delivered {
            let office = world.get_mut::<CargoOffice>(map).unwrap();
            office.order = Order::Delivered;
            office.delivered_item = Some(shipment.item);
            tracing::info!(round, order = 1, tick = now.0,
                source = ?source.cell, destination = ?destination.cell,
                crate_entity = ?world.net_entity(shipment.crate_entity),
                item = ?world.net_entity(shipment.item), "cargo shipment delivered");
        } else if !cargo_intact
            || now >= shipment.expires
            || !at_cell(world, shipment.crate_entity, grid, source.cell)
        {
            let office = world.get_mut::<CargoOffice>(map).unwrap();
            office.balance += cost;
            office.order = Order::Failed;
            delete_shipment(world, shipment);
            tracing::info!(round, order = 1, refund = cost, "cargo delivery failed");
        }
    }
}

struct CargoOrders;

impl System for CargoOrders {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(console_order);
    }
}

/// Active supply office for this map and round.
pub fn current_office(world: &World, map: EntityUid) -> Option<&CargoOffice> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    let office = world.get::<CargoOffice>(map)?;
    (active_preset(world)
        .is_some_and(|preset| office.route.presets.iter().any(|allowed| allowed == preset))
        && phase.phase == RoundPhase::InRound
        && phase.round == office.round
        && !world.terminating_or_deleted(map)
        && !world.terminating_or_deleted(office.grid))
    .then_some(office)
}

fn entity_ref() -> FieldType {
    FieldType::Prototype(ENTITY_KIND.to_owned())
}

fn view_fields() -> FieldType {
    FieldType::Struct(vec![
        FieldDef::new("chassis", FieldType::String),
        FieldDef::new("label", FieldType::String),
    ])
}

fn fixture_fields() -> FieldType {
    FieldType::Struct(vec![
        FieldDef::new("prototype", entity_ref()),
        FieldDef::new("cell", FieldType::List(Box::new(FieldType::Int))),
        FieldDef::new("appearance", view_fields()),
    ])
}

fn read_appearance(node: Option<&Node>) -> Option<Appearance> {
    let view = node?;
    Some(Appearance {
        chassis: view
            .get("chassis")
            .and_then(Node::as_str)
            .map(str::to_owned),
        label: view.get("label")?.as_str()?.to_owned(),
    })
}

fn read_fixture(prototype: &Prototype, name: &str) -> Result<Fixture, String> {
    let invalid = || format!("{} has an invalid supply fixture {name}", prototype.id);
    let value = prototype.field(name).ok_or_else(invalid)?;
    let [x, y] = value
        .get("cell")
        .and_then(Node::as_seq)
        .ok_or_else(invalid)?
    else {
        return Err(invalid());
    };
    let coordinate = |node: &Node| {
        node.as_str()
            .and_then(|s| s.parse::<i32>().ok())
            .ok_or_else(invalid)
    };
    let kind = value
        .get("prototype")
        .and_then(Node::as_str)
        .ok_or_else(invalid)?;
    Ok(Fixture {
        prototype: kind.to_owned(),
        cell: Vector2i::new(coordinate(x)?, coordinate(y)?),
        appearance: read_appearance(value.get("appearance")),
    })
}

/// Reads the order data selected by the current preset.
pub fn read_route(world: &World, preset: &str) -> Result<Route, String> {
    let prototype = world
        .resource::<Prototypes>()
        .and_then(|p| p.set.get(KIND, preset))
        .ok_or_else(|| format!("no supply order for {preset}"))?;
    let field = |name: &str| {
        prototype
            .field(name)
            .ok_or_else(|| format!("{preset} lacks supply order field {name}"))
    };
    let string = |name: &str| {
        field(name)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("{preset} supply field {name} must be text"))
    };
    let integer = |name: &str| {
        field(name)?
            .as_str()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| format!("{preset} supply field {name} must be unsigned"))
    };
    let request_roles = field("requestRoles")?
        .as_seq()
        .and_then(|nodes| {
            nodes
                .iter()
                .map(|node| node.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .filter(|roles| !roles.is_empty())
        .ok_or_else(|| format!("{preset} lacks requester roles"))?;
    let range = field("range")?
        .as_str()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|range| range.is_finite() && *range > 0.0)
        .ok_or_else(|| format!("{preset} has an invalid interaction range"))?;
    Ok(Route {
        presets: vec![preset.to_owned()],
        department: string("department")?,
        request_roles,
        approval_role: string("approvalRole")?,
        request: read_fixture(prototype, "request")?,
        approval: read_fixture(prototype, "approval")?,
        load: read_fixture(prototype, "load")?,
        receive: read_fixture(prototype, "receive")?,
        shipment: string("shipment")?,
        item: string("item")?,
        shipment_appearance: read_appearance(prototype.field("shipmentAppearance")),
        item_appearance: read_appearance(prototype.field("itemAppearance")),
        budget: integer("budget")?,
        cost: integer("cost")?,
        transit_ticks: integer("transitTicks")?,
        retry_ticks: integer("retryTicks")?,
        range,
    })
}

/// Registers shipment commands, delivery, and authored route layout.
pub fn register(ctx: &mut RegisterContext<'_>, component: &str) {
    ctx.prototype_kind(KindDef::plain(
        KIND,
        vec![
            FieldDef::new("department", FieldType::String),
            FieldDef::new(
                "requestRoles",
                FieldType::List(Box::new(FieldType::Prototype("role".into()))),
            ),
            FieldDef::new("approvalRole", FieldType::Prototype("role".into())),
            FieldDef::new("request", fixture_fields()),
            FieldDef::new("approval", fixture_fields()),
            FieldDef::new("load", fixture_fields()),
            FieldDef::new("receive", fixture_fields()),
            FieldDef::new("shipment", entity_ref()),
            FieldDef::new("item", entity_ref()),
            FieldDef::new("shipmentAppearance", view_fields()),
            FieldDef::new("itemAppearance", view_fields()),
            FieldDef::new("budget", FieldType::Int),
            FieldDef::new("cost", FieldType::Int),
            FieldDef::new("transitTicks", FieldType::Int),
            FieldDef::new("retryTicks", FieldType::Int),
            FieldDef::new("range", FieldType::Float),
        ],
    ))
    .component(ComponentSpec::<CargoOffice>::new(component))
    .system(CargoOrders)
    .tick_phase(TickPhase::PostPhysics, "supply.delivery", advance_delivery);
}
