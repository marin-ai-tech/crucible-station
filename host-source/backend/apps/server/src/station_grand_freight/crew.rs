// Bound use of the crew gangways on the optional Grand freight route.

use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, check_actor_action,
    check_reach,
};
use crucible_light::LightEmitter;
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{
    MapGrid, Tile, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with,
    set_tile,
};
use crucible_players::ConnectionId;
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_transport::{transport_state, transport_translation_is_clear};

use crucible_transport::supply::{at_cell, bound_player, center, present};

use super::{GrandFreightRoute, PRESET, WALL, dispatch, grand_freight_route, layout};
use super::{INTERACTION_RANGE as RANGE, dock};

const CONTROL: &str = "CrucibleGrandFreightCrewGangway";
const CONTROL_CHASSIS: &str = "SignalButton";
const CONTROL_AGE: u32 = 90;

#[derive(Clone, Copy, PartialEq)]
struct Endpoint {
    control: EntityUid,
    grid: EntityUid,
    cell: Vector2i,
    landing: Vec2,
}

impl Endpoint {
    fn available(self, world: &World) -> bool {
        at_cell(world, self.control, self.grid, self.cell)
            && world
                .get::<Transform>(self.control)
                .is_some_and(Transform::anchored)
            && get_tile(world, self.grid, MapGrid::tile_indices(self.landing))
                .is_some_and(|tile| !tile.is_empty())
    }
}

#[derive(Clone, Copy)]
struct CrewDocks {
    departure_position: Vec2,
    departure: [Endpoint; 2],
    arrival: [Endpoint; 2],
    dispatch: Endpoint,
}

impl Component for CrewDocks {}

pub(super) fn install(
    world: &mut World,
    map: EntityUid,
    grand: EntityUid,
    steel: Tile,
    created: &mut Vec<EntityUid>,
) -> Result<(), String> {
    let route = grand_freight_route(world, map).ok_or("crew gangway requires a freight route")?;
    let carrier = route.transport.grid();
    let trading = route.trading_grid;
    let departure_position = world
        .get::<Transform>(carrier)
        .ok_or("crew gangway requires a carrier pose")?
        .world_position();
    let arrival = world
        .get::<Transform>(route.arrival)
        .ok_or("crew gangway requires an arrival berth")?
        .world_position();

    fit_carrier_aisle(world, carrier, steel, created)?;
    if !transport_translation_is_clear(world, carrier, arrival) {
        return Err("crew aisle obstructs the freight route".to_owned());
    }
    let mut control = |grid, cell, prototype, name| {
        let point = center(cell);
        if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!("crew control tile {cell:?} is obstructed"));
        }
        let entity = world
            .spawn_prototype(prototype)
            .map_err(|error| error.to_string())?;
        created.push(entity);
        place_control(world, entity, grid, point)?;
        present(world, entity, Some(CONTROL_CHASSIS), name)?;
        Ok(Endpoint {
            control: entity,
            grid,
            cell,
            landing: point,
        })
    };
    let grand = control(grand, Vector2i::new(7, 58), CONTROL, "Grand crew gangway")?;
    let east = control(
        carrier,
        Vector2i::new(3, 1),
        CONTROL,
        "carrier departure gangway",
    )?;
    let west = control(
        carrier,
        Vector2i::new(1, 1),
        CONTROL,
        "carrier arrival gangway",
    )?;
    let mut outpost = control(
        trading,
        Vector2i::new(4, 1),
        CONTROL,
        "trading station crew gangway",
    )?;
    outpost.landing = Vec2::new(4.65, 1.5);
    let dispatch = control(
        carrier,
        Vector2i::new(3, 2),
        dispatch::CONSOLE,
        "carrier freight dispatch",
    )?;
    // Grid parenting carries the source without occupying the anchored machinery index.
    let emitter = LightEmitter::new(3.0, 150, true).ok_or("invalid freight deck light")?;
    for (grid, name) in [
        (carrier, "freight carrier deck light"),
        (trading, "trading station deck light"),
    ] {
        let entity = world.spawn();
        created.push(entity);
        world
            .add_component(entity, Transform::default())
            .map_err(|error| error.to_string())?;
        set_parent_with(world, entity, grid, Vec2::new(2.5, 2.5), 0.0)
            .map_err(|error| error.to_string())?;
        world
            .add_component(entity, emitter)
            .map_err(|error| error.to_string())?;
        present(world, entity, None, name)?;
    }
    world
        .add_component(
            map,
            CrewDocks {
                departure_position,
                departure: [grand, east],
                arrival: [west, outpost],
                dispatch,
            },
        )
        .map_err(|error| error.to_string())
}

pub(super) fn remove(world: &mut World, map: EntityUid) {
    world.remove_component::<CrewDocks>(map);
}

fn place_control(
    world: &mut World,
    entity: EntityUid,
    grid: EntityUid,
    point: Vec2,
) -> Result<(), String> {
    set_parent_with(world, entity, grid, point, 0.0).map_err(|error| error.to_string())?;
    anchor(world, entity).map_err(|error| error.to_string())?;
    Ok(())
}

