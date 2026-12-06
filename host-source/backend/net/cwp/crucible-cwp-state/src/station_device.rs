//! Optional `station.device` 1.0: device windows of the own Station client
//! (`add-station-device-windows`).
//!
//! Two owner-only window records (`PanelWindow`, `CommsWindow`), six client requests that carry
//! the tick and sequence of `core.Command` and one owner-only refusal (`WindowRefused`). Every
//! window kind has its own typed record; there is no generic envelope. The server derives the
//! open window from its lease and the device's state for each peer and overlays it on the
//! projected snapshot, like `station.hud`. Wire IDs are pinned in
//! `schema/station-device-wire-ids.txt`.

use std::fmt;

use crucible_cwp::record::Value;
use crucible_cwp::schema::{Channel, FieldType, Schema, TypeKind, WireTypeId, WireTypeIds};
use crucible_cwp::snapshot::Snapshot;

use crate::station_interact::{IncompatibleLayout, bounded, check_layout, single_line};

pub const STATION_DEVICE_EXTENSION: &str = "station.device";
pub const PANEL_WINDOW: &str = "station.device.PanelWindow";
pub const COMMS_WINDOW: &str = "station.device.CommsWindow";
pub const WINDOW_OPEN: &str = "station.device.WindowOpen";
pub const WINDOW_CLOSE: &str = "station.device.WindowClose";
pub const COMMS_ANNOUNCE: &str = "station.device.CommsAnnounce";
pub const COMMS_CALL_EVACUATION: &str = "station.device.CommsCallEvacuation";
pub const COMMS_RECALL_EVACUATION: &str = "station.device.CommsRecallEvacuation";
pub const COMMS_SET_ALERT: &str = "station.device.CommsSetAlert";
pub const WINDOW_REFUSED: &str = "station.device.WindowRefused";
pub(crate) const STATION_DEVICE_SCHEMA: &str = include_str!("../schema/station-device.cwps");
pub(crate) const STATION_DEVICE_WIRE_IDS: &str =
    include_str!("../schema/station-device-wire-ids.txt");

/// Longest `CommsAnnounce.text` in UTF-8 bytes: the announcement length of the communications
/// console (`crucible-rounds::console`).
pub const MAX_ANNOUNCEMENT_BYTES: usize = 512;
/// Longest `CommsSetAlert.level` in UTF-8 bytes.
pub const MAX_LEVEL_BYTES: usize = 64;

/// Reason keys of `WindowRefused.reason`.
pub mod reason {
    pub const NO_CHARACTER: &str = "no-character";
    pub const NOT_VISIBLE: &str = "not-visible";
    pub const TOO_FAR: &str = "too-far";
    pub const TOO_FAST: &str = "too-fast";
    pub const NOT_A_DEVICE: &str = "not-a-device";
    pub const NOT_OPEN: &str = "not-open";
    pub const NO_ACCESS: &str = "no-access";
    pub const COOLDOWN: &str = "cooldown";
    pub const INVALID: &str = "invalid";
    /// The device's own rules said no; the text says why.
    pub const REFUSED: &str = "refused";
}

const TICK: (&str, FieldType) = ("tick", FieldType::UInt(32));
const SEQUENCE: (&str, FieldType) = ("sequence", FieldType::VarUInt);
const TARGET: (&str, FieldType) = ("target", FieldType::VarUInt);

