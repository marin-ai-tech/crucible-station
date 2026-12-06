use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_proto::{FieldType, PrototypeSet};

use crate::{ExternalLightPower, LightEmitter, LightPower, valid_radius};

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<LightEmitter>::new("LightEmitter")
            .field("radius", FieldType::Float)
            .field("intensity", FieldType::Int)
            .field("enabled", FieldType::Bool)
            .from_prototype(read_emitter),
    )
    .component(
        ComponentSpec::<LightPower>::new("LightPower")
            .field("capacity", FieldType::Int)
            .field("remaining", FieldType::Int)
            .field("costPerTick", FieldType::Int)
            .from_prototype(read_power),
    )
    .component(
        ComponentSpec::<ExternalLightPower>::new("ExternalLightPower")
            .field("available", FieldType::Bool)
            .from_prototype(|data| {
                Ok(ExternalLightPower::new(
                    data.bool("available")?.unwrap_or(false),
                ))
            }),
    );
}

pub(crate) fn validate(set: &PrototypeSet) -> Vec<String> {
    let mut diagnostics = Vec::new();
    for prototype in set
        .iter_kind("entity")
        .filter(|prototype| !prototype.is_abstract)
    {
        if let Some(component) = prototype.component("LightEmitter")
            && let Err(error) = read_emitter(&ComponentData::new("LightEmitter", &component.data))
        {
            diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
        }
        if let Some(component) = prototype.component("LightPower")
            && let Err(error) = read_power(&ComponentData::new("LightPower", &component.data))
        {
            diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
        }
    }
    diagnostics
}

fn read_emitter(data: &ComponentData<'_>) -> Result<LightEmitter, FieldError> {
    let radius = data
        .float("radius")?
        .filter(|radius| valid_radius(*radius))
        .ok_or_else(|| {
            field_error(
                data,
                "radius",
                "the radius must be a finite number greater than zero",
            )
        })?;
    let intensity = data
        .int("intensity")?
        .and_then(|value| u8::try_from(value).ok())
        .filter(|&value| value > 0)
        .ok_or_else(|| field_error(data, "intensity", "the intensity must be from 1 to 255"))?;
    Ok(LightEmitter {
        radius,
        intensity,
        enabled: data.bool("enabled")?.unwrap_or(false),
    })
}

fn read_power(data: &ComponentData<'_>) -> Result<LightPower, FieldError> {
    let capacity = read_positive(data, "capacity")?;
    let cost_per_tick = read_positive(data, "costPerTick")?;
    let remaining = match data.int("remaining")? {
        None => capacity,
        Some(value) => u64::try_from(value)
            .ok()
            .filter(|&value| value <= capacity)
            .ok_or_else(|| {
                field_error(
                    data,
                    "remaining",
                    "the remainder must be from zero to the capacity",
                )
            })?,
    };
    Ok(LightPower {
        capacity,
        remaining,
        cost_per_tick,
    })
}

fn read_positive(data: &ComponentData<'_>, field: &str) -> Result<u64, FieldError> {
    data.int(field)?
        .and_then(|value| u64::try_from(value).ok())
        .filter(|&value| value > 0)
        .ok_or_else(|| {
            field_error(
                data,
                field,
                "the value must be an integer greater than zero",
            )
        })
}

fn field_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    }
}
