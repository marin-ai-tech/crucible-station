//! Optional `station.interact` 1.0: hands and interaction of the own Station client
//! (`add-station-hands-and-doors`).
//!
//! Two owner-only components (`Progress`, `Pack`), nine client intents that the server turns into
//! ordinary player input, two queries and three owner-only replies. The wire IDs are pinned in
//! `schema/station-interact-wire-ids.txt`. The extension is separate from `station.hud` 1.0
//! because optional extensions are accepted only with the exact major, minor and fingerprint.
//! Intents carry the tick and sequence of `core.Command`: one counter for movement and intents.

use std::fmt;

use crucible_cwp::record::Value;
use crucible_cwp::schema::{Channel, FieldType, Schema, TypeKind, WireTypeId, WireTypeIds};
use crucible_cwp::snapshot::Snapshot;

pub const STATION_INTERACT_EXTENSION: &str = "station.interact";
pub const PROGRESS: &str = "station.interact.Progress";
pub const PACK: &str = "station.interact.Pack";
pub const USE: &str = "station.interact.Use";
pub const USE_HELD: &str = "station.interact.UseHeld";
pub const DROP: &str = "station.interact.Drop";
pub const SELECT_HAND: &str = "station.interact.SelectHand";
pub const PULL: &str = "station.interact.Pull";
pub const OPEN_STORAGE: &str = "station.interact.OpenStorage";
pub const TAKE_STORED: &str = "station.interact.TakeStored";
pub const STORE_HELD: &str = "station.interact.StoreHeld";
pub const ACTION_SELECT: &str = "station.interact.ActionSelect";
pub const ACTIONS_REQUEST: &str = "station.interact.ActionsRequest";
pub const EXAMINE: &str = "station.interact.Examine";
pub const ACTIONS: &str = "station.interact.Actions";
pub const EXAMINE_LINES: &str = "station.interact.ExamineLines";
pub const FEEDBACK: &str = "station.interact.Feedback";
pub(crate) const STATION_INTERACT_SCHEMA: &str = include_str!("../schema/station-interact.cwps");
pub(crate) const STATION_INTERACT_WIRE_IDS: &str =
    include_str!("../schema/station-interact-wire-ids.txt");

/// Most items listed in `Pack.items`.
pub const MAX_PACK_ITEMS: usize = 32;
/// Most actions listed in one `Actions` message.
pub const MAX_ACTIONS: usize = 16;
/// Longest slot or action ID a client may send, in UTF-8 bytes.
pub const MAX_ID_BYTES: usize = 64;
/// Longest text field the server writes, in UTF-8 bytes; longer text is cut at a character.
pub const MAX_TEXT_BYTES: usize = 2048;

/// Reason keys of `Actions.reason` and `ExamineLines.reason`; the `interact-` prefixed form is the
/// `Feedback.key` of a refused intent.
pub mod reason {
    pub const NO_CHARACTER: &str = "no-character";
    pub const NOT_VISIBLE: &str = "not-visible";
    pub const TOO_FAR: &str = "too-far";
    pub const UNREACHABLE: &str = "unreachable";
    pub const TOO_FAST: &str = "too-fast";
    pub const INVALID: &str = "invalid";
}

const TICK: (&str, FieldType) = ("tick", FieldType::UInt(32));
const SEQUENCE: (&str, FieldType) = ("sequence", FieldType::VarUInt);
const FIXED: FieldType = FieldType::Fixed {
    bits: 24,
    scale: 64,
};

