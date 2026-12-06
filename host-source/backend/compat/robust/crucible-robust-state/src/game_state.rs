//! Game state: the core frame [`PlayerStateFrame`] → the client's `GameState` and the `MsgState`,
//! `MsgStateLeavePvs` messages (robust-protocol §5, §13, §16).
//!
//! What the adapter adds to the core frame:
//! - **metadata** (`MetaData`, which the core does not know): in an entity's full state it comes first as a
//!   change, with the prototype identifier; entities without a prototype (map, grid) get none;
//! - **grid**: `MapGrid` with chunks in the client layout, synthesized `Physics` (a static body)
//!   and `Fixtures` (chunk fixtures, [`crate::grid`]); the map gets a `GridTree` without state;
//! - **`SessionState`** of all sessions, when the player list has changed since `FromSequence`.
//!
//! What the adapter does **not** send (the client takes it from its own prototype, like the reference, §13.3): the initial
//! `Fixtures` of entities with a prototype, `Physics` in the full state of a resting
//! entity with a prototype. The `NetComponents` set is never sent: otherwise the client would remove the prototype's
//! components that the core does not have (§13.3). Explicit presentation aliases may opt into their
//! authoritative static body and fixtures, including the absence of collision.
//!
//! Thresholds (§13.4): a `GameState` strictly larger than 256 bytes is compressed with zstd (level 3); the message
//! over 488 bytes or flagged by the core goes out as `ReliableUnordered`, everything else as `Unreliable`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crucible_ecs::{NetEntity, Tick, World};
use crucible_items::ServerOnlyStack;
use crucible_loop::SimTime;
use crucible_map::{MapGrid, TileDefinitions, Transform};
use crucible_physics::ecs::Fixtures;
use crucible_replication::{
    AuthoritativeStaticPhysics, ComponentState, EntityState, NeutralValue, PlayerStateFrame,
    PresentationName, PrototypeOverride,
};
use crucible_robust_net::{NetBuffer, NetDeliveryMethod};
use crucible_schema::{Codec, Schema, WireValue};
use crucible_status::{
    ACTIONS_COMPONENT, ACTIVE_ACTION_COMPONENT, ACTIVE_STATUS_COMPONENT, ACTIVE_STATUSES_COMPONENT,
};
use crucible_vitals::VITALS_COMPONENT;

use crate::client_value::{BuildError, ClientValue, ValueBuilder};
use crate::combat;
use crate::damage::DAMAGEABLE_STATE;
use crate::do_after::DO_AFTER_STATE;
use crate::grid;
use crate::guid::Guid;
use crate::hands::{CONTAINER_STATE, HANDS_STATE};
use crate::messages::Outgoing;
use crate::projection::Projections;
use crate::ssd::{self, SsdChange};
use crate::status;
use crate::storage::{ACTORS_STATE, STORAGE_STATE};
use crate::vitals::{
    ALERT_STATE, APPEARANCE_STATE, ClientVitals, MOB_STATE, STANDING_STATE, THRESHOLDS_STATE,
};

/// A `GameState` strictly larger than this is compressed (§13.4).
pub const COMPRESS_THRESHOLD: usize = 256;
/// A `MsgState` message larger than this is sent reliably (`kDefaultMTU` 508 − 20, §13.4).
pub const RELIABLE_THRESHOLD: usize = 488;
/// zstd level (`net.pvs_compress_level`).
pub const COMPRESS_LEVEL: i32 = 3;

/// State message IDs (the [`crate::messages::MESSAGE_TABLE`] table).
pub mod id {
    pub const ENTITY: u8 = 42;
    pub const STATE: u8 = 49;
    pub const STATE_LEAVE_PVS: u8 = 50;
    pub const STATE_ACK: u8 = 51;
    pub const STATE_REQUEST_FULL: u8 = 52;
}

const GAME_STATE: &str = "Robust.Shared.GameStates.GameState";
const ENTITY_STATE: &str = "Robust.Shared.GameObjects.EntityState";
const SESSION_STATE: &str = "Robust.Shared.GameStates.SessionState";
const META_STATE: &str = "Robust.Shared.GameObjects.MetaDataComponentState";
const TRANSFORM_STATE: &str = "Robust.Shared.GameObjects.TransformComponentState";
const TRANSFORM_DELTA: &str = "Robust.Shared.GameObjects.TransformComponentDeltaState";
const PHYSICS_STATE: &str = "Robust.Shared.Physics.Components.PhysicsComponentState";
const PHYSICS_DELTA: &str = "Robust.Shared.Physics.Components.PhysicsComponentDeltaState";
const FIXTURES_STATE: &str =
    "Robust.Shared.Physics.Systems.FixtureSystem+FixtureManagerComponentState";
const INPUT_MOVER_STATE: &str = "Content.Shared.Movement.Components.InputMoverComponentState";
const MOVEMENT_SPEED_STATE: &str = "Content.Shared.Movement.Components.MovementSpeedModifierComponent+MovementSpeedModifierComponent_AutoState";
const MAP_STATE: &str = "Robust.Shared.Map.Components.MapComponentState";
const GRID_STATE: &str = "Robust.Shared.Map.Components.MapGridComponentState";
const GRAVITY_STATE: &str = "Content.Shared.Gravity.GravityComponent+GravityComponent_AutoState";
const GRAVITY_AFFECTED_STATE: &str =
    "Content.Shared.Gravity.GravityAffectedComponent+GravityAffectedComponent_AutoState";
const ORGAN_STATE: &str = "Content.Shared.Body.OrganComponent+OrganComponent_AutoState";
const VISUAL_ORGAN_STATE: &str =
    "Content.Shared.Body.VisualOrganComponent+VisualOrganComponent_AutoState";

/// Network IDs of the client components the translation works with (from the schema dump).
#[derive(Clone, Copy, Debug)]
struct NetIds {
    meta: u16,
    transform: u16,
    physics: u16,
    fixtures: u16,
    input_mover: u16,
    movement_speed: u16,
    point_light: u16,
    powered_lamp: u16,
    map: u16,
    grid: u16,
    grid_tree: u16,
    gravity: u16,
    gravity_affected: u16,
    organ: u16,
    visual_organ: u16,
    hands: u16,
    containers: u16,
    id_card: u16,
    storage: u16,
    ui: u16,
    alert_level: u16,
    station_data: u16,
    station_member: u16,
    stack: u16,
    material_storage: u16,
    lathe: u16,
    do_after: u16,
    damage: u16,
    door: u16,
    airlock: u16,
    door_bolts: u16,
    occluder: u16,
    mob_state: u16,
    mob_thresholds: u16,
    appearance: u16,
    standing: u16,
    alerts: u16,
    cuffable: u16,
    status: u16,
    action: u16,
    actions: u16,
    audio: u16,
    solution: u16,
    solution_transfer: u16,
    satiation: u16,
    power: u16,
    combat_mode: u16,
    melee: u16,
    gun: u16,
    block: u16,
    magazine: u16,
    chamber: u16,
    cartridge: u16,
    projectile: u16,
    ssd: u16,
}

/// Session in `PlayerStates` (§13.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEntry {
    pub user_id: Guid,
    pub name: String,
    /// Status on the wire (`SessionStatus`: 1 connecting, 2 connected, 3 in game).
    pub status: u8,
    pub controlled: Option<NetEntity>,
}

/// Translator of core frames into the client's `GameState`.
pub struct StateTranslator {
    schema: &'static Schema,
    ids: NetIds,
    /// Core components without a translation that have already been reported to the log.
    unmapped: HashSet<Arc<str>>,
    projections: Projections,
}

fn net_id(schema: &Schema, name: &str) -> Result<u16, BuildError> {
    schema.component_net_id(name).ok_or_else(|| {
        BuildError(format!(
            "client component {name} is missing from the schema"
        ))
    })
}

