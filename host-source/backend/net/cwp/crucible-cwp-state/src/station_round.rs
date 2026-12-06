//! Optional `station.round` 1.0: round state and round results of the own Station client
//! (`add-station-round-results`).
//!
//! Seven reliable messages and no components. `RoundState` goes to every session when it is
//! accepted and whenever the phase, the alert level or the evacuation changes. After the round has
//! ended every session gets `RoundResult` once, followed by its typed rows in the schema order:
//! `RoundPlayer`, `RoundObjective`, `RoundEvent`, `RoundDepartment`, then `RoundPersonal` to a
//! participant. Lists are sequences of typed row messages, not strings with separators. Times are
//! whole seconds relative to the moment the server sent the message. Nothing in this extension
//! names another player's private role or objective before the round has ended (rule 9). Wire IDs
//! are pinned in `schema/station-round-wire-ids.txt` after `station.device`.

use std::fmt;

use crucible_cwp::record::Value;
use crucible_cwp::schema::{Channel, FieldType, Schema, TypeKind, WireTypeId, WireTypeIds};

use crate::station_interact::{IncompatibleLayout, MAX_TEXT_BYTES, bounded, check_layout};

pub const STATION_ROUND_EXTENSION: &str = "station.round";
pub const ROUND_STATE: &str = "station.round.RoundState";
pub const ROUND_RESULT: &str = "station.round.RoundResult";
pub const ROUND_PLAYER: &str = "station.round.RoundPlayer";
pub const ROUND_OBJECTIVE: &str = "station.round.RoundObjective";
pub const ROUND_EVENT: &str = "station.round.RoundEvent";
pub const ROUND_DEPARTMENT: &str = "station.round.RoundDepartment";
pub const ROUND_PERSONAL: &str = "station.round.RoundPersonal";
pub(crate) const STATION_ROUND_SCHEMA: &str = include_str!("../schema/station-round.cwps");
pub(crate) const STATION_ROUND_WIRE_IDS: &str =
    include_str!("../schema/station-round-wire-ids.txt");

/// Most chronicle lines of one `RoundResult`; the server drops the oldest above it.
pub const MAX_EVENTS: usize = 128;
/// Longest ID or key (alert level, job, department, metric, objective key, event detail) in UTF-8
/// bytes.
pub const MAX_ID_BYTES: usize = 64;

/// `RoundResult.end_reason` keys.
pub mod end_reason {
    /// The round timer ran out.
    pub const TIMER: &str = "timer";
    /// The evacuation shuttle departed.
    pub const EVACUATION: &str = "evacuation";
    /// Another condition of the round rule.
    pub const RULE: &str = "rule";
    /// An administrator ended the round.
    pub const ADMIN: &str = "admin";
    /// The round had no participants.
    pub const EMPTY: &str = "empty";
    pub const ALL: [&str; 5] = [TIMER, EVACUATION, RULE, ADMIN, EMPTY];
}

/// `RoundPlayer.fate` keys.
pub mod fate {
    /// On board of the departed evacuation shuttle.
    pub const EVACUATED: &str = "evacuated";
    /// Alive on the station at the end.
    pub const STAYED: &str = "stayed";
    pub const DEAD: &str = "dead";
    /// Restrained at the end.
    pub const ARRESTED: &str = "arrested";
    /// The player left the game before the end.
    pub const LEFT: &str = "left";
    pub const ALL: [&str; 5] = [EVACUATED, STAYED, DEAD, ARRESTED, LEFT];
}

/// `RoundEvent.kind` keys.
pub mod event_kind {
    pub const INCIDENT_STARTED: &str = "incident-started";
    pub const INCIDENT_RESOLVED: &str = "incident-resolved";
    pub const EVACUATION_CALLED: &str = "evacuation-called";
    pub const EVACUATION_RECALLED: &str = "evacuation-recalled";
    pub const EVACUATION_ARRIVED: &str = "evacuation-arrived";
    pub const EVACUATION_DEPARTED: &str = "evacuation-departed";
    pub const DEATH: &str = "death";
    pub const REVIVAL: &str = "revival";
    pub const ALERT_CHANGED: &str = "alert-changed";
    pub const ROLE_REVEALED: &str = "role-revealed";
    pub const ROUND_ENDED: &str = "round-ended";
    pub const ALL: [&str; 11] = [
        INCIDENT_STARTED,
        INCIDENT_RESOLVED,
        EVACUATION_CALLED,
        EVACUATION_RECALLED,
        EVACUATION_ARRIVED,
        EVACUATION_DEPARTED,
        DEATH,
        REVIVAL,
        ALERT_CHANGED,
        ROLE_REVEALED,
        ROUND_ENDED,
    ];
}

