use std::num::NonZeroU32;

use crucible_access::{AccessDoor, AccessReader, check_worn_access};
use crucible_device_network::{
    DeviceSignal, DeviceTimerOutcome, Direction, TimerResult, connect_ports, enqueue_signal,
    install_device_timer, register_port, route_signal, unregister_port,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
};
use crucible_loop::TickPhase;
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_replication::{ButtonState, InputCommandReceived};

use crucible_roles::bound_input_owner as bound_owner;

use self::station_grand_chemistry::{current_round, mount};
use super::station_device_input::device_use_tick_is_current;

pub(crate) const TIMER_PROTOTYPE: &str = "CrucibleGrandBrigTimer";
const DOOR_POSITION: Vec2 = Vec2::new(47.5, 15.5);
const BATON_POSITION: Vec2 = Vec2::new(43.5, 16.5);
const TIMER_POSITION: Vec2 = Vec2::new(49.5, 17.5);
const TIMER_CELL: Vector2i = Vector2i::new(49, 17);
const ARM_PORT: &str = "brig-arm";
const TRIGGER_PORT: &str = "trigger";
const TIMER_OUTPUT: &str = "out";
const RELEASE_PORT: &str = "brig-release";
const DELAY: NonZeroU32 = NonZeroU32::new(90).unwrap();
// The two directed deliveries each require a later input phase.
const DELIVERY_WINDOW: u32 = 4;
const RANGE: f32 = 1.5;

struct Enabled;

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
}

#[derive(Clone, Copy)]
struct Site {
    round: u32,
    map: EntityUid,
    grid: EntityUid,
    timer: EntityUid,
    door: EntityUid,
    reader: u64,
}

#[derive(Clone, Copy)]
struct Deadline {
    earliest: Tick,
    latest: Tick,
    enqueued: Option<Tick>,
}

struct BrigTimer {
    site: Site,
    deadline: Option<Deadline>,
    native: Option<native::Witness>,
}

impl Component for BrigTimer {}

struct ReleaseInput(EntityUid);

impl Component for ReleaseInput {}

struct BrigBaton(Site);

impl Component for BrigBaton {}

fn anchored_at(world: &World, site: Site, uid: EntityUid, position: Vec2) -> bool {
    !world.terminating_or_deleted(uid)
        && world.get::<Transform>(uid).is_some_and(|transform| {
            transform.parent() == Some(site.grid)
                && transform.map_uid() == Some(site.map)
                && transform.anchored()
                && transform.local_position() == position
        })
}

fn brig_reader(world: &World, door: EntityUid) -> Option<u64> {
    let reader = world.get::<AccessReader>(door)?;
    matches!(reader.alternatives(), [only] if only.len() == 1 && only.contains("Brig"))
        .then_some(reader.identity())
}

fn live_site(world: &World, site: Site) -> bool {
    current_round(world) == Some(site.round)
        && brig_reader(world, site.door) == Some(site.reader)
        && anchored_at(world, site, site.timer, TIMER_POSITION)
        && anchored_at(world, site, site.door, DOOR_POSITION)
        && world
            .get::<ReleaseInput>(site.door)
            .is_some_and(|input| input.0 == site.timer)
}

pub(crate) fn allows_baton_stun(world: &World, actor: EntityUid, weapon: EntityUid) -> bool {
    world.get::<BrigBaton>(weapon).is_some_and(|baton| {
        let site = baton.0;
        live_site(world, site)
            && world.has::<BrigTimer>(site.timer)
            && world
                .get::<Transform>(actor)
                .is_some_and(|pose| pose.grid_uid() == Some(site.grid))
            && check_worn_access(world, actor, site.door)
    })
}

fn exact_route(
    world: &World,
    source: EntityUid,
    output: &str,
    target: EntityUid,
    port: &str,
) -> bool {
    route_signal(world, source, output, &[1]).is_ok_and(|deliveries| {
        matches!(deliveries.as_slice(), [delivery] if delivery.target == target && delivery.port == port)
    })
}

