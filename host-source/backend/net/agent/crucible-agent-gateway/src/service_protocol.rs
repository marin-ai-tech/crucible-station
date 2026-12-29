//! The versioned, session-scoped wire format for the local agent service.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};

use crucible_comms::{CommsReject, MessageKind};
use crucible_ecs::NetEntity;
use crucible_interaction::INTERACTION_FEEDBACK;
use crucible_replication::NeutralValue;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::controller::{DecisionOutcome, DecisionUpdate};
use crate::observation::Observation;
use crate::registry::{ActionRegistry, ActionRequest, FieldKind};

/// Version 2 adds the agent seat to the lease and the seat plan exchange before a round.
/// Version 3 adds the seat persona with its phrase catalogue to the offer.
/// Version 4 adds the action handbook, the profession goals, the coarse map, the outcomes of the
/// seat's last decisions and the persona's own access tags to the offer.
/// The helper android's messages (`helper_ready`, `helper_question`, `helper_answer`) are additive
/// within version 5: the server sends a question only to a service that announced `helper_ready`.
pub const PROTOCOL_VERSION: u16 = 5;
/// Upper bounds of a helper question: facts about the asking player and the length of each.
pub const MAX_HELPER_FACTS: usize = 24;
pub const MAX_HELPER_FACT_CHARS: usize = 200;
/// The longest helper answer in characters.
pub const MAX_HELPER_ANSWER_CHARS: usize = 400;
/// Upper bounds of the version 4 offer fields.
pub const MAX_HANDBOOK_ENTRIES: usize = 32;
pub const MAX_GOALS: usize = 8;
pub const MAX_OUTCOMES: usize = 8;
pub const MAX_MAP_RECORDS: usize = 64;
/// Points of a goal route: the turning points up to the bound, the cell beside the target last.
pub const MAX_ROUTE_POINTS: usize = 16;
/// Upper bound on LLM seats one service serves in a round (net/agent/llm-service).
pub const MAX_LLM_SEATS: u8 = 3;
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
pub(crate) const HEADER_BYTES: usize = 4;

const MAX_ENTITIES: usize = 64;
const MAX_TILES: usize = 256;
/// Maximum number of entries in each observation message class.
pub const OBSERVATION_MESSAGE_LIMIT: usize = 8;
const MAX_ROLE_RECORDS: usize = 4;
const MAX_INVENTORY_RECORDS: usize = 32;
const LABEL_BYTES: usize = 96;
const TEXT_BYTES: usize = 384;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    version: u16,
    message: T,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    Hello {
        token: String,
    },
    Decision {
        offer_id: u64,
        decision_id: String,
        request: ActionRequest,
    },
    Health {
        offer_id: u64,
        decision_id: String,
        reason: ServiceFailure,
    },
    /// Answer to [`ServerMessage::SeatRequest`]: how many LLM seats the remaining quota keeps
    /// within the decision interval, and that interval.
    SeatPlan {
        seats: u8,
        interval_ms: u64,
    },
    /// The service can answer helper questions: how many it may still answer in this run
    /// (0: none). Sent after authentication and after every helper answer.
    HelperReady {
        answers: u32,
    },
    /// Answer to [`ServerMessage::HelperQuestion`]: the text, or the reason there is none.
    HelperAnswer {
        question_id: u64,
        text: Option<String>,
        failure: Option<ServiceFailure>,
    },
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerMessage {
    HelloAck {
        build: String,
    },
    /// Sent after authentication, before any offer: requested LLM seats and the expected
    /// round length that the service checks against its remaining quota.
    SeatRequest {
        requested: u8,
        round_seconds: u32,
        proven_plans: ProvenPlansMode,
    },
    Offer {
        lease: Lease,
        actions: Vec<ActionDefinitionDto>,
        observation: Box<ObservationDto>,
        /// Persona of the seat, `null` when the active extension supplies none.
        persona: Option<Box<PersonaDto>>,
        /// What the advertised actions do, what they need and why they are commonly rejected.
        handbook: Vec<HandbookEntryDto>,
        /// Goals of the character's own profession computed from authoritative state.
        goals: Vec<GoalDto>,
        /// Coarse map of the round for route planning, `null` when the extension has none.
        map: Option<Box<MapDto>>,
        /// Current outcomes of the seat's last decisions in this assignment, oldest first.
        outcomes: Vec<DecisionUpdate>,
    },
    Result {
        offer_id: u64,
        decision_id: String,
        outcome: DecisionOutcome,
    },
    Success {
        seat: u8,
        round: u32,
        goal: String,
        evidence: SuccessEvidence,
        decision_id: String,
        map_version: String,
    },
    /// "What should I do next?" from a live player's helper android. `facts` are what the player
    /// knows: own profession and briefing, room, hands, nearby devices and recent refusals; never
    /// other players' roles. `locale` is the language of the answer.
    HelperQuestion {
        question_id: u64,
        round: u32,
        locale: String,
        facts: Vec<String>,
    },
}

