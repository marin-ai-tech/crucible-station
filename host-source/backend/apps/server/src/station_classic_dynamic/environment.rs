use std::collections::BTreeSet;

use crucible_access::{AccessDoor, DoorStateChanged};
use crucible_ecs::{Component, ComponentRegistry, EntityUid, System, SystemInit, World};
use crucible_environment::{
    CellKey, CellSeed, Direction, EnvironmentError, EnvironmentExposure, ExposureChanged,
    GasMixture, RangeState, configure, exposure_alert, last_balance, sample, sample_entity,
    set_boundary, set_cell, set_edge,
};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_loop::SimTime;
use crucible_map::{LoadedMap, MapGrid, Transform, Vector2i, get_tile};
use crucible_proto::FieldType;
use crucible_replication::{
    FieldSelection, NeutralValue, ReplicatedComponents, ReplicationError, StateContext,
};

pub(crate) const PROFILE: &str = "StationEnvironmentProfile";
const SURVIVAL_PROFILE: &str = "StationSurvivalProbeProfile";
pub(crate) const AMBIENT: f64 = 293.15;
const HOT: f64 = 450.0;
const COLD: f64 = 240.0;
const VOLUME: f64 = 2500.0;
pub(crate) const OXYGEN: f64 = 21.824_879;
pub(crate) const NITROGEN: f64 = 82.103_12;
pub(crate) const VENT_PERMEABILITY: f64 = 0.25;
pub(crate) const INTERIOR_PERMEABILITY: f64 = 0.4;
#[derive(Clone, Copy)]
struct Chamber {
    min: Vector2i,
    max: Vector2i,
    sample: Vector2i,
}

#[derive(Clone, Copy)]
struct Layout {
    left: Chamber,
    right: Chamber,
    passage: Vector2i,
    neighbors: [Vector2i; 2],
    vent_door: Vector2i,
    vent_cell: Vector2i,
    vent_side: Direction,
}

const DIAGNOSTIC: Layout = Layout {
    left: Chamber {
        min: Vector2i::new(1, 1),
        max: Vector2i::new(3, 3),
        sample: Vector2i::new(2, 1),
    },
    right: Chamber {
        min: Vector2i::new(5, 1),
        max: Vector2i::new(7, 3),
        sample: Vector2i::new(6, 2),
    },
    passage: Vector2i::new(4, 2),
    neighbors: [Vector2i::new(3, 2), Vector2i::new(5, 2)],
    vent_door: Vector2i::new(2, 0),
    vent_cell: Vector2i::new(2, 1),
    vent_side: Direction::South,
};

const PLAYTEST: Layout = Layout {
    left: Chamber {
        min: Vector2i::new(1, 1),
        max: Vector2i::new(6, 6),
        sample: Vector2i::new(3, 4),
    },
    right: Chamber {
        min: Vector2i::new(8, 4),
        max: Vector2i::new(13, 4),
        sample: Vector2i::new(13, 4),
    },
    passage: Vector2i::new(7, 4),
    neighbors: [Vector2i::new(6, 4), Vector2i::new(8, 4)],
    vent_door: Vector2i::new(13, 5),
    vent_cell: Vector2i::new(13, 4),
    vent_side: Direction::North,
};

const CLASSIC: Layout = Layout {
    left: Chamber {
        min: Vector2i::new(1, 10),
        max: Vector2i::new(4, 14),
        sample: Vector2i::new(2, 11),
    },
    right: Chamber {
        min: Vector2i::new(1, 6),
        max: Vector2i::new(14, 8),
        sample: Vector2i::new(2, 8),
    },
    passage: Vector2i::new(2, 9),
    neighbors: [Vector2i::new(2, 10), Vector2i::new(2, 8)],
    vent_door: Vector2i::new(0, 11),
    vent_cell: Vector2i::new(1, 11),
    vent_side: Direction::West,
};

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Breach,
    Thermal,
    Survival,
}

impl Mode {
    pub(crate) fn from_env() -> Option<Self> {
        match std::env::var("CRUCIBLE_STATION_ENVIRONMENT_FIXTURE").as_deref() {
            Ok("1") => Some(Self::Breach),
            Ok("thermal") => Some(Self::Thermal),
            Ok("survival") => Some(Self::Survival),
            _ => None,
        }
    }
}

