//! Worn pressure protection, portable breathing and EVA surface attachment.

use std::collections::BTreeSet;

use crate::{
    ENVIRONMENT_SUBSTANCE_KIND, EnvironmentExposure, ExposureEquipment, ExposureEquipmentLookup,
    PersonalBreathingSupply,
};
use crucible_ecs::{Cancellable, Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, FieldError, RegisterContext};
use crucible_interaction::{ACTION_INTERACT, ActionEligibility, ActionStage, check_actor_action};
use crucible_items::{Item, equipment_location};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundPhaseChanged};
use crucible_map::{MapGrid, Transform, Vec2, get_tile, to_local};
use crucible_physics::{InputMover, MoveButtons, MovementSpeedModifier};
use crucible_players::{ConnectionId, PlayerControlled, Players, SessionStatus};
use crucible_proto::FieldType;
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_vitals::{VitalState, Vitals};

const SUIT: &str = "outerClothing";
const HELMET: &str = "head";
const MASK: &str = "mask";
const TANK: &str = "belt";
const MAGBOOTS_SLOT: &str = "shoes";
const JETPACK_SLOT: &str = "suitstorage";

#[derive(Default)]
struct PressureSuit;
impl Component for PressureSuit {}

#[derive(Default)]
struct PressureHelmet;
impl Component for PressureHelmet {}

#[derive(Default)]
struct BreathingMask;
impl Component for BreathingMask {}

#[derive(Default)]
struct Magboots;
impl Component for Magboots {}

/// Thrust for exterior decks. Fuel is counted in ticks of thrust.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Jetpack {
    fuel: u32,
    capacity: u32,
}
impl Component for Jetpack {}

impl Jetpack {
    /// A full jetpack, or `None` without capacity.
    pub fn new(capacity: u32) -> Option<Self> {
        (capacity > 0).then_some(Self {
            fuel: capacity,
            capacity,
        })
    }

    pub fn fuel(&self) -> u32 {
        self.fuel
    }

    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Sets the remaining fuel, at most the capacity.
    pub fn set_fuel(&mut self, fuel: u32) {
        self.fuel = fuel.min(self.capacity);
    }

    /// Remaining fuel in percent; any fuel left shows at least 1.
    pub fn percent(&self) -> u8 {
        let percent = (u64::from(self.fuel) * 100).div_ceil(u64::from(self.capacity));
        u8::try_from(percent).unwrap_or(100)
    }
}

/// Returns the compatible worn inventory slot for magnetic boots or a jetpack.
pub fn movement_gear_slot(world: &World, item: EntityUid) -> Option<&'static str> {
    if world.has::<Magboots>(item) {
        Some(MAGBOOTS_SLOT)
    } else {
        world.has::<Jetpack>(item).then_some(JETPACK_SLOT)
    }
}

