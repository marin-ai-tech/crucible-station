//! Optional `station.lobby` 1.0: job choice of the own Station client (`add-station-job-choice`).
//!
//! Three reliable messages: the owner-only `JobList` (jobs of the round's station with free and
//! total places, the round phase and the lobby countdown), the client's `JobRequest` and the
//! owner-only `JobResult`. Wire IDs are pinned in `schema/station-lobby-wire-ids.txt` after the
//! `station.crew` message. The extension is separate from `station.hud` 1.0 and `station.crew` 1.0
//! because optional extensions are accepted only with the exact major, minor and fingerprint.

use std::fmt;

use crucible_cwp::record::Value;
use crucible_cwp::schema::{Channel, FieldType, Schema, TypeKind, WireTypeId, WireTypeIds};

pub const STATION_LOBBY_EXTENSION: &str = "station.lobby";
pub const JOB_LIST: &str = "station.lobby.JobList";
pub const JOB_REQUEST: &str = "station.lobby.JobRequest";
pub const JOB_RESULT: &str = "station.lobby.JobResult";
pub(crate) const STATION_LOBBY_SCHEMA: &str = include_str!("../schema/station-lobby.cwps");
pub(crate) const STATION_LOBBY_WIRE_IDS: &str =
    include_str!("../schema/station-lobby-wire-ids.txt");
/// Most jobs in one `JobList`.
pub const MAX_JOBS: usize = 64;
/// Longest role, department or reason ID in UTF-8 bytes.
pub const MAX_ID_BYTES: usize = 64;

const JOB_LIST_FIELDS: [(&str, FieldType); 4] = [
    ("phase", FieldType::UInt(2)),
    ("round", FieldType::VarUInt),
    ("starts_in", FieldType::VarUInt),
    ("jobs", FieldType::String),
];
const JOB_REQUEST_FIELDS: [(&str, FieldType); 1] = [("role", FieldType::String)];
const JOB_RESULT_FIELDS: [(&str, FieldType); 4] = [
    ("requested", FieldType::String),
    ("role", FieldType::String),
    ("outcome", FieldType::UInt(2)),
    ("reason", FieldType::String),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StationLobbyError {
    IncompatibleLayout(&'static str),
    InvalidValues(&'static str),
}

impl fmt::Display for StationLobbyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleLayout(name) => write!(f, "unsupported {name} layout"),
            Self::InvalidValues(name) => write!(f, "invalid {name} values"),
        }
    }
}

impl std::error::Error for StationLobbyError {}

/// `phase` of [`JobList`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LobbyPhase {
    /// A request is the preference for the round start.
    #[default]
    Lobby = 0,
    /// A request joins the running round now.
    Round = 1,
    /// Preparation or results: requests are refused.
    Closed = 2,
}

/// One job of [`JobList`]. `None` means no limit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobSlot {
    pub role: String,
    pub department: String,
    pub free: Option<u32>,
    pub total: Option<u32>,
}

/// Owner-only list of the jobs of the round's station.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct JobList {
    pub phase: LobbyPhase,
    pub round: u32,
    /// Whole seconds to the round start in the lobby, 0 without a running countdown.
    pub starts_in: u32,
    pub jobs: Vec<JobSlot>,
}