const PROGRESS_FIELDS: [(&str, FieldType); 5] = [
    ("target", FieldType::VarUInt),
    ("started", FieldType::VarUInt),
    ("deadline", FieldType::VarUInt),
    ("finished", FieldType::VarUInt),
    ("outcome", FieldType::UInt(3)),
];
const PACK_FIELDS: [(&str, FieldType); 4] = [
    ("storage", FieldType::VarUInt),
    ("slot", FieldType::String),
    ("open", FieldType::Bool),
    ("items", FieldType::String),
];
const USE_FIELDS: [(&str, FieldType); 6] = [
    TICK,
    SEQUENCE,
    ("target", FieldType::VarUInt),
    ("parent", FieldType::VarUInt),
    ("x", FIXED),
    ("y", FIXED),
];
const PLAIN_FIELDS: [(&str, FieldType); 2] = [TICK, SEQUENCE];
const SELECT_HAND_FIELDS: [(&str, FieldType); 3] = [TICK, SEQUENCE, ("hand", FieldType::UInt(1))];
const TARGET_FIELDS: [(&str, FieldType); 3] = [TICK, SEQUENCE, ("target", FieldType::VarUInt)];
const SLOT_FIELDS: [(&str, FieldType); 3] = [TICK, SEQUENCE, ("slot", FieldType::String)];
const TAKE_STORED_FIELDS: [(&str, FieldType); 4] = [
    TICK,
    SEQUENCE,
    ("storage", FieldType::VarUInt),
    ("item", FieldType::VarUInt),
];
const ACTION_SELECT_FIELDS: [(&str, FieldType); 4] = [
    TICK,
    SEQUENCE,
    ("target", FieldType::VarUInt),
    ("action", FieldType::String),
];
const QUERY_FIELDS: [(&str, FieldType); 1] = [("target", FieldType::VarUInt)];
const ACTIONS_FIELDS: [(&str, FieldType); 3] = [
    ("target", FieldType::VarUInt),
    ("reason", FieldType::String),
    ("actions", FieldType::String),
];
const EXAMINE_LINES_FIELDS: [(&str, FieldType); 3] = [
    ("target", FieldType::VarUInt),
    ("reason", FieldType::String),
    ("lines", FieldType::String),
];
const FEEDBACK_FIELDS: [(&str, FieldType); 4] = [
    ("target", FieldType::VarUInt),
    ("key", FieldType::String),
    ("args", FieldType::String),
    ("text", FieldType::String),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StationInteractError {
    IncompatibleLayout(&'static str),
    InvalidValues(&'static str),
}

impl fmt::Display for StationInteractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleLayout(name) => {
                write!(f, "unsupported station.interact layout {name}")
            }
            Self::InvalidValues(name) => write!(f, "invalid {name} values"),
        }
    }
}

impl std::error::Error for StationInteractError {}

/// `outcome` of [`ProgressRecord`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ProgressOutcome {
    #[default]
    Running = 0,
    Completed = 1,
    Cancelled = 2,
    Moved = 3,
    Refused = 4,
}

/// Owner-only current or last finished long action of the controlled entity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProgressRecord {
    pub target: u32,
    pub started: u32,
    pub deadline: u32,
    /// 0 while the action runs.
    pub finished: u32,
    pub outcome: ProgressOutcome,
}

impl ProgressRecord {
    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.target.into()),
            Value::Unsigned(self.started.into()),
            Value::Unsigned(self.deadline.into()),
            Value::Unsigned(self.finished.into()),
            Value::Unsigned(self.outcome as u64),
        ]
    }
}

/// One stored item of [`PackRecord`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackItem {
    pub entity: u32,
    pub name: String,
}

/// Owner-only worn storage of the controlled entity.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PackRecord {
    pub storage: u32,
    pub slot: String,
    pub open: bool,
    /// Listed only while open.
    pub items: Vec<PackItem>,
}

impl PackRecord {
    /// `items` as `"<entity> <name>"` lines; names lose control characters, at most
    /// [`MAX_PACK_ITEMS`] lines, nothing while closed.
    pub fn values(&self) -> Vec<Value> {
        let items = if self.open {
            self.items
                .iter()
                .take(MAX_PACK_ITEMS)
                .map(|item| format!("{} {}", item.entity, single_line(&item.name)))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        };
        vec![
            Value::Unsigned(self.storage.into()),
            Value::Text(self.slot.clone()),
            Value::Bool(self.open),
            Value::Text(bounded(items)),
        ]
    }
}

/// Owner-only records of the controlled entity.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OwnerInteract {
    /// Network ID of the controlled entity.
    pub entity: u32,
    pub progress: Option<ProgressRecord>,
    pub pack: Option<PackRecord>,
}

/// Hand of `SelectHand`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hand {
    Left,
    Right,
}

/// What a client intent asks the controlled entity to do.
#[derive(Clone, Debug, PartialEq)]
pub enum IntentKind {
    /// `target` 0 means the point `x`, `y` in the frame of `parent`.
    Use {
        target: u32,
        parent: u32,
        x: f32,
        y: f32,
    },
    UseHeld,
    Drop,
    SelectHand(Hand),
    Pull {
        target: u32,
    },
    OpenStorage {
        slot: String,
    },
    TakeStored {
        storage: u32,
        item: u32,
    },
    StoreHeld {
        slot: String,
    },
    ActionSelect {
        target: u32,
        action: String,
    },
}