/// Marks a grid cell whose only supported locomotion is attachment to its actual deck tile.
#[derive(Default)]
struct EvaDeckCell;
impl Component for EvaDeckCell {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Worn {
    entity: EntityUid,
    identity: u64,
    location_revision: u64,
}

impl Worn {
    fn at<C: Component>(
        world: &World,
        actor: EntityUid,
        slot: &str,
        entity: EntityUid,
    ) -> Option<Self> {
        if !world.has::<C>(entity) {
            return None;
        }
        let location = equipment_location(world, entity)?;
        let item = world.get::<Item>(entity)?;
        (location.owner == actor && location.slot == slot).then_some(Self {
            entity,
            identity: item.identity(),
            location_revision: item.location_revision(),
        })
    }
}

fn worn<C: Component>(world: &World, actor: EntityUid, slot: &str) -> Option<Worn> {
    // Only the opt-in gear participates in the lookup, regardless of station inventory size.
    let mut items = world.query::<(C, Item)>();
    while let Some(entity) = items.next(world) {
        if let Some(mount) = Worn::at::<C>(world, actor, slot, entity) {
            return Some(mount);
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AirConnection {
    mask: Worn,
    tank: Worn,
}

impl Component for AirConnection {}

fn equipment(world: &World, actor: EntityUid) -> ExposureEquipment {
    let low_pressure_protection = worn::<PressureSuit>(world, actor, SUIT).is_some()
        && worn::<PressureHelmet>(world, actor, HELMET).is_some();
    let personal_supply = world.get::<AirConnection>(actor).and_then(|air| {
        (Worn::at::<BreathingMask>(world, actor, MASK, air.mask.entity) == Some(air.mask)
            && Worn::at::<PersonalBreathingSupply>(world, actor, TANK, air.tank.entity)
                == Some(air.tank))
        .then_some(air.tank.entity)
    });
    ExposureEquipment {
        low_pressure_protection,
        personal_supply,
    }
}

fn authorized(
    world: &World,
    actor: EntityUid,
    connection: ConnectionId,
    input: InputControl,
) -> bool {
    if input.entity != actor
        || world.terminating_or_deleted(actor)
        || world
            .get::<Vitals>(actor)
            .is_none_or(|vitals| vitals.state() != VitalState::Alive)
        || world
            .resource::<CurrentRoundPhase>()
            .is_none_or(|phase| phase.phase != RoundPhase::InRound || phase.round != input.round)
    {
        return false;
    }
    world
        .get::<PlayerControlled>(actor)
        .and_then(|control| world.resource::<Players>()?.session(&control.user))
        .is_some_and(|session| {
            session.status() == SessionStatus::InGame
                && session.entity() == Some(actor)
                && session.connection() == connection
                && session.control_generation() == input.generation
        })
}

fn toggle_supply(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !world.has::<EnvironmentExposure>(actor)
    {
        return None;
    }
    let (connection, control) = input.origin?;
    let tank = world.entity_by_net(input.target?)?;
    let mounted_tank = Worn::at::<PersonalBreathingSupply>(world, actor, TANK, tank)?;
    if !authorized(world, actor, connection, control) {
        return None;
    }
    let mask = worn::<BreathingMask>(world, actor, MASK)?;
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if !authorized(world, actor, connection, control)
        || !world.has::<EnvironmentExposure>(actor)
        || Worn::at::<BreathingMask>(world, actor, MASK, mask.entity) != Some(mask)
        || Worn::at::<PersonalBreathingSupply>(world, actor, TANK, tank) != Some(mounted_tank)
    {
        return None;
    }
    let air = AirConnection {
        mask,
        tank: mounted_tank,
    };
    let previous = world.get::<AirConnection>(actor).copied();
    if previous.is_some() {
        world.remove_component::<AirConnection>(actor);
    }
    if previous != Some(air) {
        world.add_component(actor, air).ok()?;
    }
    Some(())
}

#[derive(Clone, Copy)]
struct MagbootAttachment {
    boots: Worn,
    connection: ConnectionId,
    control: InputControl,
}

impl Component for MagbootAttachment {}

fn magboots_attached(world: &World, actor: EntityUid) -> bool {
    world
        .get::<MagbootAttachment>(actor)
        .is_some_and(|attachment| {
            authorized(world, actor, attachment.connection, attachment.control)
                && Worn::at::<Magboots>(world, actor, MAGBOOTS_SLOT, attachment.boots.entity)
                    == Some(attachment.boots)
        })
}

/// The worn jetpack was started by the current owner of the body.
#[derive(Clone, Copy)]
struct JetpackThrust {
    pack: Worn,
    connection: ConnectionId,
    control: InputControl,
}

impl Component for JetpackThrust {}

/// Where the body stepped onto the exterior deck: its way back.
#[derive(Clone, Copy)]
struct ExteriorEntry {
    map: Option<EntityUid>,
    position: Vec2,
}

impl Component for ExteriorEntry {}

fn running_jetpack(world: &World, actor: EntityUid) -> Option<EntityUid> {
    let thrust = world.get::<JetpackThrust>(actor)?;
    (authorized(world, actor, thrust.connection, thrust.control)
        && Worn::at::<Jetpack>(world, actor, JETPACK_SLOT, thrust.pack.entity) == Some(thrust.pack)
        && world.get::<Jetpack>(thrust.pack.entity)?.fuel > 0)
        .then_some(thrust.pack.entity)
}

/// The worn jetpack for its wearer's display. Reading it grants nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JetpackReading {
    pub pack: EntityUid,
    pub fuel_percent: u8,
    pub running: bool,
    /// The body stands on an exterior deck cell.
    pub outside: bool,
    /// The place where the body went out.
    pub exit: Option<ExitReading>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitReading {
    pub metres: u16,
    /// Octants from east (1) counterclockwise to south-east (8).
    pub direction: u8,
    /// Time to get there at the body's running speed.
    pub seconds: u16,
}

fn octant(offset: Vec2) -> u8 {
    // tan(67.5 degrees): a direction within 22.5 degrees of an axis belongs to that axis.
    const STEEP: f32 = 2.414;
    let (across, along) = (offset.x.abs(), offset.y.abs());
    if across > along * STEEP {
        if offset.x > 0.0 { 1 } else { 5 }
    } else if along > across * STEEP {
        if offset.y > 0.0 { 3 } else { 7 }
    } else {
        match (offset.x > 0.0, offset.y > 0.0) {
            (true, true) => 2,
            (false, true) => 4,
            (false, false) => 6,
            (true, false) => 8,
        }
    }
}

fn exit_reading(world: &World, actor: EntityUid) -> Option<ExitReading> {
    let entry = world.get::<ExteriorEntry>(actor)?;
    let pose = world.get::<Transform>(actor)?;
    if pose.map_uid() != entry.map {
        return None;
    }
    let offset = entry.position - pose.world_position();
    let distance = offset.length();
    let speed = world
        .get::<MovementSpeedModifier>(actor)
        .map(MovementSpeedModifier::current_sprint_speed)
        .filter(|speed| *speed > 0.0)?;
    // The float casts saturate, so a far exit reads as the largest value.
    Some(ExitReading {
        metres: distance.round() as u16,
        direction: octant(offset),
        seconds: (distance / speed).ceil() as u16,
    })
}

/// Reads the actor's worn jetpack.
pub fn jetpack_reading(world: &World, actor: EntityUid) -> Option<JetpackReading> {
    let pack = worn::<Jetpack>(world, actor, JETPACK_SLOT)?.entity;
    let outside = eva_support(world, actor).is_some();
    Some(JetpackReading {
        pack,
        fuel_percent: world.get::<Jetpack>(pack)?.percent(),
        running: running_jetpack(world, actor) == Some(pack),
        outside,
        exit: outside.then(|| exit_reading(world, actor)).flatten(),
    })
}

fn toggle_jetpack(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let (connection, control) = input.origin?;
    let item = world.entity_by_net(input.target?)?;
    let pack = Worn::at::<Jetpack>(world, actor, JETPACK_SLOT, item)?;
    if !authorized(world, actor, connection, control) {
        return None;
    }
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if !authorized(world, actor, connection, control)
        || Worn::at::<Jetpack>(world, actor, JETPACK_SLOT, item) != Some(pack)
    {
        return None;
    }
    let was_running = running_jetpack(world, actor).is_some();
    world.remove_component::<JetpackThrust>(actor);
    if !was_running && world.get::<Jetpack>(item)?.fuel > 0 {
        world
            .add_component(
                actor,
                JetpackThrust {
                    pack,
                    connection,
                    control,
                },
            )
            .ok()?;
    }
    Some(())
}

/// Burns one tick of fuel while the jetpack carries a body that the player steers.
fn burn_fuel(world: &mut World, actor: EntityUid) {
    let Some(pack) = running_jetpack(world, actor) else {
        world.remove_component::<JetpackThrust>(actor);
        return;
    };
    let steering = world.get::<InputMover>(actor).is_some_and(|mover| {
        mover.can_move && mover.held_move_buttons().0 & MoveButtons::ANY_DIRECTION.0 != 0
    });
    let carried = eva_support(world, actor)
        .is_some_and(|supported| !supported || !magboots_attached(world, actor));
    if steering
        && carried
        && let Some(jetpack) = world.get_mut::<Jetpack>(pack)
    {
        jetpack.fuel = jetpack.fuel.saturating_sub(1);
        if jetpack.fuel == 0 {
            world.remove_component::<JetpackThrust>(actor);
        }
    }
}

/// What the actor wears of the protective gear, for presentation only: reading it changes nothing
/// and grants nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WornProtection {
    /// A pressure suit in the outer clothing slot.
    pub suit: Option<EntityUid>,
    /// A pressure helmet in the head slot.
    pub helmet: Option<EntityUid>,
    /// A breathing mask in the mask slot.
    pub mask: Option<EntityUid>,
    /// A breathing supply in the tank slot, connected or not.
    pub tank: Option<EntityUid>,
    /// The supply that feeds the worn mask now.
    pub connected_tank: Option<EntityUid>,
    /// Magnetic boots in their slot.
    pub magboots: Option<EntityUid>,
    /// The worn boots hold the actor to the deck.
    pub magboots_attached: bool,
    /// A jetpack in the suit storage slot.
    pub jetpack: Option<EntityUid>,
}

impl WornProtection {
    /// Suit and helmet together protect against low pressure.
    pub fn sealed(&self) -> bool {
        self.suit.is_some() && self.helmet.is_some()
    }

    /// Any of the protective gear is worn.
    pub fn any(&self) -> bool {
        self.suit.is_some()
            || self.helmet.is_some()
            || self.mask.is_some()
            || self.tank.is_some()
            || self.magboots.is_some()
            || self.jetpack.is_some()
    }
}

/// Reads the actor's worn protective gear with the same checks the exposure step uses.
pub fn worn_protection(world: &World, actor: EntityUid) -> WornProtection {
    let entity = |worn: Option<Worn>| worn.map(|worn| worn.entity);
    WornProtection {
        suit: entity(worn::<PressureSuit>(world, actor, SUIT)),
        helmet: entity(worn::<PressureHelmet>(world, actor, HELMET)),
        mask: entity(worn::<BreathingMask>(world, actor, MASK)),
        tank: entity(worn::<PersonalBreathingSupply>(world, actor, TANK)),
        connected_tank: equipment(world, actor).personal_supply,
        magboots: entity(worn::<Magboots>(world, actor, MAGBOOTS_SLOT)),
        magboots_attached: magboots_attached(world, actor),
        jetpack: entity(worn::<Jetpack>(world, actor, JETPACK_SLOT)),
    }
}

/// Checks worn protection for crossing between a pressurized area and an exterior deck.
pub fn eva_crossing_protected(world: &World, actor: EntityUid, leaving: bool) -> bool {
    if !magboots_attached(world, actor) && running_jetpack(world, actor).is_none() {
        return false;
    }
    let protection = equipment(world, actor);
    protection.low_pressure_protection
        && (!leaving
            || protection.personal_supply.is_some_and(|source| {
                world
                    .get::<PersonalBreathingSupply>(source)
                    .is_some_and(|supply| supply.remaining_breaths() > 0)
            }))
}

fn toggle_magboots(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let (connection, control) = input.origin?;
    let item = world.entity_by_net(input.target?)?;
    let boots = Worn::at::<Magboots>(world, actor, MAGBOOTS_SLOT, item)?;
    if !authorized(world, actor, connection, control) {
        return None;
    }
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if !authorized(world, actor, connection, control)
        || Worn::at::<Magboots>(world, actor, MAGBOOTS_SLOT, item) != Some(boots)
    {
        return None;
    }
    let was_attached = magboots_attached(world, actor);
    world.remove_component::<MagbootAttachment>(actor);
    if !was_attached {
        world
            .add_component(
                actor,
                MagbootAttachment {
                    boots,
                    connection,
                    control,
                },
            )
            .ok()?;
    }
    Some(())
}

fn eva_support(world: &World, actor: EntityUid) -> Option<bool> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    if phase.phase != RoundPhase::InRound {
        return None;
    }
    let pose = world.get::<Transform>(actor)?;
    let grid = pose.grid_uid()?;
    let cell = MapGrid::tile_indices(to_local(world, grid, pose.world_position())?);
    let mut markers = world.query::<(EvaDeckCell, Transform)>();
    while let Some(marker) = markers.next(world) {
        let Some(mark) = world.get::<Transform>(marker) else {
            continue;
        };
        if mark.parent() == Some(grid)
            && MapGrid::tile_indices(mark.local_position()) == cell
            && !world.terminating_or_deleted(marker)
        {
            return Some(get_tile(world, grid, cell).is_some_and(|tile| !tile.is_empty()));
        }
    }
    None
}

#[derive(Default)]
struct PersonalProtectionSystem {
    exterior: BTreeSet<EntityUid>,
}

impl System for PersonalProtectionSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<PlayerControlled, InputCommandReceived, _>(|world, actor, input| {
            toggle_supply(world, actor, input);
            toggle_magboots(world, actor, input);
            toggle_jetpack(world, actor, input);
        });
        init.subscribe::<InputMover, ActionEligibility, _>(|world, actor, request| {
            if request.action() == "move"
                && eva_support(world, actor)
                    .is_some_and(|supported| !supported || !magboots_attached(world, actor))
                && running_jetpack(world, actor).is_none()
            {
                request.cancel();
            }
        });
        init.subscribe_broadcast::<RoundPhaseChanged, _>(|world, phase| {
            if phase.from == RoundPhase::InRound && phase.to != RoundPhase::InRound {
                for actor in world.query::<AirConnection>().into_snapshot() {
                    world.remove_component::<AirConnection>(actor);
                }
                for actor in world.query::<MagbootAttachment>().into_snapshot() {
                    world.remove_component::<MagbootAttachment>(actor);
                }
                for actor in world.query::<JetpackThrust>().into_snapshot() {
                    world.remove_component::<JetpackThrust>(actor);
                }
            }
        });
    }

