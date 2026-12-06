//! Station AI control of an authored Grand airlock through a powered camera.

use crucible_access::{AccessDoor, AccessReader, open_powered_door_from_rule, set_door_locked};
use crucible_device_network::{
    DeviceSignal, Direction, connect_ports, enqueue_signal, register_port, route_signal,
    unregister_port,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_map::{
    LoadedMap, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place,
    set_parent_with, spawn_at,
};
use crucible_physics::ecs::Fixtures;
use crucible_players::{ConnectionId, NetUserId};
use crucible_power_grid::{PowerLoad, is_load_powered};
use crucible_replication::{
    ClientEventReceived, EventTarget, InputControl, NeutralValue as N, send_network_event,
};
use crucible_roles::{
    AdmissionContext, ParticipantAdmitted, RoleSpawnPoint, SpawnKind, bound_input_owner,
    character_info,
};

type Origin = (ConnectionId, InputControl);

pub(crate) const ROLE: &str = "StationAi";
pub(crate) const SLOTS: &str = "StationGrandSiliconRoles";
pub(crate) const CAMERA_ID: &str = "medbay-north";
const CAMERA: &str = "CrucibleGrandSiliconCamera";
pub(crate) const CONTROL: &str = "station.silicon.control";
pub(crate) const REPORT: &str = "station.silicon.report";
pub(crate) const CORE_OUT: &str = "silicon-control";
pub(crate) const CAMERA_IN: &str = "silicon-camera-control";
pub(crate) const CAMERA_OUT: &str = "silicon-door-control";
pub(crate) const DOOR_IN: &str = "silicon-door-input";
pub(crate) const DOOR_FILE_UID: u32 = 3425;
const DOOR_POSITION: Vec2 = Vec2::new(14.5, 36.5);
const CAMERA_POSITION: Vec2 = Vec2::new(14.5, 37.5);
pub(crate) const CORE_POSITION: Vec2 = Vec2::new(79.5, 73.5);
pub(crate) const REQUEST_WINDOW: u32 = 6;
const VIEW_WINDOW: u32 = 600;

struct Enabled;

#[derive(Default)]
struct Core;
impl Component for Core {}

struct Camera;
impl Component for Camera {}

struct DoorReceiver;
impl Component for DoorReceiver {}

#[derive(Clone, Copy)]
pub(crate) struct Site {
    pub(crate) round: u32,
    pub(crate) grid: EntityUid,
    pub(crate) camera: EntityUid,
    pub(crate) door: EntityUid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    View,
    Bolt,
    Unbolt,
    Open,
}

impl Operation {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "view" => Some(Self::View),
            "bolt" => Some(Self::Bolt),
            "unbolt" => Some(Self::Unbolt),
            "open" => Some(Self::Open),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Bolt => "bolt",
            Self::Unbolt => "unbolt",
            Self::Open => "open",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct View {
    origin: Origin,
    pub(crate) expires: Tick,
}

#[derive(Clone, Copy)]
pub(crate) struct Request {
    origin: Origin,
    serial: u64,
    operation: Operation,
    expires: Tick,
    relayed: bool,
}

pub(crate) struct Circuit {
    pub(crate) site: Site,
    pub(crate) core: Option<EntityUid>,
    serial: u64,
    pub(crate) view: Option<View>,
    pub(crate) pending: Option<Request>,
}

#[allow(dead_code)] // The built-in launcher opts in at registration.
pub(crate) fn enable(ctx: &mut RegisterContext<'_>) {
    ctx.resource(Enabled);
}

#[allow(dead_code)] // The installed scenario opts in after launch.
pub(crate) fn enable_in_world(world: &mut World) {
    world.insert_resource(Enabled);
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
}

pub(crate) fn is_core(world: &World, body: EntityUid) -> bool {
    world.has::<Core>(body)
}

pub(crate) fn located(world: &World, entity: EntityUid, grid: EntityUid, position: Vec2) -> bool {
    !world.terminating_or_deleted(entity)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.anchored() && pose.parent() == Some(grid) && pose.local_position() == position
        })
}

