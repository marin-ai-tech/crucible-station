//! Opt-in, server-side close-only device input. No alarm source is implied.
use crucible_access::{AccessDoor, DoorStateChanged, close_door_from_rule};
use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, Tick, World};
use crucible_environment::CellKey;
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_map::{MapGrid, Transform};
use std::sync::Arc;

use crate::ecs_bridge::{register_input_guarded, register_output_guarded};

use crate::{BridgeError, DeviceSignal, connect_ports, unregister_port};

pub(crate) const INPUT: &str = "close";

/// Marker for an explicitly installed, close-only device input.
pub struct DeviceDoorCloseSink {
    identity: Arc<()>,
    active: bool,
    /// The close signal that keeps the door closed since its last closing: the source device and
    /// the tick of the delivery. Cleared when the door opens.
    closed_by: Option<(EntityUid, Tick)>,
}
impl Component for DeviceDoorCloseSink {}

/// What sent the close signal that keeps a door closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseSource {
    /// A pressure alarm on a seal (`DevicePressureAlarm`).
    Pressure,
    /// A fire alarm of a fire scope (`DeviceFireAlarm`).
    Fire,
    /// Any other device output linked to the close input, for example a switch.
    Other,
}

/// Why a door with a live close input is closed now ([`close_cause`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseCause {
    /// The device whose signal closed the door.
    pub source: EntityUid,
    pub kind: CloseSource,
    /// The two cells of the seal a pressure alarm watches; `None` for other sources.
    pub cells: Option<[CellKey; 2]>,
    /// The tick the close signal was delivered.
    pub tick: Tick,
}

/// The door has an explicitly installed, live close input (for example a firelock wired to an
/// alarm). Read-only.
pub fn has_live_close_input(world: &World, door: EntityUid) -> bool {
    is_live_close_sink(world, door)
}

/// The last close signal that keeps a door with a live close input closed: its source, the kind of
/// that source and, for a pressure alarm, the two cells of its seal. `None` when the door is open,
/// has no live close input, or was closed by hand since the last signal. Read-only.
pub fn close_cause(world: &World, door: EntityUid) -> Option<CloseCause> {
    if !is_live_close_sink(world, door) || world.get::<AccessDoor>(door)?.is_open() {
        return None;
    }
    let (source, tick) = world.get::<DeviceDoorCloseSink>(door)?.closed_by?;
    let (kind, cells) = if let Some(cells) = crate::pressure_alarm::watched_cells(world, source) {
        (CloseSource::Pressure, Some(cells))
    } else if world.has::<crate::DeviceFireAlarm>(source) {
        (CloseSource::Fire, None)
    } else {
        (CloseSource::Other, None)
    };
    Some(CloseCause {
        source,
        kind,
        cells,
        tick,
    })
}

pub(crate) fn is_live_close_sink(world: &World, uid: EntityUid) -> bool {
    !world.terminating_or_deleted(uid)
        && world.has::<AccessDoor>(uid)
        && world
            .get::<DeviceDoorCloseSink>(uid)
            .is_some_and(|sink| sink.active)
}

pub(crate) fn anchor_cell(world: &World, entity: EntityUid) -> Option<CellKey> {
    let pose = world.get::<Transform>(entity)?;
    let grid = pose.grid_uid()?;
    let point = pose.local_position();
    if !pose.anchored()
        || pose.parent() != Some(grid)
        || !point.x.is_finite()
        || !point.y.is_finite()
    {
        return None;
    }
    Some(CellKey::new(grid, MapGrid::tile_indices(point)))
}

/// Wire a newly registered output to one existing close input.
pub(crate) fn wire_close_output_guarded(
    world: &mut World,
    source: EntityUid,
    output: &str,
    target: EntityUid,
    still_valid: impl Fn(&World, EntityUid) -> bool,
) -> Result<(), BridgeError> {
    register_output_guarded(world, source, output, still_valid)?;
    connect_ports(world, source, output, target, INPUT).inspect_err(|_| {
        let _ = unregister_port(world, source, output);
    })?;
    Ok(())
}

/// Optional adapter; it does not install or wire devices automatically.
pub struct DeviceDoorCloseModule;
impl CoreModule for DeviceDoorCloseModule {
    fn id(&self) -> &'static str {
        "device-door-close"
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["device-network", "access"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(ComponentSpec::<DeviceDoorCloseSink>::new(
            "DeviceDoorCloseSink",
        ));
        ctx.system(DoorCloseSystem);
    }
}

