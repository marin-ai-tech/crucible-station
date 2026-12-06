//! Receiving `MsgEntity`: the layouts of §14 and §19 and the types from the schema dump.

use std::sync::{Arc, OnceLock};

use crucible_combat::COMBAT_INPUT_EVENT;
use crucible_ecs::{NetEntity, Tick};
use crucible_interaction::{SELECT_ACTIVE_HAND_EVENT, SELECT_CONTEXT_ACTION};
use crucible_items::{CLOSE_STORAGE, OPEN_STORAGE_SLOT, STORE_HELD_ITEM, TAKE_STORED_ITEM};
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, NetCoordinates, NeutralValue, PlayerInput,
};
use crucible_robust_net::NetBuffer;
use crucible_schema::{Codec, Schema, WireValue};
use crucible_status::PERFORM_ACTION_EVENT;

/// Maximum client lead in seconds (§14.1).
pub const MAX_FUTURE_SECONDS: u32 = 2;
const MAX_ENTITY_BYTES: usize = 64 * 1024;
const FULL_INPUT: &str = "Robust.Shared.Input.FullInputCmdMessage";
const REQUEST_EXAMINE: &str =
    "Content.Shared.Examine.ExamineSystemMessages+RequestExamineInfoMessage";
const REQUEST_VERBS: &str = "Content.Shared.Verbs.RequestServerVerbsEvent";
const EXECUTE_VERB: &str = "Content.Shared.Verbs.ExecuteVerbEvent";
const BASE_VERB: &str = "Content.Shared.Verbs.Verb";
const OPEN_SLOT: &str = "Content.Shared.Inventory.Events.OpenSlotStorageNetworkMessage";
const USE_SLOT: &str = "Content.Shared.Inventory.Events.UseSlotNetworkMessage";
const INTERACT_STORED: &str = "Content.Shared.Storage.StorageInteractWithItemEvent";
const BOUND_UI: &str = "Robust.Shared.GameObjects.BoundUIWrapMessage";
const CLOSE_UI: &str = "Robust.Shared.GameObjects.CloseBoundInterfaceMessage";
const STORAGE_KEY: &str = "Content.Shared.Storage.StorageComponent+StorageUiKey";
const LATHE_KEY: &str = "Content.Shared.Lathe.LatheUiKey";
const LATHE_QUEUE: &str = "Content.Shared.Lathe.LatheQueueRecipeMessage";
const EMERGENCY_CONSOLE_KEY: &str = "Content.Shared.Communications.CommunicationsConsoleUiKey";
const CALL_EMERGENCY_SHUTTLE: &str =
    "Content.Shared.Communications.CommunicationsConsoleCallEmergencyShuttleMessage";
const RECALL_EMERGENCY_SHUTTLE: &str =
    "Content.Shared.Communications.CommunicationsConsoleRecallEmergencyShuttleMessage";
const CONSOLE_ANNOUNCE: &str = "Content.Shared.Communications.CommunicationsConsoleAnnounceMessage";
const CONSOLE_ALERT_LEVEL: &str =
    "Content.Shared.Communications.CommunicationsConsoleSelectAlertLevelMessage";