impl StateTranslator {
    /// Translator from the client schema. An error means the schema lacks the needed components or types (a different build).
    pub fn new(schema: &'static Schema) -> Result<Self, BuildError> {
        let ids = NetIds {
            meta: net_id(schema, "MetaData")?,
            transform: net_id(schema, "Transform")?,
            physics: net_id(schema, "Physics")?,
            fixtures: net_id(schema, "Fixtures")?,
            input_mover: net_id(schema, "InputMover")?,
            movement_speed: net_id(schema, "MovementSpeedModifier")?,
            point_light: net_id(schema, crate::light::COMPONENT)?,
            powered_lamp: net_id(schema, crate::light::POWERED_LAMP_COMPONENT)?,
            map: net_id(schema, "Map")?,
            grid: net_id(schema, "MapGrid")?,
            grid_tree: net_id(schema, "GridTree")?,
            gravity: net_id(schema, "Gravity")?,
            gravity_affected: net_id(schema, "GravityAffected")?,
            organ: net_id(schema, "Organ")?,
            visual_organ: net_id(schema, "VisualOrgan")?,
            hands: net_id(schema, "Hands")?,
            containers: net_id(schema, "ContainerContainer")?,
            id_card: net_id(schema, "IdCard")?,
            storage: net_id(schema, "Storage")?,
            ui: net_id(schema, "UserInterface")?,
            alert_level: net_id(schema, "AlertLevel")?,
            station_data: net_id(schema, "StationData")?,
            station_member: net_id(schema, "StationMember")?,
            stack: net_id(schema, "Stack")?,
            material_storage: net_id(schema, "MaterialStorage")?,
            lathe: net_id(schema, "Lathe")?,
            do_after: net_id(schema, "DoAfter")?,
            damage: net_id(schema, "Damageable")?,
            door: net_id(schema, "Door")?,
            airlock: net_id(schema, "Airlock")?,
            door_bolts: net_id(schema, "DoorBolt")?,
            occluder: net_id(schema, "Occluder")?,
            mob_state: net_id(schema, "MobState")?,
            mob_thresholds: net_id(schema, "MobThresholds")?,
            appearance: net_id(schema, "Appearance")?,
            standing: net_id(schema, "StandingState")?,
            alerts: net_id(schema, "Alerts")?,
            cuffable: net_id(schema, "Cuffable")?,
            status: net_id(schema, "StatusEffect")?,
            action: net_id(schema, "Action")?,
            actions: net_id(schema, "Actions")?,
            audio: net_id(schema, "Audio")?,
            solution: net_id(schema, "Solution")?,
            solution_transfer: net_id(schema, "SolutionTransfer")?,
            satiation: net_id(schema, "Satiation")?,
            power: net_id(schema, "ApcPowerReceiver")?,
            combat_mode: net_id(schema, "CombatMode")?,
            melee: net_id(schema, "MeleeWeapon")?,
            gun: net_id(schema, "Gun")?,
            block: net_id(schema, "Blocking")?,
            magazine: net_id(schema, "BallisticAmmoProvider")?,
            chamber: net_id(schema, "ChamberMagazineAmmoProvider")?,
            cartridge: net_id(schema, "CartridgeAmmo")?,
            projectile: net_id(schema, "Projectile")?,
            ssd: net_id(schema, "SSDIndicator")?,
        };
        for state in [
            GAME_STATE,
            ENTITY_STATE,
            SESSION_STATE,
            META_STATE,
            crate::rounds::ALERT_LEVEL_STATE,
            crate::rounds::STATION_DATA_STATE,
            crate::rounds::STATION_MEMBER_STATE,
            TRANSFORM_STATE,
            TRANSFORM_DELTA,
            PHYSICS_STATE,
            PHYSICS_DELTA,
            FIXTURES_STATE,
            INPUT_MOVER_STATE,
            MOVEMENT_SPEED_STATE,
            crate::light::STATE,
            crate::light::POWERED_LAMP_STATE,
            crate::substances::SOLUTION_STATE,
            crate::substances::TRANSFER_STATE,
            crate::substances::SATIATION_STATE,
            crate::substances::POWER_STATE,
            MAP_STATE,
            GRID_STATE,
            GRAVITY_STATE,
            GRAVITY_AFFECTED_STATE,
            ORGAN_STATE,
            VISUAL_ORGAN_STATE,
            HANDS_STATE,
            CONTAINER_STATE,
            crate::roles::ID_CARD_STATE,
            STORAGE_STATE,
            ACTORS_STATE,
            crate::crafting::STACK_STATE,
            crate::bound_ui::STATE,
            crate::rounds::CONSOLE_STATE,
            crate::crafting::MATERIAL_STATE,
            crate::crafting::LATHE_STATE,
            DO_AFTER_STATE,
            DAMAGEABLE_STATE,
            crate::door::DOOR,
            crate::door::AIRLOCK,
            crate::door::BOLTS,
            crate::door::OCCLUDER,
            MOB_STATE,
            THRESHOLDS_STATE,
            APPEARANCE_STATE,
            STANDING_STATE,
            ALERT_STATE,
            status::STATUS_STATE,
            status::STATUS_DELTA,
            status::ACTION_STATE,
            status::ACTION_DELTA,
            status::ACTIONS_STATE,
            status::AUDIO_STATE,
            status::CUFFABLE_STATE,
            combat::MODE,
            combat::MELEE,
            combat::MELEE_DELTA,
            combat::GUN,
            combat::GUN_DELTA,
            combat::BLOCK,
            combat::BLOCK_DELTA,
            combat::MAGAZINE,
            combat::MAGAZINE_DELTA,
            combat::CHAMBER,
            combat::CARTRIDGE,
            combat::PROJECTILE,
            combat::IMPACT,
            ssd::STATE,
            crate::fixtures::CIRCLE_SHAPE,
            grid::POLYGON_SHAPE,
        ] {
            if schema.type_entry(state).is_none() {
                return Err(BuildError(format!(
                    "type {state} is missing from the client schema"
                )));
            }
        }
        Ok(Self {
            schema,
            ids,
            unmapped: HashSet::new(),
            projections: Projections::default(),
        })
    }