impl IntentKind {
    /// Entities the intent names; the server checks that the peer sees each of them.
    pub fn references(&self) -> Vec<u32> {
        match self {
            Self::Use {
                target: 0, parent, ..
            } => vec![*parent],
            Self::Use { target, .. }
            | Self::Pull { target }
            | Self::ActionSelect { target, .. } => {
                vec![*target]
            }
            Self::TakeStored { storage, item } => vec![*storage, *item],
            Self::UseHeld
            | Self::Drop
            | Self::SelectHand(_)
            | Self::OpenStorage { .. }
            | Self::StoreHeld { .. } => Vec::new(),
        }
    }
}

/// A decoded client intent with the `core.Command` tick and sequence.
#[derive(Clone, Debug, PartialEq)]
pub struct Intent {
    pub tick: u32,
    pub sequence: u32,
    pub kind: IntentKind,
}

impl Intent {
    /// The message name and values of this intent, for clients and tests.
    pub fn encode(&self) -> (&'static str, Vec<Value>) {
        let mut values = vec![
            Value::Unsigned(self.tick.into()),
            Value::Unsigned(self.sequence.into()),
        ];
        let name = match &self.kind {
            IntentKind::Use {
                target,
                parent,
                x,
                y,
            } => {
                values.extend([
                    Value::Unsigned((*target).into()),
                    Value::Unsigned((*parent).into()),
                    fixed(*x),
                    fixed(*y),
                ]);
                USE
            }
            IntentKind::UseHeld => USE_HELD,
            IntentKind::Drop => DROP,
            IntentKind::SelectHand(hand) => {
                values.push(Value::Unsigned(u64::from(*hand == Hand::Right)));
                SELECT_HAND
            }
            IntentKind::Pull { target } => {
                values.push(Value::Unsigned((*target).into()));
                PULL
            }
            IntentKind::OpenStorage { slot } => {
                values.push(Value::Text(slot.clone()));
                OPEN_STORAGE
            }
            IntentKind::TakeStored { storage, item } => {
                values.extend([
                    Value::Unsigned((*storage).into()),
                    Value::Unsigned((*item).into()),
                ]);
                TAKE_STORED
            }
            IntentKind::StoreHeld { slot } => {
                values.push(Value::Text(slot.clone()));
                STORE_HELD
            }
            IntentKind::ActionSelect { target, action } => {
                values.extend([
                    Value::Unsigned((*target).into()),
                    Value::Text(action.clone()),
                ]);
                ACTION_SELECT
            }
        };
        (name, values)
    }

    /// Strict reader for the intent messages: a positive sequence, nonzero entities, a finite
    /// point, short slot and action IDs without whitespace or control characters. `Ok(None)` for
    /// a message that is not an intent.
    pub fn decode(name: &str, values: &[Value]) -> Result<Option<Self>, StationInteractError> {
        let name: &'static str = match name {
            USE => USE,
            USE_HELD => USE_HELD,
            DROP => DROP,
            SELECT_HAND => SELECT_HAND,
            PULL => PULL,
            OPEN_STORAGE => OPEN_STORAGE,
            TAKE_STORED => TAKE_STORED,
            STORE_HELD => STORE_HELD,
            ACTION_SELECT => ACTION_SELECT,
            _ => return Ok(None),
        };
        let invalid = || StationInteractError::InvalidValues(name);
        let [Value::Unsigned(tick), Value::Unsigned(sequence), rest @ ..] = values else {
            return Err(invalid());
        };
        let tick = u32::try_from(*tick).map_err(|_| invalid())?;
        let sequence = u32::try_from(*sequence)
            .ok()
            .filter(|sequence| *sequence != 0)
            .ok_or_else(invalid)?;
        let entity = |value: &Value| match value {
            Value::Unsigned(raw) => u32::try_from(*raw).ok().filter(|raw| *raw != 0),
            _ => None,
        };
        let id = |value: &Value| match value {
            Value::Text(text) if valid_id(text) => Some(text.clone()),
            _ => None,
        };
        let kind = match (name, rest) {
            (USE, [Value::Unsigned(target), parent, x, y]) => {
                let target = u32::try_from(*target).map_err(|_| invalid())?;
                let (Value::Signed(x), Value::Signed(y)) = (x, y) else {
                    return Err(invalid());
                };
                let parent = match parent {
                    Value::Unsigned(raw) => u32::try_from(*raw).map_err(|_| invalid())?,
                    _ => return Err(invalid()),
                };
                if target == 0 && parent == 0 {
                    return Err(invalid());
                }
                IntentKind::Use {
                    target,
                    parent,
                    x: *x as f32 / 64.0,
                    y: *y as f32 / 64.0,
                }
            }
            (USE_HELD, []) => IntentKind::UseHeld,
            (DROP, []) => IntentKind::Drop,
            (SELECT_HAND, [Value::Unsigned(hand)]) => IntentKind::SelectHand(match hand {
                0 => Hand::Left,
                1 => Hand::Right,
                _ => return Err(invalid()),
            }),
            (PULL, [target]) => IntentKind::Pull {
                target: entity(target).ok_or_else(invalid)?,
            },
            (OPEN_STORAGE, [slot]) => IntentKind::OpenStorage {
                slot: id(slot).ok_or_else(invalid)?,
            },
            (TAKE_STORED, [storage, item]) => IntentKind::TakeStored {
                storage: entity(storage).ok_or_else(invalid)?,
                item: entity(item).ok_or_else(invalid)?,
            },
            (STORE_HELD, [slot]) => IntentKind::StoreHeld {
                slot: id(slot).ok_or_else(invalid)?,
            },
            (ACTION_SELECT, [target, action]) => IntentKind::ActionSelect {
                target: entity(target).ok_or_else(invalid)?,
                action: id(action).ok_or_else(invalid)?,
            },
            _ => return Err(invalid()),
        };
        Ok(Some(Self {
            tick,
            sequence,
            kind,
        }))
    }
}

