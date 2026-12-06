//! Breakable windows that own a seal between adjacent environment cells.

use std::f64::consts::{FRAC_PI_2, PI};

use crucible_damage::{DamageAmount, DamageChanged, DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{
    ComponentData, ComponentSpec, FieldError, Prototypes, RegisterContext, SpawnExt,
};
use crucible_map::{MapGrid, Transform, Vec2, anchor, get_tile, place};
use crucible_proto::FieldType;

use crate::{CellKey, EdgeSealPressureCommitted, set_edge_seal};

#[derive(Default)]
struct WindowFrame {
    cells: Option<[CellKey; 2]>,
}

impl Component for WindowFrame {}

pub fn register_frame(ctx: &mut RegisterContext<'_>, component: &'static str) {
    ctx.component(ComponentSpec::<WindowFrame>::new(component).from_default());
}

/// Binds a newly placed frame to the cell pair it can later reseal.
pub fn bind_frame(world: &mut World, frame: EntityUid, cells: [CellKey; 2]) -> Result<(), String> {
    let frame = world
        .get_mut::<WindowFrame>(frame)
        .ok_or("pressure-window frame has no identity component")?;
    if frame.cells.is_some() {
        return Err("pressure-window frame is already bound".into());
    }
    frame.cells = Some(cells);
    Ok(())
}

/// Returns the fixed cell pair of a live frame still at its installation point.
pub fn frame_cells(world: &World, frame: EntityUid) -> Option<[CellKey; 2]> {
    if world.terminating_or_deleted(frame) {
        return None;
    }
    let cells = world.get::<WindowFrame>(frame)?.cells?;
    let pose = world.get::<Transform>(frame)?;
    let [left, _] = cells;
    (pose.anchored()
        && pose.parent() == Some(left.grid)
        && !world.terminating_or_deleted(left.grid)
        && MapGrid::tile_indices(pose.local_position()) == left.indices)
        .then_some(cells)
}

const BREAK_DAMAGE: &str = "breakDamage";
const PRESSURE_LIMIT: &str = "pressureLimitKpa";
const PRESSURE_HOLD: &str = "pressureHoldTicks";

struct PressureWindow {
    break_damage: DamageAmount,
    pressure_limit_kpa: f64,
    pressure_hold_ticks: u32,
    edge: Option<[CellKey; 2]>,
    last_pressure: Option<PressureProgress>,
    fixture_grace_until: Option<Tick>,
}

impl Component for PressureWindow {}

struct PressureProgress {
    tick: Tick,
    next_tick: Tick,
    above_limit_since: Option<Tick>,
}

impl PressureWindow {
    fn pressure_damage(&mut self, reading: &EdgeSealPressureCommitted) -> Option<DamageAmount> {
        let tick = reading.tick();
        if self.fixture_grace_until.is_some_and(|until| tick < until) {
            self.last_pressure = None;
            return None;
        }
        let prior = self.last_pressure.as_ref();
        if self.edge != Some(reading.cells()) || prior.is_some_and(|last| last.tick >= tick) {
            return None;
        }
        let above_limit_since = (reading.difference_kpa() > self.pressure_limit_kpa).then(|| {
            prior
                .filter(|last| last.next_tick == tick)
                .and_then(|last| last.above_limit_since)
                .unwrap_or(tick)
        });
        self.last_pressure = Some(PressureProgress {
            tick,
            next_tick: reading.next_tick(),
            above_limit_since,
        });
        above_limit_since
            .filter(|since| tick.0 - since.0 >= self.pressure_hold_ticks)
            .map(|_| self.break_damage)
    }
}

/// Delay pressure damage only for an explicitly prepared diagnostic pane.
pub fn set_fixture_grace(world: &mut World, pane: EntityUid, ticks: u32) -> Result<(), String> {
    let until = world
        .current_tick()
        .0
        .checked_add(ticks)
        .map(Tick)
        .ok_or("pressure-window fixture grace exceeds tick range")?;
    let window = world
        .get_mut::<PressureWindow>(pane)
        .ok_or("missing pressure-window component")?;
    window.fixture_grace_until = Some(until);
    Ok(())
}

/// Installs one window anchored to the first tile and facing the second.
/// Both tiles must have configured environment cells on the same grid. The environment
/// owns the seal and releases it when the window is deleted or detached.
pub fn install_pressure_window(
    world: &mut World,
    prototype: &str,
    a: CellKey,
    b: CellKey,
) -> Result<EntityUid, String> {
    let window = prepare_pressure_window(world, prototype, a, b)?;
    if let Err(error) = set_edge_seal(world, window, a, b, true) {
        world.delete(window);
        return Err(error.to_string());
    }
    Ok(window)
}

pub fn prepare_pressure_window(
    world: &mut World,
    prototype: &str,
    a: CellKey,
    b: CellKey,
) -> Result<EntityUid, String> {
    if a.grid != b.grid
        || world.terminating_or_deleted(a.grid)
        || [a, b]
            .iter()
            .any(|cell| get_tile(world, cell.grid, cell.indices).is_none_or(|tile| tile.is_empty()))
    {
        return Err("expected two deck tiles on the same live grid".into());
    }
    let rotation = match (
        i64::from(b.indices.x) - i64::from(a.indices.x),
        i64::from(b.indices.y) - i64::from(a.indices.y),
    ) {
        (1, 0) => 0.0,
        (0, 1) => FRAC_PI_2,
        (-1, 0) => PI,
        (0, -1) => -FRAC_PI_2,
        _ => return Err("expected adjacent pressure window tiles".into()),
    };
    let window = world
        .spawn_prototype(prototype)
        .map_err(|error| error.to_string())?;
    let installed = (|| {
        let position = Vec2::new(a.indices.x as f32 + 0.5, a.indices.y as f32 + 0.5);
        place(world, window, Some(a.grid), position, rotation)
            .map_err(|error| error.to_string())?;
        anchor(world, window).map_err(|error| error.to_string())?;
        if !world.has::<Damageable>(window) {
            return Err(format!("missing Damageable on {prototype}"));
        }
        let pressure_window = world
            .get_mut::<PressureWindow>(window)
            .ok_or_else(|| format!("missing pressure window on {prototype}"))?;
        pressure_window.edge = Some([a.min(b), a.max(b)]);
        Ok(())
    })();
    if let Err(error) = installed {
        world.delete(window);
        return Err(error);
    }
    Ok(window)
}

struct PressureWindowSystem;

fn invalid_amount(data: &ComponentData<'_>, field: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|value| value.pos),
        message: "expected a positive whole amount in range".to_owned(),
    }
}