pub(crate) fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
    door: EntityUid,
    baton: EntityUid,
) -> Result<(), String> {
    let reader =
        brig_reader(world, door).ok_or("Grand brig door needs its original Brig reader")?;
    let mut site = Site {
        map,
        grid,
        round,
        timer: door,
        door,
        reader,
    };
    if !anchored_at(world, site, door, DOOR_POSITION)
        || !world.has::<AccessDoor>(door)
        || !world.has::<crucible_power_grid::PowerLoad>(door)
        || world.has::<ReleaseInput>(door)
    {
        return Err("Grand brig timer requires the original west brig airlock".into());
    }
    if world.entity_meta(baton).and_then(|meta| meta.prototype()) != Some("Stunbaton")
        || !world.get::<Transform>(baton).is_some_and(|pose| {
            pose.parent() == Some(grid)
                && pose.local_position() == BATON_POSITION
                && !pose.anchored()
        })
        || world.has::<BrigBaton>(baton)
    {
        return Err("Grand brig timer requires the original security supply baton".into());
    }
    let floor = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand brig timer requires FloorSteel")?;
    if get_tile(world, grid, TIMER_CELL).is_none_or(|tile| tile.type_id != floor)
        || !entities_on_tile(world, grid, TIMER_CELL).is_empty()
    {
        return Err("Grand brig timer requires a free deck tile at (49, 17)".into());
    }

    let mut created = Vec::new();
    let mut registered_receiver = false;
    let mut added_receiver = false;
    let result = (|| {
        site.timer = mount(
            world,
            &mut created,
            grid,
            TIMER_PROTOTYPE,
            TIMER_POSITION,
            true,
        )?;
        let witness = native::present(world, site, baton)?;
        install_device_timer(world, site.timer, DELAY).map_err(|error| error.to_string())?;
        register_port(world, site.timer, ARM_PORT, Direction::Output)
            .map_err(|error| error.to_string())?;
        register_port(world, door, RELEASE_PORT, Direction::Input)
            .map_err(|error| error.to_string())?;
        registered_receiver = true;
        world
            .add_component(door, ReleaseInput(site.timer))
            .map_err(|error| error.to_string())?;
        added_receiver = true;
        connect_ports(world, site.timer, ARM_PORT, site.timer, TRIGGER_PORT)
            .map_err(|error| error.to_string())?;
        connect_ports(world, site.timer, TIMER_OUTPUT, door, RELEASE_PORT)
            .map_err(|error| error.to_string())?;
        world
            .add_component(
                site.timer,
                BrigTimer {
                    site,
                    deadline: None,
                    native: witness,
                },
            )
            .map_err(|error| error.to_string())?;
        world
            .add_component(baton, BrigBaton(site))
            .map_err(|error| error.to_string())?;
        if let Some(witness) = witness {
            native::installed(world, site, witness);
        }
        Ok(())
    })();
    if result.is_err() {
        if added_receiver {
            world.remove_component::<ReleaseInput>(door);
        }
        if registered_receiver {
            let _ = unregister_port(world, door, RELEASE_PORT);
        }
        for entity in created {
            world.delete(entity);
        }
    }
    result
}