/// `ActionsRequest` or `Examine`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Query {
    Actions { target: u32 },
    Examine { target: u32 },
}

impl Query {
    pub fn target(self) -> u32 {
        match self {
            Self::Actions { target } | Self::Examine { target } => target,
        }
    }

    pub fn encode(self) -> (&'static str, Vec<Value>) {
        let name = match self {
            Self::Actions { .. } => ACTIONS_REQUEST,
            Self::Examine { .. } => EXAMINE,
        };
        (name, vec![Value::Unsigned(self.target().into())])
    }

    /// `Ok(None)` for a message that is not a query; target 0 is invalid.
    pub fn decode(name: &str, values: &[Value]) -> Result<Option<Self>, StationInteractError> {
        let make: fn(u32) -> Self = match name {
            ACTIONS_REQUEST => |target| Self::Actions { target },
            EXAMINE => |target| Self::Examine { target },
            _ => return Ok(None),
        };
        match values {
            [Value::Unsigned(target)] if *target != 0 => u32::try_from(*target)
                .map(|target| Some(make(target)))
                .map_err(|_| StationInteractError::InvalidValues(ACTIONS_REQUEST)),
            _ => Err(StationInteractError::InvalidValues(ACTIONS_REQUEST)),
        }
    }
}

/// One line of [`ActionsReply`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionLine {
    pub id: String,
    pub key: String,
    pub args: Vec<(String, String)>,
    pub text: String,
}

/// Owner-only reply to `ActionsRequest`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ActionsReply {
    pub target: u32,
    /// Empty when listed, otherwise a [`reason`] key.
    pub reason: String,
    pub actions: Vec<ActionLine>,
}

impl ActionsReply {
    pub fn refused(target: u32, reason: &str) -> Self {
        Self {
            target,
            reason: reason.to_owned(),
            actions: Vec::new(),
        }
    }