const REQUEST_CHARACTER_INFO: &str = "Content.Shared.CharacterInfo.RequestCharacterInfoEvent";
const REQUEST_ACTION: &str = "Content.Shared.Actions.RequestPerformActionEvent";
const REQUEST_SET_HAND: &str = "Content.Shared.Hands.RequestSetHandEvent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    Malformed,
    TooLarge,
    FutureTick,
    NotInGame,
    NoControlledEntity,
    ForeignEntity,
    InvalidFunction,
    InvalidState,
    InvalidCoordinates,
    UnlistedEvent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EntityHeader {
    source_tick: u32,
    sequence: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeFailure {
    /// Sequence number of the predicted input, if the packet belongs to that sequence.
    pub input_sequence: Option<u32>,
    pub reason: InputError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExamineRequest {
    pub id: i32,
    pub target: NetEntity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityQuery {
    Examine(ExamineRequest),
    Verbs {
        target: NetEntity,
        include_base: bool,
    },
}

impl EntityQuery {
    pub fn target(self) -> NetEntity {
        match self {
            Self::Examine(request) => request.target,
            Self::Verbs { target, .. } => target,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DecodedEntity {
    Input(PlayerInput),
    Query {
        source_tick: Tick,
        query: EntityQuery,
    },
    CharacterInfo {
        source_tick: Tick,
        target: NetEntity,
    },
    /// An autolathe order arrives with a zero sequence, closing the window arrives with a non-zero one.
    Lathe {
        source_tick: Tick,
        sequence: u32,
        request: LatheRequest,
    },
    EmergencyConsole {
        source_tick: Tick,
        sequence: u32,
        request: EmergencyConsoleRequest,
    },
    ConsoleAnnouncement {
        source_tick: Tick,
        console: NetEntity,
        text: String,
    },
    ConsoleAlertConfirmation {
        source_tick: Tick,
        console: NetEntity,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmergencyConsoleRequest {
    pub console: NetEntity,
    pub action: EmergencyConsoleAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmergencyConsoleAction {
    Call,
    /// Recalling the evacuation with the console window button: the same window and the same address as the call.
    Recall,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatheRequest {
    pub machine: NetEntity,
    pub action: LatheAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LatheAction {
    Queue { recipe: String, quantity: u32 },
    Close,
}

/// Parses the body after the `MsgEntity` ID; the client tick and number are checked against the input body.
pub fn decode_entity(
    buffer: &mut NetBuffer,
    current_tick: Tick,
    tick_rate: u32,
    in_game: bool,
    controlled_entity: Option<NetEntity>,
) -> Result<DecodedEntity, DecodeFailure> {
    let envelope_error = |reason| DecodeFailure {
        input_sequence: None,
        reason,
    };
    let malformed = |_| envelope_error(InputError::Malformed);
    let kind = buffer.read_u8().map_err(malformed)?;
    let header = EntityHeader {
        source_tick: buffer.read_u32().map_err(malformed)?,
        sequence: buffer.read_u32().map_err(malformed)?,
    };
    if kind != 1 {
        return Err(envelope_error(InputError::Malformed));
    }
    let length = buffer.read_var_i32().map_err(malformed)?;
    let length = usize::try_from(length).map_err(|_| envelope_error(InputError::Malformed))?;
    if length > MAX_ENTITY_BYTES {
        return Err(envelope_error(InputError::TooLarge));
    }
    if length.checked_mul(8) != Some(buffer.remaining_bits()) {
        return Err(envelope_error(InputError::Malformed));
    }
    let schema = Schema::client().map_err(|_| envelope_error(InputError::Malformed))?;
    let body_position = buffer.read_position();
    let type_id = buffer.read_var_u32().map_err(malformed)?;
    let type_id = u16::try_from(type_id).map_err(|_| envelope_error(InputError::Malformed))?;
    buffer.set_read_position(body_position);
    let examine = schema.type_id(REQUEST_EXAMINE) == Some(type_id);
    let verbs = schema.type_id(REQUEST_VERBS) == Some(type_id);
    let character_info = schema.type_id(REQUEST_CHARACTER_INFO) == Some(type_id);
    let fail = |reason| DecodeFailure {
        input_sequence: (!examine && !verbs && !character_info && header.sequence != 0)
            .then_some(header.sequence),
        reason,
    };
    if !in_game {
        return Err(fail(InputError::NotInGame));
    }
    if header.source_tick
        > current_tick
            .0
            .saturating_add(tick_rate.saturating_mul(MAX_FUTURE_SECONDS))
    {
        return Err(fail(InputError::FutureTick));
    }
    let actor = controlled_entity.ok_or_else(|| fail(InputError::NoControlledEntity))?;
    let body = buffer.read_bytes(length).map_err(malformed)?;
    let value = Codec::new(schema)
        .decode_root(&body)
        .map_err(|_| fail(InputError::Malformed))?;
    let WireValue::Tagged(_, value) = value else {
        return Err(fail(InputError::Malformed));
    };
    if schema.type_id(BOUND_UI) == Some(type_id)
        && let Some(request) = parse_lathe(schema, &value).map_err(fail)?
    {
        if (header.sequence == 0) != matches!(request.action, LatheAction::Queue { .. }) {
            return Err(fail(InputError::Malformed));
        }
        return Ok(DecodedEntity::Lathe {
            source_tick: Tick(header.source_tick),
            sequence: header.sequence,
            request,
        });
    }
    if schema.type_id(BOUND_UI) == Some(type_id)
        && let Some(event) = parse_emergency_console(schema, &value, header).map_err(fail)?
    {
        return Ok(event);
    }
    if character_info {
        if header.sequence != 0 {
            return Err(fail(InputError::Malformed));
        }
        let fields = fields(&value, 1).map_err(fail)?;
        let target = positive_net_entity(&fields[0]).map_err(fail)?;
        return Ok(DecodedEntity::CharacterInfo {
            source_tick: Tick(header.source_tick),
            target,
        });
    }
    if examine || verbs {
        let query = if examine {
            EntityQuery::Examine(parse_examine(&value, header).map_err(fail)?)
        } else {
            parse_verb_query(&value, header).map_err(fail)?
        };
        Ok(DecodedEntity::Query {
            source_tick: Tick(header.source_tick),
            query,
        })
    } else {
        let (sub_tick, payload) = if schema.type_id(FULL_INPUT) == Some(type_id) {
            parse_input(&value, header).map_err(fail)?
        } else if schema.type_id(EXECUTE_VERB) == Some(type_id) {
            (
                0,
                InputPayload::Event(parse_verb_execution(schema, &value).map_err(fail)?),
            )
        } else if schema.type_id(REQUEST_ACTION) == Some(type_id) {
            (
                0,
                InputPayload::Event(parse_action(&value, header, actor).map_err(fail)?),
            )
        } else if schema.type_id(REQUEST_SET_HAND) == Some(type_id) {
            (
                0,
                InputPayload::Event(parse_hand_selection(&value, header, actor).map_err(fail)?),
            )
        } else if let Some(combat) = parse_combat(schema, type_id, &value, header, actor) {
            (0, InputPayload::Event(combat.map_err(fail)?))
        } else {
            (
                0,
                InputPayload::Event(parse_storage(schema, type_id, &value).map_err(fail)?),
            )
        };
        Ok(DecodedEntity::Input(PlayerInput {
            client_tick: Tick(header.source_tick),
            sub_tick,
            sequence: header.sequence,
            payload,
        }))
    }
}

fn parse_lathe(schema: &Schema, value: &WireValue) -> Result<Option<LatheRequest>, InputError> {
    let envelope = fields(value, 3)?;
    let WireValue::Tagged(key_type, key) = &envelope[2] else {
        return Ok(None);
    };
    if schema.type_id(LATHE_KEY) != Some(*key_type) {
        return Ok(None);
    }
    if number(key) != Ok(0) {
        return Err(InputError::UnlistedEvent);
    }
    let machine = positive_net_entity(&envelope[0])?;
    let WireValue::Tagged(message, body) = &envelope[1] else {
        return Err(InputError::Malformed);
    };
    let action = if schema.type_id(LATHE_QUEUE) == Some(*message) {
        let args = fields(body, 4)?;
        let quantity = u32::try_from(signed_i32(&args[3])?)
            .ok()
            .filter(|quantity| *quantity > 0)
            .ok_or(InputError::Malformed)?;
        LatheAction::Queue {
            recipe: inline_string(&args[2])?.to_owned(),
            quantity,
        }
    } else if schema.type_id(CLOSE_UI) == Some(*message) {
        LatheAction::Close
    } else {
        return Err(InputError::UnlistedEvent);
    };
    Ok(Some(LatheRequest { machine, action }))
}

fn parse_emergency_console(
    schema: &Schema,
    value: &WireValue,
    header: EntityHeader,
) -> Result<Option<DecodedEntity>, InputError> {
    let envelope = fields(value, 3)?;
    let WireValue::Tagged(key_type, key) = &envelope[2] else {
        return Ok(None);
    };
    if schema.type_id(EMERGENCY_CONSOLE_KEY) != Some(*key_type) {
        return Ok(None);
    }
    if number(key) != Ok(0) {
        return Err(InputError::UnlistedEvent);
    }
    let console = positive_net_entity(&envelope[0])?;
    let WireValue::Tagged(message, payload) = &envelope[1] else {
        return Err(InputError::Malformed);
    };
    let announces = schema.type_id(CONSOLE_ANNOUNCE) == Some(*message);
    let confirms_alert = schema.type_id(CONSOLE_ALERT_LEVEL) == Some(*message);
    if announces || confirms_alert {
        if header.sequence != 0 {
            return Err(InputError::Malformed);
        }
        let inner = fields(payload, 3)?;
        if inner[0] != WireValue::Null {
            return Err(InputError::UnlistedEvent);
        }
        if signed_i32(&fields(&inner[1], 1)?[0])? != 0 {
            return Err(InputError::ForeignEntity);
        }
        let source_tick = Tick(header.source_tick);
        if announces {
            return Ok(Some(DecodedEntity::ConsoleAnnouncement {
                source_tick,
                console,
                text: inline_string(&inner[2])?.to_owned(),
            }));
        }
        // Stock Relic tags the exact Red prototype ID inside the nested Level field.
        if inline_string(&fields(&inner[2], 1)?[0])? != "Red" {
            return Err(InputError::UnlistedEvent);
        }
        return Ok(Some(DecodedEntity::ConsoleAlertConfirmation {
            source_tick,
            console,
        }));
    }
    let action = if schema.type_id(CALL_EMERGENCY_SHUTTLE) == Some(*message) {
        EmergencyConsoleAction::Call
    } else if schema.type_id(RECALL_EMERGENCY_SHUTTLE) == Some(*message) {
        EmergencyConsoleAction::Recall
    } else if schema.type_id(CLOSE_UI) == Some(*message) {
        EmergencyConsoleAction::Close
    } else {
        return Err(InputError::UnlistedEvent);
    };

    // The wrapper identifies the UI instance. Default fields in its nested message
    // are accepted, but an explicitly supplied address cannot override the wrapper.
    let inner = fields(payload, 2)?;
    if !matches!(inner[0], WireValue::Null) && inner[0] != envelope[2] {
        return Err(InputError::UnlistedEvent);
    }
    let entity = signed_i32(&fields(&inner[1], 1)?[0])?;
    if entity != 0 && positive_net_entity(&inner[1])? != console {
        return Err(InputError::ForeignEntity);
    }
    Ok(Some(DecodedEntity::EmergencyConsole {
        source_tick: Tick(header.source_tick),
        sequence: header.sequence,
        request: EmergencyConsoleRequest { console, action },
    }))
}

fn parse_combat(
    schema: &Schema,
    type_id: u16,
    value: &WireValue,
    header: EntityHeader,
    actor: NetEntity,
) -> Option<Result<ClientEvent, InputError>> {
    const KINDS: [(&str, &str); 5] = [
        (
            "Content.Shared.Weapons.Melee.Events.LightAttackEvent",
            "light",
        ),
        (
            "Content.Shared.Weapons.Melee.Events.HeavyAttackEvent",
            "heavy",
        ),
        (
            "Content.Shared.Weapons.Melee.Events.StopAttackEvent",
            "stop-melee",
        ),
        (
            "Content.Shared.Weapons.Ranged.Events.RequestShootEvent",
            "shot",
        ),
        (
            "Content.Shared.Weapons.Ranged.Events.RequestStopShootEvent",
            "stop-shot",
        ),
    ];
    let (_, kind) = KINDS
        .iter()
        .find(|(name, _)| schema.type_id(name) == Some(type_id))?;
    Some(combat_event(value, header, actor, kind))
}

fn combat_event(
    value: &WireValue,
    header: EntityHeader,
    actor: NetEntity,
    kind: &str,
) -> Result<ClientEvent, InputError> {
    if header.sequence == 0 {
        return Err(InputError::Malformed);
    }
    let mut request = vec![
        ("kind".into(), NeutralValue::str(kind)),
        ("actor".into(), NeutralValue::Entity(actor)),
        (
            "sequence".into(),
            NeutralValue::UInt(header.sequence.into()),
        ),
    ];
    let (weapon, aim, target) = match kind {
        "light" => {
            let fields = fields(value, 3)?;
            (&fields[2], Some(&fields[0]), Some(&fields[1]))
        }
        "heavy" => {
            let fields = fields(value, 3)?;
            // The server computes the set of possible targets. The client's set is discarded.
            (&fields[2], Some(&fields[0]), None)
        }
        "shot" => {
            let fields = fields(value, 4)?;
            if !matches!(&fields[0], WireValue::Bytes(bytes) if bytes.as_slice() == [0]) {
                return Err(InputError::UnlistedEvent);
            }
            (&fields[2], Some(&fields[1]), Some(&fields[3]))
        }
        _ => (&fields(value, 1)?[0], None, None),
    };
    request.push((
        "weapon".into(),
        NeutralValue::Entity(positive_net_entity(weapon)?),
    ));
    if let Some(aim) = aim {
        let (parent, position) = coordinates(aim)?;
        let frame = positive_net_entity(parent).map_err(|_| InputError::InvalidCoordinates)?;
        request.extend([
            ("frame".into(), NeutralValue::Entity(frame)),
            ("position".into(), NeutralValue::Vec2(position)),
        ]);
    }
    if let Some(target) = target.filter(|target| **target != WireValue::Null) {
        let uid = positive_net_entity(&fields(target, 1)?[0])?;
        request.push(("target".into(), NeutralValue::Entity(uid)));
    }
    Ok(ClientEvent {
        name: Arc::from(COMBAT_INPUT_EVENT),
        value: NeutralValue::Struct(request),
    })
}

fn parse_hand_selection(
    value: &WireValue,
    header: EntityHeader,
    actor: NetEntity,
) -> Result<ClientEvent, InputError> {
    if header.sequence == 0 {
        return Err(InputError::Malformed);
    }
    let slot = inline_string(&fields(value, 1)?[0])?;
    Ok(ClientEvent {
        name: Arc::from(SELECT_ACTIVE_HAND_EVENT),
        value: NeutralValue::Struct(vec![
            ("actor".into(), NeutralValue::Entity(actor)),
            ("slot".into(), NeutralValue::str(slot)),
        ]),
    })
}

fn parse_action(
    value: &WireValue,
    header: EntityHeader,
    actor: NetEntity,
) -> Result<ClientEvent, InputError> {
    let request = fields(value, 3)?;
    if header.sequence == 0 {
        return Err(InputError::Malformed);
    }
    if request[1] != WireValue::Null {
        return Err(InputError::InvalidCoordinates);
    }
    let target = match &request[2] {
        WireValue::Null => NeutralValue::Null,
        target => NeutralValue::Entity(positive_net_entity(&fields(target, 1)?[0])?),
    };
    Ok(ClientEvent {
        name: Arc::from(PERFORM_ACTION_EVENT),
        value: NeutralValue::Struct(vec![
            (
                "action".into(),
                NeutralValue::Entity(positive_net_entity(&request[0])?),
            ),
            ("actor".into(), NeutralValue::Entity(actor)),
            ("target".into(), target),
        ]),
    })
}

fn parse_verb_query(value: &WireValue, header: EntityHeader) -> Result<EntityQuery, InputError> {
    let fields = fields(value, 4)?;
    if header.sequence != 0
        || !matches!(&fields[0], WireValue::Bytes(bytes) if bytes.as_slice() == [0])
        || fields[2] != WireValue::Null
    {
        return Err(InputError::UnlistedEvent);
    }
    let WireValue::Tagged(47, types) = &fields[3] else {
        return Err(InputError::Malformed);
    };
    let WireValue::Sequence(Some(types)) = types.as_ref() else {
        return Err(InputError::Malformed);
    };
    Ok(EntityQuery::Verbs {
        target: positive_net_entity(&fields[1])?,
        include_base: types.iter().any(|value| inline_string(value) == Ok("Verb")),
    })
}

fn parse_verb_execution(schema: &Schema, value: &WireValue) -> Result<ClientEvent, InputError> {
    let request = fields(value, 2)?;
    let WireValue::Tagged(id, verb) = &request[0] else {
        return Err(InputError::Malformed);
    };
    if schema.type_id(BASE_VERB) != Some(*id) {
        return Err(InputError::UnlistedEvent);
    }
    let text = inline_string(&fields(verb, 12)?[10])?;
    Ok(ClientEvent {
        name: Arc::from(SELECT_CONTEXT_ACTION),
        value: NeutralValue::Struct(vec![
            (
                "target".into(),
                NeutralValue::Entity(positive_net_entity(&request[1])?),
            ),
            ("text".into(), NeutralValue::str(text)),
        ]),
    })
}

fn parse_storage(
    schema: &Schema,
    type_id: u16,
    value: &WireValue,
) -> Result<ClientEvent, InputError> {
    let (name, value) = if schema.type_id(OPEN_SLOT) == Some(type_id) {
        let slot = inline_string(&fields(value, 1)?[0])?;
        (OPEN_STORAGE_SLOT, NeutralValue::str(slot))
    } else if schema.type_id(USE_SLOT) == Some(type_id) {
        let slot = inline_string(&fields(value, 1)?[0])?;
        (STORE_HELD_ITEM, NeutralValue::str(slot))
    } else if schema.type_id(INTERACT_STORED) == Some(type_id) {
        let fields = fields(value, 2)?;
        let item = positive_net_entity(&fields[0])?;
        let storage = positive_net_entity(&fields[1])?;
        (
            TAKE_STORED_ITEM,
            NeutralValue::Struct(vec![
                ("item".into(), NeutralValue::Entity(item)),
                ("storage".into(), NeutralValue::Entity(storage)),
            ]),
        )
    } else if schema.type_id(BOUND_UI) == Some(type_id) {
        let fields = fields(value, 3)?;
        if !matches!(&fields[1], WireValue::Tagged(id, _) if schema.type_id(CLOSE_UI) == Some(*id))
            || !matches!(&fields[2], WireValue::Tagged(id, key)
                if schema.type_id(STORAGE_KEY) == Some(*id)
                    && matches!(key.as_ref(), WireValue::Bytes(bytes) if bytes.as_slice() == [0]))
        {
            return Err(InputError::UnlistedEvent);
        }
        (
            CLOSE_STORAGE,
            NeutralValue::Entity(positive_net_entity(&fields[0])?),
        )
    } else {
        return Err(InputError::UnlistedEvent);
    };
    Ok(ClientEvent {
        name: Arc::from(name),
        value,
    })
}

fn inline_string(value: &WireValue) -> Result<&str, InputError> {
    let WireValue::Tagged(21, string) = value else {
        return Err(InputError::Malformed);
    };
    let WireValue::String {
        tag: 1,
        inline: Some(plain),
    } = string.as_ref()
    else {
        return Err(InputError::Malformed);
    };
    let WireValue::String {
        inline: Some(bytes),
        ..
    } = plain.as_ref()
    else {
        return Err(InputError::Malformed);
    };
    let WireValue::Bytes(bytes) = bytes.as_ref() else {
        return Err(InputError::Malformed);
    };
    if bytes.len() > 64 {
        return Err(InputError::Malformed);
    }
    std::str::from_utf8(bytes).map_err(|_| InputError::Malformed)
}

fn parse_examine(value: &WireValue, header: EntityHeader) -> Result<ExamineRequest, InputError> {
    let values = fields(value, 3)?;
    if header.sequence != 0
        || !matches!(&values[0], WireValue::Bytes(bytes) if matches!(bytes.as_slice(), [0] | [1]))
    {
        return Err(InputError::Malformed);
    }
    let id = signed_i32(&values[1])?;
    Ok(ExamineRequest {
        id,
        target: positive_net_entity(&values[2])?,
    })
}

fn positive_net_entity(value: &WireValue) -> Result<NetEntity, InputError> {
    let target = signed_i32(&fields(value, 1)?[0])?;
    if target <= 0 {
        return Err(InputError::ForeignEntity);
    }
    Ok(NetEntity::from_raw(target as u32))
}

fn signed_i32(value: &WireValue) -> Result<i32, InputError> {
    let raw = u32::try_from(number(value)?).map_err(|_| InputError::Malformed)?;
    Ok((raw >> 1) as i32 ^ -((raw & 1) as i32))
}

fn parse_input(value: &WireValue, header: EntityHeader) -> Result<(u16, InputPayload), InputError> {
    let values = fields(value, 8)?;
    let key = fields(&values[0], 1)?;
    let raw_key = number(&key[0])?;
    if raw_key & 1 != 0 {
        return Err(InputError::InvalidFunction);
    }
    let key_id = usize::try_from(raw_key >> 1).map_err(|_| InputError::InvalidFunction)?;
    let function = key_function(key_id).ok_or(InputError::InvalidFunction)?;
    if !matches!(
        function,
        "MoveUp"
            | "MoveDown"
            | "MoveLeft"
            | "MoveRight"
            | "Walk"
            | "Use"
            | "ActivateItemInHand"
            | "SwapHands"
            | "Drop"
    ) {
        return Err(InputError::InvalidFunction);
    }
    let input_sequence = u32::try_from(number(&values[1])?).map_err(|_| InputError::Malformed)?;
    let sub_tick = u16::try_from(number(&values[2])?).map_err(|_| InputError::Malformed)?;
    let tick_value = fields(&values[3], 1)?;
    let tick = u32::try_from(number(&tick_value[0])?).map_err(|_| InputError::Malformed)?;
    if input_sequence != header.sequence || tick != header.source_tick {
        return Err(InputError::Malformed);
    }
    let state = match &values[6] {
        WireValue::Bytes(bytes) if bytes.as_slice() == [0] => ButtonState::Up,
        WireValue::Bytes(bytes) if bytes.as_slice() == [1] => ButtonState::Down,
        _ => return Err(InputError::InvalidState),
    };
    let (parent, position) = coordinates(&values[4])?;
    let parent = net_entity(parent)?;
    // The client includes cursor position and entity even for commands addressed to its own hand.
    let hand_command = matches!(function, "ActivateItemInHand" | "SwapHands" | "Drop");
    let target = if hand_command {
        None
    } else {
        let target = net_entity(&values[7])?;
        (target.raw() != 0).then_some(target)
    };
    Ok((
        sub_tick,
        InputPayload::Command(InputCommand {
            function: Arc::from(function),
            state,
            coordinates: (!hand_command).then_some(NetCoordinates { parent, position }),
            target,
        }),
    ))
}

fn coordinates(value: &WireValue) -> Result<(&WireValue, [f32; 2]), InputError> {
    let coordinates = fields(value, 2)?;
    let WireValue::Bytes(position) = &coordinates[1] else {
        return Err(InputError::Malformed);
    };
    if position.len() != 8 {
        return Err(InputError::Malformed);
    }
    let x = f32::from_le_bytes(
        position[..4]
            .try_into()
            .map_err(|_| InputError::Malformed)?,
    );
    let y = f32::from_le_bytes(
        position[4..]
            .try_into()
            .map_err(|_| InputError::Malformed)?,
    );
    if !x.is_finite() || !y.is_finite() {
        return Err(InputError::InvalidCoordinates);
    }
    Ok((&coordinates[0], [x, y]))
}

/// Checks every non-null entity named by a pointer command before it reaches the world.
pub fn validate_input_references(
    input: &PlayerInput,
    mut check: impl FnMut(NetEntity) -> Result<(), InputError>,
) -> Result<(), InputError> {
    if let InputPayload::Command(command) = &input.payload {
        for net in [
            command.target,
            command.coordinates.as_ref().map(|c| c.parent),
        ]
        .into_iter()
        .flatten()
        .filter(|net| net.raw() != 0)
        {
            check(net)?;
        }
    }
    if let InputPayload::Event(event) = &input.payload {
        match &event.value {
            NeutralValue::Entity(net) => check(*net)?,
            NeutralValue::Struct(fields) => {
                for (_, field) in fields {
                    if let NeutralValue::Entity(net) = field {
                        check(*net)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn fields(value: &WireValue, count: usize) -> Result<&[WireValue], InputError> {
    match value {
        WireValue::Fields(values) if values.len() == count => Ok(values),
        _ => Err(InputError::Malformed),
    }
}
fn number(value: &WireValue) -> Result<u64, InputError> {
    match value {
        WireValue::Number(number) => Ok(*number),
        _ => Err(InputError::Malformed),
    }
}
fn net_entity(value: &WireValue) -> Result<NetEntity, InputError> {
    let values = fields(value, 1)?;
    let raw = number(&values[0])?;
    let raw = u32::try_from(raw >> 1).map_err(|_| InputError::Malformed)?;
    Ok(NetEntity::from_raw(raw))
}
/// `KeyFunctionId` indexes the ready-made table, not a local sort of the names.
pub fn key_function(id: usize) -> Option<&'static str> {
    static FUNCTIONS: OnceLock<Vec<String>> = OnceLock::new();
    FUNCTIONS
        .get_or_init(|| {
            let data: serde_json::Value =
                serde_json::from_str(include_str!("../../../../../schema/keyfunctions.json"))
                    .expect("functions dump");
            data["keyFunctions"]["functions"]
                .as_array()
                .expect("functions")
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    assert_eq!(entry["id"].as_u64(), Some(index as u64));
                    entry["name"].as_str().expect("function name").to_owned()
                })
                .collect()
        })
        .get(id)
        .map(String::as_str)
}