    /// Client schema.
    pub fn schema(&self) -> &'static Schema {
        self.schema
    }

    fn builder(&self) -> ValueBuilder<'static> {
        ValueBuilder::new(self.schema)
    }

    /// `GameState` of a frame: the body for `MsgState` (uncompressed). `players` is the full list of sessions if
    /// it changed after the frame's `from_tick` (otherwise `None`, an empty list on the wire).
    pub fn game_state(
        &mut self,
        world: &World,
        frame: &PlayerStateFrame,
        players: Option<&[SessionEntry]>,
    ) -> Result<Vec<u8>, BuildError> {
        let mut projections = std::mem::take(&mut self.projections);
        let result =
            self.game_state_for_controlled(world, frame, players, None, &[], &mut projections);
        self.projections = projections;
        result
    }

    /// `ssd` holds the SSD badges of bodies for this frame ([`crate::ssd::PlayerBodies::changes`]): for an entity
    /// in the frame the badge is added to its record, and for the others a record with a single change is built.
    pub(crate) fn game_state_for_controlled(
        &mut self,
        world: &World,
        frame: &PlayerStateFrame,
        players: Option<&[SessionEntry]>,
        controlled: Option<NetEntity>,
        ssd: &[SsdChange],
        projections: &mut Projections,
    ) -> Result<Vec<u8>, BuildError> {
        let mut entities = Vec::with_capacity(frame.entities.len() + ssd.len());
        let tick_rate = world.resource::<SimTime>().map_or(30, SimTime::tick_rate);
        let ssd_of = |net: NetEntity| ssd.iter().find(|change| change.entity == net).copied();
        projections.begin_frame(frame);
        for entity in &frame.entities {
            let mut extra = Vec::new();
            if let Some(change) = ssd_of(entity.entity) {
                extra.push((self.ids.ssd, change.tick, ssd::state(change.ssd)));
            }
            if let Some(state) =
                self.entity_state(world, entity, controlled, tick_rate, projections, extra)?
            {
                entities.push(state);
            }
        }
        for change in ssd.iter().filter(|c| frame.entity(c.entity).is_none()) {
            entities.push(entity_value(
                change.entity,
                change.tick,
                vec![(self.ids.ssd, change.tick, ssd::state(change.ssd))],
            ));
        }
        let player_states =
            players.map_or(Vec::new(), |list| list.iter().map(session_state).collect());
        let value = ClientValue::Struct(vec![
            (
                "EntityDeletions",
                ClientValue::List(frame.deletions.iter().map(|n| net(*n)).collect()),
            ),
            ("EntityStates", ClientValue::List(entities)),
            ("ForceSendReliably", ClientValue::Bool(false)),
            ("FromSequence", ClientValue::UInt(frame.from_tick.0.into())),
            (
                "LastProcessedInput",
                ClientValue::UInt(frame.last_processed_input.into()),
            ),
            ("PlayerStates", ClientValue::List(player_states)),
            ("ToSequence", ClientValue::UInt(frame.to_tick.0.into())),
        ]);
        let wire = self.builder().body(GAME_STATE, &value)?;
        Codec::new(self.schema)
            .encode_direct(GAME_STATE, &wire)
            .map_err(|e| BuildError(format!("GameState: {e}")))
    }

    fn entity_state(
        &mut self,
        world: &World,
        e: &EntityState,
        controlled: Option<NetEntity>,
        tick_rate: u32,
        projections: &mut Projections,
        extra: Vec<(u16, Tick, ClientValue)>,
    ) -> Result<Option<ClientValue>, BuildError> {
        let private_storage = crate::storage::private_frame(world, e, controlled);
        let e = private_storage.as_ref().unwrap_or(e);
        let uid = world.entity_by_net(e.entity);
        // A full frame explicitly specifies the client prototype, including None.
        // Delta frames omit it, so component translation still needs the world prototype.
        let prototype: Option<Arc<str>> = if e.full {
            e.prototype.clone()
        } else {
            e.prototype.clone().or_else(|| {
                uid.and_then(|u| world.entity_meta(u))
                    .and_then(|m| m.prototype())
                    .map(Arc::from)
            })
        };
        let mut changes: Vec<(u16, Tick, ClientValue)> = Vec::new();
        let entity_tick = tick_or_one(e.last_modified);
        if e.full {
            let mut fields = vec![("PrototypeId", ClientValue::opt_str(prototype.as_deref()))];
            if let Some(name) = uid.and_then(|uid| world.get::<PresentationName>(uid)) {
                fields.push(("Name", ClientValue::Str(name.0.to_string())));
            }
            changes.push((
                self.ids.meta,
                entity_tick,
                ClientValue::typed(META_STATE, ClientValue::Struct(fields)),
            ));
        }
        let is_managed_airlock = e
            .components
            .iter()
            .any(|c| c.name.as_ref() == crate::door::AIRLOCK_COMPONENT);
        let use_server_collision =
            uid.is_some_and(|uid| world.has::<AuthoritativeStaticPhysics>(uid));
        if e.full
            && prototype.is_some()
            && use_server_collision
            && !e
                .components
                .iter()
                .any(|c| matches!(c.name.as_ref(), "Physics" | "MapGrid"))
        {
            changes.push((self.ids.physics, entity_tick, static_physics(false)));
        }
        for c in &e.components {
            let tick = tick_or_one(c.last_modified);
            let v = c.value.as_ref();
            match c.name.as_ref() {
                "Transform" => changes.push((self.ids.transform, tick, transform(c, v))),
                "Hands" => {
                    changes.push((self.ids.hands, tick, crate::hands::client_state(v)?));
                }
                "Inventory" => {}
                crucible_roles::ROLE_DOCUMENT_COMPONENT => {
                    changes.push((self.ids.id_card, tick, crate::roles::id_card(v)?));
                }
                "StorageContainer" => {
                    let (storage, ui) =
                        crate::storage::client_states(v, private_storage.is_some())?;
                    changes.push((self.ids.storage, tick, storage));
                    changes.push((self.ids.ui, tick, ui));
                }
                // These reserves still use ordinary Stack custody and consumption on the server.
                "Stack" if uid.is_none_or(|uid| !world.has::<ServerOnlyStack>(uid)) => {
                    changes.push((self.ids.stack, tick, crate::crafting::stack_state(v)?));
                }
                crucible_crafting::CRAFTING_MACHINE_COMPONENT
                    if prototype.as_deref() == Some("Autolathe") =>
                {
                    let [ui, materials, lathe, power, appearance] =
                        crate::crafting::machine_states(v, controlled)?;
                    changes.extend([
                        (self.ids.ui, tick, ui),
                        (self.ids.material_storage, tick, materials),
                        (self.ids.lathe, tick, lathe),
                        (self.ids.power, tick, power),
                        (self.ids.appearance, tick, appearance),
                    ]);
                }
                crate::rounds::CONSOLE_COMPONENT => {
                    let ui = crate::rounds::console_state(v, controlled, tick_rate)?;
                    changes.push((self.ids.ui, tick, ui));
                }
                crate::rounds::STATION_ALERT_COMPONENT => {
                    let [station, alert] = crate::rounds::station_alert_states(v, controlled)?;
                    changes.push((self.ids.station_data, tick, station));
                    changes.push((self.ids.alert_level, tick, alert));
                }
                crate::rounds::STATION_ALERT_GRID_COMPONENT => {
                    let member = crate::rounds::station_alert_grid_state(v)?;
                    changes.push((self.ids.station_member, tick, member));
                }
                combat::MODE_COMPONENT => {
                    changes.push((self.ids.combat_mode, tick, combat::mode(v)))
                }
                combat::MELEE_COMPONENT => changes.push((
                    self.ids.melee,
                    tick,
                    combat::melee(v, e.full, tick_rate, prototype.as_deref()),
                )),
                combat::GUN_COMPONENT => {
                    changes.push((self.ids.gun, tick, combat::gun(v, e.full, tick_rate)));
                    if e.full {
                        changes.push((self.ids.chamber, tick, combat::chamber()));
                    }
                }
                combat::BLOCK_COMPONENT => {
                    changes.push((self.ids.block, tick, combat::block(v, e.full)))
                }
                combat::MAGAZINE_COMPONENT => {
                    changes.push((self.ids.magazine, tick, combat::magazine(v, e.full)))
                }
                combat::CARTRIDGE_COMPONENT => {
                    changes.push((self.ids.cartridge, tick, combat::cartridge(v)))
                }
                combat::PROJECTILE_COMPONENT => {
                    changes.push((self.ids.projectile, tick, combat::projectile(v)))
                }
                ACTIONS_COMPONENT | ACTIVE_STATUSES_COMPONENT => {}
                ACTIVE_STATUS_COMPONENT => changes.push((
                    self.ids.status,
                    tick,
                    status::status_state(v, e.full, tick_rate),
                )),
                ACTIVE_ACTION_COMPONENT => {
                    let presentation = e.component(combat::ACTION_COMPONENT);
                    changes.push((
                        self.ids.action,
                        presentation.map_or(tick, |c| tick.max(tick_or_one(c.last_modified))),
                        status::action_state(
                            v,
                            e.full,
                            tick_rate,
                            presentation.map(|c| c.value.as_ref()),
                        ),
                    ));
                }
                combat::ACTION_COMPONENT if e.component(ACTIVE_ACTION_COMPONENT).is_none() => {
                    changes.push((
                        self.ids.action,
                        tick,
                        ClientValue::typed(
                            status::ACTION_DELTA,
                            ClientValue::Delta(
                                combat::ACTION_MASK,
                                combat::action_fields(v).to_vec(),
                            ),
                        ),
                    ));
                }
                combat::ACTION_COMPONENT => {}
                status::AUDIO_COMPONENT => {
                    changes.push((self.ids.audio, tick, status::audio_state(v, tick_rate)?));
                }
                "DoAfterProgress" => {
                    changes.push((self.ids.do_after, tick, crate::do_after::client_state(v)?));
                }
                "Damageable" => {
                    changes.push((self.ids.damage, tick, crate::damage::client_state(v)?));
                }
                crate::door::DOOR_COMPONENT => {}
                crate::door::AIRLOCK_COMPONENT => {
                    let (door, airlock, bolts, appearance) = crate::door::states(v);
                    changes.push((self.ids.door, tick, door));
                    changes.push((self.ids.airlock, tick, airlock));
                    changes.push((self.ids.door_bolts, tick, bolts));
                    changes.push((self.ids.appearance, tick, appearance));
                }
                VITALS_COMPONENT => {
                    let vitals = ClientVitals::from_snapshot(v)?;
                    changes.push((self.ids.mob_state, tick, vitals.mob_state()));
                    if e.full {
                        changes.push((self.ids.mob_thresholds, tick, vitals.thresholds()));
                    }
                    changes.push((self.ids.appearance, tick, vitals.appearance()));
                    changes.push((self.ids.standing, tick, vitals.standing()));
                    if (!e.full || vitals.downed())
                        && let Some(fixtures) = uid.and_then(|uid| world.get::<Fixtures>(uid))
                    {
                        changes.push((
                            self.ids.fixtures,
                            tick,
                            ClientValue::typed(
                                FIXTURES_STATE,
                                crate::fixtures::client_state(fixtures),
                            ),
                        ));
                    }
                }
                "Physics" => {
                    // The client takes the resting static body of an entity with a prototype from the prototype
                    // (§13.3). A movable body needs a base from the server: velocity deltas without a full
                    // state give the client nothing to roll back to during prediction (§13.3; the `walk`
                    // regression).
                    let moving = !is_zero_vec(v.field("linear_velocity"))
                        || v.field("angular_velocity")
                            .is_some_and(|a| *a != NeutralValue::F32(0.0));
                    let fixed = matches!(
                        v.field("body_type"),
                        Some(NeutralValue::Str(t)) if &**t == "Static"
                    );
                    let send_static_fixtures =
                        fixed && (prototype.is_none() || use_server_collision);
                    if e.full && !moving && fixed && !send_static_fixtures && !is_managed_airlock {
                        continue;
                    }
                    // Neutral static objects and opted-in visual aliases need server fixtures.
                    // Grids send their own chunk fixtures below.
                    if e.full
                        && send_static_fixtures
                        && let Some(uid) = uid.filter(|&uid| !world.has::<MapGrid>(uid))
                        && let Some(fixtures) = world.get::<Fixtures>(uid)
                    {
                        changes.push((
                            self.ids.fixtures,
                            tick,
                            ClientValue::typed(
                                FIXTURES_STATE,
                                crate::fixtures::client_state(fixtures),
                            ),
                        ));
                    }
                    changes.push((self.ids.physics, tick, physics(c, v)));
                    // The captured stock transition changes light and collision together.
                    // Collision is authoritative even when the request comes from a rule.
                    if prototype.as_deref() == Some(crate::door::OCCLUSION_PROTOTYPE)
                        && let Some(NeutralValue::Bool(collides)) = v.field("can_collide")
                    {
                        changes.push((self.ids.occluder, tick, crate::door::occluder(*collides)));
                    }
                }
                "InputMover" => {
                    let relative = uid
                        .and_then(|u| world.get::<Transform>(u))
                        .and_then(|t| t.grid_uid().or(t.map_uid()))
                        .and_then(|g| world.net_entity(g));
                    changes.push((self.ids.input_mover, tick, input_mover(v, relative)));
                }
                "Map" => {
                    changes.push((self.ids.map, tick, map(v)));
                    if e.full {
                        changes.push((self.ids.grid_tree, tick, ClientValue::Null));
                    }
                }
                "MapGrid" => {
                    let Some(g) = uid.and_then(|u| world.get::<MapGrid>(u)) else {
                        continue;
                    };
                    let chunks = {
                        // The world table may be replaced between frames. Map
                        // every used ID again for the current grid.
                        let mut ids = HashMap::new();
                        let defs = world.resource::<TileDefinitions>();
                        for (_, chunk) in g.chunks() {
                            for t in chunk.tiles() {
                                if !t.is_empty() {
                                    ids.entry(t.type_id).or_insert_with(|| {
                                        let Some(prototype) =
                                            defs.and_then(|d| d.prototype(t.type_id))
                                        else {
                                            return 0;
                                        };
                                        self.schema
                                            .tile_id(prototype)
                                            .map(i32::from)
                                            .unwrap_or_else(|| {
                                                tracing::warn!(target: "crucible_robust", prototype,
                                                "the client has no such tile: it will be empty on the wire");
                                                0
                                            })
                                    });
                                }
                            }
                        }
                        grid::client_chunks(g, |id| ids.get(&id).copied().unwrap_or(0))
                    };
                    changes.push((
                        self.ids.grid,
                        tick,
                        ClientValue::typed(
                            GRID_STATE,
                            ClientValue::Struct(vec![
                                ("ChunkSize", ClientValue::UInt(g.chunk_size().into())),
                                ("FullGridData", grid::chunk_map(&chunks)),
                                ("LastTileModifiedTick", ClientValue::UInt(tick.0.into())),
                            ]),
                        ),
                    ));
                    if e.full {
                        changes.push((self.ids.physics, tick, static_physics(true)));
                    }
                    changes.push((
                        self.ids.fixtures,
                        tick,
                        ClientValue::typed(FIXTURES_STATE, grid::grid_fixtures(&chunks)),
                    ));
                }
                "Gravity" => changes.push((
                    self.ids.gravity,
                    tick,
                    ClientValue::typed(
                        GRAVITY_STATE,
                        ClientValue::Struct(vec![
                            ("Enabled", bool_field(v, "enabled")),
                            ("Inherent", bool_field(v, "inherent")),
                        ]),
                    ),
                )),
                "GravityAffected" => {
                    let weightless = bool_field(v, "weightless");
                    changes.push((
                        self.ids.gravity_affected,
                        tick,
                        ClientValue::typed(
                            GRAVITY_AFFECTED_STATE,
                            ClientValue::Struct(vec![
                                ("Weightless", weightless.clone()),
                                ("GridWeightlessStatus", weightless),
                            ]),
                        ),
                    ));
                }
                "Organ" => changes.push((
                    self.ids.organ,
                    tick,
                    ClientValue::typed(
                        ORGAN_STATE,
                        ClientValue::Struct(vec![("Body", entity_field(v, "body"))]),
                    ),
                )),
                "VisualOrgan" => changes.push((self.ids.visual_organ, tick, visual_organ(v))),
                // The client does not derive the ready-made acceleration and friction from the prototype: without state they are
                // zero, and prediction does not move the mob ([`crate::core_states`]).
                "MovementSpeedModifier" => {
                    changes.push((self.ids.movement_speed, tick, movement_speed(v)));
                }
                crucible_light::STATE_COMPONENT => {
                    if let Some(state) = crate::light::state(v) {
                        changes.push((self.ids.point_light, tick, state));
                    }
                    // An installed presentation alias defines the stock bulb visuals on
                    // deltas too. An explicit neutral alias has no stock bulb.
                    let lamp_prototype = if e.full {
                        prototype.as_deref()
                    } else {
                        uid.and_then(|uid| world.get::<PrototypeOverride>(uid))
                            .map_or(prototype.as_deref(), |alias| alias.0.as_deref())
                    };
                    if lamp_prototype.is_some_and(|id| crate::light::LAMPS.contains(&id))
                        && let Some([lamp, power, appearance]) =
                            crate::light::lamp_states(v, tick_rate)
                    {
                        changes.push((self.ids.powered_lamp, tick, lamp));
                        changes.push((self.ids.power, tick, power));
                        changes.push((self.ids.appearance, tick, appearance));
                    }
                }
                crucible_substances::SOLUTION_COMPONENT
                    if prototype.as_deref() == Some("Beaker") =>
                {
                    let [solution, transfer, appearance] = crate::substances::solution_states(v)?;
                    changes.push((self.ids.solution, tick, solution));
                    changes.push((self.ids.solution_transfer, tick, transfer));
                    changes.push((self.ids.appearance, tick, appearance));
                }
                crucible_substances::METABOLISM_COMPONENT => {
                    if controlled == Some(e.entity) && !matches!(v, NeutralValue::Null) {
                        changes.push((
                            self.ids.satiation,
                            tick,
                            crate::substances::satiation(v, tick, tick_rate)?,
                        ));
                    }
                }
                crate::substances::HEATER_COMPONENT => {
                    let [power, appearance] = crate::substances::heater_states(v);
                    changes.push((self.ids.power, tick, power));
                    changes.push((self.ids.appearance, tick, appearance));
                }
                // The client takes it from its own prototype (§13.3).
                "Fixtures" => {}
                other => {
                    if self.unmapped.insert(Arc::clone(&c.name)) {
                        tracing::debug!(target: "crucible_robust", component = other, "core component has no translation into client state");
                    }
                }
            }
        }
        if e.full
            && prototype
                .as_deref()
                .is_some_and(|id| crate::puddle::SPILL_PUDDLES.contains(&id))
        {
            changes.push((
                self.ids.appearance,
                entity_tick,
                crate::puddle::spill_appearance(),
            ));
        }
        let merged = projections.accept(e, controlled == Some(e.entity), tick_rate)?;
        for (id, state) in [
            (self.ids.containers, merged.containers),
            (self.ids.actions, merged.actions),
            (self.ids.alerts, merged.alerts),
            (self.ids.cuffable, merged.cuffable),
        ] {
            if let Some((tick, value)) = state {
                changes.push((id, tick_or_one(tick), value));
            }
        }
        changes.extend(extra);
        if changes.is_empty() {
            return Ok(None);
        }
        Ok(Some(entity_value(e.entity, entity_tick, changes)))
    }
}

