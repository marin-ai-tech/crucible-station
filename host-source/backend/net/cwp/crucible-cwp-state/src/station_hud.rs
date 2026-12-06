//! Optional `station.hud` 1.0: the main HUD of the own Station client.
//!
//! The extension adds four components and three messages to the endpoint schema. The wire IDs
//! are pinned in `schema/station-hud-wire-ids.txt`; core and grid assignments stay unchanged.
//! HUD components are not neutral replicated components: the server derives them from the
//! authoritative world for each peer and overlays them on the projected snapshot
//! ([`StationHudCodec::overlay`]). `Appearance` goes to every viewer of an entity; `Body`,
//! `Hands` and `Alerts` go only to the session that controls the entity.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt;

use crucible_cwp::record::Value;
use crucible_cwp::schema::{Channel, FieldType, Schema, TypeKind, WireTypeId, WireTypeIds};
use crucible_cwp::snapshot::Snapshot;

use crate::core_schema::{CORE_SCHEMA, CORE_WIRE_IDS, ProductSchemaError, locked_schema};
use crate::map_grid::{
    MAP_GRID_SCHEMA, MAP_GRID_V2_SCHEMA, MAP_GRID_V2_WIRE_IDS, MAP_GRID_WIRE_IDS,
};
use crate::station_crew::{STATION_CREW_SCHEMA, STATION_CREW_WIRE_IDS};
use crate::station_device::{STATION_DEVICE_SCHEMA, STATION_DEVICE_WIRE_IDS};
use crate::station_interact::{STATION_INTERACT_SCHEMA, STATION_INTERACT_WIRE_IDS};
use crate::station_lobby::{STATION_LOBBY_SCHEMA, STATION_LOBBY_WIRE_IDS};
use crate::station_round::{STATION_ROUND_SCHEMA, STATION_ROUND_WIRE_IDS};
use crate::station_world::{STATION_WORLD_SCHEMA, STATION_WORLD_WIRE_IDS};

pub const STATION_HUD_EXTENSION: &str = "station.hud";
pub const APPEARANCE: &str = "station.hud.Appearance";
pub const BODY: &str = "station.hud.Body";
pub const HANDS: &str = "station.hud.Hands";
pub const ALERTS: &str = "station.hud.Alerts";
pub const BRIEFING: &str = "station.hud.Briefing";
pub const CHAT_SEND: &str = "station.hud.ChatSend";
pub const CHAT_LINE: &str = "station.hud.ChatLine";
/// Most alert entries in one `Alerts` record.
pub const MAX_ALERTS: usize = 16;
/// Longest `ChatSend.text` in UTF-8 bytes.
pub const MAX_CHAT_BYTES: usize = 512;
/// Longest `ChatSend.channel` in UTF-8 bytes.
pub const MAX_CHANNEL_BYTES: usize = 64;
/// `ChatSend.channel` and `ChatLine.channel` value for local speech.
pub const LOCAL_CHANNEL: &str = "local";

const STATION_HUD_SCHEMA: &str = include_str!("../schema/station-hud.cwps");
pub(crate) const STATION_HUD_WIRE_IDS: &str = include_str!("../schema/station-hud-wire-ids.txt");
const FIXED: FieldType = FieldType::Fixed {
    bits: 24,
    scale: 64,
};

const APPEARANCE_FIELDS: [(&str, FieldType); 5] = [
    ("prototype", FieldType::String),
    ("name", FieldType::String),
    ("kind", FieldType::UInt(3)),
    ("mob_state", FieldType::UInt(2)),
    ("llm", FieldType::Bool),
];
const BODY_FIELDS: [(&str, FieldType); 8] = [
    ("mob_state", FieldType::UInt(2)),
    ("health", FieldType::UInt(7)),
    ("brute", FIXED),
    ("burn", FIXED),
    ("toxin", FIXED),
    ("airloss", FIXED),
    ("bloodloss", FIXED),
    ("bleeding", FieldType::Bool),
];
const HANDS_FIELDS: [(&str, FieldType); 5] = [
    ("active", FieldType::UInt(1)),
    ("left_entity", FieldType::VarUInt),
    ("left_name", FieldType::String),
    ("right_entity", FieldType::VarUInt),
    ("right_name", FieldType::String),
];
const ALERTS_FIELDS: [(&str, FieldType); 1] = [("entries", FieldType::Bytes)];
const BRIEFING_FIELDS: [(&str, FieldType); 6] = [
    ("job", FieldType::String),
    ("department", FieldType::String),
    ("objective", FieldType::String),
    ("steps", FieldType::String),
    ("secret_role", FieldType::String),
    ("round", FieldType::VarUInt),
];
const CHAT_SEND_FIELDS: [(&str, FieldType); 2] =
    [("channel", FieldType::String), ("text", FieldType::String)];