impl ServerMessage {
    /// A helper question within the bounds: at most [`MAX_HELPER_FACTS`] facts, each cut to
    /// [`MAX_HELPER_FACT_CHARS`] characters, empty facts dropped.
    pub fn helper_question(question_id: u64, round: u32, locale: &str, facts: &[String]) -> Self {
        ServerMessage::HelperQuestion {
            question_id,
            round,
            locale: locale.chars().take(16).collect(),
            facts: facts
                .iter()
                .map(|fact| fact.trim())
                .filter(|fact| !fact.is_empty())
                .take(MAX_HELPER_FACTS)
                .map(|fact| fact.chars().take(MAX_HELPER_FACT_CHARS).collect())
                .collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SuccessEvidence {
    MechanicCompleted,
    IncidentResolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenPlansMode {
    Allowed,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    /// Number of the LLM seat (`1..=MAX_LLM_SEATS`). Pacing is counted per seat.
    pub seat: u8,
    pub offer_id: u64,
    pub decision_id: String,
    pub round: u32,
    pub generation: u64,
    pub actor: u32,
    pub observed_tick: u32,
    /// Advisory time remaining at the sender. The server keeps the authoritative deadline.
    pub expires_in_ms: u64,
}

/// Persona of an LLM seat: the role text of the active extension and the only phrases the seat
/// may speak. It carries no knowledge beyond the character's own role.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PersonaDto {
    pub id: String,
    pub job: String,
    pub duties: String,
    pub style: String,
    pub phrases: Vec<PhraseDto>,
    /// Allowed values of the `room` argument of a phrase that names a room.
    pub rooms: Vec<String>,
    /// Channels the character's own radio can transmit on.
    pub channels: Vec<String>,
    /// Access tags of the ID the character wears.
    pub access: Vec<String>,
}

/// One action of the handbook: what it does, what it needs and its common rejections.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HandbookEntryDto {
    pub action: String,
    pub does: String,
    pub needs: String,
    pub fails: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalState {
    Open,
    /// A long job of the character on the goal is running.
    Working,
}

/// A goal of the character's own profession that the server can check in the world.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalDto {
    /// Stable key of the goal in the round.
    pub id: String,
    pub text: String,
    /// Target entity; it is a valid decision argument only while visible.
    pub target: Option<u32>,
    pub cell: Option<[i32; 2]>,
    pub room: Option<String>,
    /// Requirements such as `tool:<quality>` and `access:<tag>`.
    pub needs: Vec<String>,
    /// Own items that fit the goal and where each is on the character, best placed first.
    pub tools: Vec<GoalToolDto>,
    /// Way from the character's cell to the cell beside the target through doors the character's
    /// ID opens: the first cell, the turning points and the cell beside the target, each door as
    /// the cells before, of and after it. Recomputed for every offer; `null` when the character's
    /// access opens no such way.
    pub route: Option<Vec<[i32; 2]>>,
    pub work_ticks: Option<u32>,
    pub state: GoalState,
}

/// Where an own tool of a goal is on the character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPlaceDto {
    ActiveHand,
    /// Another hand: selecting it makes the tool ready.
    OtherHand,
    /// Worn in an equipment slot itself, not in a storage.
    Worn,
    /// In a storage the character has open: it can be taken into the active hand.
    OpenStorage,
    /// In a closed storage: it opens with the storage's slot, then the tool can be taken.
    ClosedStorage,
}

/// An own tool of a goal. The tool of a closed storage is named here only because it fits the
/// goal: the rest of a closed storage stays out of the offer's view.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalToolDto {
    pub item: u32,
    pub prototype: Option<String>,
    pub place: ToolPlaceDto,
    /// Inventory slot of the hand, of the worn tool or of the item whose storage holds it.
    pub slot: String,
    /// The storage that holds the tool (`open_storage`, `closed_storage`).
    pub storage: Option<u32>,
}

/// Coarse map for route planning: room rectangles (cells inclusive), doors and named points.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MapDto {
    pub version: String,
    pub rooms: Vec<MapRoomDto>,
    pub doors: Vec<MapDoorDto>,
    pub points: Vec<MapPointDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MapRoomDto {
    pub id: String,
    /// Power sector of the room.
    pub sector: String,
    pub min: [i32; 2],
    pub max: [i32; 2],
}

/// A door between rooms; `access` lists alternatives of required tags, empty for anyone.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MapDoorDto {
    pub cell: [i32; 2],
    pub rooms: Vec<String>,
    pub access: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MapPointDto {
    pub kind: String,
    pub id: String,
    pub cell: [i32; 2],
}

