//! Server-side light sources, a finite power supply and map illumination.

mod prototypes;

use crucible_ecs::{Component, ComponentLifeStage, EntityUid, NetworkPolicy, Tick, World};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_loop::TickPhase;
use crucible_map::{Map, MapId, Transform, Vec2, map_entity};
use crucible_proto::PrototypeSet;

pub const MODULE_ID: &str = "light";
pub const STATE_COMPONENT: &str = "LightState";

/// Registers the sources and power consumption once per simulation tick.
pub struct LightModule;

impl CoreModule for LightModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["map"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        prototypes::register(ctx);
        ctx.component(
            ComponentSpec::<LightState>::new(STATE_COMPONENT).network(NetworkPolicy::AllViewers),
        );
        ctx.tick_phase(TickPhase::Physics, MODULE_ID, |world, _| {
            spend_power(world);
            publish_state(world);
        });
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        prototypes::validate(set)
    }
}

/// Light source parameters. `enabled` holds the switch position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightEmitter {
    radius: f64,
    intensity: u8,
    enabled: bool,
}

impl LightEmitter {
    pub fn new(radius: f64, intensity: u8, enabled: bool) -> Option<Self> {
        (valid_radius(radius) && intensity > 0).then_some(Self {
            radius,
            intensity,
            enabled,
        })
    }

    pub fn radius(&self) -> f64 {
        self.radius
    }

    pub fn intensity(&self) -> u8 {
        self.intensity
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

impl Component for LightEmitter {}

/// The radius and effective state of a light after power consumption in the current tick.
/// When a source is removed, the light goes out for as long as the entity exists.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightState {
    radius: f64,
    enabled: bool,
    switched_on: bool,
    last_ignited_at: Tick,
}

impl LightState {
    pub fn radius(&self) -> f64 {
        self.radius
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The emitter's switch, independent of whether it is producing light.
    pub fn switched_on(&self) -> bool {
        self.switched_on
    }

    /// The most recent start of effective light, or zero if it has never lit.
    pub fn last_ignited_at(&self) -> Tick {
        self.last_ignited_at
    }
}

impl Component for LightState {}

fn valid_radius(radius: f64) -> bool {
    radius.is_finite() && radius > 0.0
}

/// A finite power supply. A source without this component shines without consuming power.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightPower {
    capacity: u64,
    remaining: u64,
    cost_per_tick: u64,
}

impl LightPower {
    pub fn new(capacity: u64, remaining: u64, cost_per_tick: u64) -> Option<Self> {
        (capacity > 0 && cost_per_tick > 0 && remaining <= capacity).then_some(Self {
            capacity,
            remaining,
            cost_per_tick,
        })
    }

    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    pub fn remaining(&self) -> u64 {
        self.remaining
    }

    pub fn cost_per_tick(&self) -> u64 {
        self.cost_per_tick
    }

    fn can_supply(&self) -> bool {
        self.remaining >= self.cost_per_tick
    }
}

impl Component for LightPower {}

/// Permission of an external power source. Stored separately from the switch and the supply.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ExternalLightPower {
    available: bool,
}

impl ExternalLightPower {
    pub fn new(available: bool) -> Self {
        Self { available }
    }
}

impl Component for ExternalLightPower {}

/// Updates power availability on a source that declared an external connection.
pub fn set_external_light_power(world: &mut World, entity: EntityUid, available: bool) -> bool {
    if live_component::<LightEmitter>(world, entity).is_none()
        || live_component::<ExternalLightPower>(world, entity).is_none()
    {
        return false;
    }
    let Some(power) = world.get_mut::<ExternalLightPower>(entity) else {
        return false;
    };
    power.available = available;
    true
}

/// Toggles an existing source. Returns `false` if the source is unavailable.
pub fn set_light_enabled(world: &mut World, entity: EntityUid, enabled: bool) -> bool {
    if live_component::<LightEmitter>(world, entity).is_none() {
        return false;
    }
    let Some(emitter) = world.get_mut::<LightEmitter>(entity) else {
        return false;
    };
    emitter.enabled = enabled;
    true
}

