//! Optional `station.crew` 1.0: the crew task tracker of the own Station client
//! (`add-station-crew-duties`).
//!
//! One owner-only reliable message, `CrewTask`: the standing duty of the controlled character's job
//! or the task of the round incident the job answers for. The wire ID is pinned in
//! `schema/station-crew-wire-ids.txt`. The extension is separate from `station.hud` 1.0 because
//! optional extensions are accepted only with the exact major, minor and fingerprint: bumping
//! `station.hud` to 1.1 would cut every 1.0 client off the whole HUD.

use std::fmt;

use crucible_cwp::record::Value;
use crucible_cwp::schema::{Channel, FieldType, Schema, TypeKind, WireTypeId, WireTypeIds};

pub const STATION_CREW_EXTENSION: &str = "station.crew";
pub const CREW_TASK: &str = "station.crew.CrewTask";
pub(crate) const STATION_CREW_SCHEMA: &str = include_str!("../schema/station-crew.cwps");
pub(crate) const STATION_CREW_WIRE_IDS: &str = include_str!("../schema/station-crew-wire-ids.txt");
/// Longest `key`, `args`, `objective` or `steps` value the server writes, in UTF-8 bytes.
pub const MAX_CREW_TASK_FIELD_BYTES: usize = 1024;

const CREW_TASK_FIELDS: [(&str, FieldType); 5] = [
    ("source", FieldType::UInt(2)),
    ("key", FieldType::String),
    ("args", FieldType::String),
    ("objective", FieldType::String),
    ("steps", FieldType::String),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StationCrewError {
    IncompatibleLayout,
    InvalidValues,
}

impl fmt::Display for StationCrewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleLayout => write!(f, "unsupported {CREW_TASK} layout"),
            Self::InvalidValues => write!(f, "invalid {CREW_TASK} values"),
        }
    }
}

impl std::error::Error for StationCrewError {}

/// `source` of [`CrewTaskRecord`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CrewTaskSource {
    /// The standing duty of the job.
    #[default]
    Duty = 0,
    /// The task of an active round incident.
    Incident = 1,
}

/// Owner-only current task of the controlled character.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CrewTaskRecord {
    pub source: CrewTaskSource,
    /// Localization key: `duty-<RoleId>` or `task-<incident>`.
    pub key: String,
    /// Newline-separated `name=value` lines.
    pub args: String,
    /// English objective with the args filled in.
    pub objective: String,
    /// Newline-separated English steps with the args filled in.
    pub steps: String,
}

impl CrewTaskRecord {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.source as u64),
            Value::Text(self.key.clone()),
            Value::Text(self.args.clone()),
            Value::Text(self.objective.clone()),
            Value::Text(self.steps.clone()),
        ]
    }

    /// Strict reader: known source, non-empty key and every field within
    /// [`MAX_CREW_TASK_FIELD_BYTES`].
    pub fn decode(values: &[Value]) -> Result<Self, StationCrewError> {
        let [
            Value::Unsigned(source),
            Value::Text(key),
            Value::Text(args),
            Value::Text(objective),
            Value::Text(steps),
        ] = values
        else {
            return Err(StationCrewError::InvalidValues);
        };
        let source = match source {
            0 => CrewTaskSource::Duty,
            1 => CrewTaskSource::Incident,
            _ => return Err(StationCrewError::InvalidValues),
        };
        if key.is_empty()
            || [key, args, objective, steps]
                .iter()
                .any(|field| field.len() > MAX_CREW_TASK_FIELD_BYTES)
        {
            return Err(StationCrewError::InvalidValues);
        }
        Ok(Self {
            source,
            key: key.clone(),
            args: args.clone(),
            objective: objective.clone(),
            steps: steps.clone(),
        })
    }

    /// `args` as `(name, value)` pairs; lines without `=` are skipped.
    pub fn arguments(&self) -> Vec<(&str, &str)> {
        self.args
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect()
    }
}

