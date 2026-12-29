//! The mechanical service fields attached to an authored door.

use crucible_crafting::{ToolQualities, tool_ready};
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

/// The player's line when a welding tool that is out meets a door it would weld or unweld.
pub const UNLIT_WELDER_FEEDBACK: &str = "Light the welding tool first.";

/// The tool can do the action now: a weld needs the tool's flame lit, if it has one. An unlit
/// welder still picks the weld over prying, so it never pries a door.
pub fn door_service_tool_ready(world: &World, tool: EntityUid, action: DoorServiceAction) -> bool {
    !matches!(action, DoorServiceAction::Weld { .. }) || tool_ready(world, tool)
}

pub fn finish_door_service(
    world: &mut World,
    target: EntityUid,
    tool: EntityUid,
    action: DoorServiceAction,
) -> Option<&'static str> {
    if !door_service_allowed(world, target, action)
        || !door_service_tool_ready(world, tool, action)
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

#[cfg(test)]
mod tests {
    use crucible_crafting::{ToolFlame, set_tool_lit};

    use super::*;

    #[test]
    fn welding_and_cutting_need_a_lit_flame_and_prying_needs_none() {
        let (mut world, _) = World::builder().build().unwrap();
        let crowbar = world.spawn();
        let welder = world.spawn();
        world.add_component(welder, ToolFlame::default()).unwrap();
        for was_welded in [false, true] {
            let weld = DoorServiceAction::Weld { was_welded };
            assert!(door_service_tool_ready(&world, crowbar, weld));
            assert!(!door_service_tool_ready(&world, welder, weld));
        }
        assert!(door_service_tool_ready(
            &world,
            welder,
            DoorServiceAction::Pry
        ));
        assert!(set_tool_lit(&mut world, welder, true));
        assert!(door_service_tool_ready(
            &world,
            welder,
            DoorServiceAction::Weld { was_welded: false }
        ));
    }
}