const CHAT_LINE_FIELDS: [(&str, FieldType); 6] = [
    ("channel", FieldType::String),
    ("speaker", FieldType::String),
    ("speaker_entity", FieldType::VarUInt),
    ("text", FieldType::String),
    ("llm", FieldType::Bool),
    ("tick", FieldType::VarUInt),
];

/// Core plus `station.hud`, for clients and tests that offer only the HUD.
pub fn schema_with_station_hud() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    schema_with(false, false, false, false, false, false)
}

/// Core, `station.hud` and `station.crew` without `station.lobby`, for clients and tests that
/// offer the HUD and crew tasks but no job choice.
pub fn schema_with_station_crew() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    schema_with(false, true, false, false, false, false)
}

/// Core, `station.hud`, `station.crew` and `station.lobby` without `station.interact` and
/// `station.world`: the schema of a client from before `add-station-hands-and-doors`.
pub fn schema_with_station_lobby() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    schema_with(false, true, true, false, false, false)
}

/// `station.hud`, `station.crew`, `station.lobby`, `station.interact`
/// ([`crate::station_interact`]) and `station.world` ([`crate::station_world`]) without
/// `grid.chunks` and `station.device`: the schema of a client from before
/// `add-station-device-windows`.
pub fn schema_with_station_interact() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    schema_with(false, true, true, true, false, false)
}

/// The extensions of [`schema_with_station_interact`] and `station.device`
/// ([`crate::station_device`]) without `grid.chunks` and `station.round`: the schema of a client
/// from before `add-station-round-results`.
pub fn schema_with_station_device() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    schema_with(false, true, true, true, true, false)
}

/// Every Station extension without `grid.chunks`: those of [`schema_with_station_device`] and
/// `station.round` ([`crate::station_round`]).
pub fn schema_with_station_round() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    schema_with(false, true, true, true, true, true)
}

/// The listener schema: core, optionally `grid.chunks` 1.0 and 2.0 (a peer negotiates one of
/// them), and always the optional `station.hud`, `station.crew` ([`crate::station_crew`]),
/// `station.lobby` ([`crate::station_lobby`]), `station.interact`, `station.world`,
/// `station.device` and `station.round`. Every assignment comes from the lock files; an unpinned
/// type is an error.
pub fn endpoint_schema(map_grid: bool) -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    schema_with(map_grid, true, true, true, true, true)
}

