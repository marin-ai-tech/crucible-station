//! Explicitly installed contact sensor; never enabled by a preset.
use crate::ecs_bridge::{network_revision, register_output_guarded};
use crate::{BridgeError, enqueue_signal, unregister_port};
use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_loop::{RoundRestartCleanup, TickPhase};
use crucible_physics::ecs::{EndSensorCollide, Fixtures, Physics, StartSensorCollide};
use std::collections::{BTreeMap, BTreeSet};

const MAX_SENSORS: usize = 128;
const MAX_CONTACTS: usize = 128;
const MAX_ATTEMPTS: usize = 32;
type Contact = (EntityUid, u32, u32);

/// Runtime marker. Install before adding Physics; fields are intentionally private.
pub struct DevicePresenceSensor {
    generation: u64,
    active: bool,
    contacts: BTreeSet<Contact>,
    fault: bool,
    pending: bool,
}
impl Component for DevicePresenceSensor {}
struct PresenceTarget {
    generation: u64,
    active: bool,
}
impl Component for PresenceTarget {}
#[derive(Default)]
struct SensorRegistry {
    generation: u64,
    sensors: BTreeMap<EntityUid, u64>,
    revision: Option<u64>,
    cursor: Option<EntityUid>,
}

/// Observable server state; enqueueing is not a delivery receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresenceSnapshot {
    pub occupied: bool,
    pub fault: bool,
    pub pending: bool,
    pub tracked_contacts: usize,
}
pub fn presence_snapshot(world: &World, uid: EntityUid) -> Option<PresenceSnapshot> {
    let sensor = world.get::<DevicePresenceSensor>(uid)?;
    if !sensor.active {
        return None;
    }
    Some(PresenceSnapshot {
        occupied: sensor.fault || !sensor.contacts.is_empty(),
        fault: sensor.fault,
        pending: sensor.pending,
        tracked_contacts: sensor.contacts.len(),
    })
}

/// Separately enabled server-only sensor module.
pub struct DevicePresenceSensorModule;
impl CoreModule for DevicePresenceSensorModule {
    fn id(&self) -> &'static str {
        "device-presence-sensor"
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["device-network", "physics"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.resource(SensorRegistry::default());
        ctx.component(ComponentSpec::<DevicePresenceSensor>::new(
            "DevicePresenceSensor",
        ));
        ctx.component(ComponentSpec::<PresenceTarget>::new("DevicePresenceTarget"));
        ctx.system(SensorSystem);
        ctx.tick_phase(TickPhase::PostPhysics, "device-presence.flush", flush);
    }
}

struct SensorSystem;
impl System for SensorSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<DevicePresenceSensor, StartSensorCollide, _>(|world, uid, event| {
            if uid != event.our_entity
                || uid == event.other_entity
                || world.terminating_or_deleted(event.other_entity)
                || !world
                    .get::<PresenceTarget>(event.other_entity)
                    .is_some_and(|target| target.active)
            {
                return;
            }
            let non_hard = world
                .get::<Fixtures>(uid)
                .and_then(|f| f.fixtures.get(event.our_fixture as usize))
                .is_some_and(|(_, f)| !f.hard);
            if !non_hard {
                return;
            }
            if let Some(sensor) = world.get_mut::<DevicePresenceSensor>(uid) {
                if !sensor.active {
                    return;
                }
                let before = sensor.fault || !sensor.contacts.is_empty();
                let key = (event.other_entity, event.our_fixture, event.other_fixture);
                if !sensor.contacts.contains(&key) && sensor.contacts.len() >= MAX_CONTACTS {
                    sensor.fault = true;
                } else {
                    sensor.contacts.insert(key);
                }
                if before != (sensor.fault || !sensor.contacts.is_empty()) {
                    sensor.pending = true;
                }
            }
        });
        init.subscribe::<DevicePresenceSensor, EndSensorCollide, _>(|world, uid, event| {
            if uid != event.our_entity {
                return;
            }
            if let Some(sensor) = world.get_mut::<DevicePresenceSensor>(uid) {
                let before = sensor.fault || !sensor.contacts.is_empty();
                sensor.contacts.remove(&(
                    event.other_entity,
                    event.our_fixture,
                    event.other_fixture,
                ));
                if sensor.active && before != (sensor.fault || !sensor.contacts.is_empty()) {
                    sensor.pending = true;
                }
            }
        });
        init.subscribe::<PresenceTarget, ComponentRemove, _>(|world, target, _| {
            let sensors: Vec<_> = world
                .resource::<SensorRegistry>()
                .map(|r| r.sensors.keys().copied().collect())
                .unwrap_or_default();
            for uid in sensors {
                if let Some(sensor) = world.get_mut::<DevicePresenceSensor>(uid) {
                    let before = sensor.fault || !sensor.contacts.is_empty();
                    sensor.contacts.retain(|(other, _, _)| *other != target);
                    if sensor.active && before != (sensor.fault || !sensor.contacts.is_empty()) {
                        sensor.pending = true;
                    }
                }
            }
        });
        init.subscribe::<DevicePresenceSensor, ComponentRemove, _>(|world, uid, _| {
            let active = world
                .get::<DevicePresenceSensor>(uid)
                .is_some_and(|s| s.active);
            if let Some(registry) = world.resource_mut::<SensorRegistry>() {
                registry.sensors.remove(&uid);
            }
            if active {
                let _ = unregister_port(world, uid, "out");
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            let sensors = world
                .resource_mut::<SensorRegistry>()
                .map(|r| {
                    r.revision = None;
                    r.cursor = None;
                    std::mem::take(&mut r.sensors)
                })
                .unwrap_or_default();
            for uid in sensors.keys() {
                if let Some(sensor) = world.get_mut::<DevicePresenceSensor>(*uid) {
                    sensor.active = false;
                    sensor.contacts.clear();
                    sensor.pending = false;
                    sensor.fault = false;
                }
            }
        });
    }
}

