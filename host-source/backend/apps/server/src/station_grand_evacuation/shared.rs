use std::num::NonZeroU32;
use std::sync::Arc;

use crucible_comms::{
    AnnouncementProvider, AnnouncementScope, publish_announcement, register_announcement_provider,
};
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, check_actor_action,
    check_reach,
};
use crucible_light::LightEmitter;
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup, TickPhase};
use crucible_map::{
    Map, MapGrid, ParsedMap, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile,
    load_grid_into, place, remove_loaded_grid, set_parent_with,
};
use crucible_replication::{
    ButtonState, InputCommandReceived, PresentationName, PrototypeOverride,
};
use crucible_rounds::{
    EvacuationZone, bind_hub_with_body_gate, bind_hub_with_zone_gate, evacuation_countdown,
};
use crucible_transport::{
    ArrivalDecision, Flight, FlightOutcome, TransportCommand, TransportHandle, advance_flight,
    begin_flight, bind_checked_transport, resolve_flight, transport_state,
    transport_translation_is_clear, unbind_transport,
};
use crucible_vitals::{VitalState, Vitals};

use crucible_roles::bound_input_owner as bound_owner;

pub(crate) const PRESET: &str = "StationGrandEvacuation";
pub(crate) const SHUTTLE_MAP: &str = "grand-evacuation-shuttle.yml";
const GANGWAY: &str = "CrucibleGrandEvacuationGangway";
const STATION_CONTROL: Vec2 = Vec2::new(111.5, 73.5);
const STATION_LANDING: Vec2 = Vec2::new(110.5, 73.5);
const SHUTTLE_CONTROL: Vec2 = Vec2::new(1.5, 2.5);
const SHUTTLE_LANDING: Vec2 = Vec2::new(2.5, 2.5);
const CABIN_LIGHT_AT: Vec2 = Vec2::new(2.5, 2.5);
const OUTBOARD_WALL: Vec2 = Vec2::new(4.5, 2.5);
const HULL_LIGHT_AT: Vec2 = Vec2::new(5.25, 2.5);
const BERTH: Vec2 = Vec2::new(113.25, 71.0);
const EXTRACTION: Vec2 = Vec2::new(144.25, 71.0);
const TRAVEL_TICKS: NonZeroU32 = NonZeroU32::new(150).unwrap();
const DEPARTURE_LEAD: u32 = TRAVEL_TICKS.get() + 30;
const SOURCE: &str = "station-grand-evacuation-shuttle";
const RANGE: f32 = 1.5;

#[derive(Clone, Copy, PartialEq)]
struct Endpoint {
    control: EntityUid,
    grid: EntityUid,
    at: Vec2,
    landing: Vec2,
}