fn schema_with(
    map_grid: bool,
    crew: bool,
    lobby: bool,
    interact: bool,
    device: bool,
    round: bool,
) -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    let mut sources = vec![("core.cwps", CORE_SCHEMA)];
    let mut lock = CORE_WIRE_IDS.to_owned();
    if map_grid {
        sources.push(("map-grid.cwps", MAP_GRID_SCHEMA));
        sources.push(("map-grid-v2.cwps", MAP_GRID_V2_SCHEMA));
        lock.push('\n');
        lock.push_str(MAP_GRID_WIRE_IDS);
        lock.push('\n');
        lock.push_str(MAP_GRID_V2_WIRE_IDS);
    }
    sources.push(("station-hud.cwps", STATION_HUD_SCHEMA));
    lock.push('\n');
    lock.push_str(STATION_HUD_WIRE_IDS);
    if crew {
        sources.push(("station-crew.cwps", STATION_CREW_SCHEMA));
        lock.push('\n');
        lock.push_str(STATION_CREW_WIRE_IDS);
    }
    if lobby {
        sources.push(("station-lobby.cwps", STATION_LOBBY_SCHEMA));
        lock.push('\n');
        lock.push_str(STATION_LOBBY_WIRE_IDS);
    }
    if interact {
        sources.push(("station-interact.cwps", STATION_INTERACT_SCHEMA));
        sources.push(("station-world.cwps", STATION_WORLD_SCHEMA));
        for ids in [STATION_INTERACT_WIRE_IDS, STATION_WORLD_WIRE_IDS] {
            lock.push('\n');
            lock.push_str(ids);
        }
    }
    if device {
        sources.push(("station-device.cwps", STATION_DEVICE_SCHEMA));
        lock.push('\n');
        lock.push_str(STATION_DEVICE_WIRE_IDS);
    }
    if round {
        sources.push(("station-round.cwps", STATION_ROUND_SCHEMA));
        lock.push('\n');
        lock.push_str(STATION_ROUND_WIRE_IDS);
    }
    locked_schema(sources, &lock)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StationHudError {
    IncompatibleLayout(&'static str),
    InvalidValues(&'static str),
    TextTooLong,
    InvalidChannel,
    InvalidAlerts,
}

impl fmt::Display for StationHudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleLayout(name) => write!(f, "unsupported station.hud layout {name}"),
            Self::InvalidValues(name) => write!(f, "invalid {name} values"),
            Self::TextTooLong => write!(f, "chat text exceeds {MAX_CHAT_BYTES} bytes"),
            Self::InvalidChannel => f.write_str("invalid chat channel"),
            Self::InvalidAlerts => f.write_str("invalid station.hud alert entries"),
        }
    }
}

impl std::error::Error for StationHudError {}

/// `kind` of [`Appearance`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntityKind {
    Other = 0,
    Crew = 1,
    Item = 2,
    Structure = 3,
    Creature = 4,
}

/// `mob_state` of [`Appearance`] and [`Body`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MobState {
    #[default]
    Alive = 0,
    Critical = 1,
    Dead = 2,
}

/// Visible to every viewer of the entity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Appearance {
    pub prototype: String,
    pub name: String,
    pub kind: EntityKind,
    pub mob_state: MobState,
    /// The entity is controlled by an LLM seat of the agent seat registry.
    pub llm: bool,
}

impl Appearance {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Text(self.prototype.clone()),
            Value::Text(self.name.clone()),
            Value::Unsigned(self.kind as u64),
            Value::Unsigned(self.mob_state as u64),
            Value::Bool(self.llm),
        ]
    }
}

/// Owner only. Damage totals are in damage points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Body {
    pub mob_state: MobState,
    /// Percent of the healthy state, clamped to 0..=100.
    pub health: u8,
    pub brute: f64,
    pub burn: f64,
    pub toxin: f64,
    pub airloss: f64,
    pub bloodloss: f64,
    pub bleeding: bool,
}

impl Body {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.mob_state as u64),
            Value::Unsigned(self.health.min(100).into()),
            fixed_points(self.brute),
            fixed_points(self.burn),
            fixed_points(self.toxin),
            fixed_points(self.airloss),
            fixed_points(self.bloodloss),
            Value::Bool(self.bleeding),
        ]
    }
}

/// `fixed(24,64)`: rounded and clamped to the representable range.
fn fixed_points(points: f64) -> Value {
    let limit = (1i64 << 23) - 1;
    let raw = if points.is_finite() {
        ((points * 64.0).round() as i64).clamp(-limit, limit)
    } else {
        0
    };
    Value::Signed(raw)
}

/// One occupied hand.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HeldItem {
    pub entity: u32,
    pub name: String,
}

/// `active` of [`HandsView`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ActiveHand {
    #[default]
    Left = 0,
    Right = 1,
}

/// Owner only. An empty hand is entity 0 with an empty name.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HandsView {
    pub active: ActiveHand,
    pub left: Option<HeldItem>,
    pub right: Option<HeldItem>,
}

