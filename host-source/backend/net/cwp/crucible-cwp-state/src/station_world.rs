//! Optional `station.world` 1.0: device state of the Station world for the own Station client
//! (`add-station-hands-and-doors`).
//!
//! `Door` and `Panel` go to every viewer of the device; `Credential` only to the session that
//! controls the entity. The server derives them from the authoritative world for each peer and
//! overlays them on the projected snapshot, like `station.hud`. Wire IDs are pinned in
//! `schema/station-world-wire-ids.txt`.

use std::fmt;

use crucible_cwp::record::Value;
use crucible_cwp::schema::{FieldType, Schema, TypeKind, WireTypeId, WireTypeIds};
use crucible_cwp::snapshot::Snapshot;

use crate::station_interact::{IncompatibleLayout, bounded, check_layout, single_line};

pub const STATION_WORLD_EXTENSION: &str = "station.world";
pub const DOOR: &str = "station.world.Door";
pub const PANEL: &str = "station.world.Panel";
pub const CREDENTIAL: &str = "station.world.Credential";
pub(crate) const STATION_WORLD_SCHEMA: &str = include_str!("../schema/station-world.cwps");
pub(crate) const STATION_WORLD_WIRE_IDS: &str =
    include_str!("../schema/station-world-wire-ids.txt");

const DOOR_FIELDS: [(&str, FieldType); 7] = [
    ("open", FieldType::Bool),
    ("locked", FieldType::Bool),
    ("welded", FieldType::Bool),
    ("powered", FieldType::Bool),
    ("denying", FieldType::Bool),
    ("access", FieldType::String),
    ("allowed", FieldType::UInt(2)),
];
const PANEL_FIELDS: [(&str, FieldType); 2] = [
    ("sector", FieldType::String),
    ("operational", FieldType::Bool),
];
const CREDENTIAL_FIELDS: [(&str, FieldType); 1] = [("tags", FieldType::String)];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StationWorldError {
    IncompatibleLayout(&'static str),
    InvalidValues(&'static str),
}

impl fmt::Display for StationWorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleLayout(name) => write!(f, "unsupported station.world layout {name}"),
            Self::InvalidValues(name) => write!(f, "invalid {name} values"),
        }
    }
}

impl std::error::Error for StationWorldError {}

impl From<IncompatibleLayout> for StationWorldError {
    fn from(error: IncompatibleLayout) -> Self {
        Self::IncompatibleLayout(error.0)
    }
}

/// `allowed` of [`DoorRecord`] for the viewer's controlled entity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DoorAccess {
    #[default]
    NoReader = 0,
    Allowed = 1,
    Denied = 2,
}

/// Every viewer of an access-controlled door.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DoorRecord {
    pub open: bool,
    pub locked: bool,
    pub welded: bool,
    pub powered: bool,
    pub denying: bool,
    /// Alternatives of required tags; an empty list or an empty alternative opens for anyone.
    pub access: Vec<Vec<String>>,
    pub allowed: DoorAccess,
}

