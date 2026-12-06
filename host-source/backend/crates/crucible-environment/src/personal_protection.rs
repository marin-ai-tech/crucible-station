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
use crucible_map::{MapGrid, Transform, get_tile, to_local};
use crucible_physics::InputMover;
use crucible_players::{ConnectionId, PlayerControlled, Players, SessionStatus};
use crucible_proto::FieldType;
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_vitals::{VitalState, Vitals};

const SUIT: &str = "outerClothing";
const HELMET: &str = "head";
const MASK: &str = "mask";
const TANK: &str = "belt";
const MAGBOOTS_SLOT: &str = "shoes";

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

/// Returns the compatible worn inventory slot for registered magnetic boots.
pub fn magboots_slot(world: &World, item: EntityUid) -> Option<&'static str> {
    world.has::<Magboots>(item).then_some(MAGBOOTS_SLOT)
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

/// Checks worn protection for crossing between a pressurized area and an exterior deck.
pub fn eva_crossing_protected(world: &World, actor: EntityUid, leaving: bool) -> bool {
    if !magboots_attached(world, actor) {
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
        });
        init.subscribe::<InputMover, ActionEligibility, _>(|world, actor, request| {
            if request.action() == "move"
                && eva_support(world, actor)
                    .is_some_and(|supported| !supported || !magboots_attached(world, actor))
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
            }
        });
    }

    fn update(&mut self, world: &mut World, _frame_time: f32) {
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