impl HandsView {
    pub fn values(&self) -> Vec<Value> {
        let hand = |item: &Option<HeldItem>| {
            item.as_ref()
                .map_or((0, String::new()), |item| (item.entity, item.name.clone()))
        };
        let (left_entity, left_name) = hand(&self.left);
        let (right_entity, right_name) = hand(&self.right);
        vec![
            Value::Unsigned(self.active as u64),
            Value::Unsigned(left_entity.into()),
            Value::Text(left_name),
            Value::Unsigned(right_entity.into()),
            Value::Text(right_name),
        ]
    }
}

/// Alert kinds of `station.hud` 1.0. Receivers show unknown kinds as a generic alert.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum AlertKind {
    Cold = 1,
    Heat = 2,
    LowPressure = 3,
    HighPressure = 4,
    NoAir = 5,
    Toxins = 6,
    Hunger = 7,
    Thirst = 8,
    Bleeding = 9,
    Stunned = 10,
    Cuffed = 11,
    Critical = 12,
}

/// One entry of `Alerts.entries`. `severity` is 1..=3.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Alert {
    pub kind: u16,
    pub severity: u8,
}

impl Alert {
    pub fn new(kind: AlertKind, severity: u8) -> Self {
        Self {
            kind: kind as u16,
            severity,
        }
    }
}

/// Canonical alert list: one entry per kind with its highest severity (clamped to 1..=3,
/// severity 0 drops the entry), sorted by severity descending, then kind ascending, and capped
/// at [`MAX_ALERTS`]. Equal inputs in any order give equal lists.
pub fn canonical_alerts(alerts: impl IntoIterator<Item = Alert>) -> Vec<Alert> {
    let mut strongest = BTreeMap::new();
    for alert in alerts.into_iter().filter(|alert| alert.severity != 0) {
        let severity = alert.severity.min(3);
        strongest
            .entry(alert.kind)
            .and_modify(|current: &mut u8| *current = (*current).max(severity))
            .or_insert(severity);
    }
    let mut list: Vec<_> = strongest
        .into_iter()
        .map(|(kind, severity)| Alert { kind, severity })
        .collect();
    list.sort_by_key(|alert| (Reverse(alert.severity), alert.kind));
    list.truncate(MAX_ALERTS);
    list
}

/// `Alerts.entries` bytes: count u8, then per entry kind u16 little-endian and severity u8.
/// The input is canonicalised first ([`canonical_alerts`]).
pub fn encode_alerts(alerts: impl IntoIterator<Item = Alert>) -> Vec<u8> {
    let list = canonical_alerts(alerts);
    let mut bytes = Vec::with_capacity(1 + list.len() * 3);
    bytes.push(list.len() as u8);
    for alert in list {
        bytes.extend_from_slice(&alert.kind.to_le_bytes());
        bytes.push(alert.severity);
    }
    bytes
}

/// Strict reader for `Alerts.entries`: exact length, at most 16 entries, severities 1..=3,
/// canonical order.
pub fn decode_alerts(bytes: &[u8]) -> Result<Vec<Alert>, StationHudError> {
    let (&count, rest) = bytes.split_first().ok_or(StationHudError::InvalidAlerts)?;
    let count = usize::from(count);
    if count > MAX_ALERTS || rest.len() != count * 3 {
        return Err(StationHudError::InvalidAlerts);
    }
    let alerts: Vec<_> = rest
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[low, high, severity]| Alert {
            kind: u16::from_le_bytes([low, high]),
            severity,
        })
        .collect();
    if alerts
        .iter()
        .any(|alert| !(1..=3).contains(&alert.severity))
        || canonical_alerts(alerts.iter().copied()) != alerts
    {
        return Err(StationHudError::InvalidAlerts);
    }
    Ok(alerts)
}

/// Owner-only role briefing.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Briefing {
    pub job: String,
    pub department: String,
    pub objective: String,
    /// Newline-separated.
    pub steps: String,
    /// Empty when the owner has no secret role.
    pub secret_role: String,
    pub round: u32,
}

