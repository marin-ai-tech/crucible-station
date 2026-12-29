//! The authored Classic incident and covert director for the installed package.

use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_map::{LoadedMap, Tile, TileDefinitions, Vec2, Vector2i, get_tile, place, set_tile};
use crucible_roles::{
    ParticipantAdmitted, RoleHub, RoleSpawnPoint, SpawnKind, bind_unrestricted_map_role_spawns,
};
use crucible_rounds::console::bind_console;
use crucible_rounds::{EvacuationZone, active_preset, bind_hub};

mod covert {
    use super::super::station_grand_antagonists::volunteers_wanted;

    include!("covert.rs");

    fn supports_preset(preset: &str) -> bool {
        matches!(
            preset,
            super::PRESET
                | super::super::station_grand_thief::PRESET
                | super::super::station_grand_changeling::PRESET
                | super::super::station_grand_wizard::PRESET
                | super::super::station_grand_shift::PRESET
        )
    }

    fn consent_available(preset: &str) -> bool {
        supports_preset(preset)
    }

    fn external_consent_handler(_: &str) -> bool {
        false
    }

    // Installed Station admits the authenticated client sessions handled by this runtime.
    pub(crate) fn hidden_role_permitted(world: &World, user: &NetUserId) -> bool {
        world
            .resource::<crucible_players::Players>()
            .is_some_and(|players| players.session(user).is_some())
    }
}

mod dynamic_station {
    include!("policy.rs");

    pub(super) fn configure(world: &mut World, round: u32) -> Result<(), &'static str> {
        configure_with_covert(world, round, super::covert::dynamic_eligible)
    }
}

#[path = "environment.rs"]
mod environment_fixture;
mod incidents;

pub(crate) use covert::{consented_connection, hidden_role_permitted};
pub(super) use dynamic_station::PRESET;
pub(crate) use incidents::active_breach;
pub(super) const MAP: &str = "classic.yml";
const HUB: &str = "station-roles";
const SLOTS: &str = "StationEvacuationRoles";

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    environment_fixture::register(ctx);
    incidents::register(ctx);
    register_consent(ctx);
    ctx.system(ClassicCrewExposure);
}

pub(super) fn register_consent(ctx: &mut RegisterContext<'_>) {
    covert::register(ctx);
}

struct ClassicCrewExposure;

impl System for ClassicCrewExposure {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            if active_preset(world) == Some(PRESET) && environment_fixture::active(world) {
                environment_fixture::install_actor(world, event.admission.body);
            }
        });
    }
}

pub(super) fn initialize(world: &mut World, map: &LoadedMap, round: u32) -> Result<(), String> {
    let [grid] = map.grids.as_slice() else {
        return Err("StationDynamic needs the single authored Classic grid".to_owned());
    };
    let grid = *grid;
    environment_fixture::install_classic(world, map)?;
    covert::install(world, map, round)?;
    bind_unrestricted_map_role_spawns(world, map, RoleHub::new(HUB, SLOTS))?;
    let observer = world.spawn();
    place(world, observer, Some(grid), Vec2::new(5.5, 6.5), 0.0)
        .map_err(|error| error.to_string())?;
    world
        .add_component(observer, RoleSpawnPoint::new(HUB, SpawnKind::Observe, None))
        .map_err(|error| error.to_string())?;
    bind_classic_evacuation(world, map.map_uid, grid)?;
    dynamic_station::configure(world, round)?;
    Ok(())
}

fn bind_classic_evacuation(
    world: &mut World,
    hub: EntityUid,
    grid: EntityUid,
) -> Result<(), String> {
    let min = Vector2i::new(4, 3);
    let max = Vector2i::new(6, 4);
    let plating = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("Plating"))
        .ok_or("Classic evacuation needs Plating")?;
    for x in min.x..max.x {
        let index = Vector2i::new(x, min.y);
        if get_tile(world, grid, index).is_none_or(|tile| tile.is_empty()) {
            return Err("Classic evacuation zone is outside the deck".to_owned());
        }
        set_tile(world, grid, index, Tile::new(plating));
    }
    bind_hub(world, hub, vec![EvacuationZone { grid, min, max }])
        .map_err(|error| error.to_string())?;
    let console = world
        .spawn_prototype("ComputerComms")
        .map_err(|error| error.to_string())?;
    place(world, console, Some(grid), Vec2::new(3.5, 3.5), 0.0)
        .map_err(|error| error.to_string())?;
    bind_console(world, console, hub)
}