const ROUND: (&str, FieldType) = ("round", FieldType::VarUInt);
const ROUND_STATE_FIELDS: [(&str, FieldType); 7] = [
    ROUND,
    ("phase", FieldType::UInt(2)),
    ("elapsed", FieldType::VarUInt),
    ("lobby_in", FieldType::VarUInt),
    ("alert_level", FieldType::String),
    ("evac_phase", FieldType::UInt(2)),
    ("evac_in", FieldType::VarUInt),
];
const ROUND_RESULT_FIELDS: [(&str, FieldType); 13] = [
    ROUND,
    ("preset", FieldType::String),
    ("map", FieldType::String),
    ("duration", FieldType::VarUInt),
    ("end_reason", FieldType::String),
    ("outcome", FieldType::String),
    ("outcome_text", FieldType::String),
    ("lobby_in", FieldType::VarUInt),
    ("players", FieldType::VarUInt),
    ("objectives", FieldType::VarUInt),
    ("events", FieldType::VarUInt),
    ("departments", FieldType::VarUInt),
    ("truncated", FieldType::Bool),
];
const ROUND_PLAYER_FIELDS: [(&str, FieldType); 9] = [
    ROUND,
    ("index", FieldType::VarUInt),
    ("name", FieldType::String),
    ("job", FieldType::String),
    ("role", FieldType::String),
    ("antagonist", FieldType::Bool),
    ("llm", FieldType::Bool),
    ("you", FieldType::Bool),
    ("fate", FieldType::String),
];
const ROUND_OBJECTIVE_FIELDS: [(&str, FieldType); 6] = [
    ROUND,
    ("player", FieldType::VarUInt),
    ("key", FieldType::String),
    ("text", FieldType::String),
    ("completed", FieldType::Bool),
    ("status", FieldType::String),
];
const ROUND_EVENT_FIELDS: [(&str, FieldType); 7] = [
    ROUND,
    ("index", FieldType::VarUInt),
    ("at", FieldType::VarUInt),
    ("kind", FieldType::String),
    ("subject", FieldType::String),
    ("detail", FieldType::String),
    ("text", FieldType::String),
];
const ROUND_DEPARTMENT_FIELDS: [(&str, FieldType); 6] = [
    ROUND,
    ("department", FieldType::String),
    ("metric", FieldType::String),
    ("value", FieldType::VarUInt),
    ("total", FieldType::VarUInt),
    ("text", FieldType::String),
];
const ROUND_PERSONAL_FIELDS: [(&str, FieldType); 6] = [
    ROUND,
    ("objectives_done", FieldType::VarUInt),
    ("objectives_total", FieldType::VarUInt),
    ("repairs", FieldType::VarUInt),
    ("uplink_spent", FieldType::VarUInt),
    ("played", FieldType::VarUInt),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StationRoundError {
    IncompatibleLayout(&'static str),
    InvalidValues(&'static str),
}

impl fmt::Display for StationRoundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleLayout(name) => write!(f, "unsupported station.round layout {name}"),
            Self::InvalidValues(name) => write!(f, "invalid {name} values"),
        }
    }
}

impl std::error::Error for StationRoundError {}

impl From<IncompatibleLayout> for StationRoundError {
    fn from(error: IncompatibleLayout) -> Self {
        Self::IncompatibleLayout(error.0)
    }
}

/// Checks the layouts and pinned message IDs of every `station.round` 1.0 message.
pub fn check_round_layout(
    schema: &Schema,
    assignments: &WireTypeIds,
) -> Result<(), StationRoundError> {
    for (name, fields) in [
        (ROUND_STATE, &ROUND_STATE_FIELDS[..]),
        (ROUND_RESULT, &ROUND_RESULT_FIELDS[..]),
        (ROUND_PLAYER, &ROUND_PLAYER_FIELDS[..]),
        (ROUND_OBJECTIVE, &ROUND_OBJECTIVE_FIELDS[..]),
        (ROUND_EVENT, &ROUND_EVENT_FIELDS[..]),
        (ROUND_DEPARTMENT, &ROUND_DEPARTMENT_FIELDS[..]),
        (ROUND_PERSONAL, &ROUND_PERSONAL_FIELDS[..]),
    ] {
        check_layout::<StationRoundError>(
            schema,
            name,
            TypeKind::Message(Channel::ReliableOrdered),
            fields,
        )?;
        if !matches!(assignments.get(name), Some(WireTypeId::Message(_))) {
            return Err(StationRoundError::IncompatibleLayout(name));
        }
    }
    Ok(())
}

/// `RoundState.phase`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RoundStage {
    /// The lobby or the round preparation.
    #[default]
    Lobby = 0,
    /// The round runs.
    Running = 1,
    /// The round has ended: results, the next lobby follows.
    Ended = 2,
}

/// `RoundState.evac_phase`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EvacuationStage {
    #[default]
    None = 0,
    /// Called and counting down to the arrival.
    Called = 1,
    /// Docked and counting down to the departure.
    Arrived = 2,
    Departed = 3,
}