/// Refills the finite supply up to capacity. Returns the number of units actually accepted.
pub fn refill_light_power(world: &mut World, entity: EntityUid, amount: u64) -> Option<u64> {
    live_component::<LightPower>(world, entity)?;
    let power = world.get_mut::<LightPower>(entity)?;
    let added = amount.min(power.capacity - power.remaining);
    power.remaining += added;
    Some(added)
}

/// Checks the switch and the presence of power. The position takes the map query into account.
pub fn is_emitting(world: &World, entity: EntityUid) -> bool {
    active_emitter(world, entity).is_some()
}

/// Returns the largest contribution on the map with a linear falloff, rounded down.
pub fn illumination_at(world: &World, map: MapId, point: Vec2) -> u8 {
    if map_entity(world, map).is_none_or(|entity| world.terminating_or_deleted(entity))
        || !point.x.is_finite()
        || !point.y.is_finite()
    {
        return 0;
    }

    let mut level = 0;
    let mut emitters = world.query::<(LightEmitter, Transform)>();
    while let Some(entity) = emitters.next(world) {
        let Some(transform) = live_component::<Transform>(world, entity) else {
            continue;
        };
        if transform.map_id() != map {
            continue;
        }
        let Some(emitter) = active_emitter(world, entity) else {
            continue;
        };
        let position = transform.world_position();
        let dx = f64::from(position.x) - f64::from(point.x);
        let dy = f64::from(position.y) - f64::from(point.y);
        let distance = dx.hypot(dy);
        if distance < emitter.radius {
            let contribution = f64::from(emitter.intensity) * (1.0 - distance / emitter.radius);
            level = level.max(contribution.floor() as u8);
        }
    }
    level
}

fn active_emitter(world: &World, entity: EntityUid) -> Option<&LightEmitter> {
    let emitter = live_component::<LightEmitter>(world, entity)?;
    let powered = world.get::<LightPower>(entity).is_none()
        || live_component::<LightPower>(world, entity).is_some_and(LightPower::can_supply);
    let supplied = world.get::<ExternalLightPower>(entity).is_none()
        || live_component::<ExternalLightPower>(world, entity).is_some_and(|power| power.available);
    (emitter.enabled && powered && supplied).then_some(emitter)
}

fn live_component<C: Component>(world: &World, entity: EntityUid) -> Option<&C> {
    if world.terminating_or_deleted(entity)
        || world.component_stage::<C>(entity)? >= ComponentLifeStage::Stopping
    {
        return None;
    }
    world.get::<C>(entity)
}

fn spend_power(world: &mut World) {
    let mut powered = world.query::<(LightEmitter, LightPower)>();
    while let Some(entity) = powered.next(world) {
        if active_emitter(world, entity).is_some()
            && let Some(power) = world.get_mut::<LightPower>(entity)
        {
            power.remaining -= power.cost_per_tick;
        }
    }
}

fn publish_state(world: &mut World) {
    let mut published = world.query::<LightState>();
    while let Some(entity) = published.next(world) {
        if live_component::<LightEmitter>(world, entity).is_none()
            && live_component::<LightState>(world, entity)
                .is_some_and(|state| state.enabled || state.switched_on)
            && let Some(state) = world.get_mut::<LightState>(entity)
        {
            state.enabled = false;
            state.switched_on = false;
            world.dirty::<LightState>(entity);
        }
    }
    let mut emitters = world.query::<LightEmitter>();
    while let Some(entity) = emitters.next(world) {
        let Some(emitter) = live_component::<LightEmitter>(world, entity) else {
            continue;
        };
        let previous = world.get::<LightState>(entity).copied();
        let enabled = is_emitting(world, entity);
        let last_ignited_at = if enabled && !previous.is_some_and(|state| state.enabled) {
            world.current_tick()
        } else {
            previous.map_or(Tick::ZERO, |state| state.last_ignited_at)
        };
        let state = LightState {
            radius: emitter.radius,
            enabled,
            switched_on: emitter.enabled,
            last_ignited_at,
        };
        match previous {
            Some(current) if current == state => {}
            Some(_) => {
                *world
                    .get_mut::<LightState>(entity)
                    .expect("the light state exists") = state;
                world.dirty::<LightState>(entity);
            }
            None => world
                .add_component(entity, state)
                .expect("the light state is registered"),
        }
        if let Some(transform) = live_component::<Transform>(world, entity) {
            let map = transform.map_id();
            Map::enable_lighting(world, map);
        }
    }
}
