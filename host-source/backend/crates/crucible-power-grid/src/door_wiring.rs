//! Authored airlock panels backed by the shared door and power transitions.

use crucible_access::{AccessDoor, DoorAttempt, DoorIntent, check_access, set_door_locked};
use crucible_crafting::{TOOL_QUALITY_KIND, ToolQualities};
use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_ecs::{
    Component, ComponentAdd, ComponentRemove, EntityUid, System, SystemInit, Tick, World,
};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext,
};
use crucible_loop::{CurrentRoundPhase, RoundRestartCleanup, SimRng, SimTime};
use crucible_players::{NetUserId, Players};
use crucible_proto::{FieldDef, FieldType, KindDef, PrototypeSet};
use std::collections::{BTreeMap, BTreeSet};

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
    Wire {
        index: usize,
        kind: WireActionKind,
        was_cut: bool,
        generation: u64,
        door_generation: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireActionKind {
    Cut,
    Mend,
    Pulse,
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
    let schema = world
        .resource::<DoorWiringSchema>()
        .ok_or("Door wiring module is unavailable")?;
    let set = &world
        .resource::<Prototypes>()
        .ok_or("Door prototypes are unavailable")?
        .set;
    if wire_layout(set, schema.layout, &panel.layout).is_none() {
        return Err(format!("{prototype} has an invalid wire layout"));
    }
    world
        .add_component(door, panel)
        .map_err(|error| error.to_string())
}

pub fn replace_wiring_panel(
    world: &mut World,
    door: EntityUid,
    prototype: &str,
) -> Result<(), String> {
    let old = world.get::<DoorWirePanel>(door).cloned();
    if old.is_some() {
        world.remove_component::<DoorWirePanel>(door);
    }
    match attach_wiring_panel(world, door, prototype) {
        Ok(()) => Ok(()),
        Err(error) => {
            if let Some(old) = old {
                let _ = world.add_component(door, old);
            }
            Err(error)
        }
    }
}

pub fn has_wiring_panel(world: &World, door: EntityUid) -> bool {
    world.has::<DoorWirePanel>(door)
}

/// Validate a panel created from a map instance as well as one attached in code.
pub fn validate_wiring_panel(world: &World, door: EntityUid) -> Result<(), String> {
    let panel = world
        .get::<DoorWirePanel>(door)
        .ok_or("airlock has no wire panel")?;
    let schema = world
        .resource::<DoorWiringSchema>()
        .ok_or("Door wiring module is unavailable")?;
    if !world.has::<AccessDoor>(door) || !world.has::<crucible_access::PoweredDoor>(door) {
        return Err("wire panel needs an access-controlled powered door".into());
    }
    let set = &world
        .resource::<Prototypes>()
        .ok_or("Door prototypes are unavailable")?
        .set;
    let layout =
        wire_layout(set, schema.layout, &panel.layout).ok_or("invalid airlock wire layout")?;
    if panel.wires.len() != layout.len() || panel.generation == 0 {
        return Err("wire panel instance did not initialize its layout".into());
    }
    Ok(())
}

#[derive(Clone)]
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
    wires: Vec<WireState>,
    power_pulse_until: Option<Tick>,
    shock_pulse_until: Option<Tick>,
    generation: u64,
}
impl Component for DoorWirePanel {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireState {
    pub key: String,
    pub effect: WireEffect,
    pub colour: &'static str,
    pub pattern: &'static str,
    pub cut: bool,
}

pub fn wire_panel_state(world: &World, door: EntityUid) -> Option<(bool, Vec<WireState>)> {
    let panel = world.get::<DoorWirePanel>(door)?;
    Some((panel.open, panel.wires.clone()))
}

#[derive(Default)]
struct WireKnowledge(BTreeSet<(NetUserId, EntityUid, usize)>);

pub fn known_wire_effect(
    world: &World,
    actor: EntityUid,
    door: EntityUid,
    index: usize,
) -> Option<WireEffect> {
    let user = world.resource::<Players>()?.user_of(actor)?;
    world
        .resource::<WireKnowledge>()?
        .0
        .contains(&(user.clone(), door, index))
        .then(|| {
            world
                .get::<DoorWirePanel>(door)?
                .wires
                .get(index)
                .map(|wire| wire.effect)
        })?
}

pub fn wire_power_available(world: &World, door: EntityUid, grid_available: bool) -> bool {
    if !grid_available {
        return false;
    }
    let Some(panel) = world.get::<DoorWirePanel>(door) else {
        return true;
    };
    !panel
        .wires
        .iter()
        .any(|wire| wire.effect == WireEffect::Power && wire.cut)
        && panel
            .power_pulse_until
            .is_none_or(|until| world.current_tick() >= until)
}

pub fn wire_shock_active(world: &World, door: EntityUid) -> bool {
    let Some(panel) = world.get::<DoorWirePanel>(door) else {
        return false;
    };
    let charged = panel
        .wires
        .iter()
        .any(|wire| wire.effect == WireEffect::Shock && wire.cut)
        || panel
            .shock_pulse_until
            .is_some_and(|until| world.current_tick() < until);
    charged && wire_power_available(world, door, is_load_powered(world, door))
}

fn shock_live_contact(world: &mut World, door: EntityUid, actor: EntityUid) {
    let amount = world.get::<DoorWirePanel>(door).and_then(|panel| {
        (panel.wires.len() > 1 && wire_shock_active(world, door))
            .then_some(panel.contact_shock)
            .flatten()
    });
    if let Some(amount) = amount {
        let mut damage = DamageSpecifier::default();
        damage.set("Shock", amount);
        let _ = apply_damage(world, actor, damage);
    }
}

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
        wires: Vec::new(),
        power_pulse_until: None,
        shock_pulse_until: None,
        generation: 0,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireEffect {
    Power,
    Bolts,
    Shock,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WireDefinition {
    key: String,
    effect: WireEffect,
}

fn wire_layout(set: &PrototypeSet, kind: &str, id: &str) -> Option<Vec<WireDefinition>> {
    let layout = set.get(kind, id)?;
    let wires = layout.field("wires")?.as_seq()?;
    if !(1..=8).contains(&wires.len()) {
        return None;
    }
    let mut keys = BTreeSet::new();
    let mut counts = [0usize; 3];
    let mut result = Vec::with_capacity(wires.len());
    for wire in wires {
        let key = wire.get("key")?.as_str()?.trim();
        if key.is_empty() || !keys.insert(key.to_owned()) {
            return None;
        }
        let effect = match wire.get("effect")?.as_str()? {
            "power" => {
                counts[0] += 1;
                WireEffect::Power
            }
            "bolts" => {
                counts[1] += 1;
                WireEffect::Bolts
            }
            "shock" => {
                counts[2] += 1;
                WireEffect::Shock
            }
            "none" => WireEffect::None,
            _ => return None,
        };
        result.push(WireDefinition {
            key: key.to_owned(),
            effect,
        });
    }
    if counts[0] > 1 || counts[1] != 1 || counts[2] > 1 {
        return None;
    }
    Some(result)
}

fn bolt_key(set: &PrototypeSet, kind: &str, id: &str) -> Option<String> {
    wire_layout(set, kind, id)?
        .into_iter()
        .find(|wire| wire.effect == WireEffect::Bolts)
        .map(|wire| wire.key)
}

const COLOURS: [&str; 8] = [
    "red", "blue", "yellow", "green", "purple", "grey", "orange", "white",
];
const PATTERNS: [&str; 4] = ["solid", "stripes", "hatch", "dots"];

fn scramble(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn randomized_wires(
    definitions: Vec<WireDefinition>,
    seed: u64,
    round: u32,
    door: u32,
) -> Vec<WireState> {
    let mut state = seed ^ (u64::from(round) << 32) ^ u64::from(door);
    let mut colours = COLOURS;
    let mut wires: Vec<_> = definitions
        .into_iter()
        .map(|wire| WireState {
            key: wire.key,
            effect: wire.effect,
            colour: "",
            pattern: "",
            cut: false,
        })
        .collect();
    for i in (1..colours.len()).rev() {
        colours.swap(i, (scramble(&mut state) as usize) % (i + 1));
    }
    for i in (1..wires.len()).rev() {
        wires.swap(i, (scramble(&mut state) as usize) % (i + 1));
    }
    for (i, wire) in wires.iter_mut().enumerate() {
        wire.colour = colours[i];
        wire.pattern = PATTERNS[(scramble(&mut state) as usize) % PATTERNS.len()];
    }
    wires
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
            let schema = world.resource::<DoorWiringSchema>().copied();
            let definitions = schema.and_then(|schema| {
                let panel = world.get::<DoorWirePanel>(uid)?;
                let set = &world.resource::<Prototypes>()?.set;
                wire_layout(set, schema.layout, &panel.layout)
            });
            let seed = world.resource::<SimRng>().map_or(0, SimRng::seed);
            let round = world
                .resource::<CurrentRoundPhase>()
                .map_or(0, |phase| phase.round);
            let door = world.net_entity(uid).map_or(uid.index(), |net| net.raw());
            let Some(counter) = world.resource_mut::<DoorWireGeneration>() else {
                return;
            };
            let Some(next) = counter.next.checked_add(1) else {
                return;
            };
            counter.next = next;
            if let Some(panel) = world.get_mut::<DoorWirePanel>(uid) {
                panel.generation = next;
                if let Some(definitions) = definitions {
                    panel.wires = randomized_wires(definitions, seed, round, door);
                }
            }
        });
        init.subscribe::<AccessDoor, DoorAttempt, _>(|world, uid, attempt| {
            if attempt.intent() == DoorIntent::Open {
                shock_live_contact(world, uid, attempt.request().actor);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(knowledge) = world.resource_mut::<WireKnowledge>() {
                knowledge.0.clear();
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

    fn update(&mut self, world: &mut World, _: f32) {
        let now = world.current_tick();
        for uid in world.query::<DoorWirePanel>().into_snapshot() {
            let Some(panel) = world.get_mut::<DoorWirePanel>(uid) else {
                continue;
            };
            let expired_power = panel.power_pulse_until.is_some_and(|until| now >= until);
            let expired_shock = panel.shock_pulse_until.is_some_and(|until| now >= until);
            if expired_power || expired_shock {
                if expired_power {
                    panel.power_pulse_until = None;
                }
                if expired_shock {
                    panel.shock_pulse_until = None;
                }
                panel.generation = panel.generation.saturating_add(1);
                world.dirty::<DoorWirePanel>(uid);
            }
        }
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
            .resource(WireKnowledge::default())
            .system(DoorWireGenerationSystem);
    }
    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let mut errors = Vec::new();
        for layout in set.iter_kind(self.schema.layout) {
            if wire_layout(set, self.schema.layout, &layout.id).is_none() {
                errors.push(format!(
                    "{}: {}: expected 1-8 unique wires with exactly one bolts and at most one power and shock",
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
                    .is_none_or(|p| wire_layout(set, self.schema.layout, &p.layout).is_none())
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

/// Resolve an explicit wire selection through the same timed-use contract as the legacy bolt action.
pub fn selected_door_wire_action(
    world: &World,
    target: EntityUid,
    tool: EntityUid,
    index: usize,
    kind: WireActionKind,
) -> Option<(DoorWireAction, u32)> {
    if world.terminating_or_deleted(target) {
        return None;
    }
    let panel = world.get::<DoorWirePanel>(target)?;
    let wire = panel.wires.get(index)?;
    let door_generation = *world.resource::<DoorWireGeneration>()?.doors.get(&target)?;
    if !panel.open || panel.generation == 0 || !world.has::<AccessDoor>(target) {
        return None;
    }
    if (kind == WireActionKind::Cut && wire.cut)
        || (kind == WireActionKind::Mend && !wire.cut)
        || (kind == WireActionKind::Pulse && wire.cut)
    {
        return None;
    }
    let tools = world.get::<ToolQualities>(tool)?;
    let quality = if kind == WireActionKind::Pulse {
        panel.pulse_quality.as_ref()?
    } else {
        &panel.wire_quality
    };
    if !tools.provides(quality) {
        return None;
    }
    Some((
        DoorWireAction::Wire {
            index,
            kind,
            was_cut: wire.cut,
            generation: panel.generation,
            door_generation,
        },
        panel.wire_ticks,
    ))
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
    let current = match action {
        DoorWireAction::Wire { index, kind, .. } => {
            selected_door_wire_action(world, target, tool, index, kind)
        }
        _ => door_wire_action(world, target, tool),
    };
    if current.is_none_or(|(current, _)| current != action) {
        return false;
    }
    let live_contact = if matches!(
        action,
        DoorWireAction::BoltWire { .. } | DoorWireAction::Pulse { .. }
    ) && is_load_powered(world, target)
    {
        world.get::<DoorWirePanel>(target).and_then(|panel| {
            (panel.wires.len() == 1 || wire_shock_active(world, target))
                .then_some(panel.contact_shock)
                .flatten()
        })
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
            panel.generation = panel.generation.saturating_add(1);
            world.dirty::<DoorWirePanel>(target);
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
            if let Some(wire) = panel
                .wires
                .iter_mut()
                .find(|wire| wire.effect == WireEffect::Bolts)
            {
                wire.cut = !was_cut;
            }
            // If the common transition refuses, it has not raised callbacks; roll back.
            if !set_door_locked(world, target, !was_cut) {
                if let Some(panel) = world.get_mut::<DoorWirePanel>(target) {
                    panel.cut = was_cut;
                    if let Some(wire) = panel
                        .wires
                        .iter_mut()
                        .find(|wire| wire.effect == WireEffect::Bolts)
                    {
                        wire.cut = was_cut;
                    }
                }
                return false;
            }
            if let Some(panel) = world.get_mut::<DoorWirePanel>(target) {
                panel.generation = panel.generation.saturating_add(1);
            }
            world.dirty::<DoorWirePanel>(target);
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
            if let Some(panel) = world.get_mut::<DoorWirePanel>(target) {
                panel.generation = panel.generation.saturating_add(1);
            }
            world.dirty::<DoorWirePanel>(target);
            feedback(world, actor, "The bolt wire pulses.");
            true
        }
        DoorWireAction::Wire {
            index,
            kind,
            was_cut,
            generation,
            door_generation: _,
        } => {
            let Some(effect) = world
                .get::<DoorWirePanel>(target)
                .and_then(|panel| panel.wires.get(index))
                .map(|wire| wire.effect)
            else {
                return false;
            };
            let now = world.current_tick();
            let rate = world.resource::<SimTime>().map_or(30, SimTime::tick_rate);
            let Some(panel) = world.get_mut::<DoorWirePanel>(target) else {
                return false;
            };
            if !panel.open || panel.generation != generation || panel.wires[index].cut != was_cut {
                return false;
            }
            match kind {
                WireActionKind::Cut => panel.wires[index].cut = true,
                WireActionKind::Mend => panel.wires[index].cut = false,
                WireActionKind::Pulse => match effect {
                    WireEffect::Power => {
                        panel.power_pulse_until =
                            Some(Tick(now.0.saturating_add(rate.saturating_mul(10))))
                    }
                    WireEffect::Shock => {
                        panel.shock_pulse_until =
                            Some(Tick(now.0.saturating_add(rate.saturating_mul(30))))
                    }
                    _ => {}
                },
            }
            if effect == WireEffect::Bolts && kind != WireActionKind::Pulse {
                panel.cut = kind == WireActionKind::Cut;
            }
            if effect == WireEffect::Bolts {
                let locked = if kind == WireActionKind::Pulse {
                    world
                        .get::<AccessDoor>(target)
                        .is_some_and(|door| !door.is_locked())
                } else {
                    kind == WireActionKind::Cut
                };
                if !set_door_locked(world, target, locked) {
                    if let Some(panel) = world.get_mut::<DoorWirePanel>(target) {
                        panel.wires[index].cut = was_cut;
                        panel.cut = was_cut;
                    }
                    return false;
                }
            }
            if let Some(panel) = world.get_mut::<DoorWirePanel>(target) {
                panel.generation = panel.generation.saturating_add(1);
            }
            world.dirty::<DoorWirePanel>(target);
            if kind == WireActionKind::Pulse
                && let Some(user) = world
                    .resource::<Players>()
                    .and_then(|players| players.user_of(actor))
                    .cloned()
                && let Some(knowledge) = world.resource_mut::<WireKnowledge>()
            {
                knowledge.0.insert((user, target, index));
            }
            feedback(
                world,
                actor,
                match kind {
                    WireActionKind::Cut => "The wire is cut.",
                    WireActionKind::Mend => "The wire is restored.",
                    WireActionKind::Pulse => "The wire pulses.",
                },
            );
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
    if committed && matches!(action, DoorWireAction::Wire { .. }) {
        shock_live_contact(world, target, actor);
    }
    committed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airlock_wires_layout_is_deterministic_per_seed_round_and_door() {
        let definitions = vec![
            WireDefinition {
                key: "power".into(),
                effect: WireEffect::Power,
            },
            WireDefinition {
                key: "bolts".into(),
                effect: WireEffect::Bolts,
            },
            WireDefinition {
                key: "shock".into(),
                effect: WireEffect::Shock,
            },
            WireDefinition {
                key: "dummy-a".into(),
                effect: WireEffect::None,
            },
            WireDefinition {
                key: "dummy-b".into(),
                effect: WireEffect::None,
            },
        ];
        let first = randomized_wires(definitions.clone(), 6106, 1, 3425);
        assert_eq!(first, randomized_wires(definitions.clone(), 6106, 1, 3425));
        assert_ne!(first, randomized_wires(definitions.clone(), 6106, 1, 3426));
        assert_ne!(first, randomized_wires(definitions, 6106, 2, 3425));
        assert_eq!(
            first
                .iter()
                .map(|wire| wire.colour)
                .collect::<BTreeSet<_>>()
                .len(),
            5
        );
    }
}