const PANEL_WINDOW_FIELDS: [(&str, FieldType); 7] = [
    TARGET,
    ("sector", FieldType::String),
    ("operational", FieldType::Bool),
    ("tool", FieldType::String),
    ("tool_held", FieldType::Bool),
    ("repairing", FieldType::Bool),
    ("repair_ticks", FieldType::VarUInt),
];
const COMMS_WINDOW_FIELDS: [(&str, FieldType); 9] = [
    TARGET,
    ("can_announce", FieldType::Bool),
    ("cooldown_end", FieldType::VarUInt),
    ("can_call", FieldType::Bool),
    ("can_recall", FieldType::Bool),
    ("countdown_end", FieldType::VarUInt),
    ("alert_level", FieldType::String),
    ("can_set_alert", FieldType::Bool),
    ("expires", FieldType::VarUInt),
];
const TARGET_FIELDS: [(&str, FieldType); 3] = [TICK, SEQUENCE, TARGET];
const ANNOUNCE_FIELDS: [(&str, FieldType); 4] =
    [TICK, SEQUENCE, TARGET, ("text", FieldType::String)];
const SET_ALERT_FIELDS: [(&str, FieldType); 4] =
    [TICK, SEQUENCE, TARGET, ("level", FieldType::String)];
const REFUSED_FIELDS: [(&str, FieldType); 4] = [
    TARGET,
    ("request", FieldType::String),
    ("reason", FieldType::String),
    ("text", FieldType::String),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StationDeviceError {
    IncompatibleLayout(&'static str),
    InvalidValues(&'static str),
}

impl fmt::Display for StationDeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleLayout(name) => write!(f, "unsupported station.device layout {name}"),
            Self::InvalidValues(name) => write!(f, "invalid {name} values"),
        }
    }
}

impl std::error::Error for StationDeviceError {}

impl From<IncompatibleLayout> for StationDeviceError {
    fn from(error: IncompatibleLayout) -> Self {
        Self::IncompatibleLayout(error.0)
    }
}

/// Owner-only window of a sector power panel.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PanelWindowRecord {
    pub target: u32,
    pub sector: String,
    pub operational: bool,
    /// Prototype ID of the tool the repair needs; empty when none.
    pub tool: String,
    /// The active hand holds such a tool.
    pub tool_held: bool,
    /// The owner's repair action on this panel runs now.
    pub repairing: bool,
    /// Length of the repair action in server ticks.
    pub repair_ticks: u32,
}

impl PanelWindowRecord {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.target.into()),
            Value::Text(bounded(single_line(&self.sector))),
            Value::Bool(self.operational),
            Value::Text(bounded(single_line(&self.tool))),
            Value::Bool(self.tool_held),
            Value::Bool(self.repairing),
            Value::Unsigned(self.repair_ticks.into()),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationDeviceError> {
        let invalid = || StationDeviceError::InvalidValues(PANEL_WINDOW);
        let [
            Value::Unsigned(target),
            Value::Text(sector),
            Value::Bool(operational),
            Value::Text(tool),
            Value::Bool(tool_held),
            Value::Bool(repairing),
            Value::Unsigned(repair_ticks),
        ] = values
        else {
            return Err(invalid());
        };
        Ok(Self {
            target: u32::try_from(*target).map_err(|_| invalid())?,
            sector: sector.clone(),
            operational: *operational,
            tool: tool.clone(),
            tool_held: *tool_held,
            repairing: *repairing,
            repair_ticks: u32::try_from(*repair_ticks).map_err(|_| invalid())?,
        })
    }
}

/// Owner-only window of a communications console. Ticks are 0 when nothing is pending.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommsWindowRecord {
    pub target: u32,
    pub can_announce: bool,
    /// The tick from which the next announcement is accepted; 0 when it is accepted now.
    pub cooldown_end: u32,
    pub can_call: bool,
    pub can_recall: bool,
    /// The tick at which the called evacuation arrives; 0 when none is called.
    pub countdown_end: u32,
    /// Station alert level ID, for example `green` or `red`; empty when the station has none.
    pub alert_level: String,
    pub can_set_alert: bool,
    /// The tick at which the server closes the window unless it is reopened.
    pub expires: u32,
}

