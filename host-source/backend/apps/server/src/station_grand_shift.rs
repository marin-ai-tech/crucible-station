//! The ordinary shift: every department works in one Grand round that ends with the shuttle.

use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{Prototypes, RegisterContext};
use crucible_loop::{RoundRestartCleanup, RoundStarted, SimTime, TickPhase};
use crucible_map::Vector2i;
use crucible_power_grid::FixedPowerSource;
use crucible_proto::Node;

use super::station_grand_butchery::{self, Cells as ButcheryCells};
use super::{
    select_grand_anomaly, select_grand_parcel, select_grand_research, select_grand_xenoarch,
    station_exhaust, station_grand_antagonists, station_grand_bounty, station_grand_brig,
    station_grand_chemistry, station_grand_disposal, station_grand_evacuation,
    station_grand_guest_role, station_grand_pda, station_grand_salvage,
};

pub(crate) const PRESET: &str = "StationGrand";

// The pantry order console and the construction yard own the cells these two sites use alone.
const BUTCHERY: ButcheryCells = ButcheryCells {
    hook: Vector2i::new(63, 55),
    input: Vector2i::new(64, 55),
    output: Vector2i::new(63, 56),
};
const PDA_CELLS: [Vector2i; 2] = [Vector2i::new(10, 28), Vector2i::new(10, 30)];

/// The vent, the scrubber and the exhaust share one feeder and draw two units each.
const EXHAUST_SUPPLY: u64 = 6;

struct Enabled;

/// Ticks from the round start to the automatic shuttle call.
struct CallAfter(u32);

/// The station that gets its panic exhaust when the round starts.
struct ExhaustGrid(EntityUid);

struct ShuttleCall {
    round: u32,
    at: Tick,
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
}

/// Turns on the sites that other Grand modes leave to their own scenarios.
pub(crate) fn select(ctx: &mut RegisterContext<'_>) {
    ctx.resource(Enabled);
    station_grand_bounty::select_dispatch(ctx);
    station_grand_salvage::select_recovery(ctx);
    station_grand_disposal::select(ctx);
    station_grand_brig::select_site(ctx);
    station_grand_guest_role::select(ctx);
    select_grand_parcel(ctx);
    select_grand_research(ctx);
    select_grand_xenoarch(ctx);
    select_grand_anomaly(ctx);
    station_grand_antagonists::register(ctx);
    ctx.system(ShuttleTimer).tick_phase(
        TickPhase::PostPhysics,
        "station.grand_shift",
        call_shuttle,
    );
}

pub(crate) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    station_grand_evacuation::missing_prototype(prototypes)
        .or_else(|| station_grand_disposal::missing_prototype(prototypes))
        .or_else(|| station_grand_brig::missing_prototype(prototypes))
        .or_else(|| station_grand_guest_role::missing_prototype(prototypes))
        .or_else(|| station_grand_antagonists::missing_prototype(prototypes))
}

/// Installs the power, air, kitchen, chemistry and message sites that no other mode combines.
pub(super) fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
) -> Result<(), String> {
    use crucible_power_grid::{contained_engine, power_site};
    power_site::install_solar(world, map, grid, super::GRAND_SOLAR)?;
    contained_engine::install(world, map, grid, round, PRESET)?;
    power_site::install_backup(world, map, grid, PRESET)?;
    world.insert_resource(ExhaustGrid(grid));
    station_grand_butchery::install_at(world, grid, round, BUTCHERY)?;
    station_grand_pda::install_at(world, grid, round, PDA_CELLS)?;
    station_grand_chemistry::install_lab(world, grid, round)?;
    Ok(())
}

/// Plans the shuttle so that it leaves when the configured round time runs out.
pub(crate) fn plan_shuttle(
    world: &mut World,
    round_duration: std::time::Duration,
) -> Result<(), String> {
    let round_ticks = world
        .resource::<SimTime>()
        .ok_or("the shift has no simulation clock")?
        .duration_to_ticks(round_duration);
    let evacuation_ticks = world
        .resource::<Prototypes>()
        .and_then(|prototypes| {
            prototypes
                .set
                .get(crucible_rounds::ROUND_PRESET_KIND, PRESET)
        })
        .and_then(|preset| preset.field("evacuationTicks"))
        .and_then(Node::as_str)
        .and_then(|ticks| ticks.parse::<u32>().ok())
        .ok_or("the shift preset has no evacuation time")?;
    world.insert_resource(CallAfter(round_ticks.saturating_sub(evacuation_ticks)));
    Ok(())
}

pub(super) fn ticks_to_shuttle_call(world: &World) -> Option<u32> {
    world.resource::<CallAfter>().map(|call| call.0)
}

fn call_shuttle(world: &mut World, _: f32) {
    let Some(call) = world.resource::<ShuttleCall>() else {
        return;
    };
    if world.current_tick() < call.at {
        return;
    }
    let round = call.round;
    world.remove_resource::<ShuttleCall>();
    // An earlier call from the bridge keeps its own deadline.
    if crucible_rounds::evacuation_countdown(world).is_some() {
        return;
    }
    if let Err(error) = station_grand_evacuation::call(world, round) {
        tracing::warn!(target: "ext_station", %error, round, "the shift shuttle could not be called");
    }
}

/// The air alarm binds only to a round in progress, not to a map in preparation.
fn install_exhaust(world: &mut World) {
    let Some(ExhaustGrid(grid)) = world.remove_resource::<ExhaustGrid>() else {
        return;
    };
    match station_exhaust::install(world, grid) {
        Ok(site) => {
            if let Some(feeder) = world.get_mut::<FixedPowerSource>(site.feeder) {
                feeder.available = EXHAUST_SUPPLY;
            }
            world.insert_resource(site);
        }
        Err(error) => {
            tracing::error!(target: "ext_station", %error, "the shift has no panic exhaust");
        }
    }
}

struct ShuttleTimer;

impl System for ShuttleTimer {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| {
            install_exhaust(world);
            let Some(CallAfter(ticks)) = world.resource::<CallAfter>() else {
                return;
            };
            let at = Tick(world.current_tick().0.saturating_add(*ticks));
            world.insert_resource(ShuttleCall {
                round: event.round,
                at,
            });
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            world.remove_resource::<ShuttleCall>();
            world.remove_resource::<ExhaustGrid>();
            world.remove_resource::<station_exhaust::Site>();
        });
    }
}
