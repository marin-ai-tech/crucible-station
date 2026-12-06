//! Author-owned, opt-in engineering response site on Grand.

use crucible_access::{DoorTransition, open_door_from_rule};
use crucible_device_network::{install_door_close_sink, install_fire_alarm};
use crucible_ecs::{EntityUid, World};
use crucible_environment::{
    CellKey, CellSeed, EnvironmentExposure, FireScopeId, FireSuppressant, GasMixture,
    bind_fire_scope, enable_fire_spread, held_extinguisher::install_fire_extinguisher_target,
    remove_cell, sample, set_cell, set_edge, set_edge_seal,
};
use crucible_ext::{Prototypes, RegisterContext, SpawnExt};
use crucible_map::{
    MapGrid, TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile,
    set_parent_with, spawn_at,
};
use crucible_physics::ecs::Physics;
use crucible_proto::{FieldDef, FieldType, KindDef, Node};
use crucible_rounds::active_preset;

const KIND: &str = "fireResponseSite";
const PRESET: &str = "StationGrand";
const FIELDS: [&str; 6] = [
    "chamber",
    "openNeighbor",
    "sealedNeighbor",
    "linkedDoor",
    "witnessDoor",
    "tool",
];
const FIRELOCK: &str = "GrandFireFixtureDoor";
const EXPOSURE: &str = "GrandFireExposure";

pub(crate) struct Site {
    pub(crate) chamber: CellKey,
    pub(crate) neighbor: CellKey,
    pub(crate) protected: CellKey,
    pub(crate) control: CellKey,
    pub(crate) door: EntityUid,
    pub(crate) other_door: EntityUid,
    pub(crate) barrier: EntityUid,
    pub(crate) tool: EntityUid,
    pub(crate) igniter: EntityUid,
    pub(crate) observer: EntityUid,
    pub(crate) neighbor_observer: EntityUid,
    pub(crate) protected_observer: EntityUid,
    pub(crate) scope: FireScopeId,
}

fn center(tile: Vector2i) -> Vec2 {
    Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5)
}

fn decode(node: &Node) -> Option<Vector2i> {
    let [x, y] = node.as_seq()? else { return None };
    Some(Vector2i::new(
        x.as_str()?.parse().ok()?,
        y.as_str()?.parse().ok()?,
    ))
}

fn layout(world: &World, grid: EntityUid) -> Result<[Vector2i; 6], String> {
    let site = world
        .resource::<Prototypes>()
        .and_then(|data| data.set.get(KIND, PRESET))
        .ok_or("The active package has no authored fire response site")?;
    let floor = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("The response site requires the mapped steel floor")?;
    let mut positions = [Vector2i::new(0, 0); 6];
    for (index, name) in FIELDS.into_iter().enumerate() {
        let cell = site
            .field(name)
            .and_then(decode)
            .ok_or_else(|| format!("Invalid fire site position {name}"))?;
        if positions[..index].contains(&cell)
            || get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != floor)
            || entities_on_tile(world, grid, cell).into_iter().any(|uid| {
                world
                    .get::<Physics>(uid)
                    .is_some_and(|body| body.can_collide)
            })
        {
            return Err(format!("Occupied or invalid fire site position {name}"));
        }
        positions[index] = cell;
    }
    Ok(positions)
}

fn mount(
    world: &mut World,
    mounted: &mut Vec<EntityUid>,
    id: &str,
    grid: EntityUid,
    point: Vector2i,
) -> Result<EntityUid, String> {
    let entity = world
        .spawn_prototype(id)
        .map_err(|error| error.to_string())?;
    mounted.push(entity);
    set_parent_with(world, entity, grid, center(point), 0.0).map_err(|error| error.to_string())?;
    Ok(entity)
}

fn door(
    world: &mut World,
    mounted: &mut Vec<EntityUid>,
    grid: EntityUid,
    point: Vector2i,
    open: bool,
) -> Result<EntityUid, String> {
    let entity = mount(world, mounted, FIRELOCK, grid, point)?;
    anchor(world, entity).map_err(|error| error.to_string())?;
    install_door_close_sink(world, entity).map_err(|error| error.to_string())?;
    if open && open_door_from_rule(world, entity) != Ok(DoorTransition::Changed) {
        return Err("The authored firelock could not be opened".into());
    }
    Ok(entity)
}