impl DoorRecord {
    /// `access` as `A+B|C`: empty when any alternative is empty (the door opens for anyone).
    pub fn access_text(&self) -> String {
        if self.access.iter().any(Vec::is_empty) {
            return String::new();
        }
        self.access
            .iter()
            .map(|tags| {
                tags.iter()
                    .map(|tag| single_line(tag).replace(['|', '+'], " "))
                    .collect::<Vec<_>>()
                    .join("+")
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Bool(self.open),
            Value::Bool(self.locked),
            Value::Bool(self.welded),
            Value::Bool(self.powered),
            Value::Bool(self.denying),
            Value::Text(bounded(self.access_text())),
            Value::Unsigned(self.allowed as u64),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationWorldError> {
        let invalid = || StationWorldError::InvalidValues(DOOR);
        let [
            Value::Bool(open),
            Value::Bool(locked),
            Value::Bool(welded),
            Value::Bool(powered),
            Value::Bool(denying),
            Value::Text(access),
            Value::Unsigned(allowed),
        ] = values
        else {
            return Err(invalid());
        };
        Ok(Self {
            open: *open,
            locked: *locked,
            welded: *welded,
            powered: *powered,
            denying: *denying,
            access: access
                .split('|')
                .filter(|alternative| !alternative.is_empty())
                .map(|alternative| alternative.split('+').map(str::to_owned).collect())
                .collect(),
            allowed: match allowed {
                0 => DoorAccess::NoReader,
                1 => DoorAccess::Allowed,
                2 => DoorAccess::Denied,
                _ => return Err(invalid()),
            },
        })
    }
}

/// Every viewer of a power panel.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PanelRecord {
    pub sector: String,
    pub operational: bool,
}

impl PanelRecord {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Text(single_line(&self.sector)),
            Value::Bool(self.operational),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationWorldError> {
        let [Value::Text(sector), Value::Bool(operational)] = values else {
            return Err(StationWorldError::InvalidValues(PANEL));
        };
        Ok(Self {
            sector: sector.clone(),
            operational: *operational,
        })
    }
}

/// Owner-only access tags of the controlled entity's worn ID.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CredentialRecord {
    pub tags: Vec<String>,
}

impl CredentialRecord {
    /// Sorted, unique tags joined by `+`.
    pub fn values(&self) -> Vec<Value> {
        let mut tags: Vec<_> = self
            .tags
            .iter()
            .map(|tag| single_line(tag).replace('+', " "))
            .collect();
        tags.sort();
        tags.dedup();
        vec![Value::Text(bounded(tags.join("+")))]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationWorldError> {
        let [Value::Text(tags)] = values else {
            return Err(StationWorldError::InvalidValues(CREDENTIAL));
        };
        Ok(Self {
            tags: tags
                .split('+')
                .filter(|tag| !tag.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }
}

/// Component IDs of a peer that negotiated `station.world` 1.0 with the server's exact layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StationWorldCodec {
    pub door: u32,
    pub panel: u32,
    pub credential: u32,
}

impl StationWorldCodec {
    pub fn new(schema: &Schema, assignments: &WireTypeIds) -> Result<Self, StationWorldError> {
        let component = |name: &'static str, fields: &[(&str, FieldType)]| {
            check_layout::<StationWorldError>(schema, name, TypeKind::Component, fields)?;
            match assignments.get(name) {
                Some(WireTypeId::Component(id)) => Ok(id),
                _ => Err(StationWorldError::IncompatibleLayout(name)),
            }
        };
        Ok(Self {
            door: component(DOOR, &DOOR_FIELDS)?,
            panel: component(PANEL, &PANEL_FIELDS)?,
            credential: component(CREDENTIAL, &CREDENTIAL_FIELDS)?,
        })
    }

    /// Replaces the world records of a projected snapshot: `Door` and `Panel` for every entity
    /// the callbacks describe, `Credential` only on the owner's entity. Stale records from the
    /// baseline are removed first.
    pub fn overlay(
        &self,
        snapshot: &mut Snapshot,
        mut door: impl FnMut(u32) -> Option<DoorRecord>,
        mut panel: impl FnMut(u32) -> Option<PanelRecord>,
        owner: Option<(u32, &CredentialRecord)>,
    ) {
        for (&entity, components) in &mut snapshot.entities {
            for id in [self.door, self.panel, self.credential] {
                components.remove(&id);
            }
            if let Some(door) = door(entity) {
                components.insert(self.door, door.values());
            }
            if let Some(panel) = panel(entity) {
                components.insert(self.panel, panel.values());
            }
            if let Some((_, credential)) = owner.filter(|(owner, _)| *owner == entity) {
                components.insert(self.credential, credential.values());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::station_hud::{endpoint_schema, schema_with_station_interact};

    #[test]
    fn endpoint_schema_pins_the_world_components_after_interact() {
        for map_grid in [false, true] {
            let (schema, ids) = endpoint_schema(map_grid).unwrap();
            let codec = StationWorldCodec::new(&schema, &ids).unwrap();
            assert_eq!((codec.door, codec.panel, codec.credential), (38, 39, 40));
            let extension = schema
                .extensions()
                .find(|extension| extension.name == STATION_WORLD_EXTENSION)
                .unwrap();
            assert!(!extension.required);
            assert_eq!((extension.major, extension.minor), (1, 0));
        }
    }

    #[test]
    fn door_access_text_round_trips_and_free_doors_need_nothing() {
        let door = DoorRecord {
            open: false,
            locked: false,
            welded: false,
            powered: true,
            denying: true,
            access: vec![
                vec!["External".into(), "Engineering".into()],
                vec!["Command".into()],
            ],
            allowed: DoorAccess::Denied,
        };
        assert_eq!(door.access_text(), "External+Engineering|Command");
        assert_eq!(DoorRecord::decode(&door.values()), Ok(door.clone()));
        let free = DoorRecord {
            access: vec![Vec::new()],
            allowed: DoorAccess::Allowed,
            ..door.clone()
        };
        assert_eq!(free.access_text(), "");
        assert!(
            DoorRecord::decode(&free.values())
                .unwrap()
                .access
                .is_empty()
        );
        let mut bad = door.values();
        bad[6] = Value::Unsigned(3);
        assert!(DoorRecord::decode(&bad).is_err());
        let card = CredentialRecord {
            tags: vec![
                "Maintenance".into(),
                "Engineering".into(),
                "Engineering".into(),
            ],
        };
        assert_eq!(
            card.values(),
            [Value::Text("Engineering+Maintenance".into())]
        );
        assert_eq!(
            CredentialRecord::decode(&card.values()).unwrap().tags,
            ["Engineering", "Maintenance"]
        );
        let panel = PanelRecord {
            sector: "S2".into(),
            operational: false,
        };
        assert_eq!(PanelRecord::decode(&panel.values()), Ok(panel));
    }

    #[test]
    fn overlay_shows_devices_to_all_and_the_card_to_the_owner_only() {
        let (schema, ids) = schema_with_station_interact().unwrap();
        let codec = StationWorldCodec::new(&schema, &ids).unwrap();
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
            tick: 3,
            last_input: 0,
            entities: BTreeMap::from([
                (1, BTreeMap::new()),
                (2, BTreeMap::new()),
                (3, BTreeMap::new()),
            ]),
        };
        let card = CredentialRecord {
            tags: vec!["Common".into()],
        };
        codec.overlay(
            &mut snapshot,
            |entity| (entity == 2).then(DoorRecord::default),
            |entity| {
                (entity == 3).then(|| PanelRecord {
                    sector: "S2".into(),
                    operational: true,
                })
            },
            Some((1, &card)),
        );
        assert_eq!(
            snapshot.entities[&1].keys().copied().collect::<Vec<_>>(),
            [codec.credential]
        );
        assert_eq!(
            snapshot.entities[&2].keys().copied().collect::<Vec<_>>(),
            [codec.door]
        );
        assert_eq!(
            snapshot.entities[&3].keys().copied().collect::<Vec<_>>(),
            [codec.panel]
        );
        let full = snapshots.encode(&snapshot, None).unwrap();
        assert_eq!(snapshots.decode(&full, None).unwrap(), snapshot);
        let mut next = snapshot.clone();
        next.tick = 4;
        codec.overlay(&mut next, |_| None, |_| None, None);
        assert!(next.entities.values().all(BTreeMap::is_empty));
        let delta = snapshots.encode(&next, Some(&snapshot)).unwrap();
        assert_eq!(snapshots.decode(&delta, Some(&snapshot)).unwrap(), next);
    }
}
