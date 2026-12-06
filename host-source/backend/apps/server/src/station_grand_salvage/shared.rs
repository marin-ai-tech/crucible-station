use std::num::NonZeroU32;

use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase, TickPhase};
use crucible_map::{
    LoadedGrid, LoadedMap, ParsedMap, TileDefinitions, Transform, Vec2, Vector2i, anchor,
    entities_on_tile, get_tile, load_grid_into, remove_loaded_grid, set_parent_with,
};
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_roles::{AdmissionContext, character_info};
use crucible_transport::{
    ArrivalDecision, Flight, TransportCommand, TransportHandle, advance_flight, begin_flight,
    bind_checked_transport, cancel_flight, resolve_flight, transport_state,
    transport_translation_is_clear, unbind_transport,
};

use crucible_roles::bound_input_owner as bound_owner;

const MAGNET: &str = "CrucibleGrandSalvageMagnet";
const BERTH: &str = "CrucibleGrandSalvageBerth";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const DERELICT_MAP: &str = "grand-salvage-derelict.yml";
const MAGNET_CELL: Vector2i = Vector2i::new(41, 55);
const OUTSIDE: Vec2 = Vec2::new(40.0, 92.0);
const CAPTURE: Vec2 = Vec2::new(40.0, 84.0);
const VEIN_FILE_UID: u32 = 20;
const TRAVEL: NonZeroU32 = NonZeroU32::new(12).unwrap();
const STEP_DISTANCE: f32 = 1.0;
const RANGE: f32 = 1.5;
const MAX_INPUT_AGE: u32 = 90;

#[derive(Clone, Copy)]
struct Site {
    map: EntityUid,
    station: EntityUid,
    round: u32,
    magnet: EntityUid,
    berth: EntityUid,
    vein: EntityUid,
    transport: TransportHandle,
    #[allow(dead_code)] // read by the recovery case evidence, not by every build of this file
    derelict_sha256: [u8; 32],
    recovery_ready: fn(&World, u32) -> bool,
}

struct Capture {
    site: Site,
    sequence: u64,
    flight: Option<Flight>,
}

impl Component for Capture {}

struct Enabled;

pub(crate) fn enabled(world: &World) -> bool {
    recovery::enabled(world)
        || world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_SALVAGE_FIXTURE").as_deref() == Ok("1")
}

pub(crate) struct Installed {
    site: Site,
    derelict: LoadedGrid,
}

impl Installed {
    pub(crate) fn install_recovery(
        &mut self,
        world: &mut World,
        loaded: &LoadedMap,
    ) -> Result<(), String> {
        if recovery::enabled(world) {
            recovery::install(world, loaded, self.site)?;
        }
        Ok(())
    }

    pub(crate) fn rollback(self, world: &mut World) {
        world.remove_component::<Capture>(self.site.map);
        unbind_transport(world, self.site.transport);
        world.delete(self.site.berth);
        world.delete(self.site.magnet);
        remove_loaded_grid(world, self.derelict);
    }
}

fn magnet_position() -> Vec2 {
    Vec2::new(MAGNET_CELL.x as f32 + 0.5, MAGNET_CELL.y as f32 + 0.5)
}

pub(crate) fn install_with_map(
    world: &mut World,
    loaded: &LoadedMap,
    station: EntityUid,
    round: u32,
    source: &ParsedMap,
    recovery_ready: fn(&World, u32) -> bool,
) -> Result<Installed, String> {
    let derelict_sha256 = source
        .source_sha256()
        .ok_or("salvage source digest is missing")?;
    let map = loaded.map_uid;
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"));
    if world.has::<Capture>(map)
        || get_tile(world, station, MAGNET_CELL).is_none_or(|tile| Some(tile.type_id) != steel)
        || !entities_on_tile(world, station, MAGNET_CELL).is_empty()
    {
        return Err("Grand salvage requires its empty magnet floor".into());
    }
    let derelict =
        load_grid_into(world, source, loaded.map_id).map_err(|error| error.to_string())?;
    let mut fixtures = Vec::with_capacity(2);
    let result = (|| {
        let mut spawn = |prototype, parent, position| {
            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            fixtures.push(entity);
            set_parent_with(world, entity, parent, position, 0.0)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(entity)
        };
        let magnet = spawn(MAGNET, station, magnet_position())?;
        let berth = spawn(BERTH, map, CAPTURE)?;
        anchor(world, magnet).map_err(|error| error.to_string())?;
        let vein = derelict
            .entities
            .get(VEIN_FILE_UID)
            .ok_or("Grand salvage vein missing")?;
        if derelict.map_uid != map
            || derelict.grid == station
            || !world
                .get::<Transform>(derelict.grid)
                .is_some_and(|pose| pose.local_position() == OUTSIDE)
            || !vein_on(world, vein, derelict.grid)
            || !transport_translation_is_clear(world, derelict.grid, CAPTURE)
        {
            return Err("Grand salvage derelict, berth or corridor is invalid".into());
        }
        let transport = bind_checked_transport(world, round, derelict.grid)
            .map_err(|error| error.to_string())?;
        let site = Site {
            map,
            station,
            round,
            magnet,
            berth,
            vein,
            transport,
            derelict_sha256,
            recovery_ready,
        };
        if let Err(error) = world.add_component(
            map,
            Capture {
                site,
                sequence: 0,
                flight: None,
            },
        ) {
            unbind_transport(world, transport);
            return Err(error.to_string());
        }
        Ok(site)
    })();
    match result {
        Ok(site) => Ok(Installed { site, derelict }),
        Err(error) => {
            for entity in fixtures {
                world.delete(entity);
            }
            remove_loaded_grid(world, derelict);
            Err(error)
        }
    }
}

