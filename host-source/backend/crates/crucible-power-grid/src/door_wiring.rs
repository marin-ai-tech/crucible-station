//! Authored airlock panels backed by the shared door and power transitions.

use crucible_access::{AccessDoor, check_access, set_door_locked};
use crucible_crafting::{TOOL_QUALITY_KIND, ToolQualities};
use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_ecs::{
    Component, ComponentAdd, ComponentRemove, EntityUid, System, SystemInit, Tick, World,
};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext,
};
use crucible_proto::{FieldDef, FieldType, KindDef, PrototypeSet};
use std::collections::BTreeMap;

use crate::is_load_powered;

#[derive(Clone, Copy)]
struct DoorWiringSchema {
    layout: &'static str,
    panel: &'static str,
    powered_door: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorWireAction {
    Panel {
        was_open: bool,
        generation: u64,
        door_generation: u64,
    },
    BoltWire {
        was_cut: bool,
        generation: u64,
        door_generation: u64,
    },
    Pulse {
        was_locked: bool,
        generation: u64,
        door_generation: u64,
        panel_revision: Tick,
        door_revision: Tick,
    },
}

pub fn attach_wiring_panel(
    world: &mut World,
    door: EntityUid,
    prototype: &str,
) -> Result<(), String> {
    let panel_name = world
        .resource::<DoorWiringSchema>()
        .ok_or("Door wiring module is unavailable")?
        .panel;
    let data = world
        .resource::<Prototypes>()
        .and_then(|prototypes| prototypes.set.get("entity", prototype))
        .and_then(|prototype| prototype.component(panel_name))
        .ok_or_else(|| format!("{prototype} is missing its panel configuration"))?;
    let panel = read_panel(&ComponentData::new(panel_name, &data.data))
        .map_err(|error| error.to_string())?;
    world
        .add_component(door, panel)
        .map_err(|error| error.to_string())
}

pub fn has_wiring_panel(world: &World, door: EntityUid) -> bool {
    world.has::<DoorWirePanel>(door)
}

struct DoorWirePanel {
    layout: String,
    panel_quality: String,
    wire_quality: String,
    pulse_quality: Option<String>,
    panel_ticks: u32,
    wire_ticks: u32,
    contact_shock: Option<DamageAmount>,
    requires_access: bool,
    open: bool,
    cut: bool,
    generation: u64,
}
impl Component for DoorWirePanel {}

fn read_panel(data: &ComponentData<'_>) -> Result<DoorWirePanel, FieldError> {
    let bad = |field: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: "Expected a valid layout, quality or positive duration".into(),
    };
    let text = |field: &str| {
        data.string(field)?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| bad(field))
    };
    let ticks = |field: &str| {
        data.int(field)?
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
            .ok_or_else(|| bad(field))
    };
    let panel_quality = text("panelToolQuality")?;
    let wire_quality = text("wireToolQuality")?;
    let pulse_quality = data.string("pulseToolQuality")?;
    if pulse_quality.as_ref().is_some_and(|quality| {
        quality.trim().is_empty() || quality == &panel_quality || quality == &wire_quality
    }) {
        return Err(bad("pulseToolQuality"));
    }
    let contact_shock = data
        .int("wireContactShockRaw")?
        .map(|raw| {
            i32::try_from(raw)
                .ok()
                .filter(|&value| value > 0)
                .map(DamageAmount::from_raw)
                .ok_or_else(|| bad("wireContactShockRaw"))
        })
        .transpose()?;
    Ok(DoorWirePanel {
        layout: text("wireLayout")?,
        panel_quality,
        wire_quality,
        pulse_quality,
        panel_ticks: ticks("panelTicks")?,
        wire_ticks: ticks("wireTicks")?,
        contact_shock,
        requires_access: data.bool("requiresAccess")?.unwrap_or(true),
        open: false,
        cut: false,
        generation: 0,
    })
}

fn bolt_key(set: &PrototypeSet, kind: &str, id: &str) -> Option<String> {
    let layout = set.get(kind, id)?;
    let wires = layout.field("wires")?.as_seq()?;
    // This deliberately supports one wire until selection and other effects exist.
    if wires.len() != 1 {
        return None;
    }
    let wire = &wires[0];
    let key = wire.get("key")?.as_str()?.trim();
    if key.is_empty() || wire.get("effect")?.as_str()? != "bolts" {
        return None;
    }
    Some(key.to_owned())
}

