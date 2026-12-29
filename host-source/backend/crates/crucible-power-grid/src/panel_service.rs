//! Blueprint and relay transitions for a serviceable power panel.

use crucible_crafting::{TOOL_QUALITY_KIND, ToolQualities};
use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_map::Transform;
use crucible_proto::FieldType;

use crate::{PowerRelay, VoltageStep};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridPanelAction {
    Cover { was_open: bool },
    Breaker { was_closed: bool },
    Repair,
}

pub struct GridServicePanel {
    open: bool,
    tool_quality: String,
    repair_quality: String,
    panel_ticks: u32,
    breaker_ticks: u32,
    repair_ticks: u32,
}

impl Component for GridServicePanel {}

impl GridServicePanel {
    /// The service cover is open.
    pub fn open(&self) -> bool {
        self.open
    }

    /// The tool quality that opens and closes the cover.
    pub fn tool_quality(&self) -> &str {
        &self.tool_quality
    }

    /// The tool quality of the relay repair.
    pub fn repair_quality(&self) -> &str {
        &self.repair_quality
    }
}

/// An installed APC: a medium-to-low relay anchored directly on its grid.
pub fn is_installed_apc(world: &World, target: EntityUid) -> bool {
    installed_apc(world, target).is_some()
}

/// The authored breaker event accepts only a panel with usable service actions.
pub fn supports_breaker_service(world: &World, target: EntityUid) -> bool {
    world.get::<GridServicePanel>(target).is_some_and(|panel| {
        !panel.tool_quality.trim().is_empty()
            && !panel.repair_quality.trim().is_empty()
            && panel.panel_ticks > 0
            && panel.breaker_ticks > 0
            && panel.repair_ticks > 0
    }) && installed_apc(world, target).is_some()
}

fn installed_apc(world: &World, target: EntityUid) -> Option<&PowerRelay> {
    let relay = world.get::<PowerRelay>(target)?;
    (relay.step == VoltageStep::MediumToLow
        && !world.terminating_or_deleted(target)
        && world.get::<Transform>(target).is_some_and(|transform| {
            transform.anchored()
                && transform.grid_uid() == transform.parent()
                && transform.grid_uid().is_some()
        }))
    .then_some(relay)
}

pub fn grid_panel_action(
    world: &World,
    target: EntityUid,
    held: Option<EntityUid>,
) -> Option<(GridPanelAction, u32)> {
    let panel = world.get::<GridServicePanel>(target)?;
    let relay = installed_apc(world, target)?;
    if let Some(item) = held {
        let tool = world.get::<ToolQualities>(item)?;
        if tool.provides(&panel.tool_quality) {
            return Some((
                GridPanelAction::Cover {
                    was_open: panel.open,
                },
                panel.panel_ticks,
            ));
        }
        return (panel.open
            && !relay.closed
            && !relay.intact
            && tool.provides(&panel.repair_quality))
        .then_some((GridPanelAction::Repair, panel.repair_ticks));
    }
    panel.open.then_some((
        GridPanelAction::Breaker {
            was_closed: relay.closed,
        },
        panel.breaker_ticks,
    ))
}

/// Applies a service action only after the caller validates its tool and session lease.
pub fn complete_grid_panel_action(
    world: &mut World,
    target: EntityUid,
    action: GridPanelAction,
) -> Option<&'static str> {
    installed_apc(world, target)?;
    let message = match action {
        GridPanelAction::Cover { was_open } => {
            let panel = world.get_mut::<GridServicePanel>(target)?;
            panel.open = !was_open;
            if was_open {
                "The power panel is closed."
            } else {
                "The power panel is open."
            }
        }
        GridPanelAction::Breaker { was_closed } => {
            let relay = world.get_mut::<PowerRelay>(target)?;
            relay.closed = !was_closed;
            if was_closed {
                "The power breaker is off."
            } else {
                "The power breaker is on."
            }
        }
        GridPanelAction::Repair => {
            let relay = world.get_mut::<PowerRelay>(target)?;
            relay.intact = true;
            "The power relay is repaired. The breaker is off."
        }
    };
    Some(message)
}

fn read_panel(data: &ComponentData<'_>) -> Result<GridServicePanel, FieldError> {
    let error = |field: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: "Expected a configured tool quality and positive service duration".to_owned(),
    };
    let ticks = |field: &str| {
        data.int(field)?
            .and_then(|value| u32::try_from(value).ok())
            .filter(|&value| value > 0)
            .ok_or_else(|| error(field))
    };
    let quality = |field: &str| {
        data.string(field)?
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| error(field))
    };
    Ok(GridServicePanel {
        open: false,
        tool_quality: quality("toolQuality")?,
        repair_quality: quality("repairToolQuality")?,
        panel_ticks: ticks("panelTicks")?,
        breaker_ticks: ticks("breakerTicks")?,
        repair_ticks: ticks("repairTicks")?,
    })
}

pub fn register_grid_service_panel(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(
        ComponentSpec::<GridServicePanel>::new(name)
            .field(
                "toolQuality",
                FieldType::Prototype(TOOL_QUALITY_KIND.to_owned()),
            )
            .field(
                "repairToolQuality",
                FieldType::Prototype(TOOL_QUALITY_KIND.to_owned()),
            )
            .field("panelTicks", FieldType::Int)
            .field("breakerTicks", FieldType::Int)
            .field("repairTicks", FieldType::Int)
            .from_prototype(read_panel),
    );
}