fn fit_carrier_aisle(
    world: &mut World,
    grid: EntityUid,
    steel: Tile,
    created: &mut Vec<EntityUid>,
) -> Result<(), String> {
    let mut walls = Vec::new();
    for x in 0..4 {
        let floor = Vector2i::new(x, 3);
        if get_tile(world, grid, floor).is_none_or(|tile| !tile.is_empty())
            || !entities_on_tile(world, grid, floor).is_empty()
        {
            return Err("crew aisle support row is obstructed".to_owned());
        }
        let old = Vector2i::new(x, 2);
        let [wall]: [EntityUid; 1] = entities_on_tile(world, grid, old)
            .try_into()
            .map_err(|_| "crew aisle requires the original north wall")?;
        if world.entity_meta(wall).and_then(|meta| meta.prototype()) != Some(WALL) {
            return Err("crew aisle requires the original north wall".to_owned());
        }
        if x != 0 {
            walls.push((wall, floor));
        }
    }
    let corner = world
        .spawn_prototype(WALL)
        .map_err(|error| error.to_string())?;
    created.push(corner);
    walls.push((corner, Vector2i::new(0, 3)));
    for (wall, floor) in walls {
        set_tile(world, grid, floor, steel).ok_or("carrier grid disappeared")?;
        place_control(world, wall, grid, center(floor))?;
    }
    Ok(())
}

fn docked(
    world: &World,
    map: EntityUid,
    route: GrandFreightRoute,
    docks: CrewDocks,
) -> Option<[Endpoint; 2]> {
    let state = transport_state(world, route.transport).ok()?;
    if state.active_flight.is_some() {
        return None;
    }
    match state.last_result {
        None => world
            .get::<Transform>(route.transport.grid())?
            .world_position()
            .approx_eq(docks.departure_position, 0.001)
            .then_some(docks.departure),
        Some(result) => {
            layout::arrived_at_receiver(world, map, route, result.flight).then_some(docks.arrival)
        }
    }
}

pub(super) fn is_onboard_dispatch(
    world: &World,
    map: EntityUid,
    route: GrandFreightRoute,
    actor: EntityUid,
    target: EntityUid,
) -> bool {
    world.get::<CrewDocks>(map).is_some_and(|&docks| {
        docks.dispatch.control == target
            && docks.dispatch.available(world)
            && docked(world, map, route, docks) == Some(docks.departure)
            && on_grid(world, actor, docks.dispatch.grid)
    })
}

fn on_grid(world: &World, actor: EntityUid, grid: EntityUid) -> bool {
    world
        .get::<Transform>(actor)
        .is_some_and(|pose| pose.parent() == Some(grid) && !pose.anchored())
}

fn destination(
    world: &World,
    request: InteractionRequest,
    origin: (ConnectionId, InputControl),
) -> Option<Endpoint> {
    if crucible_rounds::active_preset(world) != Some(PRESET) {
        return None;
    }
    let phase = world.resource::<CurrentRoundPhase>()?;
    let map = world.get::<Transform>(request.target)?.map_uid()?;
    let route = grand_freight_route(world, map)?;
    let docks = *world.get::<CrewDocks>(map)?;
    if phase.phase != RoundPhase::InRound
        || phase.round != route.transport.round()
        || !bound_player(world, request.actor, origin, phase.round)
    {
        return None;
    }
    let [a, b] = docked(world, map, route, docks)?;
    let (from, to) = match request.target {
        control if control == a.control => (a, b),
        control if control == b.control => (b, a),
        _ => return None,
    };
    (from.available(world)
        && to.available(world)
        && on_grid(world, request.actor, from.grid)
        && check_reach(world, request).is_ok()
        && check_worn_access(world, request.actor, from.control)
        && dock::landing_is_free(world, request.actor, to.grid, to.landing))
    .then_some(to)
}

fn use_gangway(world: &mut World, actor: EntityUid, input: &mut InputCommandReceived) {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || world.current_tick().0.saturating_sub(input.client_tick.0) > CONTROL_AGE
    {
        return;
    }
    let (Some(origin), Some(target)) = (
        input.origin,
        input.target.and_then(|net| world.entity_by_net(net)),
    ) else {
        return;
    };
    if world.entity_meta(target).and_then(|meta| meta.prototype()) != Some(CONTROL) {
        return;
    }
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    let Some(to) = destination(world, request, origin) else {
        return;
    };
    if check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_err()
        || destination(world, request, origin) != Some(to)
    {
        return;
    }
    if dock::cross(world, actor, to.grid, to.landing) {
        tracing::info!(target: "ext_station", actor = ?world.net_entity(actor),
            from = ?world.net_entity(target), to = ?world.net_entity(to.control), "Grand freight crew crossed a dock");
    }
}

struct GangwayInput;

impl System for GangwayInput {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(use_gangway);
    }
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GangwayInput);
}