/// Round state of every session.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundState {
    pub round: u32,
    pub phase: RoundStage,
    /// Seconds since the round start; 0 in the lobby.
    pub elapsed: u32,
    /// Seconds until the next lobby opens; only after the round has ended.
    pub lobby_in: u32,
    /// The station alert level ID, for example `green`; empty when the station has none.
    pub alert_level: String,
    pub evac_phase: EvacuationStage,
    /// Seconds until the next evacuation step; 0 without a counting step.
    pub evac_in: u32,
}

impl RoundState {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.round.into()),
            Value::Unsigned(self.phase as u64),
            Value::Unsigned(self.elapsed.into()),
            Value::Unsigned(self.lobby_in.into()),
            Value::Text(id_or_empty(&self.alert_level)),
            Value::Unsigned(self.evac_phase as u64),
            Value::Unsigned(self.evac_in.into()),
        ]
    }

    /// Strict reader: known phases, an alert level ID or empty, `elapsed` 0 in the lobby,
    /// `lobby_in` only after the end and `evac_in` only for a called or docked evacuation.
    pub fn decode(values: &[Value]) -> Result<Self, StationRoundError> {
        let invalid = || StationRoundError::InvalidValues(ROUND_STATE);
        let [
            Value::Unsigned(round),
            Value::Unsigned(phase),
            Value::Unsigned(elapsed),
            Value::Unsigned(lobby_in),
            Value::Text(alert_level),
            Value::Unsigned(evac_phase),
            Value::Unsigned(evac_in),
        ] = values
        else {
            return Err(invalid());
        };
        let phase = match phase {
            0 => RoundStage::Lobby,
            1 => RoundStage::Running,
            2 => RoundStage::Ended,
            _ => return Err(invalid()),
        };
        let evac_phase = match evac_phase {
            0 => EvacuationStage::None,
            1 => EvacuationStage::Called,
            2 => EvacuationStage::Arrived,
            3 => EvacuationStage::Departed,
            _ => return Err(invalid()),
        };
        let state = Self {
            round: number(round).ok_or_else(invalid)?,
            phase,
            elapsed: number(elapsed).ok_or_else(invalid)?,
            lobby_in: number(lobby_in).ok_or_else(invalid)?,
            alert_level: alert_level.clone(),
            evac_phase,
            evac_in: number(evac_in).ok_or_else(invalid)?,
        };
        let counting = matches!(
            state.evac_phase,
            EvacuationStage::Called | EvacuationStage::Arrived
        );
        if !(state.alert_level.is_empty() || valid_key(&state.alert_level))
            || (state.phase == RoundStage::Lobby && state.elapsed != 0)
            || (state.phase != RoundStage::Ended && state.lobby_in != 0)
            || (!counting && state.evac_in != 0)
        {
            return Err(invalid());
        }
        Ok(state)
    }
}

/// Header of the results of an ended round; the counted rows follow.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundResult {
    pub round: u32,
    pub preset: String,
    /// The map ID; empty when the server does not know it.
    pub map: String,
    /// Round length in seconds.
    pub duration: u32,
    /// An [`end_reason`] key.
    pub end_reason: String,
    /// A key of the crew's outcome, for example `crew-evacuated`.
    pub outcome: String,
    pub outcome_text: String,
    pub lobby_in: u32,
    pub players: u32,
    pub objectives: u32,
    pub events: u32,
    pub departments: u32,
    pub truncated: bool,
}

impl RoundResult {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.round.into()),
            Value::Text(id_or_empty(&self.preset)),
            Value::Text(id_or_empty(&self.map)),
            Value::Unsigned(self.duration.into()),
            Value::Text(id_or_empty(&self.end_reason)),
            Value::Text(id_or_empty(&self.outcome)),
            Value::Text(text(&self.outcome_text)),
            Value::Unsigned(self.lobby_in.into()),
            Value::Unsigned(self.players.into()),
            Value::Unsigned(self.objectives.into()),
            Value::Unsigned(self.events.into()),
            Value::Unsigned(self.departments.into()),
            Value::Bool(self.truncated),
        ]
    }

    /// Strict reader: a known end reason, an outcome key, a preset ID, a map ID or empty, at most
    /// [`MAX_EVENTS`] events and single-line text.
    pub fn decode(values: &[Value]) -> Result<Self, StationRoundError> {
        let invalid = || StationRoundError::InvalidValues(ROUND_RESULT);
        let [
            Value::Unsigned(round),
            Value::Text(preset),
            Value::Text(map),
            Value::Unsigned(duration),
            Value::Text(end_reason),
            Value::Text(outcome),
            Value::Text(outcome_text),
            Value::Unsigned(lobby_in),
            Value::Unsigned(players),
            Value::Unsigned(objectives),
            Value::Unsigned(events),
            Value::Unsigned(departments),
            Value::Bool(truncated),
        ] = values
        else {
            return Err(invalid());
        };
        let count = |raw: &u64| number(raw).ok_or_else(invalid);
        let result = Self {
            round: count(round)?,
            preset: preset.clone(),
            map: map.clone(),
            duration: count(duration)?,
            end_reason: end_reason.clone(),
            outcome: outcome.clone(),
            outcome_text: outcome_text.clone(),
            lobby_in: count(lobby_in)?,
            players: count(players)?,
            objectives: count(objectives)?,
            events: count(events)?,
            departments: count(departments)?,
            truncated: *truncated,
        };
        if !valid_key(&result.preset)
            || !(result.map.is_empty() || valid_key(&result.map))
            || !end_reason::ALL.contains(&result.end_reason.as_str())
            || !valid_key(&result.outcome)
            || !valid_text(&result.outcome_text)
            || result.events as usize > MAX_EVENTS
        {
            return Err(invalid());
        }
        Ok(result)
    }
}