impl CommsWindowRecord {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.target.into()),
            Value::Bool(self.can_announce),
            Value::Unsigned(self.cooldown_end.into()),
            Value::Bool(self.can_call),
            Value::Bool(self.can_recall),
            Value::Unsigned(self.countdown_end.into()),
            Value::Text(bounded(single_line(&self.alert_level))),
            Value::Bool(self.can_set_alert),
            Value::Unsigned(self.expires.into()),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationDeviceError> {
        let invalid = || StationDeviceError::InvalidValues(COMMS_WINDOW);
        let [
            Value::Unsigned(target),
            Value::Bool(can_announce),
            Value::Unsigned(cooldown_end),
            Value::Bool(can_call),
            Value::Bool(can_recall),
            Value::Unsigned(countdown_end),
            Value::Text(alert_level),
            Value::Bool(can_set_alert),
            Value::Unsigned(expires),
        ] = values
        else {
            return Err(invalid());
        };
        let tick = |raw: &u64| u32::try_from(*raw).map_err(|_| invalid());
        Ok(Self {
            target: tick(target)?,
            can_announce: *can_announce,
            cooldown_end: tick(cooldown_end)?,
            can_call: *can_call,
            can_recall: *can_recall,
            countdown_end: tick(countdown_end)?,
            alert_level: alert_level.clone(),
            can_set_alert: *can_set_alert,
            expires: tick(expires)?,
        })
    }
}

/// The open window of the owner's controlled entity: one typed record per window kind.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeviceWindow {
    Panel(PanelWindowRecord),
    Comms(CommsWindowRecord),
}

impl DeviceWindow {
    pub fn target(&self) -> u32 {
        match self {
            Self::Panel(panel) => panel.target,
            Self::Comms(comms) => comms.target,
        }
    }
}

/// What a client request of `station.device` asks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WindowRequestKind {
    Open,
    Close,
    /// Already checked: at most [`MAX_ANNOUNCEMENT_BYTES`], no control characters, not blank.
    Announce {
        text: String,
    },
    CallEvacuation,
    RecallEvacuation,
    /// An ID without whitespace or control characters, at most [`MAX_LEVEL_BYTES`].
    SetAlert {
        level: String,
    },
}

impl WindowRequestKind {
    /// The message name without the extension, as `WindowRefused.request` carries it.
    pub fn request_name(&self) -> &'static str {
        short_name(self.full_name())
    }

    pub fn full_name(&self) -> &'static str {
        match self {
            Self::Open => WINDOW_OPEN,
            Self::Close => WINDOW_CLOSE,
            Self::Announce { .. } => COMMS_ANNOUNCE,
            Self::CallEvacuation => COMMS_CALL_EVACUATION,
            Self::RecallEvacuation => COMMS_RECALL_EVACUATION,
            Self::SetAlert { .. } => COMMS_SET_ALERT,
        }
    }
}

/// A decoded client request with the `core.Command` tick and sequence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowRequest {
    pub tick: u32,
    pub sequence: u32,
    pub target: u32,
    pub kind: WindowRequestKind,
}

impl WindowRequest {
    /// The message name and values of this request, for clients and tests.
    pub fn encode(&self) -> (&'static str, Vec<Value>) {
        let mut values = vec![
            Value::Unsigned(self.tick.into()),
            Value::Unsigned(self.sequence.into()),
            Value::Unsigned(self.target.into()),
        ];
        match &self.kind {
            WindowRequestKind::Announce { text } => values.push(Value::Text(text.clone())),
            WindowRequestKind::SetAlert { level } => values.push(Value::Text(level.clone())),
            _ => {}
        }
        (self.kind.full_name(), values)
    }

