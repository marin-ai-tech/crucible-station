//! Authored metered source and load mounted on two service cells.

use crucible_ecs::{EntityUid, World};
use crucible_ext::{ENTITY_KIND, Prototypes, RegisterContext, SpawnExt};
use crucible_map::{Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with};
use crucible_proto::{FieldDef, FieldType, KindDef, Node};
use crucible_replication::{PresentationName, PrototypeOverride};

use crate::attach_metered_source;

const KIND: &str = "meteredSourceSite";

/// Registers the prototype for an opt-in source and load.
pub fn register(ctx: &mut RegisterContext<'_>) {
    let cell = || FieldType::List(Box::new(FieldType::Int));
    let device = || {
        FieldType::Struct(vec![
            FieldDef::new("prototype", FieldType::Prototype(ENTITY_KIND.to_owned())),
            FieldDef::new("chassis", FieldType::String),
            FieldDef::new("label", FieldType::String),
        ])
    };
    ctx.prototype_kind(KindDef::plain(
        KIND,
        vec![
            FieldDef::new("sourceCell", cell()),
            FieldDef::new("loadCell", cell()),
            FieldDef::new("source", device()),
            FieldDef::new("socket", device()),
            FieldDef::new("load", device()),
            FieldDef::new("feed", device()),
        ],
    ));
}

/// Places and attaches the devices described by the preset before player admission.
pub fn install(world: &mut World, grid: EntityUid, preset: &str) -> Result<(), String> {
    let data = world
        .resource::<Prototypes>()
        .and_then(|p| p.set.get(KIND, preset))
        .cloned()
        .ok_or_else(|| format!("no metered source site for {preset}"))?;
    let position = |name: &str| {
        let invalid = || format!("{preset} has an invalid cell {name}");
        let [x, y] = data
            .field(name)
            .and_then(Node::as_seq)
            .ok_or_else(invalid)?
        else {
            return Err(invalid());
        };
        let value = |node: &Node| {
            node.as_str()
                .and_then(|s| s.parse::<i32>().ok())
                .ok_or_else(invalid)
        };
        Ok(Vector2i::new(value(x)?, value(y)?))
    };
    let source_cell = position("sourceCell")?;
    let load_cell = position("loadCell")?;
    if source_cell == load_cell {
        return Err("a metered site requires two distinct cells".into());
    }
    for cell in [source_cell, load_cell] {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "metered site requires a clear service cell at {cell:?}"
            ));
        }
    }
    let mut created = Vec::with_capacity(4);
    let result = (|| {
        for (name, cell) in [
            ("source", source_cell),
            ("socket", source_cell),
            ("load", load_cell),
            ("feed", load_cell),
        ] {
            let absent = || format!("{preset} has no complete {name} device");
            let fields = data.field(name).ok_or_else(absent)?;
            let prototype = fields
                .get("prototype")
                .and_then(Node::as_str)
                .ok_or_else(absent)?;
            let label = fields
                .get("label")
                .and_then(Node::as_str)
                .ok_or_else(absent)?;
            let chassis = fields.get("chassis").and_then(Node::as_str);
            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            created.push(entity);
            let point = Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5);
            set_parent_with(world, entity, grid, point, 0.0).map_err(|error| error.to_string())?;
            anchor(world, entity).map_err(|error| error.to_string())?;
            world
                .add_component(entity, PrototypeOverride(chassis.map(Into::into)))
                .map_err(|error| error.to_string())?;
            world
                .add_component(entity, PresentationName(label.into()))
                .map_err(|error| error.to_string())?;
        }
        attach_metered_source(world, created[0], created[1])
            .then_some(())
            .ok_or_else(|| "metered source could not claim its service socket".to_owned())
    })();
    if result.is_err() {
        for entity in created.into_iter().rev() {
            world.delete(entity);
        }
    }
    result
}