pub(crate) fn prepare_cell(
    world: &mut World,
    mounted: &mut Vec<EntityUid>,
    cell: CellKey,
) -> Result<(EntityUid, EntityUid, FireScopeId), String> {
    let mut spawn = || -> Result<EntityUid, String> {
        let owner =
            spawn_at(world, cell.grid, center(cell.indices)).map_err(|error| error.to_string())?;
        mounted.push(owner);
        anchor(world, owner).map_err(|error| error.to_string())?;
        Ok(owner)
    };
    let (igniter, observer) = (spawn()?, spawn()?);
    let scope =
        bind_fire_scope(world, cell, igniter, observer).map_err(|error| error.to_string())?;
    if !enable_fire_spread(world, scope, observer)
        || !install_fire_extinguisher_target(world, observer, scope)
    {
        return Err("Unable to bind the fire observer and extinguisher target".into());
    }
    Ok((igniter, observer, scope))
}

pub(crate) fn install(
    world: &mut World,
    grid: EntityUid,
    bodies: [EntityUid; 2],
) -> Result<Site, String> {
    if active_preset(world) != Some(PRESET) || bodies[0] == bodies[1] {
        return Err("The fire response site is limited to its authored round".into());
    }
    let [room, neighbor, protected, linked, unlinked, tool] = layout(world, grid)?;
    let witness = world
        .get::<Transform>(bodies[1])
        .filter(|pose| pose.grid_uid() == Some(grid))
        .ok_or("No witness on the authored grid")?;
    let control = MapGrid::tile_indices(witness.local_position());
    let cells = [room, neighbor, protected, control].map(|tile| CellKey::new(grid, tile));
    let [chamber, neighbor, protected, control] = cells;
    if cells[..3].contains(&control)
        || cells.iter().any(|cell| {
            sample(world, *cell).cell.is_some()
                || get_tile(world, grid, cell.indices).is_none_or(|tile| tile.is_empty())
        })
        || bodies
            .into_iter()
            .any(|body| world.has::<EnvironmentExposure>(body))
    {
        return Err("Fire response site or participants already have atmosphere state".into());
    }
    let mut mounted = Vec::new();
    let mut prepared = Vec::new();
    let mut exposed = Vec::new();
    let result = (|| {
        let door_entity = door(world, &mut mounted, grid, linked, true)?;
        let other_door = door(world, &mut mounted, grid, unlinked, true)?;
        let barrier = door(world, &mut mounted, grid, protected.indices, false)?;
        let tool = mount(
            world,
            &mut mounted,
            "GrandFireFixtureExtinguisher",
            grid,
            tool,
        )?;
        let extinguisher = FireSuppressant::new(2, 2_000_000_000_000, 270.0).unwrap();
        world
            .add_component(tool, extinguisher)
            .map_err(|error| error.to_string())?;
        for cell in cells {
            let fuel =
                (cell != control).then_some([("GrandFireAlpha", 10.0), ("GrandFireBeta", 10.0)]);
            let contents = GasMixture::try_from_moles(
                [("Oxygen", 22.0), ("Nitrogen", 60.0)]
                    .into_iter()
                    .chain(fuel.into_iter().flatten()),
            )
            .map_err(|error| error.to_string())?;
            set_cell(world, cell, CellSeed::new(2500.0, 293.15, contents))
                .map_err(|error| error.to_string())?;
            prepared.push(cell);
        }
        for body in bodies {
            let exposure = EnvironmentExposure::from_profile(world, EXPOSURE)
                .map_err(|error| error.to_string())?;
            world
                .add_component(body, exposure)
                .map_err(|error| error.to_string())?;
            exposed.push(body);
        }
        for other in [neighbor, protected] {
            set_edge(world, chamber, other, 0.00001).map_err(|error| error.to_string())?;
        }
        set_edge_seal(world, barrier, chamber, protected, true)
            .map_err(|error| error.to_string())?;
        let (igniter, observer, scope) = prepare_cell(world, &mut mounted, chamber)?;
        let (_, neighbor_observer, _) = prepare_cell(world, &mut mounted, neighbor)?;
        let (_, protected_observer, _) = prepare_cell(world, &mut mounted, protected)?;
        install_fire_alarm(world, observer, scope, door_entity)
            .map_err(|error| error.to_string())?;
        Ok(Site {
            chamber,
            neighbor,
            protected,
            control,
            door: door_entity,
            other_door,
            barrier,
            tool,
            igniter,
            observer,
            neighbor_observer,
            protected_observer,
            scope,
        })
    })();
    if result.is_err() {
        for body in exposed {
            world.remove_component::<EnvironmentExposure>(body);
        }
        for cell in prepared {
            let _ = remove_cell(world, cell);
        }
        for entity in mounted.into_iter().rev() {
            world.delete(entity);
        }
    }
    result
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    let fields = FIELDS
        .into_iter()
        .map(|name| FieldDef::new(name, FieldType::List(Box::new(FieldType::Int))))
        .collect();
    ctx.prototype_kind(KindDef::plain(KIND, fields));
}