    /// Strict reader for the request messages: a positive sequence, a nonzero target, announcement
    /// text within [`MAX_ANNOUNCEMENT_BYTES`] without control characters and not blank, an alert
    /// level ID without whitespace or control characters. `Ok(None)` for a message that is not a
    /// request of this extension.
    pub fn decode(name: &str, values: &[Value]) -> Result<Option<Self>, StationDeviceError> {
        let name: &'static str = match name {
            WINDOW_OPEN => WINDOW_OPEN,
            WINDOW_CLOSE => WINDOW_CLOSE,
            COMMS_ANNOUNCE => COMMS_ANNOUNCE,
            COMMS_CALL_EVACUATION => COMMS_CALL_EVACUATION,
            COMMS_RECALL_EVACUATION => COMMS_RECALL_EVACUATION,
            COMMS_SET_ALERT => COMMS_SET_ALERT,
            _ => return Ok(None),
        };
        let invalid = || StationDeviceError::InvalidValues(name);
        let [
            Value::Unsigned(tick),
            Value::Unsigned(sequence),
            Value::Unsigned(target),
            rest @ ..,
        ] = values
        else {
            return Err(invalid());
        };
        let tick = u32::try_from(*tick).map_err(|_| invalid())?;
        let positive = |raw: &u64| u32::try_from(*raw).ok().filter(|raw| *raw != 0);
        let sequence = positive(sequence).ok_or_else(invalid)?;
        let target = positive(target).ok_or_else(invalid)?;
        let kind = match (name, rest) {
            (WINDOW_OPEN, []) => WindowRequestKind::Open,
            (WINDOW_CLOSE, []) => WindowRequestKind::Close,
            (COMMS_CALL_EVACUATION, []) => WindowRequestKind::CallEvacuation,
            (COMMS_RECALL_EVACUATION, []) => WindowRequestKind::RecallEvacuation,
            (COMMS_ANNOUNCE, [Value::Text(text)]) if valid_announcement(text) => {
                WindowRequestKind::Announce { text: text.clone() }
            }
            (COMMS_SET_ALERT, [Value::Text(level)]) if valid_level(level) => {
                WindowRequestKind::SetAlert {
                    level: level.clone(),
                }
            }
            _ => return Err(invalid()),
        };
        Ok(Some(Self {
            tick,
            sequence,
            target,
            kind,
        }))
    }
}

/// The message name without the extension prefix.
pub fn short_name(full_name: &str) -> &str {
    full_name
        .strip_prefix(STATION_DEVICE_EXTENSION)
        .and_then(|name| name.strip_prefix('.'))
        .unwrap_or(full_name)
}

fn valid_announcement(text: &str) -> bool {
    text.len() <= MAX_ANNOUNCEMENT_BYTES
        && !text.chars().any(char::is_control)
        && !text.trim().is_empty()
}

fn valid_level(level: &str) -> bool {
    !level.is_empty()
        && level.len() <= MAX_LEVEL_BYTES
        && !level.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Owner-only refusal of a request.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WindowRefusedRecord {
    pub target: u32,
    /// The refused message name, for example `WindowOpen`.
    pub request: String,
    /// A [`reason`] key.
    pub reason: String,
    /// The server's English text.
    pub text: String,
}

impl WindowRefusedRecord {
    /// A refusal with the server's default English text of the reason.
    pub fn new(target: u32, request: &str, reason: &str) -> Self {
        let text = match reason {
            reason::NO_CHARACTER => "You have no character yet.",
            reason::NOT_VISIBLE => "You cannot see that.",
            reason::TOO_FAR => "That is too far away.",
            reason::TOO_FAST => "Too many actions at once.",
            reason::NOT_A_DEVICE => "That has no window.",
            reason::NOT_OPEN => "Open the window of that device first.",
            reason::NO_ACCESS => "You do not have access to that.",
            reason::COOLDOWN => "Wait before the next announcement.",
            reason::INVALID => "That request is not valid.",
            _ => "The device refused.",
        };
        Self::with_text(target, request, reason, text)
    }

    pub fn with_text(target: u32, request: &str, reason: &str, text: &str) -> Self {
        Self {
            target,
            request: short_name(request).to_owned(),
            reason: reason.to_owned(),
            text: text.to_owned(),
        }
    }

    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.target.into()),
            Value::Text(single_line(&self.request)),
            Value::Text(single_line(&self.reason)),
            Value::Text(bounded(single_line(&self.text))),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationDeviceError> {
        let invalid = || StationDeviceError::InvalidValues(WINDOW_REFUSED);
        let [
            Value::Unsigned(target),
            Value::Text(request),
            Value::Text(reason),
            Value::Text(text),
        ] = values
        else {
            return Err(invalid());
        };
        Ok(Self {
            target: u32::try_from(*target).map_err(|_| invalid())?,
            request: request.clone(),
            reason: reason.clone(),
            text: text.clone(),
        })
    }
}