/// One participant of the ended round.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundPlayer {
    pub round: u32,
    pub index: u32,
    pub name: String,
    /// The job RoleId; empty when the participant had none.
    pub job: String,
    /// The revealed role's English name, for example `Crew`.
    pub role: String,
    pub antagonist: bool,
    pub llm: bool,
    pub you: bool,
    /// A [`fate`] key.
    pub fate: String,
}

impl RoundPlayer {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.round.into()),
            Value::Unsigned(self.index.into()),
            Value::Text(text(&self.name)),
            Value::Text(id_or_empty(&self.job)),
            Value::Text(text(&self.role)),
            Value::Bool(self.antagonist),
            Value::Bool(self.llm),
            Value::Bool(self.you),
            Value::Text(id_or_empty(&self.fate)),
        ]
    }

    /// Strict reader: a name and a role, a job ID or empty, a known fate.
    pub fn decode(values: &[Value]) -> Result<Self, StationRoundError> {
        let invalid = || StationRoundError::InvalidValues(ROUND_PLAYER);
        let [
            Value::Unsigned(round),
            Value::Unsigned(index),
            Value::Text(name),
            Value::Text(job),
            Value::Text(role),
            Value::Bool(antagonist),
            Value::Bool(llm),
            Value::Bool(you),
            Value::Text(fate),
        ] = values
        else {
            return Err(invalid());
        };
        let player = Self {
            round: number(round).ok_or_else(invalid)?,
            index: number(index).ok_or_else(invalid)?,
            name: name.clone(),
            job: job.clone(),
            role: role.clone(),
            antagonist: *antagonist,
            llm: *llm,
            you: *you,
            fate: fate.clone(),
        };
        if !filled_text(&player.name)
            || !(player.job.is_empty() || valid_key(&player.job))
            || !filled_text(&player.role)
            || !fate::ALL.contains(&player.fate.as_str())
        {
            return Err(invalid());
        }
        Ok(player)
    }
}

/// One objective of a participant, revealed after the round.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundObjective {
    pub round: u32,
    /// The [`RoundPlayer::index`] of the owner.
    pub player: u32,
    pub key: String,
    pub text: String,
    pub completed: bool,
    /// The server's short English result, for example `Completed`.
    pub status: String,
}

impl RoundObjective {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.round.into()),
            Value::Unsigned(self.player.into()),
            Value::Text(id_or_empty(&self.key)),
            Value::Text(text(&self.text)),
            Value::Bool(self.completed),
            Value::Text(text(&self.status)),
        ]
    }

    /// Strict reader: an objective key, a description and a status.
    pub fn decode(values: &[Value]) -> Result<Self, StationRoundError> {
        let invalid = || StationRoundError::InvalidValues(ROUND_OBJECTIVE);
        let [
            Value::Unsigned(round),
            Value::Unsigned(player),
            Value::Text(key),
            Value::Text(description),
            Value::Bool(completed),
            Value::Text(status),
        ] = values
        else {
            return Err(invalid());
        };
        let objective = Self {
            round: number(round).ok_or_else(invalid)?,
            player: number(player).ok_or_else(invalid)?,
            key: key.clone(),
            text: description.clone(),
            completed: *completed,
            status: status.clone(),
        };
        if !valid_key(&objective.key)
            || !filled_text(&objective.text)
            || !filled_text(&objective.status)
        {
            return Err(invalid());
        }
        Ok(objective)
    }
}

/// One line of the round chronicle, oldest first.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundEvent {
    pub round: u32,
    pub index: u32,
    /// Seconds since the round start.
    pub at: u32,
    /// An [`event_kind`] key.
    pub kind: String,
    /// The character name the line is about; empty when none.
    pub subject: String,
    /// An ID or short value, for example `S2` or `red`; empty when none.
    pub detail: String,
    pub text: String,
}