/// Mark a target before adding Physics. Existing contacts are not enumerated.
pub fn install_presence_target(world: &mut World, uid: EntityUid) -> Result<(), BridgeError> {
    if world.resource::<SensorRegistry>().is_none() {
        return Err(BridgeError::ModuleUnavailable);
    }
    if world.terminating_or_deleted(uid) {
        return Err(BridgeError::EntityUnavailable);
    }
    if world.has::<Physics>(uid) || world.has::<PresenceTarget>(uid) {
        return Err(BridgeError::Component(
            "target must be unmarked and have no Physics".into(),
        ));
    }
    let registry = world
        .resource_mut::<SensorRegistry>()
        .expect("module checked");
    registry.generation = registry
        .generation
        .checked_add(1)
        .ok_or(BridgeError::LimitExceeded)?;
    let generation = registry.generation;
    world
        .add_component(
            uid,
            PresenceTarget {
                generation,
                active: false,
            },
        )
        .map_err(|e| BridgeError::Component(e.to_string()))?;
    if world.terminating_or_deleted(uid)
        || world.has::<Physics>(uid)
        || !world
            .get::<PresenceTarget>(uid)
            .is_some_and(|target| target.generation == generation && !target.active)
    {
        if world
            .get::<PresenceTarget>(uid)
            .is_some_and(|target| target.generation == generation && !target.active)
        {
            world.remove_component::<PresenceTarget>(uid);
        }
        return Err(BridgeError::EntityUnavailable);
    }
    world
        .get_mut::<PresenceTarget>(uid)
        .expect("target revalidated")
        .active = true;
    Ok(())
}

/// Install before adding Physics, then add a non-hard fixture before the next physics tick.
pub fn install_presence_sensor(world: &mut World, uid: EntityUid) -> Result<(), BridgeError> {
    if world.terminating_or_deleted(uid) {
        return Err(BridgeError::EntityUnavailable);
    }
    if world.has::<Physics>(uid) || world.has::<DevicePresenceSensor>(uid) {
        return Err(BridgeError::Component(
            "sensor must be uninstalled and have no Physics".into(),
        ));
    }
    let registry = world
        .resource_mut::<SensorRegistry>()
        .ok_or(BridgeError::ModuleUnavailable)?;
    if registry.sensors.len() >= MAX_SENSORS {
        return Err(BridgeError::LimitExceeded);
    }
    registry.generation = registry
        .generation
        .checked_add(1)
        .ok_or(BridgeError::LimitExceeded)?;
    let generation = registry.generation;
    registry.sensors.insert(uid, generation);
    if let Err(error) = world.add_component(
        uid,
        DevicePresenceSensor {
            generation,
            active: false,
            contacts: BTreeSet::new(),
            fault: false,
            pending: false,
        },
    ) {
        if let Some(registry) = world.resource_mut::<SensorRegistry>()
            && registry.sensors.get(&uid) == Some(&generation)
        {
            registry.sensors.remove(&uid);
        }
        return Err(BridgeError::Component(error.to_string()));
    }
    let valid = |world: &World, uid| {
        !world.has::<Physics>(uid)
            && world
                .get::<DevicePresenceSensor>(uid)
                .is_some_and(|s| s.generation == generation && !s.active)
            && world
                .resource::<SensorRegistry>()
                .is_some_and(|r| r.sensors.get(&uid) == Some(&generation))
    };
    let result = if world.terminating_or_deleted(uid) || !valid(world, uid) {
        Err(BridgeError::EntityUnavailable)
    } else {
        register_output_guarded(world, uid, "out", valid)
    };
    if let Err(error) = result {
        if world
            .get::<DevicePresenceSensor>(uid)
            .is_some_and(|s| s.generation == generation && !s.active)
        {
            world.remove_component::<DevicePresenceSensor>(uid);
        }
        return Err(error);
    }
    let sensor = world
        .get_mut::<DevicePresenceSensor>(uid)
        .expect("sensor revalidated");
    sensor.active = true;
    sensor.pending = true;
    Ok(())
}

fn flush(world: &mut World, _: f32) {
    let revision = network_revision(world);
    let (all, cursor, changed) = match world.resource_mut::<SensorRegistry>() {
        Some(r) => {
            let changed = r.revision != revision;
            r.revision = revision;
            (
                r.sensors.keys().copied().collect::<Vec<_>>(),
                r.cursor,
                changed,
            )
        }
        None => return,
    };
    if changed {
        for uid in &all {
            if let Some(sensor) = world.get_mut::<DevicePresenceSensor>(*uid)
                && sensor.active
            {
                sensor.pending = true;
            }
        }
    }
    let start = cursor
        .and_then(|c| all.iter().position(|uid| *uid > c))
        .unwrap_or(0);
    let mut attempted = 0;
    for uid in all.iter().cycle().skip(start).take(all.len()) {
        let Some(snapshot) = presence_snapshot(world, *uid) else {
            continue;
        };
        if !snapshot.pending {
            continue;
        }
        attempted += 1;
        if let Some(r) = world.resource_mut::<SensorRegistry>() {
            r.cursor = Some(*uid);
        }
        if enqueue_signal(world, *uid, "out", &[u8::from(snapshot.occupied)]).is_ok()
            && let Some(sensor) = world.get_mut::<DevicePresenceSensor>(*uid)
        {
            sensor.pending = false;
        }
        if attempted == MAX_ATTEMPTS {
            break;
        }
    }
}
