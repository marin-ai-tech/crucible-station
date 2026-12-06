//! Opt-in interior pressure-window site on the authored Grand engineering deck.

use crucible_ecs::{EntityUid, World};
use crucible_environment::{
    pressure_site::{SitePrototypes, install_site},
    pressure_window::register_frame,
};
use crucible_ext::RegisterContext;
use crucible_map::Vector2i;

const PANE: &str = "CrucibleStationPressureWindow";
const GLASS: &str = "CrucibleStationPressureGlass";
const FRAME: &str = "CrucibleStationPressureWindowFrame";
pub(crate) const LEFT: Vector2i = Vector2i::new(15, 28);
pub(crate) const RIGHT: Vector2i = Vector2i::new(16, 28);
pub(crate) const GLASS_TILE: Vector2i = Vector2i::new(11, 28);

struct Enabled {
    grace_ticks: u32,
}

/// Enables the interior pressure-window fixture for ordinary Grand rounds in this world.
pub fn enable_grand_pressure_window_fixture(world: &mut World) {
    world.insert_resource(Enabled { grace_ticks: 0 });
}

/// Prepare the diagnostic site with bounded time for observers to arrive.
#[allow(dead_code)] // The signed test rig uses the zero-grace setup.
pub fn enable_grand_pressure_window_fixture_with_grace(
    world: &mut World,
    ticks: u32,
) -> Result<(), String> {
    if ticks == 0 || ticks > 36_000 {
        return Err("fixture grace must be between 1 and 36000 ticks".into());
    }
    world.insert_resource(Enabled { grace_ticks: ticks });
    Ok(())
}

fn fixture_grace_ticks(world: &World) -> Result<u32, String> {
    if let Some(enabled) = world.resource::<Enabled>() {
        return Ok(enabled.grace_ticks);
    }
    let Some(raw) = std::env::var_os("CRUCIBLE_STATION_GRAND_PRESSURE_WINDOW_GRACE_TICKS") else {
        return Ok(0);
    };
    let value = raw
        .to_str()
        .and_then(|text| text.parse::<u32>().ok())
        .filter(|ticks| (1..=36_000).contains(ticks))
        .ok_or("invalid Grand pressure-window fixture grace")?;
    Ok(value)
}

pub(crate) fn explicitly_enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
}

pub use crucible_environment::pressure_window::frame_cells as pressure_window_frame_cells;

pub(crate) fn install(world: &mut World, grid: EntityUid) -> Result<(), String> {
    let grace_ticks = fixture_grace_ticks(world)?;
    install_site(
        world,
        grid,
        [LEFT, RIGHT, GLASS_TILE],
        [air(22.0, 82.0)?, air(2.0, 8.0)?],
        grace_ticks,
        SitePrototypes {
            frame: FRAME,
            pane: PANE,
            glass: GLASS,
            floor: "FloorSteel",
        },
    )
    .map(|_| ())
}

pub(crate) use crucible_environment::pressure_site::air;

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    register_frame(ctx, "StationPressureWindowFrame");
}