impl RoundEvent {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.round.into()),
            Value::Unsigned(self.index.into()),
            Value::Unsigned(self.at.into()),
            Value::Text(id_or_empty(&self.kind)),
            Value::Text(text(&self.subject)),
            Value::Text(short(&self.detail)),
            Value::Text(text(&self.text)),
        ]
    }

    /// Strict reader: a known kind, an index below [`MAX_EVENTS`], a single-line subject and
    /// detail and a text.
    pub fn decode(values: &[Value]) -> Result<Self, StationRoundError> {
        let invalid = || StationRoundError::InvalidValues(ROUND_EVENT);
        let [
            Value::Unsigned(round),
            Value::Unsigned(index),
            Value::Unsigned(at),
            Value::Text(kind),
            Value::Text(subject),
            Value::Text(detail),
            Value::Text(line),
        ] = values
        else {
            return Err(invalid());
        };
        let event = Self {
            round: number(round).ok_or_else(invalid)?,
            index: number(index).ok_or_else(invalid)?,
            at: number(at).ok_or_else(invalid)?,
            kind: kind.clone(),
            subject: subject.clone(),
            detail: detail.clone(),
            text: line.clone(),
        };
        if event.index as usize >= MAX_EVENTS
            || !event_kind::ALL.contains(&event.kind.as_str())
            || !valid_text(&event.subject)
            || !(valid_text(&event.detail) && event.detail.len() <= MAX_ID_BYTES)
            || !filled_text(&event.text)
        {
            return Err(invalid());
        }
        Ok(event)
    }
}

/// One department line of the ended round.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundDepartment {
    pub round: u32,
    /// A DepartmentId, for example `Engineering`.
    pub department: String,
    /// A metric key, for example `outages-resolved`.
    pub metric: String,
    pub value: u32,
    /// 0 for a count without a total.
    pub total: u32,
    pub text: String,
}

impl RoundDepartment {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.round.into()),
            Value::Text(id_or_empty(&self.department)),
            Value::Text(id_or_empty(&self.metric)),
            Value::Unsigned(self.value.into()),
            Value::Unsigned(self.total.into()),
            Value::Text(text(&self.text)),
        ]
    }

    /// Strict reader: department and metric IDs, `value <= total` when a total is given.
    pub fn decode(values: &[Value]) -> Result<Self, StationRoundError> {
        let invalid = || StationRoundError::InvalidValues(ROUND_DEPARTMENT);
        let [
            Value::Unsigned(round),
            Value::Text(department),
            Value::Text(metric),
            Value::Unsigned(value),
            Value::Unsigned(total),
            Value::Text(line),
        ] = values
        else {
            return Err(invalid());
        };
        let department = Self {
            round: number(round).ok_or_else(invalid)?,
            department: department.clone(),
            metric: metric.clone(),
            value: number(value).ok_or_else(invalid)?,
            total: number(total).ok_or_else(invalid)?,
            text: line.clone(),
        };
        if !valid_key(&department.department)
            || !valid_key(&department.metric)
            || (department.total != 0 && department.value > department.total)
            || !filled_text(&department.text)
        {
            return Err(invalid());
        }
        Ok(department)
    }
}

/// The receiving participant's own round.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundPersonal {
    pub round: u32,
    pub objectives_done: u32,
    pub objectives_total: u32,
    pub repairs: u32,
    pub uplink_spent: u32,
    /// Seconds in the round.
    pub played: u32,
}

impl RoundPersonal {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.round.into()),
            Value::Unsigned(self.objectives_done.into()),
            Value::Unsigned(self.objectives_total.into()),
            Value::Unsigned(self.repairs.into()),
            Value::Unsigned(self.uplink_spent.into()),
            Value::Unsigned(self.played.into()),
        ]
    }

    /// Strict reader: no more objectives done than given.
    pub fn decode(values: &[Value]) -> Result<Self, StationRoundError> {
        let invalid = || StationRoundError::InvalidValues(ROUND_PERSONAL);
        let [
            Value::Unsigned(round),
            Value::Unsigned(done),
            Value::Unsigned(total),
            Value::Unsigned(repairs),
            Value::Unsigned(uplink_spent),
            Value::Unsigned(played),
        ] = values
        else {
            return Err(invalid());
        };
        let personal = Self {
            round: number(round).ok_or_else(invalid)?,
            objectives_done: number(done).ok_or_else(invalid)?,
            objectives_total: number(total).ok_or_else(invalid)?,
            repairs: number(repairs).ok_or_else(invalid)?,
            uplink_spent: number(uplink_spent).ok_or_else(invalid)?,
            played: number(played).ok_or_else(invalid)?,
        };
        if personal.objectives_done > personal.objectives_total {
            return Err(invalid());
        }
        Ok(personal)
    }
}

/// The complete results of one ended round for one session, in the schema's sending order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundResults {
    pub header: RoundResult,
    pub players: Vec<RoundPlayer>,
    pub objectives: Vec<RoundObjective>,
    pub events: Vec<RoundEvent>,
    pub departments: Vec<RoundDepartment>,
    /// Only to a participant.
    pub personal: Option<RoundPersonal>,
}