impl Briefing {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Text(self.job.clone()),
            Value::Text(self.department.clone()),
            Value::Text(self.objective.clone()),
            Value::Text(self.steps.clone()),
            Value::Text(self.secret_role.clone()),
            Value::Unsigned(self.round.into()),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationHudError> {
        let [
            Value::Text(job),
            Value::Text(department),
            Value::Text(objective),
            Value::Text(steps),
            Value::Text(secret_role),
            Value::Unsigned(round),
        ] = values
        else {
            return Err(StationHudError::InvalidValues(BRIEFING));
        };
        Ok(Self {
            job: job.clone(),
            department: department.clone(),
            objective: objective.clone(),
            steps: steps.clone(),
            secret_role: secret_role.clone(),
            round: u32::try_from(*round).map_err(|_| StationHudError::InvalidValues(BRIEFING))?,
        })
    }
}

/// Client chat input: `local` speech or a radio channel key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatSend {
    pub channel: String,
    pub text: String,
}

impl ChatSend {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Text(self.channel.clone()),
            Value::Text(self.text.clone()),
        ]
    }

    /// Accepts at most [`MAX_CHAT_BYTES`] of text and a short channel without whitespace or
    /// control characters. Content rules of speech stay with comms.
    pub fn decode(values: &[Value]) -> Result<Self, StationHudError> {
        let [Value::Text(channel), Value::Text(text)] = values else {
            return Err(StationHudError::InvalidValues(CHAT_SEND));
        };
        if text.len() > MAX_CHAT_BYTES {
            return Err(StationHudError::TextTooLong);
        }
        if channel.is_empty()
            || channel.len() > MAX_CHANNEL_BYTES
            || channel.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(StationHudError::InvalidChannel);
        }
        Ok(Self {
            channel: channel.clone(),
            text: text.clone(),
        })
    }

    pub fn is_local(&self) -> bool {
        self.channel == LOCAL_CHANNEL
    }
}

/// One line a recipient may hear.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatLine {
    pub channel: String,
    pub speaker: String,
    /// 0 when the speaker has no visible entity.
    pub speaker_entity: u32,
    pub text: String,
    pub llm: bool,
    pub tick: u32,
}

impl ChatLine {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Text(self.channel.clone()),
            Value::Text(self.speaker.clone()),
            Value::Unsigned(self.speaker_entity.into()),
            Value::Text(self.text.clone()),
            Value::Bool(self.llm),
            Value::Unsigned(self.tick.into()),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationHudError> {
        let invalid = || StationHudError::InvalidValues(CHAT_LINE);
        let [
            Value::Text(channel),
            Value::Text(speaker),
            Value::Unsigned(speaker_entity),
            Value::Text(text),
            Value::Bool(llm),
            Value::Unsigned(tick),
        ] = values
        else {
            return Err(invalid());
        };
        Ok(Self {
            channel: channel.clone(),
            speaker: speaker.clone(),
            speaker_entity: u32::try_from(*speaker_entity).map_err(|_| invalid())?,
            text: text.clone(),
            llm: *llm,
            tick: u32::try_from(*tick).map_err(|_| invalid())?,
        })
    }
}

/// Owner-only HUD records of the controlled entity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnerHud {
    /// Network ID of the controlled entity.
    pub entity: u32,
    /// `None` when the entity has no vitals or damage.
    pub body: Option<Body>,
    /// `None` when the entity has no hands.
    pub hands: Option<HandsView>,
    pub alerts: Vec<Alert>,
}

/// Component IDs of a peer that negotiated `station.hud` 1.0 with the server's exact layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StationHudCodec {
    pub appearance: u32,
    pub body: u32,
    pub hands: u32,
    pub alerts: u32,
}