/// `EntityState` record from component changes: (network ID, tick, state).
fn entity_value(
    entity: NetEntity,
    fallback: Tick,
    changes: Vec<(u16, Tick, ClientValue)>,
) -> ClientValue {
    let last = changes.iter().map(|(_, t, _)| *t).max().unwrap_or(fallback);
    let list = changes
        .into_iter()
        .map(|(id, tick, state)| {
            ClientValue::Struct(vec![
                ("LastModifiedTick", ClientValue::UInt(tick.0.into())),
                ("NetID", ClientValue::UInt(id.into())),
                ("State", state),
            ])
        })
        .collect();
    ClientValue::Struct(vec![
        ("ComponentChanges", ClientValue::List(list)),
        ("EntityLastModified", ClientValue::UInt(last.0.into())),
        ("NetComponents", ClientValue::Null),
        ("NetEntity", net(entity)),
    ])
}

/// A change tick on the wire is never 0: the client skips changes with a tick ≤ the applied one (§13.3).
fn tick_or_one(tick: Tick) -> Tick {
    Tick(tick.0.max(1))
}

fn net(n: NetEntity) -> ClientValue {
    ClientValue::Int(i64::from(n.raw()))
}

fn session_state(s: &SessionEntry) -> ClientValue {
    ClientValue::Struct(vec![
        (
            "ControlledEntity",
            s.controlled.map_or(ClientValue::Null, net),
        ),
        ("Name", ClientValue::Str(s.name.clone())),
        ("Ping", ClientValue::Int(0)),
        ("Status", ClientValue::UInt(s.status.into())),
        ("UserId", ClientValue::Guid(s.user_id)),
    ])
}