impl RoundResults {
    /// Message names and values in the order the schema prescribes: the header, players,
    /// objectives, events, departments, then the personal record. The header counts the rows.
    pub fn messages(&self) -> Vec<(&'static str, Vec<Value>)> {
        let mut header = self.header.clone();
        header.players = count(self.players.len());
        header.objectives = count(self.objectives.len());
        header.events = count(self.events.len());
        header.departments = count(self.departments.len());
        let mut messages = vec![(ROUND_RESULT, header.values())];
        messages.extend(self.players.iter().map(|row| (ROUND_PLAYER, row.values())));
        messages.extend(
            self.objectives
                .iter()
                .map(|row| (ROUND_OBJECTIVE, row.values())),
        );
        messages.extend(self.events.iter().map(|row| (ROUND_EVENT, row.values())));
        messages.extend(
            self.departments
                .iter()
                .map(|row| (ROUND_DEPARTMENT, row.values())),
        );
        messages.extend(
            self.personal
                .iter()
                .map(|row| (ROUND_PERSONAL, row.values())),
        );
        messages
    }
}

fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

fn number(raw: &u64) -> Option<u32> {
    u32::try_from(*raw).ok()
}

/// An ID or key: 1..=[`MAX_ID_BYTES`] bytes without whitespace or control characters.
pub fn valid_key(text: &str) -> bool {
    (1..=MAX_ID_BYTES).contains(&text.len())
        && !text.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES && !text.chars().any(char::is_control)
}

fn filled_text(text: &str) -> bool {
    valid_text(text) && !text.trim().is_empty()
}

/// Writes a valid key as it is and anything else as empty.
fn id_or_empty(text: &str) -> String {
    if valid_key(text) {
        text.to_owned()
    } else {
        String::new()
    }
}

/// Single-line text within [`MAX_TEXT_BYTES`].
fn text(value: &str) -> String {
    bounded(crate::station_interact::single_line(value))
}

/// Single-line text within [`MAX_ID_BYTES`], cut at a character boundary.
fn short(value: &str) -> String {
    let mut value = crate::station_interact::single_line(value);
    if value.len() > MAX_ID_BYTES {
        let mut end = MAX_ID_BYTES;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        value.truncate(end);
    }
    value
}

#[cfg(test)]
mod tests {
    use crucible_cwp::message::MessageCodec;

    use super::*;
    use crate::core_schema::CORE_WIRE_IDS;
    use crate::map_grid::{MAP_GRID_V2_WIRE_IDS, MAP_GRID_WIRE_IDS};
    use crate::station_crew::STATION_CREW_WIRE_IDS;
    use crate::station_device::{STATION_DEVICE_EXTENSION, STATION_DEVICE_WIRE_IDS};
    use crate::station_hud::{
        STATION_HUD_EXTENSION, STATION_HUD_WIRE_IDS, endpoint_schema, schema_with_station_device,
        schema_with_station_round,
    };
    use crate::station_interact::STATION_INTERACT_WIRE_IDS;
    use crate::station_lobby::STATION_LOBBY_WIRE_IDS;
    use crate::station_world::STATION_WORLD_WIRE_IDS;

    const MESSAGES: [(&str, u32); 7] = [
        (ROUND_STATE, 68),
        (ROUND_RESULT, 69),
        (ROUND_PLAYER, 70),
        (ROUND_OBJECTIVE, 71),
        (ROUND_EVENT, 72),
        (ROUND_DEPARTMENT, 73),
        (ROUND_PERSONAL, 74),
    ];

    #[test]
    fn endpoint_schema_pins_the_round_range_after_device_and_keeps_the_older_extensions() {
        let version = |schema: &Schema, name: &str| {
            schema
                .extensions()
                .find(|extension| extension.name == name)
                .map(|extension| (extension.major, extension.minor, extension.fingerprint()))
        };
        let (before, before_ids) = schema_with_station_device().unwrap();
        for map_grid in [false, true] {
            let (schema, ids) = endpoint_schema(map_grid).unwrap();
            check_round_layout(&schema, &ids).unwrap();
            for (name, id) in MESSAGES {
                assert_eq!(ids.get(name), Some(WireTypeId::Message(id)), "{name}");
            }
            let extension = schema
                .extensions()
                .find(|extension| extension.name == STATION_ROUND_EXTENSION)
                .unwrap();
            assert!(!extension.required);
            assert_eq!((extension.major, extension.minor), (1, 0));
            assert!(
                extension
                    .types
                    .iter()
                    .all(|ty| ty.kind != TypeKind::Component)
            );
            // The older Station extensions keep their 1.0 layout and fingerprint.
            for name in [STATION_HUD_EXTENSION, STATION_DEVICE_EXTENSION] {
                assert_eq!(version(&schema, name), version(&before, name));
            }
        }
        // The client schema before this change has no round types at all.
        assert!(check_round_layout(&before, &before_ids).is_err());
        assert!(version(&before, STATION_ROUND_EXTENSION).is_none());
        let (round, round_ids) = schema_with_station_round().unwrap();
        check_round_layout(&round, &round_ids).unwrap();
    }

