//! Mounts authored equipment on a loaded power grid.

use std::collections::BTreeSet;

use crucible_ecs::{EntityUid, World};
use crucible_ext::{ENTITY_KIND, Prototypes, RegisterContext, SpawnExt};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place,
    set_parent_with,
};
use crucible_physics::ecs::Physics;
use crucible_proto::{FieldDef, FieldType, KindDef, Node};

use crate::{
    Connections, FixedPowerSource, PowerCable, PowerCellMount, PowerRelay, Side, SolarSun,
    VoltageLayer,
};

const SOLAR: &str = "solarPowerSite";
const BACKUP: &str = "backupPowerSite";

pub fn register(ctx: &mut RegisterContext<'_>) {
    let prototype = || FieldType::Prototype(ENTITY_KIND.to_owned());
    let position = || FieldType::List(Box::new(FieldType::Int));
    let equipment = || {
        FieldDef::new(
            "equipment",
            FieldType::List(Box::new(FieldType::Struct(vec![
                FieldDef::new("prototype", prototype()),
                FieldDef::new("cell", position()),
                FieldDef::new("loose", FieldType::Bool),
            ]))),
        )
    };
    ctx.prototype_kind(KindDef::plain(
        SOLAR,
        vec![
            FieldDef::new("floor", FieldType::String),
            FieldDef::new("sun", prototype()),
            equipment(),
        ],
    ))
    .prototype_kind(KindDef::plain(
        BACKUP,
        vec![
            FieldDef::new("incomingMediumCable", position()),
            equipment(),
        ],
    ));
}

pub fn install_solar(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    preset: &str,
) -> Result<(), String> {
    install(world, map, grid, preset, SOLAR)
}

pub fn install_backup(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    preset: &str,
) -> Result<(), String> {
    install(world, map, grid, preset, BACKUP)
}

fn cell(value: &Node) -> Option<Vector2i> {
    let [x, y] = value.as_seq()? else {
        return None;
    };
    Some(Vector2i::new(
        x.as_str()?.parse().ok()?,
        y.as_str()?.parse().ok()?,
    ))
}

fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    preset: &str,
    kind: &str,
) -> Result<(), String> {
    let invalid = || format!("invalid power site {preset}");
    let data = world
        .resource::<Prototypes>()
        .and_then(|p| p.set.get(kind, preset))
        .cloned()
        .ok_or_else(invalid)?;
    let equipment = data
        .field("equipment")
        .and_then(Node::as_seq)
        .filter(|entries| !entries.is_empty())
        .ok_or_else(invalid)?;

    let mut created = Vec::with_capacity(equipment.len() + 1);
    let mut cable_cells = BTreeSet::new();
    let result = (|| {
        let mut solar_floor = None;
        let mut incoming = None;
        if kind == SOLAR {
            if crate::map_sun_state(world, map, world.current_tick()).is_some() {
                return Err(invalid());
            }
            let proto = data
                .field("sun")
                .and_then(Node::as_str)
                .ok_or_else(invalid)?;
            let floor = data
                .field("floor")
                .and_then(Node::as_str)
                .and_then(|floor| world.resource::<TileDefinitions>()?.id(floor))
                .ok_or_else(invalid)?;
            solar_floor = Some(floor);
            let sun = world
                .spawn_prototype(proto)
                .map_err(|error| error.to_string())?;
            created.push(sun);
            if !world.has::<SolarSun>(sun) {
                return Err(invalid());
            }
            set_parent_with(world, sun, map, Vec2::ZERO, 0.0).map_err(|error| error.to_string())?;
        } else {
            let terminal = data
                .field("incomingMediumCable")
                .and_then(cell)
                .ok_or_else(invalid)?;
            let existing: Vec<_> = entities_on_tile(world, grid, terminal)
                .into_iter()
                .filter_map(|uid| world.get::<PowerCable>(uid).copied())
                .collect();
            let connections: Connections = [Side::East, Side::West].into_iter().collect();
            if existing.as_slice()
                != [PowerCable {
                    layer: VoltageLayer::Medium,
                    connections,
                    intact: true,
                }]
            {
                return Err(format!(
                    "{preset} requires its authored medium-voltage feed at {terminal:?}"
                ));
            }
            incoming = Some(terminal);
        }

        for entry in equipment {
            let prototype = entry
                .get("prototype")
                .and_then(Node::as_str)
                .ok_or_else(invalid)?;
            let position = entry.get("cell").and_then(cell).ok_or_else(invalid)?;
            let loose = entry.get("loose").and_then(Node::as_str) == Some("true");
            if get_tile(world, grid, position).is_none_or(|tile| {
                tile.is_empty() || solar_floor.is_some_and(|floor| tile.type_id != floor)
            }) {
                return Err(format!(
                    "{preset} requires its authored floor at {position:?}"
                ));
            }

            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            created.push(entity);
            let cable = world.get::<PowerCable>(entity).copied();
            if let Some(cable) = cable
                && !cable_cells.insert((position.x, position.y, cable.layer))
            {
                return Err(format!("{preset} repeats a cable layer at {position:?}"));
            }
            for occupant in entities_on_tile(world, grid, position) {
                if !loose
                    && world
                        .get::<Physics>(occupant)
                        .is_some_and(|body| body.can_collide)
                    || cable.is_some_and(|new| {
                        !created.contains(&occupant)
                            && (world.has::<FixedPowerSource>(occupant)
                                || world.has::<PowerRelay>(occupant)
                                || world.has::<PowerCellMount>(occupant)
                                || world.get::<PowerCable>(occupant).is_some_and(|old| {
                                    old.layer == new.layer
                                        || incoming.is_some_and(|terminal| position != terminal)
                                }))
                    })
                {
                    return Err(format!("{preset} would overlap equipment at {position:?}"));
                }
            }
            let center = Vec2::new(position.x as f32 + 0.5, position.y as f32 + 0.5);
            if world.has::<Transform>(entity) {
                set_parent_with(world, entity, grid, center, 0.0)
            } else {
                place(world, entity, Some(grid), center, 0.0)
            }
            .map_err(|error| error.to_string())?;
            if !loose {
                anchor(world, entity).map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        for entity in created.into_iter().rev() {
            world.delete(entity);
        }
    }
    result
}
