//! Station bindings for the authored Grand pressure-recovery preset.

use crucible_ecs::{EntityUid, World};
use crucible_ext::RegisterContext;
use crucible_power_grid::breach_site::{self, BreachPolicy};

pub(crate) const PRESET: &str = "StationGrandBreachRecovery";

const POLICY: BreachPolicy = BreachPolicy {
    preset: PRESET,
    event: "station-grand-breach-recovery-meteor",
    rule: "GrandBreachRecoveryMeteor",
    fragment: "CrucibleMeteorTrialFragment",
    pane: "CrucibleStationPressureWindow",
    frame: "CrucibleStationPressureWindowFrame",
    glass: "CrucibleStationPressureGlass",
    vent: "GrandReturnVent",
    reservoir: "GrandCleanAirReservoir",
    floor: "FloorSteel",
    impact_marker: "D21ImpactPane",
};

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    breach_site::register(ctx, POLICY);
}

pub(crate) fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
) -> Result<(), String> {
    breach_site::install(world, map, grid, round, POLICY)
}