#[derive(Default)]
struct DoorWireGeneration {
    next: u64,
    doors: BTreeMap<EntityUid, u64>,
}
struct DoorWireGenerationSystem;
impl System for DoorWireGenerationSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<DoorWirePanel, ComponentAdd, _>(|world, uid, _| {
            let Some(counter) = world.resource_mut::<DoorWireGeneration>() else {
                return;
            };
            let Some(next) = counter.next.checked_add(1) else {
                return;
            };
            counter.next = next;
            if let Some(panel) = world.get_mut::<DoorWirePanel>(uid) {
                panel.generation = next;
            }
        });
        init.subscribe::<AccessDoor, ComponentAdd, _>(|world, uid, _| {
            let Some(counter) = world.resource_mut::<DoorWireGeneration>() else {
                return;
            };
            if let Some(next) = counter.next.checked_add(1) {
                counter.next = next;
                counter.doors.insert(uid, next);
            } else {
                counter.doors.remove(&uid);
            }
        });
        init.subscribe::<AccessDoor, ComponentRemove, _>(|world, uid, _| {
            if let Some(counter) = world.resource_mut::<DoorWireGeneration>() {
                counter.doors.remove(&uid);
            }
        });
    }
}

pub struct DoorWiringModule {
    id: &'static str,
    schema: DoorWiringSchema,
}

impl DoorWiringModule {
    pub fn new(
        id: &'static str,
        layout: &'static str,
        panel: &'static str,
        powered_door: &'static str,
    ) -> Self {
        Self {
            id,
            schema: DoorWiringSchema {
                layout,
                panel,
                powered_door,
            },
        }
    }
}

impl CoreModule for DoorWiringModule {
    fn id(&self) -> &'static str {
        self.id
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["access", "crafting", "damage", "power-grid"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.prototype_kind(KindDef::plain(
            self.schema.layout,
            vec![FieldDef::new(
                "wires",
                FieldType::List(Box::new(FieldType::Struct(vec![
                    FieldDef::new("key", FieldType::String),
                    FieldDef::new("effect", FieldType::String),
                ]))),
            )],
        ));
        ctx.component(
            ComponentSpec::<DoorWirePanel>::new(self.schema.panel)
                .field(
                    "wireLayout",
                    FieldType::Prototype(self.schema.layout.into()),
                )
                .field(
                    "panelToolQuality",
                    FieldType::Prototype(TOOL_QUALITY_KIND.into()),
                )
                .field(
                    "wireToolQuality",
                    FieldType::Prototype(TOOL_QUALITY_KIND.into()),
                )
                .field(
                    "pulseToolQuality",
                    FieldType::Prototype(TOOL_QUALITY_KIND.into()),
                )
                .field("panelTicks", FieldType::Int)
                .field("wireTicks", FieldType::Int)
                .field("wireContactShockRaw", FieldType::Int)
                .field("requiresAccess", FieldType::Bool)
                .from_prototype(read_panel),
        );
        ctx.resource(self.schema)
            .resource(DoorWireGeneration::default())
            .system(DoorWireGenerationSystem);
    }
    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let mut errors = Vec::new();
        for layout in set.iter_kind(self.schema.layout) {
            if bolt_key(set, self.schema.layout, &layout.id).is_none() {
                errors.push(format!(
                    "{}: {}: expected exactly one nonempty bolt wire",
                    layout.file, layout.id
                ));
            }
        }
        for entity in set.iter_kind("entity").filter(|p| !p.is_abstract) {
            let Some(component) = entity.component(self.schema.panel) else {
                continue;
            };
            let panel = read_panel(&ComponentData::new(self.schema.panel, &component.data));
            if entity.component("AccessDoor").is_none()
                || entity.component(self.schema.powered_door).is_none()
                || panel
                    .as_ref()
                    .ok()
                    .is_none_or(|p| bolt_key(set, self.schema.layout, &p.layout).is_none())
            {
                errors.push(format!(
                    "{}: {}: invalid airlock wire panel or layout",
                    entity.file, entity.id
                ));
            }
        }
        errors
    }
}

pub fn door_wire_action(
    world: &World,
    target: EntityUid,
    tool: EntityUid,
) -> Option<(DoorWireAction, u32)> {
    if world.terminating_or_deleted(target) {
        return None;
    }
    let panel = world.get::<DoorWirePanel>(target)?;
    let door = world.get::<AccessDoor>(target)?;
    let door_generation = *world.resource::<DoorWireGeneration>()?.doors.get(&target)?;
    if panel.generation == 0 {
        return None;
    }
    let tools = world.get::<ToolQualities>(tool)?;
    let set = &world.resource::<Prototypes>()?.set;
    let kind = world.resource::<DoorWiringSchema>()?.layout;
    bolt_key(set, kind, &panel.layout)?;
    if tools.provides(&panel.panel_quality) {
        Some((
            DoorWireAction::Panel {
                was_open: panel.open,
                generation: panel.generation,
                door_generation,
            },
            panel.panel_ticks,
        ))
    } else if panel.open && tools.provides(&panel.wire_quality) && door.is_locked() == panel.cut {
        Some((
            DoorWireAction::BoltWire {
                was_cut: panel.cut,
                generation: panel.generation,
                door_generation,
            },
            panel.wire_ticks,
        ))
    } else if panel.open
        && !panel.cut
        && panel
            .pulse_quality
            .as_ref()
            .is_some_and(|quality| tools.provides(quality))
    {
        let door_revision = world.component_last_modified::<AccessDoor>(target)?;
        let panel_revision = world.component_last_modified::<DoorWirePanel>(target)?;
        if door_revision >= world.current_tick() || panel_revision >= world.current_tick() {
            return None;
        }
        Some((
            DoorWireAction::Pulse {
                was_locked: door.is_locked(),
                generation: panel.generation,
                door_generation,
                panel_revision,
                door_revision,
            },
            panel.wire_ticks,
        ))
    } else {
        None
    }
}