impl JobList {
    pub fn values(&self) -> Vec<Value> {
        let count = |value: Option<u32>| value.map_or_else(|| "-".to_owned(), |n| n.to_string());
        let jobs = self
            .jobs
            .iter()
            .take(MAX_JOBS)
            .map(|job| {
                format!(
                    "{} {} {} {}",
                    job.role,
                    job.department,
                    count(job.free),
                    count(job.total)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        vec![
            Value::Unsigned(self.phase as u64),
            Value::Unsigned(self.round.into()),
            Value::Unsigned(self.starts_in.into()),
            Value::Text(jobs),
        ]
    }

    /// Strict reader: known phase, at most [`MAX_JOBS`] well-formed lines, valid IDs and
    /// `free <= total` when both are limited.
    pub fn decode(values: &[Value]) -> Result<Self, StationLobbyError> {
        let invalid = StationLobbyError::InvalidValues(JOB_LIST);
        let [
            Value::Unsigned(phase),
            Value::Unsigned(round),
            Value::Unsigned(starts_in),
            Value::Text(jobs),
        ] = values
        else {
            return Err(invalid);
        };
        let phase = match phase {
            0 => LobbyPhase::Lobby,
            1 => LobbyPhase::Round,
            2 => LobbyPhase::Closed,
            _ => return Err(invalid),
        };
        let count = |text: &str| -> Result<Option<u32>, StationLobbyError> {
            if text == "-" {
                return Ok(None);
            }
            if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid);
            }
            text.parse().map(Some).map_err(|_| invalid)
        };
        let mut slots = Vec::new();
        for line in jobs.lines().filter(|line| !line.is_empty()) {
            let [role, department, free, total] = line.split(' ').collect::<Vec<_>>()[..] else {
                return Err(invalid);
            };
            if !valid_id(role) || !valid_id(department) {
                return Err(invalid);
            }
            let (free, total) = (count(free)?, count(total)?);
            if matches!((free, total), (Some(free), Some(total)) if free > total)
                || (free.is_none() && total.is_some())
            {
                return Err(invalid);
            }
            slots.push(JobSlot {
                role: role.to_owned(),
                department: department.to_owned(),
                free,
                total,
            });
        }
        if slots.len() > MAX_JOBS {
            return Err(invalid);
        }
        Ok(Self {
            phase,
            round: u32::try_from(*round).map_err(|_| invalid)?,
            starts_in: u32::try_from(*starts_in).map_err(|_| invalid)?,
            jobs: slots,
        })
    }
}

/// Client job request: a role ID, or empty for no preference or any job.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct JobRequest {
    pub role: String,
}

impl JobRequest {
    pub fn values(&self) -> Vec<Value> {
        vec![Value::Text(self.role.clone())]
    }

    /// Strict reader: an empty role or a valid ID.
    pub fn decode(values: &[Value]) -> Result<Self, StationLobbyError> {
        match values {
            [Value::Text(role)] if role.is_empty() || valid_id(role) => {
                Ok(Self { role: role.clone() })
            }
            _ => Err(StationLobbyError::InvalidValues(JOB_REQUEST)),
        }
    }
}

/// `outcome` of [`JobResult`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum JobOutcome {
    /// The requested job was recorded (lobby) or assigned (round).
    #[default]
    Accepted = 0,
    /// The normal assignment chose another job; `reason` says why.
    FellBack = 1,
    /// Nothing changed; `reason` says why.
    Refused = 2,
}

/// Owner-only answer to a request, and in the lobby also the round-start assignment.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct JobResult {
    pub requested: String,
    /// The assigned or recorded role; empty when none.
    pub role: String,
    pub outcome: JobOutcome,
    /// Empty when accepted; otherwise a reason key ([`reason`]).
    pub reason: String,
}

/// Reason keys of [`JobResult::reason`]. The client shows `lobby-reason-<key>`.
pub mod reason {
    /// No free place of the job is left.
    pub const TAKEN: &str = "taken";
    /// The job is not offered this round.
    pub const UNAVAILABLE: &str = "unavailable";
    /// The round is being prepared or shows its results.
    pub const CLOSED: &str = "closed";
    /// The session already controls a character this round.
    pub const JOINED: &str = "joined";
    /// The server could not create the character.
    pub const SPAWN_FAILED: &str = "spawn-failed";
    /// The request was malformed.
    pub const INVALID: &str = "invalid";
}