    /// Lines `"<id>\t<key>\t<args>\t<text>"`; tabs, newlines and `;` inside a column become
    /// spaces, at most [`MAX_ACTIONS`] lines.
    pub fn values(&self) -> Vec<Value> {
        let column = |text: &str| single_line(text).replace(['\t', ';'], " ");
        let actions = self
            .actions
            .iter()
            .take(MAX_ACTIONS)
            .map(|action| {
                let args = action
                    .args
                    .iter()
                    .map(|(name, value)| format!("{}={}", column(name), column(value)))
                    .collect::<Vec<_>>()
                    .join(";");
                format!(
                    "{}\t{}\t{}\t{}",
                    column(&action.id),
                    column(&action.key),
                    args,
                    column(&action.text)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        vec![
            Value::Unsigned(self.target.into()),
            Value::Text(self.reason.clone()),
            Value::Text(bounded(actions)),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationInteractError> {
        let invalid = || StationInteractError::InvalidValues(ACTIONS);
        let [
            Value::Unsigned(target),
            Value::Text(reason),
            Value::Text(actions),
        ] = values
        else {
            return Err(invalid());
        };
        let actions = actions
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                let [id, key, args, text] = line.splitn(4, '\t').collect::<Vec<_>>()[..] else {
                    return Err(invalid());
                };
                Ok(ActionLine {
                    id: id.to_owned(),
                    key: key.to_owned(),
                    args: args
                        .split(';')
                        .filter_map(|pair| pair.split_once('='))
                        .map(|(name, value)| (name.to_owned(), value.to_owned()))
                        .collect(),
                    text: text.to_owned(),
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            target: u32::try_from(*target).map_err(|_| invalid())?,
            reason: reason.clone(),
            actions,
        })
    }
}

/// Owner-only reply to `Examine`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExamineReply {
    pub target: u32,
    pub reason: String,
    pub lines: Vec<String>,
}

impl ExamineReply {
    pub fn refused(target: u32, reason: &str) -> Self {
        Self {
            target,
            reason: reason.to_owned(),
            lines: Vec::new(),
        }
    }

    pub fn values(&self) -> Vec<Value> {
        let lines = self
            .lines
            .iter()
            .map(|line| single_line(line))
            .collect::<Vec<_>>()
            .join("\n");
        vec![
            Value::Unsigned(self.target.into()),
            Value::Text(self.reason.clone()),
            Value::Text(bounded(lines)),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationInteractError> {
        let invalid = || StationInteractError::InvalidValues(EXAMINE_LINES);
        let [
            Value::Unsigned(target),
            Value::Text(reason),
            Value::Text(lines),
        ] = values
        else {
            return Err(invalid());
        };
        Ok(Self {
            target: u32::try_from(*target).map_err(|_| invalid())?,
            reason: reason.clone(),
            lines: lines
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }
}

/// Owner-only result of an action.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FeedbackRecord {
    pub target: u32,
    /// Localization key or empty.
    pub key: String,
    /// Newline-separated `name=value` lines.
    pub args: String,
    /// The server's English text.
    pub text: String,
}

impl FeedbackRecord {
    /// `Feedback` of an intent refused by the adapter: key `interact-<reason>`.
    pub fn refused(target: u32, reason: &str) -> Self {
        let text = match reason {
            reason::NO_CHARACTER => "You have no character yet.",
            reason::NOT_VISIBLE => "You cannot see that.",
            reason::TOO_FAR => "That is too far away.",
            reason::TOO_FAST => "Too many actions at once.",
            reason::UNREACHABLE => "You cannot reach that.",
            _ => "That action is not possible.",
        };
        Self {
            target,
            key: format!("interact-{reason}"),
            args: String::new(),
            text: text.to_owned(),
        }
    }

    pub fn values(&self) -> Vec<Value> {
        vec![
            Value::Unsigned(self.target.into()),
            Value::Text(self.key.clone()),
            Value::Text(bounded(self.args.clone())),
            Value::Text(bounded(self.text.clone())),
        ]
    }

    pub fn decode(values: &[Value]) -> Result<Self, StationInteractError> {
        let invalid = || StationInteractError::InvalidValues(FEEDBACK);
        let [
            Value::Unsigned(target),
            Value::Text(key),
            Value::Text(args),
            Value::Text(text),
        ] = values
        else {
            return Err(invalid());
        };
        Ok(Self {
            target: u32::try_from(*target).map_err(|_| invalid())?,
            key: key.clone(),
            args: args.clone(),
            text: text.clone(),
        })
    }
}

/// Component IDs of a peer that negotiated `station.interact` 1.0 with the server's exact layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StationInteractCodec {
    pub progress: u32,
    pub pack: u32,
}

impl StationInteractCodec {
    /// Checks every `station.interact` 1.0 layout the server writes or reads.
    pub fn new(schema: &Schema, assignments: &WireTypeIds) -> Result<Self, StationInteractError> {
        for (name, fields) in [
            (USE, &USE_FIELDS[..]),
            (USE_HELD, &PLAIN_FIELDS[..]),
            (DROP, &PLAIN_FIELDS[..]),
            (SELECT_HAND, &SELECT_HAND_FIELDS[..]),
            (PULL, &TARGET_FIELDS[..]),
            (OPEN_STORAGE, &SLOT_FIELDS[..]),
            (TAKE_STORED, &TAKE_STORED_FIELDS[..]),
            (STORE_HELD, &SLOT_FIELDS[..]),
            (ACTION_SELECT, &ACTION_SELECT_FIELDS[..]),
            (ACTIONS_REQUEST, &QUERY_FIELDS[..]),
            (EXAMINE, &QUERY_FIELDS[..]),
            (ACTIONS, &ACTIONS_FIELDS[..]),
            (EXAMINE_LINES, &EXAMINE_LINES_FIELDS[..]),
            (FEEDBACK, &FEEDBACK_FIELDS[..]),
        ] {
            check_layout::<StationInteractError>(
                schema,
                name,
                TypeKind::Message(Channel::ReliableOrdered),
                fields,
            )?;
            if !matches!(assignments.get(name), Some(WireTypeId::Message(_))) {
                return Err(StationInteractError::IncompatibleLayout(name));
            }
        }
        let component = |name: &'static str, fields: &[(&str, FieldType)]| {
            check_layout::<StationInteractError>(schema, name, TypeKind::Component, fields)?;
            match assignments.get(name) {
                Some(WireTypeId::Component(id)) => Ok(id),
                _ => Err(StationInteractError::IncompatibleLayout(name)),
            }
        };
        Ok(Self {
            progress: component(PROGRESS, &PROGRESS_FIELDS)?,
            pack: component(PACK, &PACK_FIELDS)?,
        })
    }

    /// Replaces the owner records of a projected snapshot: `Progress` and `Pack` only on the
    /// owner's entity when it is in view. Stale records from the baseline are removed first.
    pub fn overlay(&self, snapshot: &mut Snapshot, owner: Option<&OwnerInteract>) {
        for (&entity, components) in &mut snapshot.entities {
            components.remove(&self.progress);
            components.remove(&self.pack);
            let Some(owner) = owner.filter(|owner| owner.entity == entity) else {
                continue;
            };
            if let Some(progress) = &owner.progress {
                components.insert(self.progress, progress.values());
            }
            if let Some(pack) = &owner.pack {
                components.insert(self.pack, pack.values());
            }
        }
    }
}

pub(crate) fn check_layout<E>(
    schema: &Schema,
    name: &'static str,
    kind: TypeKind,
    fields: &[(&str, FieldType)],
) -> Result<(), E>
where
    E: From<IncompatibleLayout>,
{
    let descriptor = schema.get_type(name).ok_or(IncompatibleLayout(name))?;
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
        Err(IncompatibleLayout(name).into())
    }
}

/// A type of the schema lacks the layout this module writes or reads.
pub(crate) struct IncompatibleLayout(pub(crate) &'static str);

impl From<IncompatibleLayout> for StationInteractError {
    fn from(error: IncompatibleLayout) -> Self {
        Self::IncompatibleLayout(error.0)
    }
}

fn valid_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_ID_BYTES
        && !text.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// `fixed(24,64)`: rounded and clamped to the representable range.
fn fixed(value: f32) -> Value {
    let limit = (1i64 << 23) - 1;
    let raw = if value.is_finite() {
        ((f64::from(value) * 64.0).round() as i64).clamp(-limit, limit)
    } else {
        0
    };
    Value::Signed(raw)
}

/// Control characters (newlines included) become spaces.
pub(crate) fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Cuts text to [`MAX_TEXT_BYTES`] at a character boundary.
pub(crate) fn bounded(mut text: String) -> String {
    if text.len() > MAX_TEXT_BYTES {
        let mut end = MAX_TEXT_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crucible_cwp::message::MessageCodec;

    use super::*;
    use crate::station_hud::{endpoint_schema, schema_with_station_interact};

    #[test]
    fn endpoint_schema_pins_the_interact_range_after_the_lobby() {
        for map_grid in [false, true] {
            let (schema, ids) = endpoint_schema(map_grid).unwrap();
            let codec = StationInteractCodec::new(&schema, &ids).unwrap();
            assert_eq!((codec.progress, codec.pack), (36, 37));
            for (name, id) in [
                (USE, 47),
                (USE_HELD, 48),
                (DROP, 49),
                (SELECT_HAND, 50),
                (PULL, 51),
                (OPEN_STORAGE, 52),
                (TAKE_STORED, 53),
                (STORE_HELD, 54),
                (ACTION_SELECT, 55),
                (ACTIONS_REQUEST, 56),
                (EXAMINE, 57),
                (ACTIONS, 58),
                (EXAMINE_LINES, 59),
                (FEEDBACK, 60),
            ] {
                assert_eq!(ids.get(name), Some(WireTypeId::Message(id)), "{name}");
            }
            let extension = schema
                .extensions()
                .find(|extension| extension.name == STATION_INTERACT_EXTENSION)
                .unwrap();
            assert!(!extension.required);
            assert_eq!((extension.major, extension.minor), (1, 0));
        }
        let (hud, hud_ids) = crate::station_hud::schema_with_station_hud().unwrap();
        assert!(StationInteractCodec::new(&hud, &hud_ids).is_err());
    }

    #[test]
    fn intents_round_trip_and_reject_bad_values() {
        let (schema, ids) = schema_with_station_interact().unwrap();
        let messages = MessageCodec::new(&schema, &ids, 4096, 4096).unwrap();
        let intents = [
            IntentKind::Use {
                target: 7,
                parent: 0,
                x: 0.0,
                y: 0.0,
            },
            IntentKind::Use {
                target: 0,
                parent: 2,
                x: 3.5,
                y: -1.25,
            },
            IntentKind::UseHeld,
            IntentKind::Drop,
            IntentKind::SelectHand(Hand::Right),
            IntentKind::Pull { target: 9 },
            IntentKind::OpenStorage {
                slot: "back".into(),
            },
            IntentKind::TakeStored {
                storage: 11,
                item: 12,
            },
            IntentKind::StoreHeld {
                slot: "back".into(),
            },
            IntentKind::ActionSelect {
                target: 13,
                action: "begin-deconstruction".into(),
            },
        ];
        for (index, kind) in intents.into_iter().enumerate() {
            let intent = Intent {
                tick: 500,
                sequence: index as u32 + 1,
                kind,
            };
            let (name, values) = intent.encode();
            let encoded = messages.encode(name, &values).unwrap();
            assert_eq!(encoded.channel, Channel::ReliableOrdered);
            let decoded = messages.decode(encoded.channel, &encoded.payload).unwrap();
            assert_eq!(
                Intent::decode(&decoded.descriptor.full_name, &decoded.values),
                Ok(Some(intent))
            );
        }
        let bad = [
            (DROP, vec![Value::Unsigned(1), Value::Unsigned(0)]),
            (
                PULL,
                vec![Value::Unsigned(1), Value::Unsigned(2), Value::Unsigned(0)],
            ),
            (
                OPEN_STORAGE,
                vec![
                    Value::Unsigned(1),
                    Value::Unsigned(2),
                    Value::Text("two words".into()),
                ],
            ),
            (
                ACTION_SELECT,
                vec![
                    Value::Unsigned(1),
                    Value::Unsigned(2),
                    Value::Unsigned(3),
                    Value::Text("x".repeat(MAX_ID_BYTES + 1)),
                ],
            ),
            (
                USE,
                vec![
                    Value::Unsigned(1),
                    Value::Unsigned(2),
                    Value::Unsigned(0),
                    Value::Unsigned(0),
                    Value::Signed(0),
                    Value::Signed(0),
                ],
            ),
        ];
        for (name, values) in bad {
            assert_eq!(
                Intent::decode(name, &values),
                Err(StationInteractError::InvalidValues(name)),
                "{name}"
            );
        }
        assert_eq!(Intent::decode(ACTIONS_REQUEST, &[]), Ok(None));
        assert_eq!(
            Query::decode(ACTIONS_REQUEST, &[Value::Unsigned(5)]),
            Ok(Some(Query::Actions { target: 5 }))
        );
        assert_eq!(
            Query::decode(EXAMINE, &[Value::Unsigned(5)]),
            Ok(Some(Query::Examine { target: 5 }))
        );
        assert!(Query::decode(EXAMINE, &[Value::Unsigned(0)]).is_err());
        assert_eq!(Query::decode(USE, &[]), Ok(None));
    }

    #[test]
    fn replies_are_line_safe_and_round_trip() {
        let (schema, ids) = schema_with_station_interact().unwrap();
        let messages = MessageCodec::new(&schema, &ids, 8192, 8192).unwrap();
        let actions = ActionsReply {
            target: 4,
            reason: String::new(),
            actions: vec![
                ActionLine {
                    id: "begin-deconstruction".into(),
                    key: "Begin deconstructing".into(),
                    args: Vec::new(),
                    text: "Begin deconstructing".into(),
                },
                ActionLine {
                    id: "x".into(),
                    key: "label-key".into(),
                    args: vec![("name".into(), "a;b\tc".into())],
                    text: "line\none".into(),
                },
            ],
        };
        let encoded = messages.encode(ACTIONS, &actions.values()).unwrap();
        let decoded = ActionsReply::decode(
            &messages
                .decode(encoded.channel, &encoded.payload)
                .unwrap()
                .values,
        )
        .unwrap();
        assert_eq!(decoded.actions[0], actions.actions[0]);
        assert_eq!(
            decoded.actions[1].args,
            vec![("name".to_owned(), "a b c".to_owned())]
        );
        assert_eq!(decoded.actions[1].text, "line one");
        let many = ActionsReply {
            actions: (0..40)
                .map(|index| ActionLine {
                    id: format!("a{index}"),
                    key: String::new(),
                    args: Vec::new(),
                    text: String::new(),
                })
                .collect(),
            ..ActionsReply::default()
        };
        assert_eq!(
            ActionsReply::decode(&many.values()).unwrap().actions.len(),
            MAX_ACTIONS
        );

        let examine = ExamineReply {
            target: 4,
            reason: String::new(),
            lines: vec!["A screwdriver.".into(), "It is\nworn.".into()],
        };
        let decoded = ExamineReply::decode(&examine.values()).unwrap();
        assert_eq!(decoded.lines, ["A screwdriver.", "It is worn."]);
        let refused = FeedbackRecord::refused(4, reason::TOO_FAR);
        assert_eq!(refused.key, "interact-too-far");
        let encoded = messages.encode(FEEDBACK, &refused.values()).unwrap();
        assert_eq!(
            FeedbackRecord::decode(
                &messages
                    .decode(encoded.channel, &encoded.payload)
                    .unwrap()
                    .values
            ),
            Ok(refused)
        );
        let long = FeedbackRecord {
            text: "ω".repeat(MAX_TEXT_BYTES),
            ..FeedbackRecord::default()
        };
        let values: [Value; 4] = long.values().try_into().unwrap();
        let [_, _, _, Value::Text(text)] = values else {
            unreachable!()
        };
        assert!(text.len() <= MAX_TEXT_BYTES && text.chars().all(|c| c == 'ω'));
    }

    #[test]
    fn overlay_gives_progress_and_pack_only_to_the_owner() {
        let (schema, ids) = schema_with_station_interact().unwrap();
        let codec = StationInteractCodec::new(&schema, &ids).unwrap();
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
            tick: 10,
            last_input: 0,
            entities: BTreeMap::from([(1, BTreeMap::new()), (2, BTreeMap::new())]),
        };
        let owner = OwnerInteract {
            entity: 1,
            progress: Some(ProgressRecord {
                target: 2,
                started: 5,
                deadline: 95,
                finished: 0,
                outcome: ProgressOutcome::Running,
            }),
            pack: Some(PackRecord {
                storage: 3,
                slot: "back".into(),
                open: true,
                items: (0..40)
                    .map(|index| PackItem {
                        entity: 100 + index,
                        name: "Screw\ndriver".into(),
                    })
                    .collect(),
            }),
        };
        codec.overlay(&mut snapshot, Some(&owner));
        let own = &snapshot.entities[&1];
        assert_eq!(own[&codec.progress][2], Value::Unsigned(95));
        let Value::Text(items) = &own[&codec.pack][3] else {
            panic!()
        };
        assert_eq!(items.lines().count(), MAX_PACK_ITEMS);
        assert_eq!(items.lines().next(), Some("100 Screw driver"));
        assert!(snapshot.entities[&2].is_empty());
        let closed = PackRecord {
            open: false,
            ..owner.pack.clone().unwrap()
        };
        assert_eq!(closed.values()[3], Value::Text(String::new()));
        let full = snapshots.encode(&snapshot, None).unwrap();
        assert_eq!(snapshots.decode(&full, None).unwrap(), snapshot);

        let mut next = snapshot.clone();
        next.tick = 11;
        codec.overlay(&mut next, None);
        assert!(next.entities.values().all(BTreeMap::is_empty));
        let delta = snapshots.encode(&next, Some(&snapshot)).unwrap();
        assert_eq!(snapshots.decode(&delta, Some(&snapshot)).unwrap(), next);
    }
}
