use crucible_crafting::TOOL_QUALITY_KIND;
use crucible_ecs::Component;
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_proto::FieldType;

/// Panel maintenance: tool quality and action durations in ticks.
#[derive(Clone, Debug, PartialEq)]
pub struct SectorPanelService {
    pub tool: String,
    pub cut_ticks: u32,
    pub restore_ticks: u32,
    pub movement: f32,
}

impl Component for SectorPanelService {}

impl SectorPanelService {
    /// The quality of the tool used to switch the panel off and restore it.
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Restoration duration in ticks.
    pub fn restore_ticks(&self) -> u32 {
        self.restore_ticks
    }
}

fn read_service(data: &ComponentData<'_>) -> Result<SectorPanelService, FieldError> {
    let error = |field: &str, message: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    };
    let ticks = |field: &str| {
        data.int(field)?
            .and_then(|value| u32::try_from(value).ok())
            .filter(|&value| value > 0)
            .ok_or_else(|| error(field, "a positive duration in ticks is required"))
    };
    let movement = data
        .float("movementLimit")?
        .map(|value| value as f32)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or_else(|| {
            error(
                "movementLimit",
                "a movement tolerance in metres is required",
            )
        })?;
    Ok(SectorPanelService {
        tool: data
            .string("toolQuality")?
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| error("toolQuality", "a tool quality is required"))?,
        cut_ticks: ticks("cutTicks")?,
        restore_ticks: ticks("restoreTicks")?,
        movement,
    })
}

pub fn register_sector_panel_service(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(
        ComponentSpec::<SectorPanelService>::new(name)
            .field(
                "toolQuality",
                FieldType::Prototype(TOOL_QUALITY_KIND.to_owned()),
            )
            .field("cutTicks", FieldType::Int)
            .field("restoreTicks", FieldType::Int)
            .field("movementLimit", FieldType::Float)
            .from_prototype(read_service),
    );
}
