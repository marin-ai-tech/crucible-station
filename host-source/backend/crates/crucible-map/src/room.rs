use crucible_ecs::Component;
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_proto::FieldType;

use crate::Vector2i;

/// Authored room rectangle with inclusive tile coordinates and a sector identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapRoom {
    pub room: String,
    pub sector: String,
    pub min: Vector2i,
    pub max: Vector2i,
}

impl Component for MapRoom {}

pub fn register_map_room(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(
        ComponentSpec::<MapRoom>::new(name)
            .field("room", FieldType::String)
            .field("sector", FieldType::String)
            .field("minX", FieldType::Int)
            .field("minY", FieldType::Int)
            .field("maxX", FieldType::Int)
            .field("maxY", FieldType::Int)
            .from_prototype(read_room),
    );
}

fn read_room(data: &ComponentData<'_>) -> Result<MapRoom, FieldError> {
    let error = |field: &str, message: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    };
    let text = |field| {
        data.string(field)?
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| error(field, "expected a nonempty identifier"))
    };
    let integer = |field| {
        data.int(field)?
            .and_then(|value| i32::try_from(value).ok())
            .ok_or_else(|| error(field, "expected an integer tile coordinate"))
    };
    Ok(MapRoom {
        room: text("room")?,
        sector: text("sector")?,
        min: Vector2i::new(integer("minX")?, integer("minY")?),
        max: Vector2i::new(integer("maxX")?, integer("maxY")?),
    })
}
