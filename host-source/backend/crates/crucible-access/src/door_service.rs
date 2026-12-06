//! The mechanical service fields attached to an authored door.

use crucible_crafting::ToolQualities;
use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_proto::FieldType;

pub struct DoorService {
    pub pry_tool_quality: String,
    pub pry_ticks: u32,
    pub welding: Option<(String, u32)>,
    pub welded: bool,
}

impl Component for DoorService {}

fn read_service(data: &ComponentData<'_>) -> Result<DoorService, FieldError> {
    let invalid = |field: &str, message: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    };
    let pry_tool_quality = data
        .string("pryToolQuality")?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("pryToolQuality", "Expected a prying tool quality"))?;
    let pry_ticks = data
        .int("pryTicks")?
        .and_then(|value| u32::try_from(value).ok())
        .filter(|&value| value > 0)
        .ok_or_else(|| invalid("pryTicks", "Expected a positive duration"))?;
    let welding = match (data.string("weldToolQuality")?, data.int("weldTicks")?) {
        (None, None) => None,
        (Some(quality), Some(ticks)) if !quality.trim().is_empty() => {
            let ticks = u32::try_from(ticks)
                .ok()
                .filter(|&value| value > 0)
                .ok_or_else(|| invalid("weldTicks", "Expected a positive duration"))?;
            Some((quality, ticks))
        }
        _ => {
            return Err(invalid(
                "weldToolQuality",
                "Welding requires both a tool quality and a duration",
            ));
        }
    };
    Ok(DoorService {
        pry_tool_quality,
        pry_ticks,
        welding,
        welded: data.bool("welded")?.unwrap_or(false),
    })
}

pub fn register_door_service(
    ctx: &mut RegisterContext<'_>,
    name: &'static str,
    tool_quality_kind: &str,
) {
    ctx.component(
        ComponentSpec::<DoorService>::new(name)
            .field(
                "pryToolQuality",
                FieldType::Prototype(tool_quality_kind.to_owned()),
            )
            .field("pryTicks", FieldType::Int)
            .field(
                "weldToolQuality",
                FieldType::Prototype(tool_quality_kind.to_owned()),
            )
            .field("weldTicks", FieldType::Int)
            .field("welded", FieldType::Bool)
            .from_prototype(read_service),
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorServiceAction {
    Pry,
    Weld { was_welded: bool },
}

pub fn door_welded(world: &World, target: EntityUid) -> bool {
    world
        .get::<DoorService>(target)
        .is_some_and(|door| door.welded)
}

pub fn door_service_action(
    world: &World,
    target: EntityUid,
    tool: EntityUid,
) -> Option<(DoorServiceAction, u32)> {
    let service = world.get::<DoorService>(target)?;
    let qualities = world.get::<ToolQualities>(tool)?;
    if let Some((quality, ticks)) = &service.welding
        && qualities.provides(quality)
    {
        return Some((
            DoorServiceAction::Weld {
                was_welded: service.welded,
            },
            *ticks,
        ));
    }
    (world
        .get::<crate::PoweredDoor>(target)
        .is_some_and(|door| !door.powered())
        && qualities.provides(&service.pry_tool_quality))
    .then_some((DoorServiceAction::Pry, service.pry_ticks))
}

pub fn door_service_allowed(world: &World, target: EntityUid, action: DoorServiceAction) -> bool {
    !world.terminating_or_deleted(target)
        && world.get::<crate::AccessDoor>(target).is_some_and(|door| {
            !door.is_open()
                && (action != DoorServiceAction::Pry
                    || (!door.is_locked() && !door_welded(world, target)))
        })
}

pub fn open_powered_door_from_rule(world: &mut World, target: EntityUid, powered: bool) -> bool {
    if world
        .get::<crate::PoweredDoor>(target)
        .is_none_or(|door| door.powered() != powered)
        || door_welded(world, target)
        || crate::open_door_from_rule(world, target) != Ok(crate::DoorTransition::Changed)
    {
        return false;
    }
    crate::record_powered_transition(world, target, true);
    true
}

pub fn finish_door_service(
    world: &mut World,
    target: EntityUid,
    tool: EntityUid,
    action: DoorServiceAction,
) -> Option<&'static str> {
    if !door_service_allowed(world, target, action)
        || door_service_action(world, target, tool).is_none_or(|(current, _)| current != action)
    {
        return None;
    }
    match action {
        DoorServiceAction::Pry => {
            open_powered_door_from_rule(world, target, false).then_some("You pry the airlock open.")
        }
        DoorServiceAction::Weld { was_welded } => {
            world.get_mut::<DoorService>(target)?.welded = !was_welded;
            if was_welded {
                Some("You cut the airlock weld.")
            } else {
                Some("You weld the airlock closed.")
            }
        }
    }
}
