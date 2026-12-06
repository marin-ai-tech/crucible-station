use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_map::Vector2i;
use crucible_proto::{FieldType, PrototypeSet};

use crate::{
    Connections, EnergyCell, FixedPowerSource, MeteredPowerSource, PowerCable, PowerCellMount,
    PowerLoad, PowerMonitorPoint, PowerRelay, Side, SolarIncident, SolarMount, SolarOccluder,
    SolarPanel, SolarSun, StorageTerminal, VoltageLayer, VoltageStep,
};

const CABLE: &str = "PowerCable";
const SOURCE: &str = "FixedPowerSource";
const METERED_SOURCE: &str = "MeteredPowerSource";
const SOLAR: &str = "SolarPanel";
const SUN: &str = "SolarSun";
const SOLAR_MOUNT: &str = "SolarMount";
const OCCLUDER: &str = "SolarOccluder";
const LOAD: &str = "PowerLoad";
const RELAY: &str = "PowerRelay";
const CELL: &str = "PowerEnergyCell";
const MOUNT: &str = "PowerCellMount";
const MONITOR: &str = "PowerMonitorPoint";

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<SolarSun>::new(SUN)
            .field("periodTicks", FieldType::Int)
            .field("phaseOffset", FieldType::Int)
            .field("intensity", FieldType::Int)
            .from_prototype(read_sun),
    )
    .component(
        ComponentSpec::<SolarMount>::new(SOLAR_MOUNT)
            .field("facing", FieldType::String)
            .from_prototype(read_solar_mount),
    )
    .component(
        ComponentSpec::<SolarOccluder>::new(OCCLUDER)
            .field("radiusMilli", FieldType::Int)
            .from_prototype(read_occluder),
    )
    .component(ComponentSpec::<SolarIncident>::new("SolarIncident"))
    .component(
        ComponentSpec::<SolarPanel>::new(SOLAR)
            .field("layer", FieldType::String)
            .field("creditsPerSecond", FieldType::Int)
            .field("enabled", FieldType::Bool)
            .field("intact", FieldType::Bool)
            .from_prototype(read_solar),
    )
    .component(
        ComponentSpec::<MeteredPowerSource>::new(METERED_SOURCE)
            .field("layer", FieldType::String)
            .field("capacity", FieldType::Int)
            .field("reserve", FieldType::Int)
            .field("limitPerTick", FieldType::Int)
            .field("enabled", FieldType::Bool)
            .field("requiresSocket", FieldType::Bool)
            .from_prototype(read_metered_source),
    )
    .component(
        ComponentSpec::<PowerCable>::new(CABLE)
            .field("layer", FieldType::String)
            .field("directions", FieldType::List(Box::new(FieldType::String)))
            .field("intact", FieldType::Bool)
            .from_prototype(read_cable),
    )
    .component(
        ComponentSpec::<FixedPowerSource>::new(SOURCE)
            .field("layer", FieldType::String)
            .field("available", FieldType::Int)
            .from_prototype(read_source),
    )
    .component(
        ComponentSpec::<PowerLoad>::new(LOAD)
            .field("layer", FieldType::String)
            .field("requested", FieldType::Int)
            .field("minimum", FieldType::Int)
            .field("priority", FieldType::Int)
            .from_prototype(read_load),
    )
    .component(
        ComponentSpec::<PowerRelay>::new(RELAY)
            .field("step", FieldType::String)
            .field("capacity", FieldType::Int)
            .field("closed", FieldType::Bool)
            .field("intact", FieldType::Bool)
            .from_prototype(read_relay),
    )
    .component(
        ComponentSpec::<EnergyCell>::new(CELL)
            .field("capacity", FieldType::Int)
            .field("stored", FieldType::Int)
            .from_prototype(read_cell),
    )
    .component(
        ComponentSpec::<PowerCellMount>::new(MOUNT)
            .field("inputLayer", FieldType::String)
            .field("inputX", FieldType::Int)
            .field("inputY", FieldType::Int)
            .field("outputLayer", FieldType::String)
            .field("outputX", FieldType::Int)
            .field("outputY", FieldType::Int)
            .field("chargeLimit", FieldType::Int)
            .field("dischargeLimit", FieldType::Int)
            .field("enabled", FieldType::Bool)
            .from_prototype(read_mount),
    )
    .component(
        ComponentSpec::<PowerMonitorPoint>::new(MONITOR)
            .field("layer", FieldType::String)
            .field("offsetX", FieldType::Int)
            .field("offsetY", FieldType::Int)
            .from_prototype(read_monitor),
    );
}