/// One catalogue phrase: identifier, text and whether it takes a room.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhraseDto {
    pub id: String,
    pub text: String,
    pub room: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceFailure {
    ProviderUnavailable,
    QuotaExhausted,
    InvalidDecision,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionDefinitionDto {
    pub name: String,
    pub fields: Vec<ActionFieldDto>,
}

impl ActionDefinitionDto {
    pub fn from_registry(registry: &ActionRegistry) -> Vec<Self> {
        registry
            .definitions()
            .map(|definition| Self {
                name: definition.name.to_owned(),
                fields: definition
                    .fields
                    .iter()
                    .map(|field| ActionFieldDto {
                        name: field.name.to_owned(),
                        kind: ActionFieldKindDto::from(field.kind),
                        required: field.required,
                    })
                    .collect(),
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionFieldDto {
    pub name: String,
    pub kind: ActionFieldKindDto,
    pub required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionFieldKindDto {
    Entity,
    Point,
    Ticks,
    Text,
}

impl From<FieldKind> for ActionFieldKindDto {
    fn from(field: FieldKind) -> Self {
        match field {
            FieldKind::Entity => Self::Entity,
            FieldKind::Point => Self::Point,
            FieldKind::Ticks => Self::Ticks,
            FieldKind::Text => Self::Text,
        }
    }
}

/// Current, limited character view. No generic ECS/component payload crosses the service boundary.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationDto {
    pub tick: u32,
    pub actor: u32,
    pub grid: Option<u32>,
    pub position: Option<[f32; 2]>,
    pub role: Option<RoleDto>,
    pub inventory: InventoryDto,
    pub entities: Vec<EntityDto>,
    pub tiles: Vec<TileDto>,
    pub chat: Vec<ChatDto>,
    pub feedback: Vec<String>,
    pub impacts: Vec<ImpactDto>,
    pub decision_results: Vec<DecisionUpdate>,
    pub speech_rejections: Vec<SpeechRejectionDto>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoleDto {
    pub job: Option<String>,
    pub private_roles: Vec<PrivateRoleDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateRoleDto {
    pub id: String,
    pub briefing: String,
    pub objectives: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryDto {
    pub active_hand: Option<String>,
    pub slots: Vec<SlotDto>,
    pub storages: Vec<StorageDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlotDto {
    pub slot: String,
    pub item: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StorageDto {
    pub entity: u32,
    pub open: bool,
    pub items: Vec<StoredItemDto>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoredItemDto {
    pub entity: u32,
    pub x: u16,
    pub y: u16,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityDto {
    pub entity: u32,
    pub grid: Option<u32>,
    pub position: Option<[f32; 2]>,
    pub prototype: Option<String>,
    pub door: Option<DoorDto>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DoorDto {
    pub open: bool,
    pub powered: bool,
    pub locked: bool,
    pub denying: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TileDto {
    pub x: i32,
    pub y: i32,
    pub type_id: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactDto {
    pub frame: u32,
    pub position: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChatDto {
    pub kind: ChatKind,
    pub channel: Option<String>,
    pub author: String,
    pub sender: Option<u32>,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    Say,
    Whisper,
    Emote,
    Channel,
    Announcement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechRejectionDto {
    Unavailable,
    NotInRound,
    NoBody,
    Forbidden,
    Empty,
    TooLong,
    RateLimited,
    QueueFull,
    UnknownChannel,
    NoRoute,
}

impl ObservationDto {
    pub fn project(observation: &Observation) -> Self {
        let mut truncated = false;
        let actor = observation.controlled.raw();
        let position = observation.self_position();
        let grid = observation.grid.map(NetEntity::raw);
        let inventory = &observation.own_inventory;
        let owned: BTreeSet<_> = inventory
            .slots
            .values()
            .flatten()
            .copied()
            .chain(inventory.storages.keys().copied())
            .chain(
                inventory
                    .storages
                    .values()
                    .flat_map(|storage| storage.items.keys().copied()),
            )
            .collect();

        let mut visible: Vec<_> = observation.entities.iter().collect();
        visible.sort_by(|(left_id, left), (right_id, right)| {
            let key = |id, entity: &crate::observation::ObservedEntity| {
                let priority = if id == observation.controlled || Some(id) == observation.grid {
                    0
                } else if owned.contains(&id) {
                    1
                } else {
                    2
                };
                let distance = if entity.grid == observation.grid {
                    distance(position, entity.position)
                } else {
                    f32::INFINITY
                };
                (priority, distance, id)
            };
            let left = key(**left_id, left);
            let right = key(**right_id, right);
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.total_cmp(&right.1))
                .then_with(|| left.2.cmp(&right.2))
        });
        truncated |= visible.len() > MAX_ENTITIES;
        visible.truncate(MAX_ENTITIES);
        let exported: BTreeSet<_> = visible.iter().map(|(id, _)| **id).collect();
        let exported_id = |entity: NetEntity| exported.contains(&entity).then(|| entity.raw());
        let entities = visible
            .into_iter()
            .map(|(id, entity)| EntityDto {
                entity: id.raw(),
                grid: entity.grid.and_then(exported_id),
                position: entity.position,
                prototype: entity
                    .prototype
                    .as_ref()
                    .map(|value| clip(value, LABEL_BYTES, &mut truncated)),
                door: entity.components.get("StationAirlock").and_then(door),
            })
            .collect();

        let mut tiles: Vec<_> = observation.tiles.iter().collect();
        tiles.sort_by(|(left, _), (right, _)| {
            let tile_distance = |(x, y)| distance(position, Some([x as f32 + 0.5, y as f32 + 0.5]));
            tile_distance(**left)
                .total_cmp(&tile_distance(**right))
                .then_with(|| left.cmp(right))
        });
        truncated |= tiles.len() > MAX_TILES;
        tiles.truncate(MAX_TILES);
        let tiles = tiles
            .into_iter()
            .map(|(&(x, y), &type_id)| TileDto { x, y, type_id })
            .collect();

        let role = observation.own_role.as_ref().map(|role| RoleDto {
            job: role
                .job
                .as_ref()
                .map(|job| clip(job, LABEL_BYTES, &mut truncated)),
            private_roles: prefix(&role.private_roles, MAX_ROLE_RECORDS, &mut truncated)
                .iter()
                .map(|role| PrivateRoleDto {
                    id: clip(&role.id, LABEL_BYTES, &mut truncated),
                    briefing: clip(&role.briefing, TEXT_BYTES, &mut truncated),
                    objectives: prefix(&role.objectives, MAX_ROLE_RECORDS, &mut truncated)
                        .iter()
                        .map(|text| clip(text, LABEL_BYTES, &mut truncated))
                        .collect(),
                })
                .collect(),
        });

        let feedback: Vec<_> = observation
            .events
            .iter()
            .filter_map(|event| match &event.value {
                NeutralValue::Str(text) if event.name.as_ref() == INTERACTION_FEEDBACK => {
                    Some(text.as_ref())
                }
                _ => None,
            })
            .collect();
        let feedback = tail(&feedback, OBSERVATION_MESSAGE_LIMIT, &mut truncated)
            .iter()
            .map(|text| clip(text, TEXT_BYTES, &mut truncated))
            .collect();
        let impacts: Vec<_> = observation
            .events
            .iter()
            .filter_map(|event| {
                if event.name.as_ref() != "station-combat-impact" {
                    return None;
                }
                let (Some(NeutralValue::Entity(frame)), Some(NeutralValue::Vec2(position))) =
                    (event.value.field("frame"), event.value.field("position"))
                else {
                    return None;
                };
                position
                    .iter()
                    .all(|coordinate| coordinate.is_finite())
                    .then_some(())?;
                Some(ImpactDto {
                    frame: exported_id(*frame)?,
                    position: *position,
                })
            })
            .collect();
        let impacts = tail(&impacts, OBSERVATION_MESSAGE_LIMIT, &mut truncated).to_vec();
        let chat = tail(&observation.chat, OBSERVATION_MESSAGE_LIMIT, &mut truncated)
            .iter()
            .map(|message| {
                let (kind, channel) = match &message.kind {
                    MessageKind::Say => (ChatKind::Say, None),
                    MessageKind::Whisper => (ChatKind::Whisper, None),
                    MessageKind::Emote => (ChatKind::Emote, None),
                    MessageKind::Channel(name) => (
                        ChatKind::Channel,
                        Some(clip(name, LABEL_BYTES, &mut truncated)),
                    ),
                    MessageKind::Announcement => (ChatKind::Announcement, None),
                };
                ChatDto {
                    kind,
                    channel,
                    author: clip(&message.author, LABEL_BYTES, &mut truncated),
                    sender: message.sender.and_then(exported_id),
                    text: clip(&message.text, TEXT_BYTES, &mut truncated),
                }
            })
            .collect();
        let decision_results = tail(
            observation.decision_results(),
            OBSERVATION_MESSAGE_LIMIT,
            &mut truncated,
        )
        .iter()
        .map(|result| DecisionUpdate {
            id: clip(&result.id, LABEL_BYTES, &mut truncated),
            outcome: result.outcome,
        })
        .collect();
        let speech_rejections = tail(
            &observation.speech_rejections,
            OBSERVATION_MESSAGE_LIMIT,
            &mut truncated,
        )
        .iter()
        .filter_map(|reason| speech_rejection(*reason))
        .collect();

        truncated |= inventory.slots.len() > MAX_INVENTORY_RECORDS;
        truncated |= inventory.storages.len() > MAX_INVENTORY_RECORDS;
        let slots = inventory
            .slots
            .iter()
            .take(MAX_INVENTORY_RECORDS)
            .map(|(slot, item)| SlotDto {
                slot: clip(slot, LABEL_BYTES, &mut truncated),
                item: item.and_then(exported_id),
            })
            .collect();
        let storages = inventory
            .storages
            .iter()
            .take(MAX_INVENTORY_RECORDS)
            .filter_map(|(&entity, storage)| {
                let entity = exported_id(entity)?;
                truncated |= storage.items.len() > MAX_INVENTORY_RECORDS;
                let items = storage
                    .items
                    .iter()
                    .take(MAX_INVENTORY_RECORDS)
                    .filter_map(|(&id, location)| {
                        Some(StoredItemDto {
                            entity: exported_id(id)?,
                            x: location.x,
                            y: location.y,
                        })
                    })
                    .collect();
                Some(StorageDto {
                    entity,
                    open: storage.open,
                    items,
                })
            })
            .collect();

        Self {
            tick: observation.tick.0,
            actor,
            grid,
            position,
            role,
            inventory: InventoryDto {
                active_hand: inventory
                    .active_hand
                    .as_ref()
                    .map(|hand| clip(hand, LABEL_BYTES, &mut truncated)),
                slots,
                storages,
            },
            entities,
            tiles,
            chat,
            feedback,
            impacts,
            decision_results,
            speech_rejections,
            truncated,
        }
    }

    pub fn can_target(&self, entity: NetEntity) -> bool {
        self.entities
            .iter()
            .any(|target| target.entity == entity.raw())
    }

    pub fn has_tile(&self, x: i32, y: i32) -> bool {
        self.tiles.iter().any(|tile| tile.x == x && tile.y == y)
    }
}

fn door(value: &NeutralValue) -> Option<DoorDto> {
    let flag = |name| match value.field(name)? {
        NeutralValue::Bool(value) => Some(*value),
        _ => None,
    };
    Some(DoorDto {
        open: flag("open")?,
        powered: flag("powered")?,
        locked: flag("locked")?,
        denying: flag("denying")?,
    })
}

fn speech_rejection(reason: CommsReject) -> Option<SpeechRejectionDto> {
    use SpeechRejectionDto as D;
    Some(match reason {
        CommsReject::Unavailable => D::Unavailable,
        CommsReject::NotInRound => D::NotInRound,
        CommsReject::NoBody => D::NoBody,
        CommsReject::Stale => return None,
        CommsReject::Forbidden => D::Forbidden,
        CommsReject::Empty => D::Empty,
        CommsReject::TooLong => D::TooLong,
        CommsReject::RateLimited => D::RateLimited,
        CommsReject::QueueFull => D::QueueFull,
        CommsReject::UnknownChannel => D::UnknownChannel,
        CommsReject::NoRoute => D::NoRoute,
    })
}

fn distance(origin: Option<[f32; 2]>, target: Option<[f32; 2]>) -> f32 {
    if let (Some([x, y]), Some([tx, ty])) = (origin, target) {
        (tx - x).powi(2) + (ty - y).powi(2)
    } else {
        f32::INFINITY
    }
}

fn clip(text: &str, limit: usize, truncated: &mut bool) -> String {
    *truncated |= text.len() > limit;
    text[..text.floor_char_boundary(limit)]
        .chars()
        .map(|character| {
            if character.is_control() && !matches!(character, '\n' | '\t') {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn prefix<'a, T>(values: &'a [T], limit: usize, truncated: &mut bool) -> &'a [T] {
    *truncated |= values.len() > limit;
    &values[..values.len().min(limit)]
}

fn tail<'a, T>(values: &'a [T], limit: usize, truncated: &mut bool) -> &'a [T] {
    *truncated |= values.len() > limit;
    &values[values.len().saturating_sub(limit)..]
}

/// Reads one message from a blocking stream. The declared size is checked before allocation.
pub fn read_frame<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<T> {
    let mut header = [0; HEADER_BYTES];
    reader.read_exact(&mut header)?;
    let mut payload = vec![0; payload_length(header)?];
    reader.read_exact(&mut payload)?;
    decode(&payload)
}

pub fn write_frame<T: Serialize>(writer: &mut impl Write, message: &T) -> io::Result<()> {
    writer.write_all(&encode(message)?)
}

pub(crate) fn payload_length(header: [u8; HEADER_BYTES]) -> io::Result<usize> {
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(invalid_data("invalid agent frame size"));
    }
    Ok(len)
}

pub(crate) fn decode<T: DeserializeOwned>(payload: &[u8]) -> io::Result<T> {
    let envelope: Envelope<T> =
        serde_json::from_slice(payload).map_err(|_| invalid_data("invalid agent message"))?;
    if envelope.version != PROTOCOL_VERSION {
        return Err(invalid_data("unsupported agent protocol version"));
    }
    Ok(envelope.message)
}

pub(crate) fn encode<T: Serialize>(message: &T) -> io::Result<Vec<u8>> {
    let mut frame = BoundedFrame(vec![0; HEADER_BYTES]);
    serde_json::to_writer(
        &mut frame,
        &Envelope {
            version: PROTOCOL_VERSION,
            message,
        },
    )
    .map_err(|_| invalid_data("agent message cannot be encoded within the frame limit"))?;
    let len = (frame.0.len() - HEADER_BYTES) as u32;
    frame.0[..HEADER_BYTES].copy_from_slice(&len.to_be_bytes());
    Ok(frame.0)
}

struct BoundedFrame(Vec<u8>);

impl Write for BoundedFrame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME_BYTES + HEADER_BYTES - self.0.len() {
            return Err(invalid_data("agent frame is too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use crucible_ecs::Tick;
    use crucible_players::{ConnectionId, NetUserId};
    use crucible_roles::PrivateRole;

    use crate::controller::DecisionRejection;
    use crate::observation::{ObservedChat, ObservedEntity, ObservedRole};

    use super::*;

    #[test]
    fn frame_rejects_unsupported_version_unknown_fields_and_oversize() {
        let mut encoded = Vec::new();
        let ack = ServerMessage::HelloAck {
            build: "0.3.0@0123456789ab".to_owned(),
        };
        write_frame(&mut encoded, &ack).unwrap();
        let payload =
            br#"{"version":5,"message":{"type":"hello_ack","build":"0.3.0@0123456789ab"}}"#;
        assert_eq!(&encoded[..4], &(payload.len() as u32).to_be_bytes());
        assert_eq!(&encoded[4..], payload);
        assert_eq!(
            read_frame::<ServerMessage>(&mut encoded.as_slice()).unwrap(),
            ack
        );

        let invalid: &[&[u8]] = &[
            br#"{"version":4,"message":{"type":"hello_ack"}}"#,
            br#"{"version":5,"message":{"type":"hello_ack"}}"#,
            br#"{"version":5,"message":{"type":"hello_ack","build":"0.3.0@0123456789ab"},"scope":"anything"}"#,
            br#"{"version":5,"message":{"type":"hello_ack","build":"0.3.0@0123456789ab","unknown":true}}"#,
            br#"{"version":5,"message":{"type":"offer","offer_id":2}}"#,
            br#"{"version":5,"message":{"type":"seat_request","requested":3,"round_seconds":600}}"#,
            br#"{"version":5,"message":{"type":"seat_request","requested":3,"round_seconds":600,"proven_plans":"other"}}"#,
        ];
        for &message in invalid {
            let mut input = (message.len() as u32).to_be_bytes().to_vec();
            input.extend(message);
            assert_eq!(
                read_frame::<ServerMessage>(&mut input.as_slice())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        let too_large = ((MAX_FRAME_BYTES + 1) as u32).to_be_bytes();
        assert_eq!(
            read_frame::<ServerMessage>(&mut too_large.as_slice())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        let mut out = Vec::new();
        let large = ClientMessage::Hello {
            token: "x".repeat(MAX_FRAME_BYTES),
        };
        assert_eq!(
            write_frame(&mut out, &large).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(out.is_empty());
    }

    #[test]
    fn seat_plan_exchange_has_a_fixed_shape() {
        let request = ServerMessage::SeatRequest {
            requested: 3,
            round_seconds: 600,
            proven_plans: ProvenPlansMode::Off,
        };
        let encoded = encode(&request).unwrap();
        assert_eq!(
            &encoded[HEADER_BYTES..],
            br#"{"version":5,"message":{"type":"seat_request","requested":3,"round_seconds":600,"proven_plans":"off"}}"#
        );
        let answer =
            br#"{"version":5,"message":{"type":"seat_plan","seats":1,"interval_ms":30000}}"#;
        assert!(matches!(
            decode::<ClientMessage>(answer).unwrap(),
            ClientMessage::SeatPlan {
                seats: 1,
                interval_ms: 30_000
            }
        ));
        let extra = br#"{"version":5,"message":{"type":"seat_plan","seats":1,"interval_ms":1,"model":"x"}}"#;
        assert!(decode::<ClientMessage>(extra).is_err());
    }

    #[test]
    fn helper_messages_round_trip_within_their_bounds() {
        let facts: Vec<String> = (0..30)
            .map(|n| format!("fact {n} {}", "x".repeat(300)))
            .collect();
        let ServerMessage::HelperQuestion { facts: kept, .. } =
            ServerMessage::helper_question(7, 2, "ru", &facts)
        else {
            panic!("shape");
        };
        assert_eq!(kept.len(), MAX_HELPER_FACTS);
        assert!(
            kept.iter()
                .all(|fact| fact.chars().count() == MAX_HELPER_FACT_CHARS)
        );
        let question =
            ServerMessage::helper_question(7, 2, "ru", &["Job: Chemist".into(), " ".into()]);
        assert_eq!(
            &encode(&question).unwrap()[HEADER_BYTES..],
            br#"{"version":5,"message":{"type":"helper_question","question_id":7,"round":2,"locale":"ru","facts":["Job: Chemist"]}}"#
        );
        let ready = br#"{"version":5,"message":{"type":"helper_ready","answers":4}}"#;
        assert!(matches!(
            decode::<ClientMessage>(ready).unwrap(),
            ClientMessage::HelperReady { answers: 4 }
        ));
        let answer = br#"{"version":5,"message":{"type":"helper_answer","question_id":7,"text":"Open the dispenser.","failure":null}}"#;
        assert!(matches!(
            decode::<ClientMessage>(answer).unwrap(),
            ClientMessage::HelperAnswer {
                question_id: 7,
                text: Some(_),
                failure: None
            }
        ));
        let failed = br#"{"version":5,"message":{"type":"helper_answer","question_id":7,"text":null,"failure":"quota_exhausted"}}"#;
        assert!(matches!(
            decode::<ClientMessage>(failed).unwrap(),
            ClientMessage::HelperAnswer {
                failure: Some(ServiceFailure::QuotaExhausted),
                ..
            }
        ));
    }

    #[test]
    fn success_names_the_exact_issued_decision() {
        let message = ServerMessage::Success {
            seat: 1,
            round: 3,
            goal: "restore-panel:S3".into(),
            evidence: SuccessEvidence::MechanicCompleted,
            decision_id: "3-1-8".into(),
            map_version: "expanded@0123456789ab".into(),
        };
        let encoded = encode(&message).unwrap();
        assert_eq!(
            &encoded[HEADER_BYTES..],
            br#"{"version":5,"message":{"type":"success","seat":1,"round":3,"goal":"restore-panel:S3","evidence":"mechanic_completed","decision_id":"3-1-8","map_version":"expanded@0123456789ab"}}"#,
        );
        assert_eq!(
            decode::<ServerMessage>(&encoded[HEADER_BYTES..]).unwrap(),
            message
        );
    }

    #[test]
    fn dto_exports_only_bounded_visible_targets_and_typed_facts() {
        let actor = NetEntity::from_raw(1);
        let grid = NetEntity::from_raw(2);
        let hidden = NetEntity::from_raw(998);
        let mut observation = Observation {
            tick: Tick(41),
            round: 1,
            user: NetUserId::new("internal-session"),
            connection: ConnectionId(999),
            generation: 7,
            controlled: actor,
            entities: BTreeMap::new(),
            grid: Some(grid),
            tiles: BTreeMap::new(),
            own_role: Some(ObservedRole {
                job: Some("Passenger".to_owned()),
                private_roles: vec![PrivateRole {
                    id: "personal".into(),
                    briefing: "visible to owner".into(),
                    objectives: vec![],
                }],
            }),
            own_inventory: Default::default(),
            events: vec![],
            chat: vec![ObservedChat {
                kind: MessageKind::Say,
                author: Arc::from("visible speaker name"),
                sender: Some(hidden),
                text: Arc::from("é".repeat(260)),
            }],
            speech_rejections: vec![],
            decisions: vec![],
        };
        for id in 1..=70 {
            let id = NetEntity::from_raw(id);
            observation.entities.insert(
                id,
                ObservedEntity {
                    grid: Some(grid),
                    position: Some([id.raw() as f32, 0.0]),
                    prototype: Some(Arc::from("TestDoor")),
                    components: BTreeMap::from([
                        (
                            Arc::from("UnexpectedDebug"),
                            NeutralValue::str("SENSITIVE_UNTYPED_PAYLOAD"),
                        ),
                        (
                            Arc::from("StationAirlock"),
                            NeutralValue::Struct(vec![
                                ("powered".into(), NeutralValue::Bool(true)),
                                ("open".into(), NeutralValue::Bool(false)),
                                ("denying".into(), NeutralValue::Bool(false)),
                                ("locked".into(), NeutralValue::Bool(true)),
                                ("internal".into(), NeutralValue::str("SECRET_FIELD")),
                            ]),
                        ),
                    ]),
                },
            );
        }
        for x in 0..270 {
            observation.tiles.insert((x, 0), 1);
        }
        let background_observation = observation.clone();
        let background_view =
            std::thread::spawn(move || ObservationDto::project(&background_observation))
                .join()
                .unwrap();
        let view = ObservationDto::project(&observation);
        assert_eq!(background_view, view);
        assert!(view.can_target(actor));
        assert!(view.can_target(grid));
        assert!(!view.can_target(hidden));
        assert!(!view.can_target(NetEntity::from_raw(70)));
        assert!(view.has_tile(0, 0));
        assert!(!view.has_tile(269, 0));
        assert!(view.truncated);
        assert_eq!(view.tiles.len(), MAX_TILES);
        assert_eq!(view.entities.len(), MAX_ENTITIES);
        assert_eq!(view.chat[0].sender, None);
        assert_eq!(view.chat[0].text.len(), TEXT_BYTES);
        assert!(view.entities[0].door.unwrap().locked);
        let actions = ActionDefinitionDto::from_registry(&ActionRegistry::core());
        let move_to = actions
            .iter()
            .find(|action| action.name == "core.move_to")
            .unwrap();
        assert_eq!(move_to.fields[0].kind, ActionFieldKindDto::Entity);
        let message = ServerMessage::Offer {
            lease: Lease {
                seat: 2,
                offer_id: 4,
                decision_id: "test-decision".to_owned(),
                round: 1,
                generation: 7,
                actor: actor.raw(),
                observed_tick: 41,
                expires_in_ms: 5000,
            },
            actions,
            observation: Box::new(view),
            persona: None,
            handbook: vec![HandbookEntryDto {
                action: "core.wait".to_owned(),
                does: "Do nothing.".to_owned(),
                needs: "Nothing.".to_owned(),
                fails: "busy".to_owned(),
            }],
            goals: vec![GoalDto {
                id: "restore-panel:S3".to_owned(),
                text: "Restore the panel.".to_owned(),
                target: Some(5),
                cell: Some([31, 16]),
                room: Some("hallway-ring".to_owned()),
                needs: vec!["tool:Screwing".to_owned()],
                tools: vec![GoalToolDto {
                    item: 6,
                    prototype: Some("Screwdriver".to_owned()),
                    place: ToolPlaceDto::ClosedStorage,
                    slot: "back".to_owned(),
                    storage: Some(7),
                }],
                route: Some(vec![[8, 25], [8, 24], [8, 23], [31, 23], [31, 17]]),
                work_ticks: Some(150),
                state: GoalState::Open,
            }],
            map: Some(Box::new(MapDto {
                version: "expanded@0123456789ab".to_owned(),
                rooms: vec![MapRoomDto {
                    id: "engineering".to_owned(),
                    sector: "S2".to_owned(),
                    min: [1, 25],
                    max: [9, 28],
                }],
                doors: vec![MapDoorDto {
                    cell: [8, 24],
                    rooms: vec!["engineering".to_owned(), "hallway-ring".to_owned()],
                    access: vec![vec!["Engineering".to_owned()]],
                }],
                points: vec![MapPointDto {
                    kind: "panel".to_owned(),
                    id: "S3".to_owned(),
                    cell: [31, 16],
                }],
            })),
            outcomes: vec![
                DecisionUpdate {
                    id: "1-2-3".to_owned(),
                    outcome: DecisionOutcome::Completed,
                },
                DecisionUpdate {
                    id: "1-2-4".to_owned(),
                    outcome: DecisionOutcome::Rejected(DecisionRejection::CellNotVisible),
                },
                DecisionUpdate {
                    id: "1-2-5".to_owned(),
                    outcome: DecisionOutcome::Rejected(DecisionRejection::WorkingEquipment),
                },
            ],
        };
        let encoded = encode(&message).unwrap();
        let text = std::str::from_utf8(&encoded[HEADER_BYTES..]).unwrap();
        // The wire names of the new fields the service reads.
        for wire in [
            r#""place":"closed_storage","slot":"back","storage":7"#,
            r#""sector":"S2""#,
            r#""route":[[8,25],[8,24],[8,23],[31,23],[31,17]]"#,
            r#""outcome":{"state":"rejected","reason":"cell_not_visible"}"#,
            r#""outcome":{"state":"rejected","reason":"working_equipment"}"#,
        ] {
            assert!(text.contains(wire), "{wire}: {text}");
        }
        for private in [
            "internal-session",
            "SENSITIVE_UNTYPED_PAYLOAD",
            "SECRET_FIELD",
        ] {
            assert!(!text.contains(private));
        }
        assert_eq!(
            decode::<ServerMessage>(&encoded[HEADER_BYTES..]).unwrap(),
            message
        );
    }
}