fn bool_field(v: &NeutralValue, name: &str) -> ClientValue {
    ClientValue::Bool(matches!(v.field(name), Some(NeutralValue::Bool(true))))
}

fn entity_field(v: &NeutralValue, name: &str) -> ClientValue {
    match v.field(name) {
        Some(NeutralValue::Entity(n)) => net(*n),
        _ => ClientValue::Null,
    }
}

fn is_zero_vec(v: Option<&NeutralValue>) -> bool {
    match v {
        Some(NeutralValue::Vec2([x, y])) => *x == 0.0 && *y == 0.0,
        _ => true,
    }
}

/// Neutral field value in the client's form (numbers, strings, vectors, entity references).
fn plain(v: &NeutralValue) -> ClientValue {
    match v {
        NeutralValue::Null => ClientValue::Null,
        NeutralValue::Bool(b) => ClientValue::Bool(*b),
        NeutralValue::Int(i) => ClientValue::Int(*i),
        NeutralValue::UInt(u) => ClientValue::UInt(*u),
        NeutralValue::F32(f) => ClientValue::F32(*f),
        NeutralValue::F64(f) => ClientValue::F64(*f),
        NeutralValue::Str(s) => ClientValue::Str(s.to_string()),
        NeutralValue::Entity(n) => net(*n),
        NeutralValue::Vec2(p) => ClientValue::Vec2(*p),
        NeutralValue::List(items) => ClientValue::List(items.iter().map(plain).collect()),
        NeutralValue::Bytes(_) | NeutralValue::Struct(_) => ClientValue::Null,
    }
}