/// Checks the `CrewTask` layout and pinned message ID of a schema that carries `station.crew`.
pub fn check_crew_task_layout(
    schema: &Schema,
    assignments: &WireTypeIds,
) -> Result<(), StationCrewError> {
    let descriptor = schema
        .get_type(CREW_TASK)
        .ok_or(StationCrewError::IncompatibleLayout)?;
    let compatible = descriptor.kind == TypeKind::Message(Channel::ReliableOrdered)
        && descriptor.fields.len() == CREW_TASK_FIELDS.len()
        && descriptor
            .fields
            .iter()
            .zip(CREW_TASK_FIELDS)
            .all(|(field, (name, ty))| field.name == name && field.field_type == ty);
    match assignments.get(CREW_TASK) {
        Some(WireTypeId::Message(_)) if compatible => Ok(()),
        _ => Err(StationCrewError::IncompatibleLayout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product_schema;
    use crate::station_hud::{BRIEFING, endpoint_schema, schema_with_station_hud};

    #[test]
    fn endpoint_schema_pins_crew_task_after_the_hud_messages_and_keeps_station_hud_1_0() {
        for map_grid in [false, true] {
            let (schema, ids) = endpoint_schema(map_grid).unwrap();
            check_crew_task_layout(&schema, &ids).unwrap();
            assert_eq!(ids.get(CREW_TASK), Some(WireTypeId::Message(43)));
            assert_eq!(ids.get(BRIEFING), Some(WireTypeId::Message(40)));
            let crew = schema
                .extensions()
                .find(|extension| extension.name == STATION_CREW_EXTENSION)
                .unwrap();
            assert!(!crew.required);
            assert_eq!((crew.major, crew.minor), (1, 0));
            // station.hud keeps its 1.0 layout and fingerprint, so 1.0 clients keep the HUD.
            let (hud_only, _) = schema_with_station_hud().unwrap();
            let hud = |schema: &Schema| {
                schema
                    .extensions()
                    .find(|extension| extension.name == "station.hud")
                    .map(|extension| (extension.minor, extension.fingerprint()))
            };
            assert_eq!(hud(&schema), hud(&hud_only));
            assert_eq!(hud(&schema).map(|(minor, _)| minor), Some(0));
        }
        let (core, core_ids) = product_schema().unwrap();
        assert_eq!(
            check_crew_task_layout(&core, &core_ids),
            Err(StationCrewError::IncompatibleLayout)
        );
    }

    #[test]
    fn crew_task_round_trips_and_is_strictly_decoded() {
        let (schema, ids) = endpoint_schema(false).unwrap();
        let messages = crucible_cwp::message::MessageCodec::new(&schema, &ids, 4096, 4096).unwrap();
        let task = CrewTaskRecord {
            source: CrewTaskSource::Incident,
            key: "task-outage".into(),
            args: "target=sector S2 (engineering)".into(),
            objective: "Restore power in sector S2 (engineering)".into(),
            steps: "Take a screwdriver\nGo to the power panel of sector S2 (engineering)".into(),
        };
        let encoded = messages.encode(CREW_TASK, &task.values()).unwrap();
        assert_eq!(encoded.channel, Channel::ReliableOrdered);
        let decoded = messages.decode(encoded.channel, &encoded.payload).unwrap();
        assert_eq!(decoded.descriptor.full_name, CREW_TASK);
        let decoded = CrewTaskRecord::decode(&decoded.values).unwrap();
        assert_eq!(decoded, task);
        assert_eq!(decoded.arguments(), [("target", "sector S2 (engineering)")]);

        let mut values = task.values();
        values[0] = Value::Unsigned(2);
        assert_eq!(
            CrewTaskRecord::decode(&values),
            Err(StationCrewError::InvalidValues)
        );
        let empty_key = CrewTaskRecord {
            key: String::new(),
            ..task.clone()
        };
        assert!(CrewTaskRecord::decode(&empty_key.values()).is_err());
        let long = CrewTaskRecord {
            steps: "x".repeat(MAX_CREW_TASK_FIELD_BYTES + 1),
            ..task.clone()
        };
        assert!(CrewTaskRecord::decode(&long.values()).is_err());
        assert!(CrewTaskRecord::decode(&task.values()[..4]).is_err());
    }
}
