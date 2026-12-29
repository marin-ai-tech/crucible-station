//! The flame of a tool that works only while lit, such as the welding tool.

use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentData, FieldError};

pub const TOOL_FLAME_COMPONENT: &str = "ToolFlame";

/// Whether a tool that works only while lit is lit. Using it in hand lights it or puts it out; it
/// burns no fuel. A tool without this component needs no flame.
#[derive(Debug, Default)]
pub struct ToolFlame {
    lit: bool,
}

impl Component for ToolFlame {}

impl ToolFlame {
    pub fn lit(&self) -> bool {
        self.lit
    }

    pub(crate) fn from_prototype(data: &ComponentData<'_>) -> Result<Self, FieldError> {
        Ok(Self {
            lit: data.bool("lit")?.unwrap_or(false),
        })
    }
}

/// The tool can do its work now: it needs no flame, or its flame is lit.
pub fn tool_ready(world: &World, tool: EntityUid) -> bool {
    world.get::<ToolFlame>(tool).is_none_or(ToolFlame::lit)
}

/// The tool has a flame and it is lit.
pub fn tool_lit(world: &World, tool: EntityUid) -> bool {
    world.get::<ToolFlame>(tool).is_some_and(ToolFlame::lit)
}

/// Lights the tool's flame or puts it out. False when the tool has no flame.
pub fn set_tool_lit(world: &mut World, tool: EntityUid, lit: bool) -> bool {
    match world.get_mut::<ToolFlame>(tool) {
        Some(flame) => {
            flame.lit = lit;
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_with_a_flame_is_ready_only_while_lit() {
        let (mut world, _) = World::builder().build().unwrap();
        let plain = world.spawn();
        let welder = world.spawn();
        world.add_component(welder, ToolFlame::default()).unwrap();

        assert!(
            tool_ready(&world, plain),
            "a tool without a flame needs none"
        );
        assert!(!tool_lit(&world, plain));
        assert!(!set_tool_lit(&mut world, plain, true));
        assert!(tool_ready(&world, plain));

        assert!(!tool_ready(&world, welder), "a welder starts out");
        assert!(set_tool_lit(&mut world, welder, true));
        assert!(tool_ready(&world, welder));
        assert!(tool_lit(&world, welder));
        assert!(set_tool_lit(&mut world, welder, false));
        assert!(!tool_ready(&world, welder));
    }
}