/// Register the input and marker on a live existing access door.
pub fn install_door_close_sink(world: &mut World, uid: EntityUid) -> Result<(), BridgeError> {
    if world.terminating_or_deleted(uid) || !world.has::<AccessDoor>(uid) {
        return Err(BridgeError::EntityUnavailable);
    }
    if world.has::<DeviceDoorCloseSink>(uid) {
        return Err(BridgeError::Component(
            "door close sink already installed".into(),
        ));
    }
    let identity = Arc::new(());
    world
        .add_component(
            uid,
            DeviceDoorCloseSink {
                identity: Arc::clone(&identity),
                active: false,
                closed_by: None,
            },
        )
        .map_err(|error| BridgeError::Component(error.to_string()))?;
    let still_ours = |world: &World, uid: EntityUid| {
        !world.terminating_or_deleted(uid)
            && world.has::<AccessDoor>(uid)
            && world
                .get::<DeviceDoorCloseSink>(uid)
                .is_some_and(|sink| Arc::ptr_eq(&sink.identity, &identity) && !sink.active)
    };
    if !still_ours(world, uid) {
        if world
            .get::<DeviceDoorCloseSink>(uid)
            .is_some_and(|sink| Arc::ptr_eq(&sink.identity, &identity) && !sink.active)
        {
            world.remove_component::<DeviceDoorCloseSink>(uid);
        }
        return Err(BridgeError::EntityUnavailable);
    }
    if let Err(error) = register_input_guarded(world, uid, INPUT, still_ours) {
        // Only remove our own inactive marker; never affect another installation.
        if world
            .get::<DeviceDoorCloseSink>(uid)
            .is_some_and(|sink| Arc::ptr_eq(&sink.identity, &identity) && !sink.active)
        {
            world.remove_component::<DeviceDoorCloseSink>(uid);
        }
        return Err(error);
    }
    // Registration performs its final check and publishes without callbacks;
    // no other code can replace the private marker before this activation.
    world
        .get_mut::<DeviceDoorCloseSink>(uid)
        .expect("validated marker")
        .active = true;
    Ok(())
}

struct DoorCloseSystem;
impl System for DoorCloseSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<crucible_loop::RoundRestartCleanup, _>(|world, _| {
            for uid in world.query::<DeviceDoorCloseSink>().into_snapshot() {
                if let Some(sink) = world.get_mut::<DeviceDoorCloseSink>(uid) {
                    sink.active = false;
                    sink.closed_by = None;
                }
            }
        });
        init.subscribe::<DeviceDoorCloseSink, DeviceSignal, _>(|world, uid, event| {
            if event.port == INPUT
                && event.payload.as_slice() == [1]
                && !world.terminating_or_deleted(uid)
                && world
                    .get::<DeviceDoorCloseSink>(uid)
                    .is_some_and(|sink| sink.active)
            {
                // Existing door path checks the live lock, fixtures and occupancy.
                let closed = close_door_from_rule(world, uid).is_ok()
                    && world
                        .get::<AccessDoor>(uid)
                        .is_some_and(|door| !door.is_open());
                let tick = world.current_tick();
                if closed
                    && let Some(sink) = world.get_mut::<DeviceDoorCloseSink>(uid)
                    && sink.closed_by.is_none()
                {
                    sink.closed_by = Some((event.source, tick));
                }
            }
        });
        init.subscribe::<DeviceDoorCloseSink, DoorStateChanged, _>(|world, uid, event| {
            if event.open
                && let Some(sink) = world.get_mut::<DeviceDoorCloseSink>(uid)
            {
                sink.closed_by = None;
            }
        });
        init.subscribe::<AccessDoor, ComponentRemove, _>(|world, uid, _| {
            let active = world
                .get::<DeviceDoorCloseSink>(uid)
                .is_some_and(|sink| sink.active);
            if active {
                if let Some(sink) = world.get_mut::<DeviceDoorCloseSink>(uid) {
                    sink.active = false;
                }
                let _ = unregister_port(world, uid, INPUT);
            }
        });
        init.subscribe::<DeviceDoorCloseSink, ComponentRemove, _>(|world, uid, _| {
            if world
                .get::<DeviceDoorCloseSink>(uid)
                .is_some_and(|sink| sink.active)
            {
                let _ = unregister_port(world, uid, INPUT);
            }
        });
    }
}