pub(crate) fn validate(set: &PrototypeSet) -> Vec<String> {
    let mut diagnostics = Vec::new();
    for prototype in set
        .iter_kind("entity")
        .filter(|prototype| !prototype.is_abstract)
    {
        if prototype.component(SOLAR).is_some()
            && (prototype.component(SOURCE).is_some()
                || prototype.component(METERED_SOURCE).is_some())
        {
            diagnostics.push(format!(
                "{}: {}: solar cannot share an entity with another power supply",
                prototype.file, prototype.id
            ));
        }
        for name in [
            CABLE,
            SOURCE,
            METERED_SOURCE,
            SOLAR,
            SUN,
            SOLAR_MOUNT,
            OCCLUDER,
            LOAD,
            RELAY,
            CELL,
            MOUNT,
            MONITOR,
        ] {
            let Some(component) = prototype.component(name) else {
                continue;
            };
            let data = ComponentData::new(name, &component.data);
            let result = match name {
                CABLE => read_cable(&data).map(|_| ()),
                SOURCE => read_source(&data).map(|_| ()),
                METERED_SOURCE => read_metered_source(&data).map(|_| ()),
                SOLAR => read_solar(&data).map(|_| ()),
                SUN => read_sun(&data).map(|_| ()),
                SOLAR_MOUNT => read_solar_mount(&data).map(|_| ()),
                OCCLUDER => read_occluder(&data).map(|_| ()),
                LOAD => read_load(&data).map(|_| ()),
                RELAY => read_relay(&data).map(|_| ()),
                CELL => read_cell(&data).map(|_| ()),
                MOUNT => read_mount(&data).map(|_| ()),
                MONITOR => read_monitor(&data).map(|_| ()),
                _ => unreachable!(),
            };
            if let Err(error) = result {
                diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
            }
        }
    }
    diagnostics
}

fn read_cable(data: &ComponentData<'_>) -> Result<PowerCable, FieldError> {
    let directions = data
        .string_list("directions")?
        .filter(|directions| !directions.is_empty())
        .ok_or_else(|| field_error(data, "directions", "expected at least one side"))?;
    let mut connections = Connections::default();
    for direction in directions {
        let side = match direction.as_str() {
            "north" => Side::North,
            "east" => Side::East,
            "south" => Side::South,
            "west" => Side::West,
            _ => return Err(field_error(data, "directions", "expected a cardinal side")),
        };
        if connections.has(side) {
            return Err(field_error(data, "directions", "a side is listed twice"));
        }
        connections.0 |= 1 << side as u8;
    }
    Ok(PowerCable {
        layer: layer(data, "layer")?,
        connections,
        intact: data.bool("intact")?.unwrap_or(true),
    })
}

fn read_sun(data: &ComponentData<'_>) -> Result<SolarSun, FieldError> {
    let period = u32::try_from(quantity(data, "periodTicks", None)?).ok();
    let offset = u32::try_from(quantity(data, "phaseOffset", Some(0))?).ok();
    let intensity = u16::try_from(quantity(data, "intensity", None)?).ok();
    period
        .zip(offset)
        .zip(intensity)
        .and_then(|((p, o), i)| SolarSun::new(p, o, i))
        .ok_or_else(|| {
            field_error(
                data,
                "periodTicks",
                "expected period divisible by four, offset inside period and intensity 0..1000",
            )
        })
}
fn read_solar_mount(data: &ComponentData<'_>) -> Result<SolarMount, FieldError> {
    let side = match data.string("facing")?.as_deref() {
        Some("north") => Side::North,
        Some("east") => Side::East,
        Some("south") => Side::South,
        Some("west") => Side::West,
        _ => return Err(field_error(data, "facing", "expected a cardinal side")),
    };
    Ok(SolarMount::new(side))
}
fn read_occluder(data: &ComponentData<'_>) -> Result<SolarOccluder, FieldError> {
    u16::try_from(quantity(data, "radiusMilli", None)?)
        .ok()
        .and_then(SolarOccluder::new)
        .ok_or_else(|| field_error(data, "radiusMilli", "expected a radius from 1 to 4000"))
}

fn read_solar(data: &ComponentData<'_>) -> Result<SolarPanel, FieldError> {
    let rating = quantity(data, "creditsPerSecond", None)?;
    SolarPanel::new(
        layer(data, "layer")?,
        rating,
        data.bool("enabled")?.unwrap_or(true),
        data.bool("intact")?.unwrap_or(true),
    )
    .ok_or_else(|| field_error(data, "creditsPerSecond", "expected a positive integer"))
}