/// Neutral delta fields → (client mask, client fields) by the "core name → bit, client name" table.
fn delta(v: &NeutralValue, table: &[(&str, u8, &'static str)]) -> ClientValue {
    let mut mask = 0u64;
    let mut fields = Vec::new();
    for &(core, bit, client) in table {
        if let Some(value) = v.field(core) {
            mask |= 1 << bit;
            fields.push((client, convert_field(core, value)));
        }
    }
    ClientValue::Delta(mask, fields)
}

fn convert_field(core: &str, value: &NeutralValue) -> ClientValue {
    match (core, value) {
        ("body_type", NeutralValue::Str(name)) => ClientValue::UInt(body_type_code(name)),
        ("parent", NeutralValue::Null) => ClientValue::Int(0),
        _ => plain(value),
    }
}

/// Bits of `TransformComponentDeltaState` (§13.9): 0 `LocalPosition`, 1 `Rotation`, 2 `ParentID`,
/// 3 `NoLocalRotation`, 4 `Anchored`.
const TRANSFORM_BITS: &[(&str, u8, &str)] = &[
    ("local_position", 0, "LocalPosition"),
    ("local_rotation", 1, "Rotation"),
    ("parent", 2, "ParentID"),
    ("anchored", 4, "Anchored"),
];

/// Bits of `PhysicsComponentDeltaState` (§13.9) for the core `Physics` fields.
const PHYSICS_BITS: &[(&str, u8, &str)] = &[
    ("can_collide", 0, "CanCollide"),
    ("body_type", 2, "BodyType"),
    ("sleeping_allowed", 3, "SleepingAllowed"),
    ("fixed_rotation", 4, "FixedRotation"),
    ("linear_damping", 8, "LinearDamping"),
    ("angular_damping", 9, "AngularDamping"),
    ("angular_velocity", 10, "AngularVelocity"),
    ("linear_velocity", 11, "LinearVelocity"),
];

fn transform(c: &ComponentState, v: &NeutralValue) -> ClientValue {
    if c.fields.is_some() {
        return ClientValue::typed(TRANSFORM_DELTA, delta(v, TRANSFORM_BITS));
    }
    ClientValue::typed(
        TRANSFORM_STATE,
        ClientValue::Struct(vec![
            ("Anchored", bool_field(v, "anchored")),
            (
                "LocalPosition",
                v.field("local_position").map_or(ClientValue::Null, plain),
            ),
            ("NoLocalRotation", ClientValue::Bool(false)),
            (
                "ParentID",
                match v.field("parent") {
                    Some(NeutralValue::Entity(n)) => net(*n),
                    _ => ClientValue::Int(0),
                },
            ),
            (
                "Rotation",
                v.field("local_rotation").map_or(ClientValue::Null, plain),
            ),
        ]),
    )
}

/// Client `BodyType` code: Kinematic 0, KinematicController 2, Static 4, Dynamic 8.
fn body_type_code(name: &str) -> u64 {
    match name {
        "Kinematic" => 0,
        "KinematicController" => 2,
        "Dynamic" => 8,
        _ => 4,
    }
}

fn physics(c: &ComponentState, v: &NeutralValue) -> ClientValue {
    if c.fields.is_some() {
        return ClientValue::typed(PHYSICS_DELTA, delta(v, PHYSICS_BITS));
    }
    let f = |name: &str| v.field(name).map_or(ClientValue::Null, plain);
    ClientValue::typed(
        PHYSICS_STATE,
        ClientValue::Struct(vec![
            ("AngularDamping", f("angular_damping")),
            ("AngularVelocity", f("angular_velocity")),
            (
                "BodyType",
                ClientValue::UInt(match v.field("body_type") {
                    Some(NeutralValue::Str(name)) => body_type_code(name),
                    _ => 4,
                }),
            ),
            ("CanCollide", f("can_collide")),
            ("FixedRotation", f("fixed_rotation")),
            ("LinearDamping", f("linear_damping")),
            ("LinearVelocity", f("linear_velocity")),
            ("SleepingAllowed", f("sleeping_allowed")),
        ]),
    )
}

/// Static client body for grids and presentation aliases without a server body.
fn static_physics(can_collide: bool) -> ClientValue {
    ClientValue::typed(
        PHYSICS_STATE,
        ClientValue::Struct(vec![
            ("AngularDamping", ClientValue::F32(0.05)),
            ("BodyType", ClientValue::UInt(4)),
            ("CanCollide", ClientValue::Bool(can_collide)),
            ("FixedRotation", ClientValue::Bool(true)),
            ("LinearDamping", ClientValue::F32(0.05)),
            ("SleepingAllowed", ClientValue::Bool(true)),
        ]),
    )
}

/// `InputMoverComponentState` (no deltas): `RelativeEntity` is the grid or map under the entity.
fn input_mover(v: &NeutralValue, relative: Option<NetEntity>) -> ClientValue {
    let held = match v.field("heldMoveButtons") {
        Some(NeutralValue::UInt(b)) => *b,
        _ => 0,
    };
    let can_move = !matches!(v.field("can_move"), Some(NeutralValue::Bool(false)));
    ClientValue::typed(
        INPUT_MOVER_STATE,
        ClientValue::Struct(vec![
            ("CanMove", ClientValue::Bool(can_move)),
            ("HeldMoveButtons", ClientValue::UInt(held)),
            ("RelativeEntity", relative.map_or(ClientValue::Null, net)),
        ]),
    )
}

/// `MovementSpeedModifierComponent_AutoState`: ready-made core values. The core has no acceleration or
/// friction modifiers: base acceleration = the ready-made value, base friction = the ready-made value / `physics.tile_friction`.
/// The core has no weightlessness: its fields are the reference values for a mob without modifiers (the `walk` capture).
fn movement_speed(v: &NeutralValue) -> ClientValue {
    use crucible_physics::MovementSpeedModifier as M;
    let f = |name: &str, default: f32| match v.field(name) {
        Some(NeutralValue::F32(x)) => *x,
        _ => default,
    };
    let acceleration = f("acceleration", M::DEFAULT_ACCELERATION);
    let friction = f("friction", M::DEFAULT_FRICTION);
    ClientValue::typed(
        MOVEMENT_SPEED_STATE,
        ClientValue::Struct(vec![
            ("Acceleration", ClientValue::F32(acceleration)),
            ("BaseAcceleration", ClientValue::F32(acceleration)),
            (
                "BaseFriction",
                ClientValue::F32(friction / M::BASE_FRICTION_MULTIPLIER),
            ),
            (
                "BaseSprintSpeed",
                ClientValue::F32(f("base_sprint_speed", M::DEFAULT_BASE_SPRINT_SPEED)),
            ),
            (
                "BaseWalkSpeed",
                ClientValue::F32(f("base_walk_speed", M::DEFAULT_BASE_WALK_SPEED)),
            ),
            ("BaseWeightlessAcceleration", ClientValue::F32(1.0)),
            ("BaseWeightlessFriction", ClientValue::F32(1.0)),
            ("BaseWeightlessModifier", ClientValue::F32(0.7)),
            ("Friction", ClientValue::F32(friction)),
            (
                "FrictionNoInput",
                ClientValue::F32(f("friction_no_input", M::DEFAULT_FRICTION_NO_INPUT)),
            ),
            ("OffGridFriction", ClientValue::F32(0.05)),
            (
                "SprintSpeedModifier",
                ClientValue::F32(f("sprint_speed_modifier", 1.0)),
            ),
            (
                "WalkSpeedModifier",
                ClientValue::F32(f("walk_speed_modifier", 1.0)),
            ),
            ("WeightlessAcceleration", ClientValue::F32(1.0)),
            ("WeightlessFriction", ClientValue::F32(0.2)),
            ("WeightlessFrictionNoInput", ClientValue::F32(0.2)),
            ("WeightlessModifier", ClientValue::F32(0.7)),
        ]),
    )
}

/// `MapComponentState`. Map lighting is off: core maps have no lamps or ambient light.
fn map(v: &NeutralValue) -> ClientValue {
    ClientValue::typed(
        MAP_STATE,
        ClientValue::Struct(vec![
            ("Initialized", ClientValue::Bool(true)),
            ("LightingEnabled", bool_field(v, "lighting_enabled")),
            (
                "MapId",
                ClientValue::Int(match v.field("map_id") {
                    Some(NeutralValue::UInt(id)) => *id as i64,
                    Some(NeutralValue::Int(id)) => *id,
                    _ => 0,
                }),
            ),
            ("MapPaused", bool_field(v, "paused")),
        ]),
    )
}

/// Color `#RRGGBB[AA]` → `Color`; an unparseable one is white.
fn parse_color(text: &str) -> ClientValue {
    let hex = text.trim_start_matches('#');
    let byte = |i: usize| {
        hex.get(i..i + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .map(|b| f32::from(b) / 255.0)
    };
    match (byte(0), byte(2), byte(4)) {
        (Some(r), Some(g), Some(b)) => ClientValue::color(r, g, b, byte(6).unwrap_or(1.0)),
        _ => ClientValue::color(1.0, 1.0, 1.0, 1.0),
    }
}

/// Client `Sex`: Male 0, Female 1, Unsexed 2.
fn sex_code(name: &str) -> u64 {
    match name {
        "Female" => 1,
        "Unsexed" => 2,
        _ => 0,
    }
}

fn visual_organ(v: &NeutralValue) -> ClientValue {
    let text = |value: Option<&NeutralValue>| match value {
        Some(NeutralValue::Str(s)) => ClientValue::Str(s.to_string()),
        _ => ClientValue::Null,
    };
    let data = v.field("data");
    let profile = v.field("profile");
    let profile_str = |name: &str| match profile.and_then(|p| p.field(name)) {
        Some(NeutralValue::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    ClientValue::typed(
        VISUAL_ORGAN_STATE,
        ClientValue::Struct(vec![
            (
                "Data",
                ClientValue::Struct(vec![
                    (
                        "Color",
                        match data.and_then(|d| d.field("color")) {
                            Some(NeutralValue::Str(color)) => parse_color(color),
                            _ => ClientValue::Null,
                        },
                    ),
                    ("RsiPath", text(data.and_then(|d| d.field("rsi_path")))),
                    ("State", text(data.and_then(|d| d.field("state")))),
                ]),
            ),
            (
                "Profile",
                ClientValue::Struct(vec![
                    ("EyeColor", parse_color(&profile_str("eye_color"))),
                    ("Sex", ClientValue::UInt(sex_code(&profile_str("sex")))),
                    ("SkinColor", parse_color(&profile_str("skin_color"))),
                ]),
            ),
        ]),
    )
}

// ------------------------------------------------------------------ messages

/// `MsgState`: zigzag varint of the uncompressed length, zigzag varint of the compressed length (0 means uncompressed), bytes.
/// Returns the message and the reliable-send flag.
pub fn msg_state(game_state: &[u8], force_reliable: bool) -> Outgoing {
    let mut buffer = NetBuffer::new();
    buffer.write_u8(id::STATE);
    buffer.write_var_i32(i32::try_from(game_state.len()).unwrap_or(i32::MAX));
    if game_state.len() > COMPRESS_THRESHOLD {
        let compressed = zstd::bulk::compress(game_state, COMPRESS_LEVEL)
            .expect("zstd compresses an in-memory buffer");
        buffer.write_var_i32(i32::try_from(compressed.len()).unwrap_or(i32::MAX));
        buffer.write_bytes(&compressed);
    } else {
        buffer.write_var_i32(0);
        buffer.write_bytes(game_state);
    }
    let reliable = force_reliable || buffer.byte_length() > RELIABLE_THRESHOLD;
    Outgoing {
        data: buffer,
        method: if reliable {
            NetDeliveryMethod::ReliableUnordered
        } else {
            NetDeliveryMethod::Unreliable
        },
        channel: 0,
    }
}

/// Parsing of `MsgState` (a Lidgren client in tests): the `GameState` body after decompression.
pub fn read_msg_state(buffer: &mut NetBuffer) -> Result<Vec<u8>, String> {
    let length = buffer.read_var_i32().map_err(|e| e.to_string())?;
    let compressed = buffer.read_var_i32().map_err(|e| e.to_string())?;
    let length = usize::try_from(length).map_err(|_| "negative length".to_owned())?;
    if compressed == 0 {
        let mut body = vec![0u8; length];
        buffer
            .read_bytes_into(&mut body)
            .map_err(|e| e.to_string())?;
        Ok(body)
    } else {
        let compressed = usize::try_from(compressed).map_err(|_| "negative length".to_owned())?;
        let mut packed = vec![0u8; compressed];
        buffer
            .read_bytes_into(&mut packed)
            .map_err(|e| e.to_string())?;
        let body = zstd::bulk::decompress(&packed, length).map_err(|e| e.to_string())?;
        if body.len() != length {
            return Err("length after decompression did not match".into());
        }
        Ok(body)
    }
}

/// `MsgStateLeavePvs` (§16): `u32` tick, `i32` count and entities, `i32` count and entities of chunks (empty).
pub fn msg_state_leave_pvs(tick: Tick, entities: &[NetEntity]) -> Outgoing {
    let mut buffer = NetBuffer::new();
    buffer.write_u8(id::STATE_LEAVE_PVS);
    buffer.write_u32(tick.0);
    buffer.write_i32(i32::try_from(entities.len()).unwrap_or(i32::MAX));
    for e in entities {
        buffer.write_i32(e.raw() as i32);
    }
    buffer.write_i32(0);
    Outgoing {
        data: buffer,
        method: NetDeliveryMethod::ReliableUnordered,
        channel: 0,
    }
}

/// Parsed `MsgStateLeavePvs` (tests).
pub fn read_state_leave_pvs(buffer: &mut NetBuffer) -> Result<(u32, Vec<i32>), String> {
    let tick = buffer.read_u32().map_err(|e| e.to_string())?;
    let count = buffer.read_i32().map_err(|e| e.to_string())?.max(0);
    let mut out = Vec::new();
    for _ in 0..count {
        out.push(buffer.read_i32().map_err(|e| e.to_string())?);
    }
    Ok((tick, out))
}

/// `MsgEntity` S→C (§14.1, §16): a system event (`Type` 1), `SourceTick`, `Sequence` 0, the blob is
/// a NetSerializer root with an ID; `ReliableOrdered`, channel 0.
pub fn msg_entity_event(
    source_tick: Tick,
    event: &WireValue,
    schema: &Schema,
) -> Result<Outgoing, BuildError> {
    let blob = Codec::new(schema)
        .encode_root(event)
        .map_err(|e| BuildError(format!("event: {e}")))?;
    let mut buffer = NetBuffer::new();
    buffer.write_u8(id::ENTITY);
    buffer.write_u8(1);
    buffer.write_u32(source_tick.0);
    buffer.write_u32(0);
    buffer.write_var_i32(i32::try_from(blob.len()).unwrap_or(i32::MAX));
    buffer.write_bytes(&blob);
    Ok(Outgoing {
        data: buffer,
        method: NetDeliveryMethod::ReliableOrdered,
        channel: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_ecs::FieldMask;
    use crucible_items::Stack;

    #[test]
    fn stock_airlock_occlusion_follows_collision_in_deltas_and_full_frames() {
        let mut world = World::new();
        let door = world.spawn();
        world.set_entity_prototype(door, Some(Arc::from("Airlock")));
        let net = world.net_entity(door).unwrap();
        let mut translator = StateTranslator::new(Schema::client().unwrap()).unwrap();
        let mut projections = Projections::default();
        let schema = translator.schema();
        assert_eq!(schema.component_net_id("Occluder"), Some(797));
        assert_eq!(schema.type_id(crate::door::OCCLUDER), Some(199));

        let mut check = |from_tick,
                         tick,
                         full: bool,
                         prototype: &str,
                         collides: Option<bool>,
                         managed: bool| {
            let mut fields = Vec::new();
            if let Some(collides) = collides {
                fields.push(("can_collide".into(), NeutralValue::Bool(collides)));
            } else {
                fields.push(("angular_velocity".into(), NeutralValue::F32(0.0)));
            }
            let body = ComponentState {
                name: "Physics".into(),
                last_modified: tick,
                fields: (!full).then(|| FieldMask::bit(0)),
                value: Arc::new(NeutralValue::Struct(fields)),
            };
            let mut components = vec![body.clone()];
            if managed {
                components.push(ComponentState {
                    name: crate::door::AIRLOCK_COMPONENT.into(),
                    last_modified: tick,
                    fields: None,
                    value: Arc::new(NeutralValue::Struct(vec![(
                        "open".into(),
                        NeutralValue::Bool(collides == Some(false)),
                    )])),
                });
            }
            let entity = EntityState {
                entity: net,
                last_modified: tick,
                full,
                prototype: full.then(|| Arc::from(prototype)),
                components,
                component_set: None,
            };
            let wire = translator
                .entity_state(&world, &entity, None, 30, &mut projections, Vec::new())
                .unwrap()
                .unwrap();
            let ClientValue::Struct(entity_fields) = wire else {
                panic!("expected a client entity state");
            };
            let Some((_, ClientValue::List(changes))) = entity_fields
                .iter()
                .find(|(name, _)| *name == "ComponentChanges")
            else {
                panic!("expected component changes");
            };
            let change = |id: u16| {
                changes.iter().find_map(|change| match change {
                    ClientValue::Struct(fields)
                        if fields.contains(&("NetID", ClientValue::UInt(id.into()))) =>
                    {
                        Some(fields)
                    }
                    _ => None,
                })
            };
            let physics_change = change(translator.ids.physics).unwrap();
            assert!(physics_change.contains(&("State", physics(&body, body.value.as_ref()))));
            let occlusion = change(797);
            if let Some(enabled) = collides.filter(|_| prototype == "Airlock") {
                let occlusion = occlusion.expect("stock Airlock needs its light occluder");
                assert!(
                    occlusion.contains(&("LastModifiedTick", ClientValue::UInt(tick.0.into())))
                );
                assert!(occlusion.contains(&(
                    "State",
                    ClientValue::typed(
                        crate::door::OCCLUDER,
                        ClientValue::Struct(vec![
                            ("Enabled", ClientValue::Bool(enabled)),
                            (
                                "_polygon",
                                ClientValue::List(vec![
                                    ClientValue::Vec2([-0.5, 0.5]),
                                    ClientValue::Vec2([0.5, 0.5]),
                                    ClientValue::Vec2([0.5, -0.5]),
                                    ClientValue::Vec2([-0.5, -0.5]),
                                ]),
                            ),
                        ]),
                    ),
                )));
            } else {
                assert!(occlusion.is_none());
            }
            let frame = PlayerStateFrame {
                from_tick,
                to_tick: tick,
                entities: vec![entity],
                ..Default::default()
            };
            assert!(
                !translator
                    .game_state(&world, &frame, None)
                    .unwrap()
                    .is_empty()
            );
        };

        check(Tick::ZERO, Tick(7), true, "Airlock", Some(true), true);
        check(Tick(7), Tick(8), false, "Airlock", Some(false), false);
        check(Tick(8), Tick(9), false, "Airlock", None, false);
        check(Tick(9), Tick(10), true, "Airlock", Some(false), true);
        check(Tick::ZERO, Tick(11), true, "Airlock", Some(false), true);
        check(Tick(11), Tick(12), false, "Airlock", Some(true), false);
        check(Tick::ZERO, Tick(1), true, "Airlock", Some(true), true);
        check(Tick::ZERO, Tick(3), true, "WallSolid", Some(true), false);
    }

    #[test]
    fn alias_without_an_authoritative_body_disables_stock_collision() {
        let mut world = World::new();
        let frame = world.spawn();
        world
            .add_component(frame, AuthoritativeStaticPhysics)
            .unwrap();
        let tick = Tick(7);
        let state = EntityState {
            entity: world.net_entity(frame).unwrap(),
            last_modified: tick,
            full: true,
            prototype: Some("Girder".into()),
            components: Vec::new(),
            component_set: None,
        };
        let mut translator = StateTranslator::new(Schema::client().unwrap()).unwrap();
        let metadata =
            ClientValue::Struct(vec![("PrototypeId", ClientValue::opt_str(Some("Girder")))]);
        let expected = entity_value(
            state.entity,
            tick,
            vec![
                (
                    translator.ids.meta,
                    tick,
                    ClientValue::typed(META_STATE, metadata),
                ),
                (translator.ids.physics, tick, static_physics(false)),
            ],
        );
        assert_eq!(
            translator
                .entity_state(
                    &world,
                    &state,
                    None,
                    30,
                    &mut Projections::default(),
                    Vec::new()
                )
                .unwrap(),
            Some(expected)
        );
    }

    #[test]
    fn presentation_name_projects_with_the_stock_prototype_in_full_metadata() {
        let mut world = World::new();
        let console = world.spawn();
        let source = "CrucibleGrandCargoDispatchConsole";
        let stock = "ComputerPowerMonitoring";
        let name = "freight dispatch console";
        world.set_entity_prototype(console, Some(Arc::from(source)));
        world
            .add_component(console, PresentationName(name.into()))
            .unwrap();
        let tick = Tick(7);
        let mut state = EntityState {
            entity: world.net_entity(console).unwrap(),
            last_modified: tick,
            full: true,
            prototype: Some(stock.into()),
            components: Vec::new(),
            component_set: None,
        };
        let mut translator = StateTranslator::new(Schema::client().unwrap()).unwrap();
        let mut projections = Projections::default();
        let metadata = ClientValue::Struct(vec![
            ("PrototypeId", ClientValue::opt_str(Some(stock))),
            ("Name", ClientValue::Str(name.to_owned())),
        ]);
        let expected = entity_value(
            state.entity,
            tick,
            vec![(
                translator.ids.meta,
                tick,
                ClientValue::typed(META_STATE, metadata.clone()),
            )],
        );
        assert_eq!(
            translator
                .entity_state(&world, &state, None, 30, &mut projections, Vec::new())
                .unwrap(),
            Some(expected)
        );
        assert_eq!(
            world.entity_meta(console).unwrap().prototype(),
            Some(source)
        );
        let wire = translator.builder().body(META_STATE, &metadata).unwrap();
        let bytes = Codec::new(translator.schema())
            .encode_direct(META_STATE, &wire)
            .unwrap();
        assert!(
            bytes
                .windows(name.len())
                .any(|part| part == name.as_bytes())
        );

        state.full = false;
        state.prototype = None;
        assert!(
            translator
                .entity_state(&world, &state, None, 30, &mut projections, Vec::new())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn server_only_stack_stays_out_of_full_and_delta_client_states() {
        let mut world = World::new();
        let medical = world.spawn();
        let ordinary = world.spawn();
        for item in [medical, ordinary] {
            world
                .add_component(item, Stack::new("test", 1, 5).unwrap())
                .unwrap();
        }
        world.add_component(medical, ServerOnlyStack).unwrap();
        let tick = Tick(7);
        let state = |entity, full, prototype: &str| {
            let stack = world.get::<Stack>(entity).unwrap();
            EntityState {
                entity: world.net_entity(entity).unwrap(),
                last_modified: tick,
                full,
                prototype: full.then(|| Arc::from(prototype)),
                components: vec![ComponentState {
                    name: Arc::from("Stack"),
                    last_modified: tick,
                    fields: None,
                    value: Arc::new(NeutralValue::UInt(u64::from(stack.count()))),
                }],
                component_set: None,
            }
        };
        let mut translator = StateTranslator::new(Schema::client().unwrap()).unwrap();
        let mut projections = Projections::default();
        let meta = |name| {
            ClientValue::typed(
                META_STATE,
                ClientValue::Struct(vec![("PrototypeId", ClientValue::opt_str(Some(name)))]),
            )
        };
        for full in [true, false] {
            let hidden = state(medical, full, "Defibrillator");
            let shown = state(ordinary, full, "SheetSteel");
            let hidden_wire = translator
                .entity_state(&world, &hidden, None, 30, &mut projections, Vec::new())
                .unwrap();
            assert_eq!(
                hidden_wire,
                full.then(|| {
                    entity_value(
                        hidden.entity,
                        tick,
                        vec![(translator.ids.meta, tick, meta("Defibrillator"))],
                    )
                })
            );
            let mut visible = Vec::new();
            if full {
                visible.push((translator.ids.meta, tick, meta("SheetSteel")));
            }
            visible.push((
                translator.ids.stack,
                tick,
                crate::crafting::stack_state(&NeutralValue::UInt(1)).unwrap(),
            ));
            assert_eq!(
                translator
                    .entity_state(&world, &shown, None, 30, &mut projections, Vec::new())
                    .unwrap(),
                Some(entity_value(shown.entity, tick, visible))
            );
        }
        assert_eq!(world.get::<Stack>(medical).unwrap().count(), 1);
    }

    #[test]
    fn small_state_is_plain_and_unreliable() {
        let body = vec![7u8; 100];
        let m = msg_state(&body, false);
        assert_eq!(m.method, NetDeliveryMethod::Unreliable);
        let mut data = m.data.clone();
        assert_eq!(data.read_u8().unwrap(), id::STATE);
        assert_eq!(read_msg_state(&mut data).unwrap(), body);
    }

    #[test]
    fn flagged_state_is_reliable() {
        let m = msg_state(&[1, 2, 3], true);
        assert_eq!(m.method, NetDeliveryMethod::ReliableUnordered);
    }

    #[test]
    fn color_parsing() {
        assert_eq!(
            parse_color("#FF000080"),
            ClientValue::color(1.0, 0.0, 0.0, 128.0 / 255.0)
        );
        assert_eq!(parse_color("bogus"), ClientValue::color(1.0, 1.0, 1.0, 1.0));
    }
}