fn berth(world: &World, grid: EntityUid, position: Vec2) -> bool {
    let cell = Vector2i::new(position.x.floor() as i32, position.y.floor() as i32);
    get_tile(world, grid, cell).is_some_and(|tile| !tile.is_empty())
        && !entities_on_tile(world, grid, cell)
            .into_iter()
            .any(|entity| world.has::<Fixtures>(entity))
}

pub(crate) fn install(
    world: &mut World,
    loaded: &LoadedMap,
    grid: EntityUid,
    round: u32,
    hub: &str,
) -> Result<(), String> {
    let door = loaded
        .entities
        .get(DOOR_FILE_UID)
        .ok_or("The original Grand Medbay airlock is absent")?;
    let medical_reader = world.get::<AccessReader>(door).is_some_and(|reader| {
        matches!(reader.alternatives(), [only] if only.len() == 1 && only.contains("Medical"))
    });
    if world.resource::<Circuit>().is_some()
        || !located(world, door, grid, DOOR_POSITION)
        || !world.has::<AccessDoor>(door)
        || !world.has::<PowerLoad>(door)
        || !medical_reader
        || !berth(world, grid, CORE_POSITION)
        || !berth(world, grid, CAMERA_POSITION)
    {
        return Err("Grand silicon control needs its original powered Medbay threshold and two clear berths".into());
    }
    let mut created = Vec::new();
    let mut door_port = false;
    let result = (|| {
        let camera = world
            .spawn_prototype(CAMERA)
            .map_err(|error| error.to_string())?;
        created.push(camera);
        if world.has::<Transform>(camera) {
            set_parent_with(world, camera, grid, CAMERA_POSITION, 0.0)
                .map_err(|error| error.to_string())?;
        } else {
            place(world, camera, Some(grid), CAMERA_POSITION, 0.0)
                .map_err(|error| error.to_string())?;
        }
        anchor(world, camera).map_err(|error| error.to_string())?;
        world
            .add_component(camera, Camera)
            .map_err(|error| error.to_string())?;
        register_port(world, camera, CAMERA_IN, Direction::Input)
            .map_err(|error| error.to_string())?;
        register_port(world, camera, CAMERA_OUT, Direction::Output)
            .map_err(|error| error.to_string())?;
        register_port(world, door, DOOR_IN, Direction::Input).map_err(|error| error.to_string())?;
        door_port = true;
        connect_ports(world, camera, CAMERA_OUT, door, DOOR_IN)
            .map_err(|error| error.to_string())?;
        for kind in [SpawnKind::RoundStart, SpawnKind::LateJoin] {
            let spawn = spawn_at(world, grid, CORE_POSITION).map_err(|error| error.to_string())?;
            created.push(spawn);
            world
                .add_component(spawn, RoleSpawnPoint::new(hub, kind, Some(ROLE.into())))
                .map_err(|error| error.to_string())?;
        }
        world
            .add_component(door, DoorReceiver)
            .map_err(|error| error.to_string())?;
        Ok(Site {
            round,
            grid,
            camera,
            door,
        })
    })();
    match result {
        Ok(site) => {
            world.insert_resource(Circuit {
                site,
                core: None,
                serial: 0,
                view: None,
                pending: None,
            });
            Ok(())
        }
        Err(error) => {
            if door_port {
                let _ = unregister_port(world, door, DOOR_IN);
            }
            for entity in created {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

fn attach_core(world: &mut World, event: &ParticipantAdmitted) -> Result<(), String> {
    let core = event.admission.body;
    let state = world
        .resource::<Circuit>()
        .ok_or("missing Grand silicon circuit")?;
    let site = state.site;
    if state.core.is_some()
        || site.round != event.context.round
        || !world.get::<Transform>(core).is_some_and(|pose| {
            pose.parent() == Some(site.grid) && pose.local_position() == CORE_POSITION
        })
    {
        return Err("invalid Grand silicon role berth".into());
    }
    anchor(world, core).map_err(|error| error.to_string())?;
    register_port(world, core, CORE_OUT, Direction::Output).map_err(|error| error.to_string())?;
    if let Err(error) = connect_ports(world, core, CORE_OUT, site.camera, CAMERA_IN) {
        let _ = unregister_port(world, core, CORE_OUT);
        return Err(error.to_string());
    }
    world.resource_mut::<Circuit>().unwrap().core = Some(core);
    Ok(())
}

pub(crate) fn only_route(
    world: &World,
    source: EntityUid,
    output: &str,
    target: EntityUid,
    input: &str,
) -> bool {
    route_signal(world, source, output, &[]).is_ok_and(|deliveries| {
        matches!(deliveries.as_slice(), [delivery] if delivery.target == target && delivery.port == input)
    })
}

pub(crate) fn operator(world: &World, state: &Circuit, origin: Origin) -> Option<NetUserId> {
    let core = state.core?;
    let site = state.site;
    let user = bound_input_owner(world, core, origin)?;
    let context = AdmissionContext::capture(world, user, origin.0).ok()?;
    let assignment = character_info(world, &context, core).ok()?;
    (assignment.job.as_deref() == Some(ROLE)
        && is_core(world, core)
        && world.resource::<CurrentRoundPhase>().is_some_and(|phase| {
            phase.round == site.round
                && phase.phase == RoundPhase::InRound
                && crucible_rounds::active_preset(world) == Some("StationGrand")
        })
        && located(world, core, site.grid, CORE_POSITION)
        && located(world, site.camera, site.grid, CAMERA_POSITION)
        && located(world, site.door, site.grid, DOOR_POSITION)
        && [core, site.camera, site.door]
            .into_iter()
            .all(|entity| is_load_powered(world, entity))
        && only_route(world, core, CORE_OUT, site.camera, CAMERA_IN)
        && only_route(world, site.camera, CAMERA_OUT, site.door, DOOR_IN))
    .then(|| user.clone())
}

fn view_allows(state: &Circuit, operation: Operation, origin: Origin, now: Tick) -> bool {
    operation == Operation::View
        || state
            .view
            .is_some_and(|view| view.origin == origin && now <= view.expires)
}

fn submit(world: &mut World, actor: EntityUid, input: &ClientEventReceived) -> Option<()> {
    let origin = input.origin?;
    let state = world.resource::<Circuit>()?;
    let now = world.current_tick();
    if input.event.name.as_ref() != CONTROL || state.core != Some(actor) || state.pending.is_some()
    {
        return None;
    }
    let (N::Str(camera), N::Str(operation)) = (
        input.event.value.field("camera")?,
        input.event.value.field("operation")?,
    ) else {
        return None;
    };
    let operation = Operation::parse(operation)?;
    if camera.as_ref() != CAMERA_ID || !view_allows(state, operation, origin, now) {
        return None;
    }
    operator(world, state, origin)?;
    let serial = state.serial.checked_add(1)?;
    let expires = Tick(now.0.checked_add(REQUEST_WINDOW)?);
    if enqueue_signal(world, actor, CORE_OUT, &serial.to_le_bytes()) != Ok(1) {
        return None;
    }
    let state = world.resource_mut::<Circuit>()?;
    state.serial = serial;
    state.pending = Some(Request {
        origin,
        serial,
        operation,
        expires,
        relayed: false,
    });
    Some(())
}

fn relay(world: &mut World, camera: EntityUid, input: &DeviceSignal) -> Option<()> {
    let state = world.resource::<Circuit>()?;
    let request = state.pending?;
    let now = world.current_tick();
    if state.site.camera != camera
        || state.core != Some(input.source)
        || input.port != CAMERA_IN
        || request.relayed
        || input.payload.as_slice() != request.serial.to_le_bytes()
        || request.expires < now
        || !view_allows(state, request.operation, request.origin, now)
    {
        return None;
    }
    operator(world, state, request.origin)?;
    if enqueue_signal(world, camera, CAMERA_OUT, &input.payload) != Ok(1) {
        return None;
    }
    world.resource_mut::<Circuit>()?.pending.as_mut()?.relayed = true;
    Some(())
}

fn finish(world: &mut World, door: EntityUid, input: &DeviceSignal) -> Option<()> {
    let state = world.resource::<Circuit>()?;
    let site = state.site;
    let request = state.pending?;
    let now = world.current_tick();
    if site.door != door
        || site.camera != input.source
        || input.port != DOOR_IN
        || !request.relayed
        || input.payload.as_slice() != request.serial.to_le_bytes()
        || request.expires < now
        || !view_allows(state, request.operation, request.origin, now)
    {
        return None;
    }
    let user = operator(world, state, request.origin)?;
    let camera_net = world.net_entity(site.camera)?;
    let door_net = world.net_entity(door)?;
    let previous = *world.get::<AccessDoor>(door)?;
    world.resource_mut::<Circuit>()?.pending = None;
    let changed = match request.operation {
        Operation::View => {
            world.resource_mut::<Circuit>()?.view = Some(View {
                origin: request.origin,
                expires: Tick(now.0.checked_add(VIEW_WINDOW)?),
            });
            false
        }
        Operation::Bolt if !previous.is_open() && !previous.is_locked() => {
            set_door_locked(world, door, true)
        }
        Operation::Unbolt if previous.is_locked() => set_door_locked(world, door, false),
        Operation::Open => open_powered_door_from_rule(world, door, true),
        _ => false,
    };
    let observed = *world.get::<AccessDoor>(door)?;
    send_network_event(
        world,
        EventTarget::Player(user),
        REPORT,
        N::Struct(vec![
            ("camera".into(), N::str(CAMERA_ID)),
            ("cameraEntity".into(), N::Entity(camera_net)),
            ("door".into(), N::Entity(door_net)),
            ("operation".into(), N::str(request.operation.name())),
            ("open".into(), N::Bool(observed.is_open())),
            ("bolted".into(), N::Bool(observed.is_locked())),
            ("changed".into(), N::Bool(changed)),
        ]),
    );
    Some(())
}

struct GrandSilicon;

impl System for GrandSilicon {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            if event.admission.public_role.as_deref() == Some(ROLE)
                && is_core(world, event.admission.body)
                && let Err(error) = attach_core(world, event)
            {
                tracing::error!(target: "station_silicon", %error, "Grand silicon core cannot join its circuit");
            }
        });
        init.subscribe::<Core, ClientEventReceived, _>(|world, actor, input| {
            let _ = submit(world, actor, input);
        });
        init.subscribe::<Camera, DeviceSignal, _>(|world, camera, event| {
            let _ = relay(world, camera, event);
        });
        init.subscribe::<DoorReceiver, DeviceSignal, _>(|world, door, event| {
            let _ = finish(world, door, event);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Circuit>()
                .is_some_and(|state| state.site.round == event.round)
            {
                let state = world.remove_resource::<Circuit>().unwrap();
                let _ = unregister_port(world, state.site.door, DOOR_IN);
                world.remove_component::<DoorReceiver>(state.site.door);
                world.delete(state.site.camera);
                if let Some(core) = state.core {
                    let _ = unregister_port(world, core, CORE_OUT);
                }
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(state) = world.resource::<Circuit>() else {
            return;
        };
        let now = world.current_tick();
        let invalid_request = state.pending.is_some_and(|pending| {
            pending.expires < now
                || !view_allows(state, pending.operation, pending.origin, now)
                || operator(world, state, pending.origin).is_none()
        });
        let invalid_view = state.view.is_some_and(|view| {
            invalid_request || view.expires < now || operator(world, state, view.origin).is_none()
        });
        if invalid_request || invalid_view {
            let state = world.resource_mut::<Circuit>().unwrap();
            if invalid_request {
                state.pending = None;
            }
            if invalid_view {
                state.view = None;
            }
        }
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Core>::new("StationSiliconCore").from_default());
    ctx.component(ComponentSpec::<Camera>::new("StationSiliconCamera").persisted(false));
    ctx.component(
        ComponentSpec::<DoorReceiver>::new("StationSiliconDoorReceiver").persisted(false),
    );
    ctx.system(GrandSilicon);
}