pub fn reserves_wire_tool(world: &World, target: EntityUid, held: Option<EntityUid>) -> bool {
    let Some(panel) = world.get::<DoorWirePanel>(target) else {
        return false;
    };
    held.and_then(|tool| world.get::<ToolQualities>(tool))
        .is_some_and(|tools| {
            tools.provides(&panel.panel_quality)
                || tools.provides(&panel.wire_quality)
                || panel
                    .pulse_quality
                    .as_ref()
                    .is_some_and(|quality| tools.provides(quality))
        })
}

pub fn door_wire_access(world: &mut World, actor: EntityUid, target: EntityUid) -> bool {
    let requires_access = world
        .get::<DoorWirePanel>(target)
        .map(|panel| panel.requires_access);
    requires_access.is_some_and(|required| !required || check_access(world, actor, target))
}

pub fn finish_door_wire_action(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    tool: EntityUid,
    action: DoorWireAction,
    feedback: impl Fn(&mut World, EntityUid, &'static str),
) -> bool {
    if door_wire_action(world, target, tool).is_none_or(|(current, _)| current != action) {
        return false;
    }
    let live_contact = if matches!(
        action,
        DoorWireAction::BoltWire { .. } | DoorWireAction::Pulse { .. }
    ) && is_load_powered(world, target)
    {
        world
            .get::<DoorWirePanel>(target)
            .and_then(|panel| panel.contact_shock)
    } else {
        None
    };
    let committed = match action {
        DoorWireAction::Panel {
            was_open,
            generation,
            door_generation: _,
        } => {
            let Some(panel) = world.get_mut::<DoorWirePanel>(target) else {
                return false;
            };
            if panel.open != was_open || panel.generation != generation {
                return false;
            }
            panel.open = !was_open;
            feedback(
                world,
                actor,
                if was_open {
                    "The airlock panel is closed."
                } else {
                    "The airlock panel is open."
                },
            );
            true
        }
        DoorWireAction::BoltWire {
            was_cut,
            generation,
            door_generation: _,
        } => {
            let Some(panel) = world.get_mut::<DoorWirePanel>(target) else {
                return false;
            };
            if !panel.open || panel.cut != was_cut || panel.generation != generation {
                return false;
            }
            panel.cut = !was_cut;
            // If the common transition refuses, it has not raised callbacks; roll back.
            if !set_door_locked(world, target, !was_cut) {
                if let Some(panel) = world.get_mut::<DoorWirePanel>(target) {
                    panel.cut = was_cut;
                }
                return false;
            }
            feedback(
                world,
                actor,
                if was_cut {
                    "The bolt wire is restored."
                } else {
                    "The bolt wire is cut."
                },
            );
            true
        }
        DoorWireAction::Pulse {
            was_locked,
            generation,
            door_generation: _,
            panel_revision,
            door_revision,
        } => {
            let Some(panel) = world.get::<DoorWirePanel>(target) else {
                return false;
            };
            if !panel.open
                || panel.cut
                || panel.generation != generation
                || world.component_last_modified::<DoorWirePanel>(target) != Some(panel_revision)
                || world.component_last_modified::<AccessDoor>(target) != Some(door_revision)
                || world
                    .get::<AccessDoor>(target)
                    .is_none_or(|door| door.is_locked() != was_locked)
            {
                return false;
            }
            if !set_door_locked(world, target, !was_locked) {
                return false;
            }
            feedback(world, actor, "The bolt wire pulses.");
            true
        }
    };
    if committed && let Some(amount) = live_contact {
        let mut damage = DamageSpecifier::default();
        damage.set("Shock", amount);
        if matches!(
            apply_damage(world, actor, damage),
            Ok(DamageOutcome::Changed(_))
        ) {
            feedback(world, actor, "The live bolt wire shocks you.");
        }
    }
    committed
}