impl JobResult {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Text(self.requested.clone()),
            Value::Text(self.role.clone()),
            Value::Unsigned(self.outcome as u64),
            Value::Text(self.reason.clone()),
        ]
    }

    /// Strict reader: known outcome, valid IDs, a reason exactly when not accepted.
    pub fn decode(values: &[Value]) -> Result<Self, StationLobbyError> {
        let invalid = StationLobbyError::InvalidValues(JOB_RESULT);
        let [
            Value::Text(requested),
            Value::Text(role),
            Value::Unsigned(outcome),
            Value::Text(reason),
        ] = values
        else {
            return Err(invalid);
        };
        let outcome = match outcome {
            0 => JobOutcome::Accepted,
            1 => JobOutcome::FellBack,
            2 => JobOutcome::Refused,
            _ => return Err(invalid),
        };
        let optional_id = |text: &str| text.is_empty() || valid_id(text);
        if !optional_id(requested)
            || !optional_id(role)
            || !optional_id(reason)
            || (outcome == JobOutcome::Accepted) != reason.is_empty()
        {
            return Err(invalid);
        }
        Ok(Self {
            requested: requested.clone(),
            role: role.clone(),
            outcome,
            reason: reason.clone(),
        })
    }
}

/// A role, department or reason ID: 1..=64 ASCII letters, digits, `_` or `-`.
pub fn valid_id(text: &str) -> bool {
    (1..=MAX_ID_BYTES).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Checks the layouts and pinned message IDs of a schema that carries `station.lobby`.
pub fn check_lobby_layout(
    schema: &Schema,
    assignments: &WireTypeIds,
) -> Result<(), StationLobbyError> {
    check(schema, assignments, JOB_LIST, &JOB_LIST_FIELDS)?;
    check(schema, assignments, JOB_REQUEST, &JOB_REQUEST_FIELDS)?;
    check(schema, assignments, JOB_RESULT, &JOB_RESULT_FIELDS)
}

fn check(
    schema: &Schema,
    assignments: &WireTypeIds,
    name: &'static str,
    fields: &[(&str, FieldType)],
) -> Result<(), StationLobbyError> {
    let descriptor = schema
        .get_type(name)
        .ok_or(StationLobbyError::IncompatibleLayout(name))?;
    let compatible = descriptor.kind == TypeKind::Message(Channel::ReliableOrdered)
        && descriptor.fields.len() == fields.len()
        && descriptor
            .fields
            .iter()
            .zip(fields)
            .all(|(field, (name, ty))| field.name == *name && field.field_type == *ty);
    match assignments.get(name) {
        Some(WireTypeId::Message(_)) if compatible => Ok(()),
        _ => Err(StationLobbyError::IncompatibleLayout(name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product_schema;
    use crate::station_crew::{CREW_TASK, STATION_CREW_EXTENSION};
    use crate::station_hud::{STATION_HUD_EXTENSION, endpoint_schema, schema_with_station_crew};

    #[test]
    fn endpoint_schema_pins_the_lobby_after_crew_and_keeps_hud_and_crew_1_0() {
        for map_grid in [false, true] {
            let (schema, ids) = endpoint_schema(map_grid).unwrap();
            check_lobby_layout(&schema, &ids).unwrap();
            for (name, id) in [(JOB_LIST, 44), (JOB_REQUEST, 45), (JOB_RESULT, 46)] {
                assert_eq!(ids.get(name), Some(WireTypeId::Message(id)));
            }
            assert_eq!(ids.get(CREW_TASK), Some(WireTypeId::Message(43)));
            let lobby = schema
                .extensions()
                .find(|extension| extension.name == STATION_LOBBY_EXTENSION)
                .unwrap();
            assert!(!lobby.required);
            assert_eq!((lobby.major, lobby.minor), (1, 0));
            // station.hud and station.crew keep their 1.0 layout and fingerprint.
            let (without, _) = schema_with_station_crew().unwrap();
            let version = |schema: &Schema, name: &str| {
                schema
                    .extensions()
                    .find(|extension| extension.name == name)
                    .map(|extension| (extension.major, extension.minor, extension.fingerprint()))
            };
            for name in [STATION_HUD_EXTENSION, STATION_CREW_EXTENSION] {
                assert_eq!(version(&schema, name), version(&without, name));
                assert_eq!(version(&schema, name).map(|(_, minor, _)| minor), Some(0));
            }
            assert!(version(&without, STATION_LOBBY_EXTENSION).is_none());
        }
        let (core, core_ids) = product_schema().unwrap();
        assert_eq!(
            check_lobby_layout(&core, &core_ids),
            Err(StationLobbyError::IncompatibleLayout(JOB_LIST))
        );
    }

    #[test]
    fn lobby_messages_round_trip_and_are_strictly_decoded() {
        let (schema, ids) = endpoint_schema(false).unwrap();
        let messages = crucible_cwp::message::MessageCodec::new(&schema, &ids, 8192, 8192).unwrap();
        let wire = |name: &str, values: Vec<Value>| {
            let encoded = messages.encode(name, &values).unwrap();
            assert_eq!(encoded.channel, Channel::ReliableOrdered);
            let decoded = messages.decode(encoded.channel, &encoded.payload).unwrap();
            assert_eq!(decoded.descriptor.full_name, name);
            decoded.values
        };
        let list = JobList {
            phase: LobbyPhase::Round,
            round: 3,
            starts_in: 0,
            jobs: vec![
                JobSlot {
                    role: "StationEngineer".into(),
                    department: "Engineering".into(),
                    free: Some(1),
                    total: Some(2),
                },
                JobSlot {
                    role: "Passenger".into(),
                    department: "Civilian".into(),
                    free: None,
                    total: None,
                },
            ],
        };
        let values = wire(JOB_LIST, list.values());
        assert_eq!(
            values[3],
            Value::Text("StationEngineer Engineering 1 2\nPassenger Civilian - -".into())
        );
        assert_eq!(JobList::decode(&values).unwrap(), list);
        let request = JobRequest {
            role: "StationEngineer".into(),
        };
        assert_eq!(
            JobRequest::decode(&wire(JOB_REQUEST, request.values())).unwrap(),
            request
        );
        assert_eq!(
            JobRequest::decode(&[Value::Text(String::new())]).unwrap(),
            JobRequest::default()
        );
        let result = JobResult {
            requested: "Captain".into(),
            role: "Passenger".into(),
            outcome: JobOutcome::FellBack,
            reason: reason::TAKEN.into(),
        };
        assert_eq!(
            JobResult::decode(&wire(JOB_RESULT, result.values())).unwrap(),
            result
        );

        let text = |jobs: &str| {
            let mut values = list.values();
            values[3] = Value::Text(jobs.into());
            JobList::decode(&values)
        };
        for invalid in [
            "StationEngineer Engineering 3 2",
            "StationEngineer Engineering - 2",
            "StationEngineer Engineering 1",
            "Station Engineer Engineering 1 2 3",
            "StationEngineer Engineering x 2",
            "StationEngineer Engineering +1 2",
        ] {
            assert!(text(invalid).is_err(), "{invalid}");
        }
        assert_eq!(text("").unwrap().jobs, []);
        assert_eq!(text("A B 0 -").unwrap().jobs[0].total, None);
        let too_many = (0..=MAX_JOBS)
            .map(|index| format!("Role{index} Dept 1 1"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text(&too_many).is_err());
        let mut values = list.values();
        values[0] = Value::Unsigned(3);
        assert!(JobList::decode(&values).is_err());

        for invalid in ["Station Engineer", "Role\n", &"x".repeat(MAX_ID_BYTES + 1)] {
            assert!(JobRequest::decode(&[Value::Text(invalid.into())]).is_err());
        }
        let accepted_with_reason = JobResult {
            outcome: JobOutcome::Accepted,
            ..result.clone()
        };
        assert!(JobResult::decode(&accepted_with_reason.values()).is_err());
        let refused_without_reason = JobResult {
            outcome: JobOutcome::Refused,
            reason: String::new(),
            ..result.clone()
        };
        assert!(JobResult::decode(&refused_without_reason.values()).is_err());
        let mut values = result.values();
        values[2] = Value::Unsigned(3);
        assert!(JobResult::decode(&values).is_err());
    }
}