/// Component IDs of a peer that negotiated `station.device` 1.0 with the server's exact layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StationDeviceCodec {
    pub panel_window: u32,
    pub comms_window: u32,
}

impl StationDeviceCodec {
    /// Checks every `station.device` 1.0 layout the server writes or reads.
    pub fn new(schema: &Schema, assignments: &WireTypeIds) -> Result<Self, StationDeviceError> {
        for (name, fields) in [
            (WINDOW_OPEN, &TARGET_FIELDS[..]),
            (WINDOW_CLOSE, &TARGET_FIELDS[..]),
            (COMMS_ANNOUNCE, &ANNOUNCE_FIELDS[..]),
            (COMMS_CALL_EVACUATION, &TARGET_FIELDS[..]),
            (COMMS_RECALL_EVACUATION, &TARGET_FIELDS[..]),
            (COMMS_SET_ALERT, &SET_ALERT_FIELDS[..]),
            (WINDOW_REFUSED, &REFUSED_FIELDS[..]),
        ] {
            check_layout::<StationDeviceError>(
                schema,
                name,
                TypeKind::Message(Channel::ReliableOrdered),
                fields,
            )?;
            if !matches!(assignments.get(name), Some(WireTypeId::Message(_))) {
                return Err(StationDeviceError::IncompatibleLayout(name));
            }
        }
        let component = |name: &'static str, fields: &[(&str, FieldType)]| {
            check_layout::<StationDeviceError>(schema, name, TypeKind::Component, fields)?;
            match assignments.get(name) {
                Some(WireTypeId::Component(id)) => Ok(id),
                _ => Err(StationDeviceError::IncompatibleLayout(name)),
            }
        };
        Ok(Self {
            panel_window: component(PANEL_WINDOW, &PANEL_WINDOW_FIELDS)?,
            comms_window: component(COMMS_WINDOW, &COMMS_WINDOW_FIELDS)?,
        })
    }

    /// Replaces the window records of a projected snapshot: the open window only on the owner's
    /// entity when it is in view. Stale records from the baseline are removed first, so a closed
    /// window disappears in the delta.
    pub fn overlay(&self, snapshot: &mut Snapshot, owner: Option<(u32, &DeviceWindow)>) {
        for (&entity, components) in &mut snapshot.entities {
            components.remove(&self.panel_window);
            components.remove(&self.comms_window);
            let Some((_, window)) = owner.filter(|(owner, _)| *owner == entity) else {
                continue;
            };
            match window {
                DeviceWindow::Panel(panel) => {
                    components.insert(self.panel_window, panel.values());
                }
                DeviceWindow::Comms(comms) => {
                    components.insert(self.comms_window, comms.values());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crucible_cwp::message::MessageCodec;

    use super::*;
    use crate::core_schema::CORE_WIRE_IDS;
    use crate::map_grid::{MAP_GRID_V2_WIRE_IDS, MAP_GRID_WIRE_IDS};
    use crate::station_crew::STATION_CREW_WIRE_IDS;
    use crate::station_hud::{
        STATION_HUD_WIRE_IDS, endpoint_schema, schema_with_station_device,
        schema_with_station_interact,
    };
    use crate::station_interact::STATION_INTERACT_WIRE_IDS;
    use crate::station_lobby::STATION_LOBBY_WIRE_IDS;
    use crate::station_world::STATION_WORLD_WIRE_IDS;

    const MESSAGES: [(&str, u32); 7] = [
        (WINDOW_OPEN, 61),
        (WINDOW_CLOSE, 62),
        (COMMS_ANNOUNCE, 63),
        (COMMS_CALL_EVACUATION, 64),
        (COMMS_RECALL_EVACUATION, 65),
        (COMMS_SET_ALERT, 66),
        (WINDOW_REFUSED, 67),
    ];

    #[test]
    fn endpoint_schema_pins_the_device_range_after_world_and_interact() {
        for map_grid in [false, true] {
            let (schema, ids) = endpoint_schema(map_grid).unwrap();
            let codec = StationDeviceCodec::new(&schema, &ids).unwrap();
            assert_eq!((codec.panel_window, codec.comms_window), (41, 42));
            for (name, id) in MESSAGES {
                assert_eq!(ids.get(name), Some(WireTypeId::Message(id)), "{name}");
            }
            let extension = schema
                .extensions()
                .find(|extension| extension.name == STATION_DEVICE_EXTENSION)
                .unwrap();
            assert!(!extension.required);
            assert_eq!((extension.major, extension.minor), (1, 0));
        }
        // The client schema before this change has no device types at all.
        let (before, before_ids) = schema_with_station_interact().unwrap();
        assert!(StationDeviceCodec::new(&before, &before_ids).is_err());
        assert!(
            before
                .extensions()
                .all(|extension| extension.name != STATION_DEVICE_EXTENSION)
        );
        let (device, device_ids) = schema_with_station_device().unwrap();
        assert!(StationDeviceCodec::new(&device, &device_ids).is_ok());
    }

    /// The device lock takes no ID of the other locks: grid 13–14 and 27–28, HUD 32–35 and 40–42,
    /// interact 36–37 and 47–60, world 38–40, crew 43, lobby 44–46.
    #[test]
    fn device_lock_does_not_overlap_the_other_locks() {
        let device = WireTypeIds::from_lock(STATION_DEVICE_WIRE_IDS).unwrap();
        let mut taken = Vec::new();
        for lock in [
            CORE_WIRE_IDS,
            MAP_GRID_WIRE_IDS,
            MAP_GRID_V2_WIRE_IDS,
            STATION_HUD_WIRE_IDS,
            STATION_CREW_WIRE_IDS,
            STATION_LOBBY_WIRE_IDS,
            STATION_INTERACT_WIRE_IDS,
            STATION_WORLD_WIRE_IDS,
        ] {
            let ids = WireTypeIds::from_lock(lock).unwrap();
            taken.extend(ids.iter().map(|(_, id)| id));
        }
        for (name, id) in device.iter() {
            assert!(!taken.contains(&id), "{name} {id:?} is taken");
        }
        assert_eq!(device.iter().map(|(_, id)| id).collect::<Vec<_>>().len(), 9);
        for id in [41, 42] {
            assert!(
                device
                    .iter()
                    .any(|(_, taken)| taken == WireTypeId::Component(id))
            );
        }
        for id in 61..=67 {
            assert!(
                device
                    .iter()
                    .any(|(_, taken)| taken == WireTypeId::Message(id))
            );
        }
    }

    #[test]
    fn requests_round_trip_and_reject_bad_values() {
        let (schema, ids) = schema_with_station_device().unwrap();
        let messages = MessageCodec::new(&schema, &ids, 4096, 4096).unwrap();
        let kinds = [
            WindowRequestKind::Open,
            WindowRequestKind::Close,
            WindowRequestKind::Announce {
                text: "Bridge muster in five minutes.".into(),
            },
            WindowRequestKind::CallEvacuation,
            WindowRequestKind::RecallEvacuation,
            WindowRequestKind::SetAlert {
                level: "red".into(),
            },
        ];
        for (index, kind) in kinds.into_iter().enumerate() {
            let request = WindowRequest {
                tick: 700,
                sequence: index as u32 + 1,
                target: 9,
                kind,
            };
            let (name, values) = request.encode();
            let encoded = messages.encode(name, &values).unwrap();
            assert_eq!(encoded.channel, Channel::ReliableOrdered);
            let decoded = messages.decode(encoded.channel, &encoded.payload).unwrap();
            assert_eq!(
                WindowRequest::decode(&decoded.descriptor.full_name, &decoded.values),
                Ok(Some(request.clone()))
            );
            assert_eq!(
                request.kind.request_name(),
                &decoded.descriptor.full_name["station.device.".len()..]
            );
        }
        let head = |sequence: u64, target: u64| {
            vec![
                Value::Unsigned(1),
                Value::Unsigned(sequence),
                Value::Unsigned(target),
            ]
        };
        let with = |mut values: Vec<Value>, extra: Value| {
            values.push(extra);
            values
        };
        let bad = [
            (WINDOW_OPEN, head(0, 5)),
            (WINDOW_CLOSE, head(1, 0)),
            (WINDOW_OPEN, with(head(1, 5), Value::Unsigned(1))),
            (COMMS_CALL_EVACUATION, vec![Value::Unsigned(1)]),
            (COMMS_ANNOUNCE, with(head(1, 5), Value::Text("   ".into()))),
            (
                COMMS_ANNOUNCE,
                with(head(1, 5), Value::Text("line\nbreak".into())),
            ),
            (
                COMMS_ANNOUNCE,
                with(
                    head(1, 5),
                    Value::Text("x".repeat(MAX_ANNOUNCEMENT_BYTES + 1)),
                ),
            ),
            (
                COMMS_SET_ALERT,
                with(head(1, 5), Value::Text(String::new())),
            ),
            (
                COMMS_SET_ALERT,
                with(head(1, 5), Value::Text("deep red".into())),
            ),
            (COMMS_SET_ALERT, head(1, 5)),
        ];
        for (name, values) in bad {
            assert_eq!(
                WindowRequest::decode(name, &values),
                Err(StationDeviceError::InvalidValues(name)),
                "{name} {values:?}"
            );
        }
        let longest = with(
            head(1, 5),
            Value::Text("ω".repeat(MAX_ANNOUNCEMENT_BYTES / 2)),
        );
        assert!(WindowRequest::decode(COMMS_ANNOUNCE, &longest).is_ok());
        assert_eq!(WindowRequest::decode(WINDOW_REFUSED, &[]), Ok(None));
        assert_eq!(WindowRequest::decode("station.interact.Use", &[]), Ok(None));
    }

    #[test]
    fn records_and_refusals_round_trip_through_the_schema() {
        let (schema, ids) = schema_with_station_device().unwrap();
        let messages = MessageCodec::new(&schema, &ids, 8192, 8192).unwrap();
        let panel = PanelWindowRecord {
            target: 12,
            sector: "S2".into(),
            operational: false,
            tool: "Screwdriver".into(),
            tool_held: true,
            repairing: true,
            repair_ticks: 150,
        };
        assert_eq!(
            PanelWindowRecord::decode(&panel.values()),
            Ok(panel.clone())
        );
        let comms = CommsWindowRecord {
            target: 13,
            can_announce: true,
            cooldown_end: 0,
            can_call: false,
            can_recall: true,
            countdown_end: 4200,
            alert_level: "green".into(),
            can_set_alert: true,
            expires: 3600,
        };
        assert_eq!(
            CommsWindowRecord::decode(&comms.values()),
            Ok(comms.clone())
        );
        let mut bad = comms.values();
        bad[1] = Value::Unsigned(1);
        assert!(CommsWindowRecord::decode(&bad).is_err());
        assert!(PanelWindowRecord::decode(&comms.values()).is_err());
        assert_eq!(
            DeviceWindow::Comms(comms).target(),
            13,
            "the window names its device"
        );

        let refused = WindowRefusedRecord::new(12, COMMS_ANNOUNCE, reason::COOLDOWN);
        assert_eq!(
            (refused.request.as_str(), refused.reason.as_str()),
            ("CommsAnnounce", "cooldown")
        );
        assert!(!refused.text.is_empty());
        let encoded = messages.encode(WINDOW_REFUSED, &refused.values()).unwrap();
        assert_eq!(encoded.channel, Channel::ReliableOrdered);
        let decoded = messages.decode(encoded.channel, &encoded.payload).unwrap();
        assert_eq!(WindowRefusedRecord::decode(&decoded.values), Ok(refused));
        let own = WindowRefusedRecord::with_text(
            1,
            "WindowOpen",
            reason::REFUSED,
            "The console\ndoes not respond.",
        );
        assert_eq!(own.request, "WindowOpen");
        assert_eq!(
            own.values()[3],
            Value::Text("The console does not respond.".into())
        );
        for key in [
            reason::NO_CHARACTER,
            reason::NOT_VISIBLE,
            reason::TOO_FAR,
            reason::TOO_FAST,
            reason::NOT_A_DEVICE,
            reason::NOT_OPEN,
            reason::NO_ACCESS,
            reason::COOLDOWN,
            reason::INVALID,
            reason::REFUSED,
        ] {
            assert!(
                !WindowRefusedRecord::new(0, WINDOW_OPEN, key)
                    .text
                    .is_empty()
            );
        }
    }

    #[test]
    fn overlay_gives_the_open_window_only_to_the_owner() {
        let (schema, ids) = schema_with_station_device().unwrap();
        let codec = StationDeviceCodec::new(&schema, &ids).unwrap();
        let snapshots = crucible_cwp::snapshot::SnapshotCodec::new(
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
            tick: 20,
            last_input: 0,
            entities: BTreeMap::from([(1, BTreeMap::new()), (2, BTreeMap::new())]),
        };
        let panel = DeviceWindow::Panel(PanelWindowRecord {
            target: 2,
            sector: "S2".into(),
            operational: false,
            tool: "Screwdriver".into(),
            tool_held: false,
            repairing: false,
            repair_ticks: 150,
        });
        codec.overlay(&mut snapshot, Some((1, &panel)));
        assert_eq!(
            snapshot.entities[&1].keys().copied().collect::<Vec<_>>(),
            [codec.panel_window]
        );
        assert!(
            snapshot.entities[&2].is_empty(),
            "the device itself gets nothing"
        );
        let full = snapshots.encode(&snapshot, None).unwrap();
        assert_eq!(snapshots.decode(&full, None).unwrap(), snapshot);

        // Opening the console replaces the panel window; closing removes it in the delta.
        let mut console = snapshot.clone();
        console.tick = 21;
        let comms = DeviceWindow::Comms(CommsWindowRecord {
            target: 2,
            expires: 1800,
            ..CommsWindowRecord::default()
        });
        codec.overlay(&mut console, Some((1, &comms)));
        assert_eq!(
            console.entities[&1].keys().copied().collect::<Vec<_>>(),
            [codec.comms_window]
        );
        let delta = snapshots.encode(&console, Some(&snapshot)).unwrap();
        assert_eq!(snapshots.decode(&delta, Some(&snapshot)).unwrap(), console);
        let mut closed = console.clone();
        closed.tick = 22;
        codec.overlay(&mut closed, None);
        assert!(closed.entities.values().all(BTreeMap::is_empty));
        let delta = snapshots.encode(&closed, Some(&console)).unwrap();
        assert_eq!(snapshots.decode(&delta, Some(&console)).unwrap(), closed);
        // Another session's window never lands on this snapshot's entities.
        let mut other = closed.clone();
        codec.overlay(&mut other, Some((7, &panel)));
        assert!(other.entities.values().all(BTreeMap::is_empty));
    }
}