    fn update(&mut self, world: &mut World, _frame_time: f32) {
        for actor in world.query::<JetpackThrust>().into_snapshot() {
            burn_fuel(world, actor);
        }
        let exterior = if world.query::<EvaDeckCell>().next(world).is_some() {
            world
                .query::<InputMover>()
                .into_snapshot()
                .into_iter()
                .filter(|&actor| eva_support(world, actor).is_some())
                .collect()
        } else {
            BTreeSet::new()
        };
        for &actor in exterior.difference(&self.exterior) {
            let entry = world.get::<Transform>(actor).map(|pose| ExteriorEntry {
                map: pose.map_uid(),
                position: pose.world_position(),
            });
            world.remove_component::<ExteriorEntry>(actor);
            if let Some(entry) = entry {
                let _ = world.add_component(actor, entry);
            }
        }
        for &actor in self.exterior.difference(&exterior) {
            world.remove_component::<ExteriorEntry>(actor);
        }
        for &actor in self.exterior.union(&exterior) {
            crucible_vitals::movement::update_movement_eligibility(world, actor);
        }
        self.exterior = exterior;
    }
}

/// Enables worn pressure protection, breathing supply and surface attachment.
pub fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<PressureSuit>::new("StationPressureSuit").from_default())
        .component(ComponentSpec::<PressureHelmet>::new("StationPressureHelmet").from_default())
        .component(ComponentSpec::<BreathingMask>::new("StationBreathingMask").from_default())
        .component(ComponentSpec::<AirConnection>::new("StationAirConnection"))
        .component(ComponentSpec::<Magboots>::new("StationMagboots").from_default())
        .component(ComponentSpec::<MagbootAttachment>::new(
            "StationMagbootAttachment",
        ))
        .component(ComponentSpec::<EvaDeckCell>::new("StationEvaDeckCell").from_default())
        .component(ComponentSpec::<JetpackThrust>::new("StationJetpackThrust"))
        .component(ComponentSpec::<ExteriorEntry>::new("StationExteriorEntry"))
        .component(
            ComponentSpec::<Jetpack>::new("StationJetpack")
                .field("thrustTicks", FieldType::Int)
                .from_prototype(|data| {
                    data.int("thrustTicks")?
                        .and_then(|raw| u32::try_from(raw).ok())
                        .and_then(Jetpack::new)
                        .ok_or_else(|| FieldError {
                            component: data.component().to_owned(),
                            field: "thrustTicks".to_owned(),
                            pos: data.get("thrustTicks").map(|value| value.pos),
                            message: "expected a positive number of thrust ticks".to_owned(),
                        })
                }),
        )
        .component(
            ComponentSpec::<PersonalBreathingSupply>::new("StationPersonalBreathingSupply")
                .field(
                    "breath",
                    FieldType::Prototype(ENVIRONMENT_SUBSTANCE_KIND.to_owned()),
                )
                .field("breaths", FieldType::Int)
                .from_prototype(|data| {
                    let invalid = |field: &str, message: &str| FieldError {
                        component: data.component().to_owned(),
                        field: field.to_owned(),
                        pos: data.get(field).map(|value| value.pos),
                        message: message.to_owned(),
                    };
                    let breath = data
                        .string("breath")?
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| invalid("breath", "expected a game substance"))?;
                    let count = data
                        .int("breaths")?
                        .and_then(|raw| u32::try_from(raw).ok())
                        .filter(|&count| count > 0)
                        .ok_or_else(|| {
                            invalid("breaths", "expected a positive virtual breath count")
                        })?;
                    Ok(PersonalBreathingSupply::new(breath, count).expect("validated supply data"))
                }),
        )
        .resource(ExposureEquipmentLookup(equipment))
        .system(PersonalProtectionSystem::default());
}