impl StationHudCodec {
    /// Checks every `station.hud` 1.0 layout the server writes or reads.
    pub fn new(schema: &Schema, assignments: &WireTypeIds) -> Result<Self, StationHudError> {
        let component = |name: &'static str, fields: &[(&str, FieldType)]| {
            check_layout(schema, name, TypeKind::Component, fields)?;
            match assignments.get(name) {
                Some(WireTypeId::Component(id)) => Ok(id),
                _ => Err(StationHudError::IncompatibleLayout(name)),
            }
        };
        let message = |name: &'static str, fields: &[(&str, FieldType)]| {
            check_layout(
                schema,
                name,
                TypeKind::Message(Channel::ReliableOrdered),
                fields,
            )?;
            match assignments.get(name) {
                Some(WireTypeId::Message(_)) => Ok(()),
                _ => Err(StationHudError::IncompatibleLayout(name)),
            }
        };
        message(BRIEFING, &BRIEFING_FIELDS)?;
        message(CHAT_SEND, &CHAT_SEND_FIELDS)?;
        message(CHAT_LINE, &CHAT_LINE_FIELDS)?;
        Ok(Self {
            appearance: component(APPEARANCE, &APPEARANCE_FIELDS)?,
            body: component(BODY, &BODY_FIELDS)?,
            hands: component(HANDS, &HANDS_FIELDS)?,
            alerts: component(ALERTS, &ALERTS_FIELDS)?,
        })
    }

    /// Replaces the HUD components of a projected snapshot: `Appearance` for every entity
    /// `appearance` describes, and the owner records only on the owner's entity when it is in
    /// view. Stale HUD components from the baseline are removed first, so the next delta also
    /// clears records that no longer apply.
    pub fn overlay(
        &self,
        snapshot: &mut Snapshot,
        mut appearance: impl FnMut(u32) -> Option<Appearance>,
        owner: Option<&OwnerHud>,
    ) {
        for (&entity, components) in &mut snapshot.entities {
            for id in [self.appearance, self.body, self.hands, self.alerts] {
                components.remove(&id);
            }
            if let Some(appearance) = appearance(entity) {
                components.insert(self.appearance, appearance.values());
            }
            let Some(owner) = owner.filter(|owner| owner.entity == entity) else {
                continue;
            };
            if let Some(body) = &owner.body {
                components.insert(self.body, body.values());
            }
            if let Some(hands) = &owner.hands {
                components.insert(self.hands, hands.values());
            }
            components.insert(
                self.alerts,
                vec![Value::Bytes(encode_alerts(owner.alerts.iter().copied()))],
            );
        }
    }
}