struct EnvironmentFixture {
    grid: EntityUid,
    layout: Layout,
    gates: [EntityUid; 2],
    breach_active: bool,
    profile: &'static str,
}

#[derive(Clone, Copy)]
struct StationEnvironmentGate {
    exterior: bool,
}

impl Component for StationEnvironmentGate {}

struct ClassicInteriorGate {
    grid: EntityUid,
    cell: Vector2i,
    neighbors: [Vector2i; 2],
}

impl Component for ClassicInteriorGate {}

struct AuditEnvironment;

impl System for AuditEnvironment {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<StationEnvironmentGate, DoorStateChanged, _>(|world, door, change| {
            if let Err(error) = set_gate(world, door, change.open) {
                tracing::error!(target: "ext_station", ?door, %error, "failed to change the environment boundary");
            }
        });
        init.subscribe::<ClassicInteriorGate, DoorStateChanged, _>(|world, door, change| {
            if let Err(error) = set_classic_gate(world, door, change.open) {
                tracing::error!(target: "ext_station", ?door, %error, "failed to change the department boundary");
            }
        });
        init.subscribe::<EnvironmentExposure, ExposureChanged, _>(|world, actor, change| {
            let _ = exposure_alert::notify(world, actor, change, SURVIVAL_PROFILE);
            if world.resource::<EnvironmentFixture>().is_none() {
                return;
            }
            let exposure = sample_entity(world, actor);
            tracing::info!(target: "ext_station", actor = ?world.net_entity(actor),
                tick = world.current_tick().0, ?change.previous, ?change.current, ?change.cell,
                post_pressure_kpa = exposure.pressure_kpa, post_temperature_kelvin = ?exposure.temperature_kelvin,
                post_oxygen_partial_kpa = exposure.partial_pressure_kpa("Oxygen"), "Station environment exposure");
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(fixture) = world.resource::<EnvironmentFixture>() else {
            return;
        };
        let tick = world.current_tick().0;
        if !world.exists(fixture.grid) || !tick.is_multiple_of(tick_rate(world)) {
            return;
        }
        let left = sample(
            world,
            CellKey::new(fixture.grid, fixture.layout.left.sample),
        );
        let right = sample(
            world,
            CellKey::new(fixture.grid, fixture.layout.right.sample),
        );
        let balance = last_balance(world);
        tracing::debug!(target: "ext_station", tick, left_kpa = left.pressure_kpa,
            left_kelvin = ?left.temperature_kelvin, left_oxygen_mol = left.contents.amount("Oxygen"),
            right_kpa = right.pressure_kpa, right_kelvin = ?right.temperature_kelvin,
            right_oxygen_mol = right.contents.amount("Oxygen"), ?balance, "Station environment chambers");
    }
}

pub(crate) fn tick_rate(world: &World) -> u32 {
    world.resource::<SimTime>().map_or(30, SimTime::tick_rate)
}

pub(crate) fn cell_seed(temperature: f64) -> Result<CellSeed, EnvironmentError> {
    let ratio = AMBIENT / temperature;
    let gases =
        GasMixture::try_from_moles([("Oxygen", OXYGEN * ratio), ("Nitrogen", NITROGEN * ratio)])?;
    Ok(CellSeed::new(VOLUME, temperature, gases))
}

fn seed_chamber(
    world: &mut World,
    grid: EntityUid,
    chamber: Chamber,
    temperature: f64,
) -> Result<(), EnvironmentError> {
    let seed = cell_seed(temperature)?;
    for x in chamber.min.x..=chamber.max.x {
        for y in chamber.min.y..=chamber.max.y {
            let cell = CellKey::new(grid, Vector2i::new(x, y));
            set_cell(world, cell, seed.clone())?;
            if y > chamber.min.y {
                set_edge(
                    world,
                    cell,
                    CellKey::new(grid, Vector2i::new(x, y - 1)),
                    INTERIOR_PERMEABILITY,
                )?;
            }
            if x > chamber.min.x {
                set_edge(
                    world,
                    cell,
                    CellKey::new(grid, Vector2i::new(x - 1, y)),
                    INTERIOR_PERMEABILITY,
                )?;
            }
        }
    }
    Ok(())
}

fn set_gate(world: &mut World, door: EntityUid, open: bool) -> Result<(), String> {
    let fixture = world
        .resource::<EnvironmentFixture>()
        .ok_or("environment boundaries are not prepared yet")?;
    let grid = fixture.grid;
    let layout = fixture.layout;
    let exterior = world
        .get::<StationEnvironmentGate>(door)
        .ok_or("no boundary on the airlock")?
        .exterior;
    if fixture.gates[usize::from(exterior)] != door {
        return Ok(());
    }
    if exterior {
        set_boundary(
            world,
            CellKey::new(grid, layout.vent_cell),
            layout.vent_side,
            if open { VENT_PERMEABILITY } else { 0.0 },
        )
        .map_err(|error| error.to_string())?;
        if !open {
            world
                .resource_mut::<EnvironmentFixture>()
                .expect("environment boundaries were checked above")
                .breach_active = false;
        }
    } else {
        let center = CellKey::new(grid, layout.passage);
        let permeability = if open { INTERIOR_PERMEABILITY } else { 0.0 };
        for neighbor in layout.neighbors {
            set_edge(world, center, CellKey::new(grid, neighbor), permeability)
                .map_err(|error| error.to_string())?;
        }
    }
    tracing::info!(target: "ext_station", door = ?world.net_entity(door),
        tick = world.current_tick().0, exterior, open, "Station environment boundary");
    Ok(())
}

pub(crate) fn install(world: &mut World, loaded: &LoadedMap, mode: Mode) -> Result<(), String> {
    let (right_temperature, profile) = match mode {
        Mode::Breach => (AMBIENT, PROFILE),
        Mode::Thermal => (HOT, PROFILE),
        Mode::Survival => (COLD, SURVIVAL_PROFILE),
    };
    install_layout(world, loaded, DIAGNOSTIC, right_temperature, profile)
}

pub(crate) fn install_playtest(world: &mut World, loaded: &LoadedMap) -> Result<(), String> {
    install_layout(world, loaded, PLAYTEST, AMBIENT, PROFILE)
}

pub(crate) fn install_classic(world: &mut World, loaded: &LoadedMap) -> Result<(), String> {
    install_layout(world, loaded, CLASSIC, AMBIENT, PROFILE)?;
    let grid = loaded.grids[0];
    let seed = cell_seed(AMBIENT).map_err(|error| error.to_string())?;
    let mut walls = BTreeSet::new();
    for (_, entity) in loaded.entities.iter() {
        if world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some("WallSolid")
            && let Some(transform) = world.get::<Transform>(entity)
            && transform.parent() == Some(grid)
        {
            let at = MapGrid::tile_indices(transform.local_position());
            walls.insert((at.x, at.y));
        }
    }
    let gates = [(7, 9), (12, 9), (11, 4)];
    let mut cells = BTreeSet::new();
    for x in 0..16 {
        for y in 0..16 {
            let at = Vector2i::new(x, y);
            if walls.contains(&(x, y)) || at == CLASSIC.vent_door {
                continue;
            }
            if get_tile(world, grid, at).is_none_or(|tile| tile.is_empty()) {
                continue;
            }
            cells.insert((x, y));
            let in_engineering = (1..=4).contains(&x) && (10..=14).contains(&y);
            let in_corridor = (1..=14).contains(&x) && (6..=8).contains(&y);
            if in_engineering || in_corridor || at == CLASSIC.passage {
                continue;
            }
            set_cell(world, CellKey::new(grid, at), seed.clone())
                .map_err(|error| error.to_string())?;
        }
    }
    for &(x, y) in &cells {
        if gates.contains(&(x, y)) || (x, y) == (2, 9) {
            continue;
        }
        for neighbor in [(x + 1, y), (x, y + 1)] {
            if cells.contains(&neighbor) && !gates.contains(&neighbor) && neighbor != (2, 9) {
                set_edge(
                    world,
                    CellKey::new(grid, Vector2i::new(x, y)),
                    CellKey::new(grid, Vector2i::new(neighbor.0, neighbor.1)),
                    INTERIOR_PERMEABILITY,
                )
                .map_err(|error| error.to_string())?;
            }
        }
    }
    for (_, entity) in loaded.entities.iter() {
        if let Some(transform) = world.get::<Transform>(entity)
            && world.has::<AccessDoor>(entity)
            && transform.parent() == Some(grid)
        {
            let at = MapGrid::tile_indices(transform.local_position());
            if gates.contains(&(at.x, at.y)) {
                let open = world
                    .get::<AccessDoor>(entity)
                    .expect("the airlock was checked")
                    .is_open();
                world
                    .add_component(
                        entity,
                        ClassicInteriorGate {
                            grid,
                            cell: at,
                            neighbors: [
                                Vector2i::new(at.x, at.y - 1),
                                Vector2i::new(at.x, at.y + 1),
                            ],
                        },
                    )
                    .map_err(|error| error.to_string())?;
                set_classic_gate(world, entity, open)?;
            }
        }
    }
    Ok(())
}

fn set_classic_gate(world: &mut World, door: EntityUid, open: bool) -> Result<(), String> {
    let gate = world
        .get::<ClassicInteriorGate>(door)
        .ok_or("no department boundary")?;
    let (grid, cell, neighbors) = (gate.grid, gate.cell, gate.neighbors);
    for neighbor in neighbors {
        set_edge(
            world,
            CellKey::new(grid, cell),
            CellKey::new(grid, neighbor),
            if open { INTERIOR_PERMEABILITY } else { 0.0 },
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn classic_breach_target(world: &World) -> Result<EntityUid, &'static str> {
    if !crucible_rounds::active_preset(world)
        .is_some_and(super::dynamic_station::supports_classic_breach)
    {
        return Err("a leak is available only in StationClassic");
    }
    let fixture = world
        .resource::<EnvironmentFixture>()
        .ok_or("environment boundaries are not prepared yet")?;
    if fixture.layout.vent_door != CLASSIC.vent_door {
        return Err("the StationClassic environment is not installed");
    }
    let (grid, door) = (fixture.grid, fixture.gates[1]);
    if world.terminating_or_deleted(grid) || world.terminating_or_deleted(door) {
        return Err("the environment airlock no longer exists");
    }
    Ok(grid)
}

pub(crate) fn classic_breach_available(world: &World) -> bool {
    classic_breach_target(world).is_ok()
}

pub(crate) fn begin_classic_breach(world: &mut World) -> Result<(), String> {
    let grid = classic_breach_target(world)?;
    set_boundary(
        world,
        CellKey::new(grid, CLASSIC.vent_cell),
        CLASSIC.vent_side,
        VENT_PERMEABILITY,
    )
    .map_err(|error| error.to_string())?;
    world
        .resource_mut::<EnvironmentFixture>()
        .expect("environment boundaries were checked above")
        .breach_active = true;
    Ok(())
}

pub(crate) fn classic_breach_isolated(world: &World) -> bool {
    world
        .resource::<EnvironmentFixture>()
        .is_some_and(|fixture| {
            fixture.layout.vent_door == CLASSIC.vent_door
                && !fixture.breach_active
                && !world.terminating_or_deleted(fixture.grid)
                && world
                    .get::<AccessDoor>(fixture.gates[1])
                    .is_some_and(|door| !door.is_open())
        })
}

fn install_layout(
    world: &mut World,
    loaded: &LoadedMap,
    layout: Layout,
    right_temperature: f64,
    profile: &'static str,
) -> Result<(), String> {
    let [grid] = loaded.grids.as_slice() else {
        return Err("the environment fixture needs a single grid".to_owned());
    };
    let grid = *grid;
    let mut gates = [None; 2];
    for (_, door) in loaded.entities.iter() {
        let Some(gate) = world.get::<StationEnvironmentGate>(door) else {
            continue;
        };
        let state = world
            .get::<AccessDoor>(door)
            .ok_or("an environment boundary requires AccessDoor")?;
        let at = world
            .get::<Transform>(door)
            .ok_or("the airlock is off the grid")?;
        let expected = if gate.exterior {
            layout.vent_door
        } else {
            layout.passage
        };
        if at.parent() != Some(grid) || MapGrid::tile_indices(at.local_position()) != expected {
            return Err(format!(
                "the environment airlock must be in cell {expected:?}"
            ));
        }
        let current = &mut gates[usize::from(gate.exterior)];
        if current.replace((door, state.is_open())).is_some() {
            return Err("the environment boundary is set on several airlocks".to_owned());
        }
    }
    let [Some(interior), Some(exterior)] = gates else {
        return Err("expected one external airlock and one passage between chambers".to_owned());
    };
    if get_tile(world, grid, layout.passage).is_none_or(|tile| tile.is_empty()) {
        return Err("the passage between chambers is off the deck".to_owned());
    }
    for chamber in [layout.left, layout.right] {
        for x in chamber.min.x..=chamber.max.x {
            for y in chamber.min.y..=chamber.max.y {
                let at = Vector2i::new(x, y);
                if get_tile(world, grid, at).is_none_or(|tile| tile.is_empty()) {
                    return Err(format!("environment cell {at:?} is off the deck"));
                }
            }
        }
    }

    let interval = tick_rate(world).div_ceil(5).max(1);
    configure(world, interval).map_err(|error| error.to_string())?;
    EnvironmentExposure::from_profile(world, profile).map_err(|error| error.to_string())?;
    seed_chamber(world, grid, layout.left, AMBIENT).map_err(|error| error.to_string())?;
    seed_chamber(world, grid, layout.right, right_temperature)
        .map_err(|error| error.to_string())?;
    let passage = cell_seed(AMBIENT).map_err(|error| error.to_string())?;
    set_cell(world, CellKey::new(grid, layout.passage), passage)
        .map_err(|error| error.to_string())?;
    world.insert_resource(EnvironmentFixture {
        grid,
        layout,
        gates: [interior.0, exterior.0],
        breach_active: false,
        profile,
    });
    for (door, open) in [interior, exterior] {
        set_gate(world, door, open)?;
    }
    Ok(())
}

pub(crate) fn active(world: &World) -> bool {
    world
        .resource::<EnvironmentFixture>()
        .is_some_and(|fixture| !world.terminating_or_deleted(fixture.grid))
}

pub(crate) fn install_actor(world: &mut World, actor: EntityUid) {
    let profile = world
        .resource::<EnvironmentFixture>()
        .map_or(PROFILE, |fixture| fixture.profile);
    let result = EnvironmentExposure::from_profile(world, profile)
        .map_err(|error| error.to_string())
        .and_then(|exposure| {
            world
                .add_component(actor, exposure)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = result {
        tracing::error!(target: "ext_station", ?actor, %error, "failed to prepare the actor of the environment fixture");
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<ClassicInteriorGate>::new(
        "ClassicInteriorGate",
    ));
    ctx.component(
        ComponentSpec::<StationEnvironmentGate>::new("StationEnvironmentGate")
            .field("exterior", FieldType::Bool)
            .from_prototype(|data| {
                Ok(StationEnvironmentGate {
                    exterior: data.bool("exterior")?.unwrap_or(false),
                })
            }),
    )
    .system(AuditEnvironment);
}

pub(crate) fn register_replicated(
    states: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) -> Result<(), ReplicationError> {
    states.register::<EnvironmentExposure>(registry, exposure_state)
}

fn exposure_state(
    _: &StateContext<'_>,
    state: &EnvironmentExposure,
    _: FieldSelection,
) -> NeutralValue {
    let condition = state.condition();
    NeutralValue::Struct(vec![
        (
            "breathless".into(),
            NeutralValue::Bool(condition.breathless),
        ),
        (
            "low_pressure".into(),
            NeutralValue::Bool(condition.pressure == RangeState::Low),
        ),
        (
            "hot".into(),
            NeutralValue::Bool(condition.temperature == RangeState::High),
        ),
    ])
}