fn read_source(data: &ComponentData<'_>) -> Result<FixedPowerSource, FieldError> {
    Ok(FixedPowerSource {
        layer: layer(data, "layer")?,
        available: quantity(data, "available", None)?,
    })
}

fn read_metered_source(data: &ComponentData<'_>) -> Result<MeteredPowerSource, FieldError> {
    let capacity = quantity(data, "capacity", None)?;
    let reserve = quantity(data, "reserve", Some(0))?;
    let limit = quantity(data, "limitPerTick", None)?;
    let meter = MeteredPowerSource::new(
        layer(data, "layer")?,
        capacity,
        reserve,
        limit,
        data.bool("enabled")?.unwrap_or(true),
    )
    .ok_or_else(|| {
        field_error(
            data,
            "reserve",
            "capacity and tick limit must be positive and reserve must fit",
        )
    })?;
    Ok(if data.bool("requiresSocket")?.unwrap_or(false) {
        meter.requires_socket()
    } else {
        meter
    })
}

fn read_load(data: &ComponentData<'_>) -> Result<PowerLoad, FieldError> {
    let requested = quantity(data, "requested", None)?;
    let minimum = quantity(data, "minimum", Some(requested))?;
    if minimum > requested {
        return Err(field_error(data, "minimum", "minimum exceeds the request"));
    }
    Ok(PowerLoad {
        layer: layer(data, "layer")?,
        requested,
        minimum,
        priority: signed(data, "priority")?,
    })
}

fn read_relay(data: &ComponentData<'_>) -> Result<PowerRelay, FieldError> {
    let step = match data.string("step")?.as_deref() {
        Some("hv-mv") => VoltageStep::HighToMedium,
        Some("mv-lv") => VoltageStep::MediumToLow,
        _ => return Err(field_error(data, "step", "expected hv-mv or mv-lv")),
    };
    Ok(PowerRelay {
        step,
        capacity: quantity(data, "capacity", None)?,
        closed: data.bool("closed")?.unwrap_or(true),
        intact: data.bool("intact")?.unwrap_or(true),
    })
}

fn read_cell(data: &ComponentData<'_>) -> Result<EnergyCell, FieldError> {
    let capacity = quantity(data, "capacity", None)?;
    EnergyCell::new(capacity, quantity(data, "stored", Some(0))?).ok_or_else(|| {
        field_error(
            data,
            "stored",
            "capacity must be positive and stored energy must fit",
        )
    })
}

fn read_mount(data: &ComponentData<'_>) -> Result<PowerCellMount, FieldError> {
    Ok(PowerCellMount {
        cell: None,
        input: StorageTerminal {
            layer: layer(data, "inputLayer")?,
            offset: Vector2i::new(signed(data, "inputX")?, signed(data, "inputY")?),
        },
        output: StorageTerminal {
            layer: layer(data, "outputLayer")?,
            offset: Vector2i::new(signed(data, "outputX")?, signed(data, "outputY")?),
        },
        charge_limit: quantity(data, "chargeLimit", None)?,
        discharge_limit: quantity(data, "dischargeLimit", None)?,
        enabled: data.bool("enabled")?.unwrap_or(true),
    })
}

fn read_monitor(data: &ComponentData<'_>) -> Result<PowerMonitorPoint, FieldError> {
    Ok(PowerMonitorPoint {
        terminal: StorageTerminal {
            layer: layer(data, "layer")?,
            offset: Vector2i::new(signed(data, "offsetX")?, signed(data, "offsetY")?),
        },
    })
}

fn layer(data: &ComponentData<'_>, field: &str) -> Result<VoltageLayer, FieldError> {
    match data.string(field)?.as_deref() {
        Some("hv") => Ok(VoltageLayer::High),
        Some("mv") => Ok(VoltageLayer::Medium),
        Some("lv") => Ok(VoltageLayer::Low),
        _ => Err(field_error(data, field, "expected hv, mv or lv")),
    }
}

fn quantity(
    data: &ComponentData<'_>,
    field: &str,
    default: Option<u64>,
) -> Result<u64, FieldError> {
    let value = match data.int(field)? {
        Some(value) => u64::try_from(value).ok(),
        None => default,
    };
    value.ok_or_else(|| field_error(data, field, "expected a nonnegative integer"))
}

fn signed(data: &ComponentData<'_>, field: &str) -> Result<i32, FieldError> {
    i32::try_from(data.int(field)?.unwrap_or(0))
        .map_err(|_| field_error(data, field, "integer does not fit in i32"))
}

fn field_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|field| field.pos),
        message: message.to_owned(),
    }
}