fn vein_on(world: &World, vein: EntityUid, grid: EntityUid) -> bool {
    !world.terminating_or_deleted(vein)
        && world.get::<Transform>(vein).is_some_and(|pose| {
            pose.anchored()
                && pose.parent() == Some(grid)
                && pose.local_position() == Vec2::new(1.5, 0.5)
        })
}

fn current(world: &World, site: Site) -> bool {
    world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.phase == RoundPhase::InRound && phase.round == site.round)
        && crucible_rounds::active_preset(world) == Some(PRESET)
        && [site.map, site.station, site.magnet, site.berth]
            .into_iter()
            .all(|entity| !world.terminating_or_deleted(entity))
        && world.get::<Transform>(site.magnet).is_some_and(|pose| {
            pose.map_uid() == Some(site.map)
                && pose.parent() == Some(site.station)
                && pose.local_position() == magnet_position()
                && pose.anchored()
        })
        && world
            .get::<Transform>(site.berth)
            .is_some_and(|pose| pose.parent() == Some(site.map) && pose.world_position() == CAPTURE)
        && vein_on(world, site.vein, site.transport.grid())
}

fn command(world: &mut World, site: Site) -> Option<TransportCommand> {
    let expires_at = Tick(world.current_tick().0.checked_add(1)?);
    let capture = world.get_mut::<Capture>(site.map)?;
    capture.sequence = capture.sequence.checked_add(1)?;
    Some(TransportCommand {
        transport: site.transport,
        sequence: capture.sequence,
        expires_at,
    })
}

fn can_start(world: &World, site: Site, request: InteractionRequest, origin: Origin) -> bool {
    let Some(user) = bound_owner(world, request.actor, origin) else {
        return false;
    };
    current(world, site)
        && (site.recovery_ready)(world, site.round)
        && world
            .get::<Transform>(request.actor)
            .and_then(Transform::grid_uid)
            == Some(site.station)
        && active_hand_item(world, request.actor) == Ok(None)
        && check_worn_access(world, request.actor, site.magnet)
        && character_info(
            world,
            &AdmissionContext {
                user: user.clone(),
                connection: origin.0,
                round: site.round,
            },
            request.actor,
        )
        .is_ok_and(|info| info.job.as_deref() == Some("SalvageSpecialist"))
        && check_reach(world, request).is_ok()
        && transport_state(world, site.transport)
            .is_ok_and(|state| state.active_flight.is_none() && state.last_result.is_none())
        && world
            .get::<Transform>(site.transport.grid())
            .is_some_and(|pose| pose.world_position() == OUTSIDE)
        && transport_translation_is_clear(world, site.transport.grid(), CAPTURE)
}

fn operate(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || world.current_tick().0.saturating_sub(input.client_tick.0) > MAX_INPUT_AGE
    {
        return None;
    }
    let origin = input.origin?;
    let target = world.entity_by_net(input.target?)?;
    let map = world.get::<Transform>(target)?.map_uid()?;
    let site = world.get::<Capture>(map)?.site;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    if target != site.magnet || !can_start(world, site, request, origin) {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    if !can_start(world, site, request, origin) {
        return None;
    }
    let command = command(world, site)?;
    let flight = begin_flight(world, command, site.berth, TRAVEL).ok()?;
    world.get_mut::<Capture>(map)?.flight = Some(flight);
    Some(())
}

fn advance(world: &mut World, _: f32) {
    let now = world.current_tick();
    for map in world.query::<Capture>().into_snapshot() {
        let Some((site, flight)) = world
            .get::<Capture>(map)
            .and_then(|capture| Some((capture.site, capture.flight?)))
        else {
            continue;
        };
        if !transport_state(world, site.transport)
            .is_ok_and(|state| state.active_flight == Some(flight))
        {
            world.get_mut::<Capture>(map).unwrap().flight = None;
            continue;
        }
        let live = current(world, site);
        if now >= flight.due_at {
            let decision = if live {
                ArrivalDecision::Accepted
            } else {
                ArrivalDecision::Blocked
            };
            let _ = resolve_flight(world, flight.id, decision);
            continue;
        }
        if !live {
            cancel(world, site, flight);
        } else if let Some(command) = command(world, site)
            && advance_flight(world, command, flight.id, STEP_DISTANCE, |_, _, _, _| true).is_err()
        {
            cancel(world, site, flight);
        }
    }
}

fn cancel(world: &mut World, site: Site, flight: Flight) {
    if let Some(command) = command(world, site) {
        let _ = cancel_flight(world, command, flight.id);
    }
}

struct SalvageMagnet;

impl System for SalvageMagnet {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = operate(world, actor, input);
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Capture>::new("CrucibleGrandSalvageCapture"))
        .system(SalvageMagnet)
        .tick_phase(
            TickPhase::PostPhysics,
            "station.grand_salvage_capture",
            advance,
        );
    recovery::register(ctx);
}