impl Endpoint {
    fn available(self, world: &World) -> bool {
        !world.terminating_or_deleted(self.control)
            && floor(world, self.grid, self.landing)
            && world.get::<Transform>(self.control).is_some_and(|pose| {
                pose.parent() == Some(self.grid)
                    && pose.local_position() == self.at
                    && pose.anchored()
            })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Standby,
    Approaching(Flight),
    Docked,
    Departing(Flight),
    Extracted(Flight),
    Failed,
}

#[derive(Clone, Copy)]
struct Shuttle {
    hub: EntityUid,
    transport: TransportHandle,
    berth: EntityUid,
    extraction: EntityUid,
    endpoints: [Endpoint; 2],
    sequence: u64,
    stage: Stage,
}

fn install_with_map(
    world: &mut World,
    hub: EntityUid,
    station: EntityUid,
    round: u32,
    source: &ParsedMap,
    body_gate: Option<fn(&World, EntityUid) -> bool>,
) -> Result<(), String> {
    let map = world
        .get::<Map>(hub)
        .ok_or("evacuation hub has no map")?
        .map_id();
    let loaded = load_grid_into(world, source, map).map_err(|error| error.to_string())?;
    let mut created = Vec::new();
    let result = (|| {
        if loaded.grid == station
            || loaded.map_uid != hub
            || !transport_translation_is_clear(world, loaded.grid, BERTH)
            || !transport_translation_is_clear(world, loaded.grid, EXTRACTION)
        {
            return Err("evacuation shuttle has an obstructed berth or route".into());
        }
        let endpoints = [
            endpoint(
                world,
                &mut created,
                station,
                STATION_CONTROL,
                STATION_LANDING,
            )?,
            endpoint(
                world,
                &mut created,
                loaded.grid,
                SHUTTLE_CONTROL,
                SHUTTLE_LANDING,
            )?,
        ];
        let berth = marker(world, &mut created, hub, BERTH)?;
        let extraction = marker(world, &mut created, hub, EXTRACTION)?;
        install_lights(world, &mut created, loaded.grid)?;
        let transport =
            bind_checked_transport(world, round, loaded.grid).map_err(|error| error.to_string())?;
        let zones = vec![EvacuationZone {
            grid: loaded.grid,
            min: Vector2i::new(1, 1),
            max: Vector2i::new(4, 4),
        }];
        let bound = if let Some(survivor) = body_gate {
            bind_hub_with_body_gate(world, hub, zones, extraction_confirmed, survivor)
        } else {
            bind_hub_with_zone_gate(world, hub, zones, extraction_confirmed)
        };
        if let Err(error) = bound {
            unbind_transport(world, transport);
            return Err(error.to_string());
        }
        world.insert_resource(Shuttle {
            hub,
            transport,
            berth,
            extraction,
            endpoints,
            sequence: 0,
            stage: Stage::Standby,
        });
        register_announcement_provider(world, SOURCE, Notices);
        Ok(())
    })();
    if result.is_err() {
        for entity in created {
            world.delete(entity);
        }
        remove_loaded_grid(world, loaded);
    }
    result
}

fn floor(world: &World, grid: EntityUid, point: Vec2) -> bool {
    get_tile(world, grid, MapGrid::tile_indices(point)).is_some_and(|tile| !tile.is_empty())
}

fn endpoint(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
    at: Vec2,
    landing: Vec2,
) -> Result<Endpoint, String> {
    if !floor(world, grid, at)
        || !floor(world, grid, landing)
        || !entities_on_tile(world, grid, MapGrid::tile_indices(at)).is_empty()
    {
        return Err("evacuation gangway floor is obstructed".into());
    }
    let control = world
        .spawn_prototype(GANGWAY)
        .map_err(|error| error.to_string())?;
    created.push(control);
    set_parent_with(world, control, grid, at, 0.0).map_err(|error| error.to_string())?;
    anchor(world, control).map_err(|error| error.to_string())?;
    world
        .add_component(control, PrototypeOverride(Some("SignalButton".into())))
        .map_err(|error| error.to_string())?;
    world
        .add_component(
            control,
            PresentationName("emergency shuttle gangway".into()),
        )
        .map_err(|error| error.to_string())?;
    Ok(Endpoint {
        control,
        grid,
        at,
        landing,
    })
}

fn marker(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    map: EntityUid,
    point: Vec2,
) -> Result<EntityUid, String> {
    let entity = world.spawn();
    created.push(entity);
    place(world, entity, Some(map), point, 0.0).map_err(|error| error.to_string())?;
    Ok(entity)
}

fn install_lights(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
) -> Result<(), String> {
    if !floor(world, grid, CABIN_LIGHT_AT) {
        return Err("evacuation shuttle cabin light has no deck tile".into());
    }
    let wall = entities_on_tile(world, grid, MapGrid::tile_indices(OUTBOARD_WALL))
        .into_iter()
        .any(|wall| {
            world.entity_meta(wall).and_then(|meta| meta.prototype()) == Some("WallSolid")
                && world.get::<Transform>(wall).is_some_and(|pose| {
                    pose.parent() == Some(grid)
                        && pose.local_position() == OUTBOARD_WALL
                        && pose.anchored()
                })
        });
    if !wall || floor(world, grid, HULL_LIGHT_AT) {
        return Err("evacuation shuttle hull light requires its outboard mount".into());
    }
    let emitter = LightEmitter::new(3.0, 150, true).ok_or("invalid evacuation shuttle light")?;
    for (at, name) in [
        (CABIN_LIGHT_AT, "evacuation shuttle cabin light"),
        (HULL_LIGHT_AT, "evacuation shuttle hull light"),
    ] {
        let light = world.spawn();
        created.push(light);
        place(world, light, Some(grid), at, 0.0).map_err(|error| error.to_string())?;
        world
            .add_component(light, emitter)
            .map_err(|error| error.to_string())?;
        world
            .add_component(light, PrototypeOverride(None))
            .map_err(|error| error.to_string())?;
        world
            .add_component(light, PresentationName(name.into()))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn current(world: &World) -> Option<Shuttle> {
    let shuttle = *world.resource::<Shuttle>()?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.phase == RoundPhase::InRound
        && phase.round == shuttle.transport.round()
        && crucible_rounds::active_preset(world).is_some_and(supports_preset)
        && !world.terminating_or_deleted(shuttle.hub))
    .then_some(shuttle)
}

pub(crate) fn recall_is_unavailable(world: &World, hub: EntityUid) -> bool {
    current(world).is_some_and(|shuttle| shuttle.hub == hub)
        && evacuation_countdown(world).is_some_and(|countdown| countdown.hub == hub)
}

fn extraction_confirmed(world: &World) -> bool {
    let Some(shuttle) = current(world) else {
        return false;
    };
    let Stage::Extracted(flight) = shuttle.stage else {
        return false;
    };
    at_destination(world, shuttle, shuttle.extraction)
        && transport_state(world, shuttle.transport).is_ok_and(|state| {
            state.last_result.is_some_and(|result| {
                result.flight == flight && result.outcome == FlightOutcome::Arrived
            })
        })
}

fn at_destination(world: &World, shuttle: Shuttle, destination: EntityUid) -> bool {
    if world.terminating_or_deleted(destination) {
        return false;
    }
    world
        .get::<Transform>(shuttle.transport.grid())
        .zip(world.get::<Transform>(destination))
        .is_some_and(|(grid, mark)| {
            grid.map_uid() == Some(shuttle.hub)
                && mark.parent() == Some(shuttle.hub)
                && grid
                    .world_position()
                    .approx_eq(mark.world_position(), 0.001)
        })
}

fn next_command(world: &mut World) -> Option<TransportCommand> {
    let expires_at = Tick(world.current_tick().0.checked_add(1)?);
    let shuttle = world.resource_mut::<Shuttle>()?;
    shuttle.sequence = shuttle.sequence.checked_add(1)?;
    Some(TransportCommand {
        transport: shuttle.transport,
        sequence: shuttle.sequence,
        expires_at,
    })
}

fn launch(world: &mut World, destination: EntityUid, inbound: bool) -> Option<Stage> {
    let command = next_command(world)?;
    let flight = begin_flight(world, command, destination, TRAVEL_TICKS).ok()?;
    Some(if inbound {
        Stage::Approaching(flight)
    } else {
        Stage::Departing(flight)
    })
}

fn progress(world: &mut World, _: f32) {
    let Some(shuttle) = current(world) else {
        return;
    };
    let Some(countdown) = evacuation_countdown(world)
        .filter(|call| call.hub == shuttle.hub && call.round == shuttle.transport.round())
    else {
        return;
    };
    let now = world.current_tick();
    let stage = match shuttle.stage {
        Stage::Standby => launch(world, shuttle.berth, true).unwrap_or(Stage::Failed),
        Stage::Docked if now.0 >= countdown.deadline.0.saturating_sub(DEPARTURE_LEAD) => {
            launch(world, shuttle.extraction, false).unwrap_or(Stage::Failed)
        }
        Stage::Approaching(flight) | Stage::Departing(flight) => {
            if now >= flight.due_at {
                match resolve_flight(world, flight.id, ArrivalDecision::Accepted) {
                    Ok(result) if result.outcome == FlightOutcome::Arrived => {
                        if flight.destination == shuttle.berth {
                            Stage::Docked
                        } else {
                            Stage::Extracted(flight)
                        }
                    }
                    _ => Stage::Failed,
                }
            } else {
                if !at_destination(world, shuttle, flight.destination)
                    && let Some(command) = next_command(world)
                {
                    // The checked binding evaluates current hull and path clearance.
                    let _ = advance_flight(world, command, flight.id, 0.5, |_, _, _, _| true);
                }
                shuttle.stage
            }
        }
        _ => shuttle.stage,
    };
    if stage != shuttle.stage {
        world.resource_mut::<Shuttle>().unwrap().stage = stage;
        let text = match stage {
            Stage::Approaching(_) => "The emergency shuttle is approaching the station.",
            Stage::Docked => "The emergency shuttle has docked. Use the Evacuation Dock gangway.",
            Stage::Departing(_) => "The emergency shuttle has closed its gangway and departed.",
            Stage::Extracted(_) => "The emergency shuttle has reached the extraction point.",
            Stage::Failed => "The emergency shuttle could not complete its flight.",
            Stage::Standby => return,
        };
        if let Err(error) = publish_announcement(
            world,
            countdown.round,
            SOURCE,
            AnnouncementScope::Round,
            text,
        ) {
            tracing::warn!(target: "ext_station", ?error, "Grand evacuation notice could not be delivered");
        }
    }
}

fn crossing(world: &World, request: InteractionRequest, origin: Origin) -> Option<Endpoint> {
    let shuttle = current(world)?;
    let countdown = evacuation_countdown(world)?;
    if shuttle.stage != Stage::Docked
        || countdown.hub != shuttle.hub
        || world.current_tick().0 >= countdown.deadline.0.saturating_sub(DEPARTURE_LEAD)
        || !at_destination(world, shuttle, shuttle.berth)
        || world.get::<Vitals>(request.actor)?.state() != VitalState::Alive
    {
        return None;
    }
    bound_owner(world, request.actor, origin)?;
    let [a, b] = shuttle.endpoints;
    let (from, to) = if request.target == a.control {
        (a, b)
    } else if request.target == b.control {
        (b, a)
    } else {
        return None;
    };
    let actor = world.get::<Transform>(request.actor)?;
    (actor.parent() == Some(from.grid)
        && !actor.anchored()
        && from.available(world)
        && to.available(world)
        && check_reach(world, request).is_ok()
        && dock::landing_is_free(world, request.actor, to.grid, to.landing))
    .then_some(to)
}

fn use_gangway(world: &mut World, actor: EntityUid, input: &mut InputCommandReceived) {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !device_use_tick_is_current(world.current_tick(), input.client_tick)
    {
        return;
    }
    let (Some(origin), Some(target)) = (
        input.origin,
        input.target.and_then(|net| world.entity_by_net(net)),
    ) else {
        return;
    };
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    if let Some(endpoint) = crossing(world, request, origin)
        && check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_ok()
        && crossing(world, request, origin) == Some(endpoint)
    {
        dock::cross(world, actor, endpoint.grid, endpoint.landing);
    }
}

struct Notices;

impl AnnouncementProvider for Notices {
    fn authorize(&self, world: &World, source: &str, scope: AnnouncementScope) -> Option<Arc<str>> {
        (source == SOURCE && scope == AnnouncementScope::Round && current(world).is_some())
            .then(|| Arc::from("Emergency shuttle"))
    }

    fn contains_hub(&self, _: &World, _: EntityUid, _: EntityUid) -> bool {
        false
    }
}

struct ShuttleInput;

impl System for ShuttleInput {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(use_gangway);
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            world.remove_resource::<Shuttle>();
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(ShuttleInput).tick_phase(
        TickPhase::PostPhysics,
        "station.grand_evacuation",
        progress,
    );
}