fn check_layout(
    schema: &Schema,
    name: &'static str,
    kind: TypeKind,
    fields: &[(&str, FieldType)],
) -> Result<(), StationHudError> {
    let descriptor = schema
        .get_type(name)
        .ok_or(StationHudError::IncompatibleLayout(name))?;
    let compatible = descriptor.kind == kind
        && descriptor.fields.len() == fields.len()
        && descriptor
            .fields
            .iter()
            .zip(fields)
            .all(|(field, (name, ty))| field.name == *name && field.field_type == *ty);
    if compatible {
        Ok(())
    } else {
        Err(StationHudError::IncompatibleLayout(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_grid::schema_with_map_grid;
    use crate::product_schema;

    #[test]
    fn endpoint_schema_keeps_core_and_grid_ids_and_pins_the_hud_range() {
        let (core, core_ids) = product_schema().unwrap();
        let (grid, grid_ids) = schema_with_map_grid().unwrap();
        for (map_grid, base, base_ids) in [(false, &core, &core_ids), (true, &grid, &grid_ids)] {
            let (schema, ids) = endpoint_schema(map_grid).unwrap();
            for ty in base.types() {
                assert_eq!(ids.get(&ty.full_name), base_ids.get(&ty.full_name));
                let same = schema.get_type(&ty.full_name).unwrap();
                assert!(same.kind == ty.kind && same.fields.len() == ty.fields.len());
            }
            let hud = StationHudCodec::new(&schema, &ids).unwrap();
            assert_eq!(
                (hud.appearance, hud.body, hud.hands, hud.alerts),
                (32, 33, 34, 35)
            );
            for (name, id) in [(BRIEFING, 40), (CHAT_SEND, 41), (CHAT_LINE, 42)] {
                assert_eq!(ids.get(name), Some(WireTypeId::Message(id)));
            }
            let extension = schema
                .extensions()
                .find(|extension| extension.name == STATION_HUD_EXTENSION)
                .unwrap();
            assert!(!extension.required);
            assert_eq!((extension.major, extension.minor), (1, 0));
        }
        // The grid listener declares grid.chunks 1.0 and 2.0 side by side with their pinned IDs.
        let (schema, ids) = endpoint_schema(true).unwrap();
        let grid_versions: Vec<_> = schema
            .extensions()
            .filter(|extension| extension.name == "grid.chunks")
            .map(|extension| (extension.major, extension.minor, extension.required))
            .collect();
        assert_eq!(grid_versions, [(1, 0, false), (2, 0, false)]);
        for (name, id) in [
            (
                crate::map_grid::MAP_GRID_COMPONENT,
                WireTypeId::Component(13),
            ),
            (
                crate::map_grid::stream::GRID_MANIFEST,
                WireTypeId::Component(14),
            ),
            (
                crate::map_grid::stream::GRID_CATALOGUE,
                WireTypeId::Message(27),
            ),
            (
                crate::map_grid::stream::CHUNK_BATCH,
                WireTypeId::Message(28),
            ),
        ] {
            assert_eq!(ids.get(name), Some(id), "{name}");
        }
        assert!(StationHudCodec::new(&core, &core_ids).is_err());
    }

    #[test]
    fn alerts_are_deduplicated_sorted_capped_and_strictly_decoded() {
        let mut input: Vec<_> = (1..=20u16)
            .map(|kind| Alert {
                kind,
                severity: (kind % 3) as u8 + 1,
            })
            .collect();
        input.push(Alert::new(AlertKind::Cold, 3));
        input.push(Alert::new(AlertKind::Heat, 0));
        input.push(Alert::new(AlertKind::NoAir, 9));
        let mut reversed = input.clone();
        reversed.reverse();
        let bytes = encode_alerts(input);
        assert_eq!(bytes, encode_alerts(reversed));
        let alerts = decode_alerts(&bytes).unwrap();
        assert_eq!(alerts.len(), MAX_ALERTS);
        assert_eq!(bytes.len(), 1 + 3 * MAX_ALERTS);
        assert_eq!(alerts[0], Alert::new(AlertKind::Cold, 3));
        assert!(alerts.contains(&Alert::new(AlertKind::NoAir, 3)));
        assert!(
            alerts
                .windows(2)
                .all(|pair| (Reverse(pair[0].severity), pair[0].kind)
                    < (Reverse(pair[1].severity), pair[1].kind))
        );
        assert_eq!(encode_alerts([]), [0]);
        assert_eq!(
            encode_alerts([Alert::new(AlertKind::LowPressure, 2)]),
            [1, 3, 0, 2]
        );
        for invalid in [
            &[][..],
            &[1, 3, 0][..],
            &[1, 3, 0, 4][..],
            &[2, 3, 0, 1, 1, 0, 2][..],
            &[17][..],
        ] {
            assert_eq!(decode_alerts(invalid), Err(StationHudError::InvalidAlerts));
        }
    }

    #[test]
    fn chat_send_is_bounded_and_records_follow_the_schema_order() {
        let (schema, ids) = schema_with_station_hud().unwrap();
        let messages = crucible_cwp::message::MessageCodec::new(&schema, &ids, 4096, 4096).unwrap();
        let send = ChatSend {
            channel: "Engineering".into(),
            text: "x".repeat(MAX_CHAT_BYTES),
        };
        let encoded = messages.encode(CHAT_SEND, &send.values()).unwrap();
        let decoded = messages.decode(encoded.channel, &encoded.payload).unwrap();
        assert_eq!(ChatSend::decode(&decoded.values), Ok(send.clone()));
        assert!(!send.is_local());
        let long = ChatSend {
            text: "x".repeat(MAX_CHAT_BYTES + 1),
            ..send.clone()
        };
        assert_eq!(
            ChatSend::decode(&long.values()),
            Err(StationHudError::TextTooLong)
        );
        for channel in ["", "two words", "line\n"] {
            let bad = ChatSend {
                channel: channel.into(),
                ..send.clone()
            };
            assert_eq!(
                ChatSend::decode(&bad.values()),
                Err(StationHudError::InvalidChannel)
            );
        }
        let line = ChatLine {
            channel: LOCAL_CHANNEL.into(),
            speaker: "Βέρα Λις".into(),
            speaker_entity: 7,
            text: "γεια".into(),
            llm: true,
            tick: 90,
        };
        let encoded = messages.encode(CHAT_LINE, &line.values()).unwrap();
        assert_eq!(
            ChatLine::decode(
                &messages
                    .decode(encoded.channel, &encoded.payload)
                    .unwrap()
                    .values
            ),
            Ok(line)
        );
        let briefing = Briefing {
            job: "StationEngineer".into(),
            department: "Engineering".into(),
            objective: "Restore power".into(),
            steps: "a\nb".into(),
            secret_role: String::new(),
            round: 3,
        };
        let encoded = messages.encode(BRIEFING, &briefing.values()).unwrap();
        assert_eq!(encoded.channel, Channel::ReliableOrdered);
        assert_eq!(
            Briefing::decode(
                &messages
                    .decode(encoded.channel, &encoded.payload)
                    .unwrap()
                    .values
            ),
            Ok(briefing)
        );
    }

    #[test]
    fn overlay_gives_owner_records_only_to_the_owner_and_clears_stale_ones() {
        let (schema, ids) = schema_with_station_hud().unwrap();
        let hud = StationHudCodec::new(&schema, &ids).unwrap();
        let codec = crucible_cwp::snapshot::SnapshotCodec::new(
            &schema,
            &ids,
            crucible_cwp::snapshot::SnapshotLimits {
                bytes: 64 * 1024,
                entities: 64,
                components_per_entity: 16,
                field_bytes: 4096,
            },
        )
        .unwrap();
        let mut snapshot = Snapshot {
            tick: 10,
            last_input: 0,
            entities: BTreeMap::from([(1, BTreeMap::new()), (2, BTreeMap::new())]),
        };
        let look = |entity: u32| {
            Some(Appearance {
                prototype: format!("Proto{entity}"),
                name: String::new(),
                kind: EntityKind::Crew,
                mob_state: MobState::Alive,
                llm: entity == 2,
            })
        };
        let owner = OwnerHud {
            entity: 1,
            body: Some(Body {
                health: 250,
                brute: 12.5,
                burn: f64::NAN,
                bloodloss: 1e9,
                ..Body::default()
            }),
            hands: Some(HandsView {
                active: ActiveHand::Right,
                left: None,
                right: Some(HeldItem {
                    entity: 9,
                    name: "Wrench".into(),
                }),
            }),
            alerts: vec![Alert::new(AlertKind::Cold, 2)],
        };
        hud.overlay(&mut snapshot, look, Some(&owner));
        let own = &snapshot.entities[&1];
        assert_eq!(own[&hud.body][1], Value::Unsigned(100));
        assert_eq!(own[&hud.body][2], Value::Signed(800));
        assert_eq!(own[&hud.body][3], Value::Signed(0));
        assert_eq!(own[&hud.body][6], Value::Signed((1 << 23) - 1));
        assert_eq!(own[&hud.hands][3], Value::Unsigned(9));
        assert_eq!(own[&hud.alerts], [Value::Bytes(vec![1, 1, 0, 2])]);
        let other = &snapshot.entities[&2];
        assert_eq!(other.keys().copied().collect::<Vec<_>>(), [hud.appearance]);
        assert_eq!(other[&hud.appearance][4], Value::Bool(true));
        let full = codec.encode(&snapshot, None).unwrap();
        assert_eq!(codec.decode(&full, None).unwrap(), snapshot);

        let mut next = snapshot.clone();
        next.tick = 11;
        hud.overlay(&mut next, |_| None, None);
        assert!(next.entities.values().all(BTreeMap::is_empty));
        let delta = codec.encode(&next, Some(&snapshot)).unwrap();
        assert_eq!(codec.decode(&delta, Some(&snapshot)).unwrap(), next);
    }
}