fn arm(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let timer = world.entity_by_net(input.target?)?;
    let state = world.get::<BrigTimer>(timer)?;
    let now = world.current_tick();
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !device_use_tick_is_current(now, input.client_tick)
        || state
            .deadline
            .is_some_and(|deadline| now <= deadline.latest)
    {
        return None;
    }
    let site = state.site;
    let witness = state.native.is_some();
    bound_owner(world, actor, input.origin?)?;
    if !live_site(world, site)
        || !world
            .get::<AccessDoor>(site.door)
            .is_some_and(|door| !door.is_open())
        || !check_worn_access(world, actor, site.door)
        || world.get::<Transform>(actor)?.grid_uid() != Some(site.grid)
        || active_hand_item(world, actor) != Ok(None)
        || !exact_route(world, timer, ARM_PORT, timer, TRIGGER_PORT)
        || !exact_route(world, timer, TIMER_OUTPUT, site.door, RELEASE_PORT)
    {
        return None;
    }
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target: timer,
            kind: InteractionKind::Hand,
            range: RANGE,
        },
    )
    .ok()?;
    let earliest = Tick(now.0.checked_add(DELAY.get())?);
    let latest = Tick(earliest.0.checked_add(DELIVERY_WINDOW)?);
    if enqueue_signal(world, timer, ARM_PORT, &[1]) != Ok(1) {
        return None;
    }
    let deadline = Deadline {
        earliest,
        latest,
        enqueued: None,
    };
    world.get_mut::<BrigTimer>(timer)?.deadline = Some(deadline);
    if witness {
        native::timer(world, site, deadline, "armed", Some(actor));
    }
    Some(())
}

fn record_output(world: &mut World, timer: EntityUid, outcome: &DeviceTimerOutcome) -> Option<()> {
    let now = world.current_tick();
    let (site, witness, deadline) = {
        let state = world.get_mut::<BrigTimer>(timer)?;
        let mut deadline = state.deadline.take()?;
        if outcome.result != (TimerResult::Enqueued { targets: 1 })
            || !(deadline.earliest..deadline.latest).contains(&now)
        {
            return Some(());
        }
        deadline.enqueued = Some(now);
        state.deadline = Some(deadline);
        (state.site, state.native.is_some(), deadline)
    };
    if witness {
        native::timer(world, site, deadline, "output", None);
    }
    Some(())
}

fn release(world: &mut World, door: EntityUid, signal: &DeviceSignal) -> Option<()> {
    let timer = world.get::<ReleaseInput>(door)?.0;
    if signal.source != timer || signal.port != RELEASE_PORT || signal.payload.as_slice() != [1] {
        return None;
    }
    let state = world.get::<BrigTimer>(timer)?;
    let site = state.site;
    let deadline = state.deadline?;
    let now = world.current_tick();
    if !deadline
        .enqueued
        .is_some_and(|tick| tick < now && now <= deadline.latest)
        || site.door != door
        || !live_site(world, site)
        || !exact_route(world, timer, TIMER_OUTPUT, door, RELEASE_PORT)
    {
        return None;
    }
    let witness = state.native.is_some();
    world.get_mut::<BrigTimer>(timer)?.deadline = None;
    let opened = crucible_access::open_powered_door_from_rule(world, door, true);
    if opened && witness {
        native::timer(world, site, deadline, "released", None);
    }
    opened.then_some(())
}

struct BrigTimerSystem;

impl System for BrigTimerSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            native::input(world, actor, input);
            let _ = arm(world, actor, input);
        });
        init.subscribe_broadcast::<crucible_combat::CombatResolved, _>(|world, event| {
            native::observe_hit(world, event);
        });
        init.subscribe::<BrigTimer, DeviceTimerOutcome, _>(|world, timer, outcome| {
            let _ = record_output(world, timer, outcome);
        });
        init.subscribe::<ReleaseInput, DeviceSignal, _>(|world, door, signal| {
            let _ = release(world, door, signal);
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(crucible_ext::ComponentSpec::<BrigTimer>::new(
        "StationGrandBrigTimer",
    ));
    ctx.component(crucible_ext::ComponentSpec::<ReleaseInput>::new(
        "StationGrandBrigRelease",
    ));
    ctx.component(crucible_ext::ComponentSpec::<BrigBaton>::new(
        "StationGrandBrigBaton",
    ));
    ctx.system(BrigTimerSystem).tick_phase(
        TickPhase::PostPhysics,
        "station.grand_brig_witness",
        native::observe,
    );
}