    /// The round lock takes no ID of the other locks: grid 13–14 and 27–28, HUD 32–35 and 40–42,
    /// interact 36–37 and 47–60, world 38–40, crew 43, lobby 44–46, device 41–42 and 61–67.
    #[test]
    fn round_lock_does_not_overlap_the_other_locks() {
        let round = WireTypeIds::from_lock(STATION_ROUND_WIRE_IDS).unwrap();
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
            STATION_DEVICE_WIRE_IDS,
        ] {
            let ids = WireTypeIds::from_lock(lock).unwrap();
            taken.extend(ids.iter().map(|(_, id)| id));
        }
        for (name, id) in round.iter() {
            assert!(!taken.contains(&id), "{name} {id:?} is taken");
        }
        let ids: Vec<_> = round.iter().map(|(_, id)| id).collect();
        assert_eq!(ids.len(), 7);
        for id in 68..=74 {
            assert!(ids.contains(&WireTypeId::Message(id)), "{id}");
        }
        for id in [14, 27, 28].into_iter().chain(32..=67) {
            assert!(!ids.contains(&WireTypeId::Message(id)), "{id}");
            assert!(!ids.contains(&WireTypeId::Component(id)), "{id}");
        }
    }

    fn sample() -> RoundResults {
        RoundResults {
            header: RoundResult {
                round: 4,
                preset: "StationExpanded".into(),
                map: "expanded".into(),
                duration: 754,
                end_reason: end_reason::EVACUATION.into(),
                outcome: "crew-evacuated".into(),
                outcome_text: "2 of 3 crew evacuated.".into(),
                lobby_in: 15,
                truncated: false,
                ..RoundResult::default()
            },
            players: vec![RoundPlayer {
                round: 4,
                index: 0,
                name: "Ada".into(),
                job: "StationEngineer".into(),
                role: "saboteur".into(),
                antagonist: true,
                llm: true,
                you: false,
                fate: fate::EVACUATED.into(),
            }],
            objectives: vec![RoundObjective {
                round: 4,
                player: 0,
                key: "station-expanded-saboteur-1".into(),
                text: "cut the power of sector S2".into(),
                completed: true,
                status: "Completed".into(),
            }],
            events: vec![RoundEvent {
                round: 4,
                index: 0,
                at: 55,
                kind: event_kind::INCIDENT_RESOLVED.into(),
                subject: "Ada".into(),
                detail: "S2".into(),
                text: "Ada restored power to sector S2.".into(),
            }],
            departments: vec![RoundDepartment {
                round: 4,
                department: "Engineering".into(),
                metric: "outages-resolved".into(),
                value: 1,
                total: 1,
                text: "Engineering resolved 1 of 1 power outages.".into(),
            }],
            personal: Some(RoundPersonal {
                round: 4,
                objectives_done: 1,
                objectives_total: 2,
                repairs: 1,
                uplink_spent: 0,
                played: 700,
            }),
        }
    }

    #[test]
    fn round_messages_round_trip_in_the_schema_order() {
        let (schema, ids) = schema_with_station_round().unwrap();
        let messages = MessageCodec::new(&schema, &ids, 8192, 8192).unwrap();
        let wire = |name: &str, values: &[Value]| {
            let encoded = messages.encode(name, values).unwrap();
            assert_eq!(encoded.channel, Channel::ReliableOrdered);
            let decoded = messages.decode(encoded.channel, &encoded.payload).unwrap();
            (decoded.descriptor.full_name.clone(), decoded.values)
        };
        let state = RoundState {
            round: 4,
            phase: RoundStage::Running,
            elapsed: 312,
            lobby_in: 0,
            alert_level: "red".into(),
            evac_phase: EvacuationStage::Called,
            evac_in: 90,
        };
        let (name, values) = wire(ROUND_STATE, &state.values());
        assert_eq!(name, ROUND_STATE);
        assert_eq!(RoundState::decode(&values), Ok(state));

        let results = sample();
        let sent = results.messages();
        assert_eq!(
            sent.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            [
                ROUND_RESULT,
                ROUND_PLAYER,
                ROUND_OBJECTIVE,
                ROUND_EVENT,
                ROUND_DEPARTMENT,
                ROUND_PERSONAL
            ]
        );
        let mut decoded = RoundResults::default();
        for (name, values) in &sent {
            let (wire_name, values) = wire(name, values);
            assert_eq!(&wire_name, name);
            match *name {
                ROUND_RESULT => decoded.header = RoundResult::decode(&values).unwrap(),
                ROUND_PLAYER => decoded.players.push(RoundPlayer::decode(&values).unwrap()),
                ROUND_OBJECTIVE => decoded
                    .objectives
                    .push(RoundObjective::decode(&values).unwrap()),
                ROUND_EVENT => decoded.events.push(RoundEvent::decode(&values).unwrap()),
                ROUND_DEPARTMENT => decoded
                    .departments
                    .push(RoundDepartment::decode(&values).unwrap()),
                ROUND_PERSONAL => decoded.personal = Some(RoundPersonal::decode(&values).unwrap()),
                other => panic!("{other}"),
            }
        }
        assert_eq!(
            (
                decoded.header.players,
                decoded.header.objectives,
                decoded.header.events,
                decoded.header.departments
            ),
            (1, 1, 1, 1),
            "the header counts the rows"
        );
        decoded.header = results.header.clone();
        assert_eq!(decoded, results);
        // A spectator gets no personal record.
        let spectator = RoundResults {
            personal: None,
            ..results
        };
        assert!(
            spectator
                .messages()
                .iter()
                .all(|(name, _)| *name != ROUND_PERSONAL)
        );
    }

    #[test]
    fn round_messages_reject_bad_values() {
        let state = RoundState {
            round: 2,
            phase: RoundStage::Ended,
            elapsed: 600,
            lobby_in: 12,
            alert_level: String::new(),
            evac_phase: EvacuationStage::Departed,
            evac_in: 0,
        };
        assert_eq!(RoundState::decode(&state.values()), Ok(state.clone()));
        let with = |index: usize, value: Value| {
            let mut values = state.values();
            values[index] = value;
            RoundState::decode(&values)
        };
        for (index, value) in [
            (1, Value::Unsigned(3)),
            (5, Value::Unsigned(4)),
            (4, Value::Text("deep red".into())),
            (6, Value::Unsigned(30)),
            (0, Value::Unsigned(u64::from(u32::MAX) + 1)),
            (0, Value::Text("2".into())),
        ] {
            assert!(with(index, value.clone()).is_err(), "{index} {value:?}");
        }
        let lobby = RoundState {
            phase: RoundStage::Lobby,
            elapsed: 5,
            lobby_in: 0,
            ..state.clone()
        };
        assert!(RoundState::decode(&lobby.values()).is_err());
        let running = RoundState {
            phase: RoundStage::Running,
            ..state.clone()
        };
        assert!(RoundState::decode(&running.values()).is_err(), "lobby_in");
        assert!(RoundState::decode(&state.values()[..6]).is_err());

        let results = sample();
        let header = |index: usize, value: Value| {
            let mut values = results.header.values();
            values[index] = value;
            RoundResult::decode(&values)
        };
        assert!(header(4, Value::Text("timeout".into())).is_err());
        assert!(header(1, Value::Text(String::new())).is_err());
        assert!(header(5, Value::Text("crew evacuated".into())).is_err());
        assert!(header(6, Value::Text("two\nlines".into())).is_err());
        assert!(header(10, Value::Unsigned(MAX_EVENTS as u64 + 1)).is_err());
        assert!(header(2, Value::Text(String::new())).is_ok(), "no map ID");

        let player = &results.players[0];
        let row = |index: usize, value: Value| {
            let mut values = player.values();
            values[index] = value;
            RoundPlayer::decode(&values)
        };
        assert!(row(8, Value::Text("escaped".into())).is_err());
        assert!(row(2, Value::Text(" ".into())).is_err());
        assert!(row(3, Value::Text("Station Engineer".into())).is_err());
        assert!(row(3, Value::Text(String::new())).is_ok(), "no job");

        let event = &results.events[0];
        let line = |index: usize, value: Value| {
            let mut values = event.values();
            values[index] = value;
            RoundEvent::decode(&values)
        };
        assert!(line(3, Value::Text("incident".into())).is_err());
        assert!(line(1, Value::Unsigned(MAX_EVENTS as u64)).is_err());
        assert!(line(5, Value::Text("x".repeat(MAX_ID_BYTES + 1))).is_err());
        assert!(line(6, Value::Text(String::new())).is_err());
        assert!(line(4, Value::Text(String::new())).is_ok(), "no subject");

        let objective = &results.objectives[0];
        let mut values = objective.values();
        values[2] = Value::Text(String::new());
        assert!(RoundObjective::decode(&values).is_err());

        let department = &results.departments[0];
        let mut values = department.values();
        values[3] = Value::Unsigned(2);
        assert!(RoundDepartment::decode(&values).is_err(), "value > total");
        values[4] = Value::Unsigned(0);
        assert!(RoundDepartment::decode(&values).is_ok(), "a plain count");

        let personal = results.personal.unwrap();
        let mut values = personal.values();
        values[1] = Value::Unsigned(3);
        assert!(RoundPersonal::decode(&values).is_err());
    }

    #[test]
    fn writers_keep_records_decodable() {
        let event = RoundEvent {
            round: 1,
            index: 0,
            at: 0,
            kind: event_kind::DEATH.into(),
            subject: "Ada\nLovelace".into(),
            detail: "ω".repeat(MAX_ID_BYTES),
            text: "Ada died.".into(),
        };
        let values = event.values();
        let decoded = RoundEvent::decode(&values).unwrap();
        assert_eq!(decoded.subject, "Ada Lovelace");
        assert!(decoded.detail.len() <= MAX_ID_BYTES && decoded.detail.chars().all(|c| c == 'ω'));
        let state = RoundState {
            alert_level: "not an id".into(),
            ..RoundState::default()
        };
        assert_eq!(RoundState::decode(&state.values()).unwrap().alert_level, "");
    }
}