fn positive_amount(data: &ComponentData<'_>, field: &str) -> Result<u32, FieldError> {
    data.int(field)?
        .and_then(|value| u32::try_from(value).ok())
        .filter(|&value| value > 0)
        .ok_or_else(|| invalid_amount(data, field))
}

pub fn pressure_limit(
    world: &World,
    pane: Option<EntityUid>,
    prototype: &str,
    component_name: &str,
) -> Option<f64> {
    if let Some(entity) = pane {
        return world
            .get::<PressureWindow>(entity)
            .map(|window| window.pressure_limit_kpa);
    }
    let prototypes = world.resource::<Prototypes>()?;
    let entity = prototypes.set.get("entity", prototype)?;
    let component = entity.component(component_name)?;
    let data = ComponentData::new(component_name, &component.data);
    positive_amount(&data, PRESSURE_LIMIT).ok().map(f64::from)
}

impl System for PressureWindowSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<PressureWindow, EdgeSealPressureCommitted, _>(|world, window, reading| {
            if reading.owner() != window
                || reading.tick() != world.current_tick()
                || world.terminating_or_deleted(window)
            {
                return;
            }
            let Some(amount) = world
                .get_mut::<PressureWindow>(window)
                .and_then(|component| component.pressure_damage(reading))
            else {
                return;
            };
            let mut damage = DamageSpecifier::default();
            damage.set("Blunt", amount);
            let _ = apply_damage(world, window, damage);
        });
        init.subscribe::<PressureWindow, DamageChanged, _>(|world, entity, change| {
            if world
                .get::<PressureWindow>(entity)
                .is_some_and(|window| change.total() >= window.break_damage)
            {
                world.queue_delete(entity);
            }
        });
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, component_name: &'static str) {
    ctx.component(
        ComponentSpec::<PressureWindow>::new(component_name)
            .field(BREAK_DAMAGE, FieldType::Int)
            .field(PRESSURE_LIMIT, FieldType::Int)
            .field(PRESSURE_HOLD, FieldType::Int)
            .from_prototype(|data| {
                let break_damage = i32::try_from(positive_amount(data, BREAK_DAMAGE)?)
                    .ok()
                    .and_then(|amount| amount.checked_mul(100))
                    .map(DamageAmount::from_raw)
                    .ok_or_else(|| invalid_amount(data, BREAK_DAMAGE))?;
                Ok(PressureWindow {
                    break_damage,
                    pressure_limit_kpa: f64::from(positive_amount(data, PRESSURE_LIMIT)?),
                    pressure_hold_ticks: positive_amount(data, PRESSURE_HOLD)?,
                    edge: None,
                    last_pressure: None,
                    fixture_grace_until: None,
                })
            }),
    )
    .system(PressureWindowSystem);
}
