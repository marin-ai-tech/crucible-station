//! Network message table and the layouts of connection messages (robust-protocol §3, §12.5, §16).
//!
//! The server sets message identifiers with the `MsgStringTableEntries` table (ID 0). The client matches
//! **names**, so the order and numbers are our choice; we take the table of a reference server of the same base (the
//! `cold` capture, the string table dump): then our `MsgStringTableEntries`
//! matches the reference byte for byte, and the captures are read with the same numbers.

use crucible_robust_content::COMMANDS;
use crucible_robust_net::{NetBuffer, NetDeliveryMethod, ReadError};
use crucible_schema::{Codec, Schema, WireValue};

use crate::guid::Guid;

/// Message table of a reference server built on the fork (RobustToolbox v294.0.3, SS14 `52cf1558`):
/// 72 entries, IDs 0 and 2–72 (ID 1 is not used). The data is from the `cold` capture.
pub const MESSAGE_TABLE: &[(u8, &str)] = &[
    (0, "MsgStringTableEntries"),
    (2, "MsgTransferInit"),
    (3, "MsgTransferData"),
    (4, "MsgTransferAckInit"),
    (5, "MsgMapStrServerHandshake"),
    (6, "MsgMapStrClientHandshake"),
    (7, "MsgMapStrStrings"),
    (8, "MsgConVars"),
    (9, "MsgPlayerListReq"),
    (10, "MsgPlayerList"),
    (11, "MsgSyncTimeBase"),
    (12, "MsgPlacement"),
    (13, "MsgViewVariablesReadPathReq"),
    (14, "MsgViewVariablesWritePathReq"),
    (15, "MsgViewVariablesInvokePathReq"),
    (16, "MsgViewVariablesListPathReq"),
    (17, "MsgViewVariablesReadPathRes"),
    (18, "MsgViewVariablesWritePathRes"),
    (19, "MsgViewVariablesInvokePathRes"),
    (20, "MsgViewVariablesListPathRes"),
    (21, "MsgViewVariablesReqSession"),
    (22, "MsgViewVariablesReqData"),
    (23, "MsgViewVariablesModifyRemote"),
    (24, "MsgViewVariablesCloseSession"),
    (25, "MsgViewVariablesDenySession"),
    (26, "MsgViewVariablesOpenSession"),
    (27, "MsgViewVariablesRemoteData"),
    (28, "MappingSaveMapMessage"),
    (29, "MappingSaveMapErrorMessage"),
    (30, "MappingMapDataMessage"),
    (31, "MsgPreferencesAndSettings"),
    (32, "MsgSelectCharacter"),
    (33, "MsgUpdateCharacter"),
    (34, "MsgDeleteCharacter"),
    (35, "MsgUpdateConstructionFavorites"),
    (36, "MsgGhostKick"),
    (37, "MsgVoteData"),
    (38, "MsgVoteCanCall"),
    (39, "MsgVoteMenu"),
    (40, "MsgPlayTime"),
    (41, "MsgJobWhitelist"),
    (42, "MsgEntity"),
    (43, "MsgReloadPrototypes"),
    (44, "MsgConCmd"),
    (45, "MsgConCmdAck"),
    (46, "MsgConCmdReg"),
    (47, "MsgConCompletion"),
    (48, "MsgConCompletionResp"),
    (49, "MsgState"),
    (50, "MsgStateLeavePvs"),
    (51, "MsgStateAck"),
    (52, "MsgStateRequestFull"),
    (53, "MsgScriptStop"),
    (54, "MsgScriptEval"),
    (55, "MsgScriptStart"),
    (56, "MsgScriptCompletion"),
    (57, "MsgScriptCompletionResponse"),
    (58, "MsgScriptResponse"),
    (59, "MsgScriptStartAck"),
    (60, "GamePrototypeLoadMessage"),
    (61, "NetworkResourceAckMessage"),
    (62, "MsgChatMessage"),
    (63, "MsgDeleteChatMessagesBy"),
    (64, "MsgUpdateAdminStatus"),
    (65, "SendRulesInformationMessage"),
    (66, "RulesAcceptedMessage"),
    (67, "MsgEuiCtl"),
    (68, "MsgEuiState"),
    (69, "MsgEuiMessage"),
    (70, "MsgRoleBans"),
    (71, "FeedbackPopupMessage"),
    (72, "OpenFeedbackPopupMessage"),
];

/// Message identifiers the connection works with (from [`MESSAGE_TABLE`]).
pub mod id {
    pub const STRING_TABLE_ENTRIES: u8 = 0;
    pub const TRANSFER_INIT: u8 = 2;
    pub const TRANSFER_DATA: u8 = 3;
    pub const TRANSFER_ACK_INIT: u8 = 4;
    pub const MAP_STR_SERVER_HANDSHAKE: u8 = 5;
    pub const MAP_STR_CLIENT_HANDSHAKE: u8 = 6;
    pub const MAP_STR_STRINGS: u8 = 7;
    pub const CON_VARS: u8 = 8;
    pub const PLAYER_LIST_REQ: u8 = 9;
    pub const PLAYER_LIST: u8 = 10;
    pub const SYNC_TIME_BASE: u8 = 11;
    pub const ENTITY: u8 = 42;
    pub const CON_CMD: u8 = 44;
    pub const CON_CMD_ACK: u8 = 45;
    pub const CON_CMD_REG: u8 = 46;
    pub const UPDATE_ADMIN_STATUS: u8 = 64;
}

/// Message name by ID; `None` means the ID is outside the table.
pub fn message_name(id: u8) -> Option<&'static str> {
    MESSAGE_TABLE
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, name)| *name)
}

/// Message ID by name.
pub fn message_id(name: &str) -> Option<u8> {
    MESSAGE_TABLE
        .iter()
        .find(|(_, n)| *n == name)
        .map(|(id, _)| *id)
}

/// Client messages allowed before the handshakes complete (the handshake filter, §12.5).
pub fn allowed_before_handshake(id: u8) -> bool {
    matches!(
        id,
        id::MAP_STR_CLIENT_HANDSHAKE | id::TRANSFER_ACK_INIT | id::TRANSFER_DATA
    )
}

/// Message to send: the Lidgren payload and the delivery method (as in the reference, the `cold` capture).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub data: NetBuffer,
    pub method: NetDeliveryMethod,
    pub channel: u8,
}

impl Outgoing {
    fn reliable_ordered(data: NetBuffer) -> Self {
        Self {
            data,
            method: NetDeliveryMethod::ReliableOrdered,
            channel: 0,
        }
    }

    fn reliable_unordered(data: NetBuffer) -> Self {
        Self {
            data,
            method: NetDeliveryMethod::ReliableUnordered,
            channel: 0,
        }
    }
}

fn with_id(id: u8) -> NetBuffer {
    let mut buffer = NetBuffer::new();
    buffer.write_u8(id);
    buffer
}

// ------------------------------------------------------------------ sign-in (without the ID byte)

/// Client `MsgLoginStart` (without the ID byte).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginStart {
    pub user_name: String,
    pub can_auth: bool,
    pub need_pub_key: bool,
    pub encrypt: bool,
}

impl LoginStart {
    pub fn read(buffer: &mut NetBuffer) -> Result<Self, ReadError> {
        Ok(Self {
            user_name: buffer.read_string()?,
            can_auth: buffer.read_bool()?,
            need_pub_key: buffer.read_bool()?,
            encrypt: buffer.read_bool()?,
        })
    }

    /// Write (a Lidgren client in tests).
    pub fn write(&self) -> NetBuffer {
        let mut buffer = NetBuffer::new();
        buffer.write_string(&self.user_name);
        buffer.write_bool(self.can_auth);
        buffer.write_bool(self.need_pub_key);
        buffer.write_bool(self.encrypt);
        buffer
    }
}

/// Reference `LoginType`: a guest with a UserId pinned to the name (§12.3).
pub const LOGIN_TYPE_GUEST_ASSIGNED: u8 = 2;

/// Response to a guest sign-in: `bool true` + alignment + `MsgLoginSuccess` + 100 zero bytes (§12.3 item 8).
pub fn login_success(user_name: &str, user_id: Guid) -> Outgoing {
    let mut buffer = NetBuffer::new();
    buffer.write_bool(true);
    buffer.write_pad_bits();
    buffer.write_string(user_name);
    user_id.write(&mut buffer);
    buffer.write_string("");
    buffer.write_u8(LOGIN_TYPE_GUEST_ASSIGNED);
    buffer.write_bytes(&[0u8; 100]);
    Outgoing::reliable_ordered(buffer)
}

/// Parsed `MsgLoginSuccess` (a Lidgren client in tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginSuccess {
    pub user_name: String,
    pub user_id: Guid,
    pub patron_tier: String,
    pub login_type: u8,
}

impl LoginSuccess {
    pub fn read(buffer: &mut NetBuffer) -> Result<Self, DecodeError> {
        if !buffer.read_bool()? {
            return Err(DecodeError::Invalid(
                "sign-in with authentication is not supported",
            ));
        }
        buffer.skip_pad_bits();
        Ok(Self {
            user_name: buffer.read_string()?,
            user_id: Guid::read(buffer)?,
            patron_tier: buffer.read_string()?,
            login_type: buffer.read_u8()?,
        })
    }
}

// ------------------------------------------------------------------ table and handshakes

/// `MsgStringTableEntries`: `u32` entry count, then pairs of zigzag-varint ID + string (§3).
pub fn string_table_entries() -> Outgoing {
    let mut buffer = with_id(id::STRING_TABLE_ENTRIES);
    buffer.write_u32(MESSAGE_TABLE.len() as u32);
    for (id, name) in MESSAGE_TABLE {
        buffer.write_var_i32(i32::from(*id));
        buffer.write_string(name);
    }
    Outgoing::reliable_ordered(buffer)
}

/// Parsing of `MsgStringTableEntries` (a Lidgren client in tests): pairs (ID, name).
pub fn read_string_table_entries(buffer: &mut NetBuffer) -> Result<Vec<(i32, String)>, ReadError> {
    let count = buffer.read_u32()?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let id = buffer.read_var_i32()?;
        entries.push((id, buffer.read_string()?));
    }
    Ok(entries)
}

/// `MsgMapStrServerHandshake`: zigzag-varint length + string package hash (§4).
pub fn map_str_server_handshake(hash: &[u8; 32]) -> Outgoing {
    let mut buffer = with_id(id::MAP_STR_SERVER_HANDSHAKE);
    buffer.write_var_i32(hash.len() as i32);
    buffer.write_bytes(hash);
    Outgoing::reliable_ordered(buffer)
}

/// `MsgMapStrStrings`: zigzag-varint length + compressed string package; `ReliableUnordered`, as in the reference.
pub fn map_str_strings(package: &[u8]) -> Outgoing {
    let mut buffer = with_id(id::MAP_STR_STRINGS);
    buffer
        .write_var_i32(i32::try_from(package.len()).expect("string package is smaller than 2 GiB"));
    buffer.write_bytes(package);
    Outgoing::reliable_unordered(buffer)
}

/// `MsgTransferInit`: the HTTP transfer channel is unavailable (`transfer.http = false`).
pub fn transfer_init() -> Outgoing {
    let mut buffer = with_id(id::TRANSFER_INIT);
    buffer.write_bool(false);
    Outgoing::reliable_ordered(buffer)
}

/// `MsgSyncTimeBase`: "at tick `tick` the game time was `time`" (units of 100 ns, §12.7).
pub fn sync_time_base(tick: u32, time: i64) -> Outgoing {
    let mut buffer = with_id(id::SYNC_TIME_BASE);
    buffer.write_u32(tick);
    buffer.write_i64(time);
    Outgoing::reliable_ordered(buffer)
}

// ------------------------------------------------------------------ CVar

/// CVar value with its type on the wire (`MsgConVars`, §12.6, §16).
#[derive(Clone, Debug, PartialEq)]
pub enum CVarValue {
    Int(i32),
    Long(i64),
    Bool(bool),
    String(String),
    Float(f32),
    Double(f64),
}

/// A "name - value" pair.
#[derive(Clone, Debug, PartialEq)]
pub struct CVar {
    pub name: String,
    pub value: CVarValue,
}

impl CVar {
    pub fn new(name: &str, value: CVarValue) -> Self {
        Self {
            name: name.to_owned(),
            value,
        }
    }
}

/// Parsing limits at the client (§12.6): name 1–128 bytes, string value up to 1024 bytes.
const CVAR_NAME_MAX: usize = 128;
const CVAR_STRING_MAX: usize = 1024;

/// Client message parsing error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Read(ReadError),
    Invalid(&'static str),
}

impl From<ReadError> for DecodeError {
    fn from(e: ReadError) -> Self {
        Self::Read(e)
    }
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(e) => e.fmt(f),
            Self::Invalid(what) => f.write_str(what),
        }
    }
}

/// `MsgConVars`: `vu32` tick, `i16` count, then for each: name, `u8` type, value.
pub fn con_vars(tick: u32, vars: &[CVar]) -> Outgoing {
    let mut buffer = with_id(id::CON_VARS);
    write_con_vars(&mut buffer, tick, vars);
    Outgoing::reliable_ordered(buffer)
}

/// Body of `MsgConVars` after the ID byte (a Lidgren client in tests writes it the same way).
pub fn write_con_vars(buffer: &mut NetBuffer, tick: u32, vars: &[CVar]) {
    buffer.write_var_u32(tick);
    buffer.write_i16(i16::try_from(vars.len()).expect("fewer than 32,768 CVars"));
    for var in vars {
        buffer.write_string(&var.name);
        match &var.value {
            CVarValue::Int(v) => {
                buffer.write_u8(1);
                buffer.write_i32(*v);
            }
            CVarValue::Long(v) => {
                buffer.write_u8(2);
                buffer.write_i64(*v);
            }
            CVarValue::Bool(v) => {
                buffer.write_u8(3);
                buffer.write_bool(*v);
            }
            CVarValue::String(v) => {
                buffer.write_u8(4);
                buffer.write_string(v);
            }
            CVarValue::Float(v) => {
                buffer.write_u8(5);
                buffer.write_f32(*v);
            }
            CVarValue::Double(v) => {
                buffer.write_u8(6);
                buffer.write_f64(*v);
            }
        }
    }
}

/// Parsing of the `MsgConVars` body (after the ID byte) with the client's limits.
pub fn read_con_vars(buffer: &mut NetBuffer) -> Result<(u32, Vec<CVar>), DecodeError> {
    let tick = buffer.read_var_u32()?;
    let count = buffer.read_i16()?;
    let count = usize::try_from(count).map_err(|_| DecodeError::Invalid("negative CVar count"))?;
    // Each entry takes at least 2 bytes of name and type plus 1 bit of value.
    if count.saturating_mul(17) > buffer.remaining_bits() {
        return Err(DecodeError::Invalid(
            "CVar count is larger than the message",
        ));
    }
    let mut vars = Vec::with_capacity(count);
    for _ in 0..count {
        let name = buffer.read_string()?;
        if name.is_empty() || name.len() > CVAR_NAME_MAX {
            return Err(DecodeError::Invalid(
                "CVar name is empty or longer than 128 bytes",
            ));
        }
        let value = match buffer.read_u8()? {
            1 => CVarValue::Int(buffer.read_i32()?),
            2 => CVarValue::Long(buffer.read_i64()?),
            3 => CVarValue::Bool(buffer.read_bool()?),
            4 => {
                let text = buffer.read_string()?;
                if text.len() > CVAR_STRING_MAX {
                    return Err(DecodeError::Invalid(
                        "string CVar is longer than 1024 bytes",
                    ));
                }
                CVarValue::String(text)
            }
            5 => CVarValue::Float(buffer.read_f32()?),
            6 => CVarValue::Double(buffer.read_f64()?),
            _ => return Err(DecodeError::Invalid("unknown CVar type")),
        };
        vars.push(CVar { name, value });
    }
    Ok((tick, vars))
}

// ------------------------------------------------------------------ commands and players

/// Console command declaration in `MsgConCmdReg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandInfo {
    pub name: String,
    pub description: String,
    pub help: String,
}

/// Both client advertisements are derived from the dispatch registry.
pub fn command_info() -> Vec<CommandInfo> {
    COMMANDS
        .iter()
        .map(|command| CommandInfo {
            name: command.name.to_owned(),
            description: command.description.to_owned(),
            help: command.help.to_owned(),
        })
        .collect()
}

/// `MsgConCmdReg`: `u16` count, then for each: name, description, help.
pub fn con_cmd_reg(commands: &[CommandInfo]) -> Outgoing {
    let mut buffer = with_id(id::CON_CMD_REG);
    buffer.write_u16(u16::try_from(commands.len()).expect("fewer than 65,536 commands"));
    for command in commands {
        buffer.write_string(&command.name);
        buffer.write_string(&command.description);
        buffer.write_string(&command.help);
    }
    Outgoing::reliable_ordered(buffer)
}

/// Non-admin command permissions are advertised alongside the command registry (§14.3).
pub fn update_admin_status(commands: &[CommandInfo]) -> Outgoing {
    let mut buffer = with_id(id::UPDATE_ADMIN_STATUS);
    buffer.write_var_i32(i32::try_from(commands.len()).expect("command count"));
    for command in commands {
        buffer.write_string(&command.name);
    }
    buffer.write_bool(false);
    Outgoing::reliable_ordered(buffer)
}

/// Console output is a serialized FormattedMessage in a length-prefixed blob (§14.3).
pub fn con_cmd_ack(text: &str) -> Result<Outgoing, crucible_schema::Error> {
    let schema = Schema::client()?;
    let id = |name: &str| {
        schema.type_id(name).ok_or_else(|| {
            crucible_schema::Error(format!("type {name} is missing from the client schema"))
        })
    };
    let string_id = id("System.String")?;
    let node_id = id("Robust.Shared.Utility.MarkupNode")?;
    let message_id = id("Robust.Shared.Utility.FormattedMessage")?;
    let nodes_id = id(
        "System.Collections.Generic.List`1[[Robust.Shared.Utility.MarkupNode, Robust.Shared, Version=294.0.3.0, Culture=neutral, PublicKeyToken=null]]",
    )?;
    let mapped = |value: &str| {
        WireValue::Tagged(
            string_id,
            Box::new(WireValue::String {
                tag: 1,
                inline: Some(Box::new(WireValue::String {
                    tag: value.encode_utf16().count() as u32,
                    inline: Some(Box::new(WireValue::Bytes(value.as_bytes().to_vec()))),
                })),
            }),
        )
    };
    let node = WireValue::Tagged(
        node_id,
        Box::new(WireValue::Fields(vec![
            WireValue::Null,
            WireValue::Bytes(vec![0]),
            WireValue::Null,
            WireValue::Fields(vec![WireValue::Null, WireValue::Null, mapped(text)]),
        ])),
    );
    let message = WireValue::Tagged(
        message_id,
        Box::new(WireValue::Fields(vec![
            WireValue::Tagged(nodes_id, Box::new(WireValue::Sequence(Some(vec![node])))),
            WireValue::Null,
        ])),
    );
    let body = Codec::new(schema).encode_root(&message)?;
    let mut buffer = with_id(id::CON_CMD_ACK);
    buffer.write_var_i32(i32::try_from(body.len()).expect("formatted output length"));
    buffer.write_bytes(&body);
    Ok(Outgoing::reliable_ordered(buffer))
}

/// Parsing of the `MsgConCmdReg` body (after the ID byte).
pub fn read_con_cmd_reg(buffer: &mut NetBuffer) -> Result<Vec<CommandInfo>, ReadError> {
    let count = buffer.read_u16()?;
    let mut commands = Vec::new();
    for _ in 0..count {
        commands.push(CommandInfo {
            name: buffer.read_string()?,
            description: buffer.read_string()?,
            help: buffer.read_string()?,
        });
    }
    Ok(commands)
}

/// Session status on the wire (Robust `SessionStatus`, §16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WireSessionStatus {
    Zombie = 0,
    Connecting = 1,
    Connected = 2,
    InGame = 3,
    Disconnected = 4,
}

/// `MsgPlayerList` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerListEntry {
    pub user_id: Guid,
    pub name: String,
    pub status: u8,
}

/// `MsgPlayerList`: `i32` count, then for each: `Guid`, name, `u8` status; `ReliableUnordered`.
pub fn player_list(players: &[PlayerListEntry]) -> Outgoing {
    let mut buffer = with_id(id::PLAYER_LIST);
    buffer.write_i32(i32::try_from(players.len()).expect("fewer than 2^31 players"));
    for player in players {
        player.user_id.write(&mut buffer);
        buffer.write_string(&player.name);
        buffer.write_u8(player.status);
    }
    Outgoing::reliable_unordered(buffer)
}

/// Parsing of the `MsgPlayerList` body (after the ID byte).
pub fn read_player_list(buffer: &mut NetBuffer) -> Result<Vec<PlayerListEntry>, ReadError> {
    let count = buffer.read_i32()?.max(0);
    let mut players = Vec::new();
    for _ in 0..count {
        players.push(PlayerListEntry {
            user_id: Guid::read(buffer)?,
            name: buffer.read_string()?,
            status: buffer.read_u8()?,
        });
    }
    Ok(players)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_unique_ids_and_names() {
        let mut ids: Vec<u8> = MESSAGE_TABLE.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 72);
        assert_eq!(message_name(1), None);
        for (id, name) in MESSAGE_TABLE {
            assert_eq!(message_id(name), Some(*id));
        }
        for (constant, name) in [
            (id::STRING_TABLE_ENTRIES, "MsgStringTableEntries"),
            (id::TRANSFER_INIT, "MsgTransferInit"),
            (id::TRANSFER_DATA, "MsgTransferData"),
            (id::TRANSFER_ACK_INIT, "MsgTransferAckInit"),
            (id::MAP_STR_SERVER_HANDSHAKE, "MsgMapStrServerHandshake"),
            (id::MAP_STR_CLIENT_HANDSHAKE, "MsgMapStrClientHandshake"),
            (id::MAP_STR_STRINGS, "MsgMapStrStrings"),
            (id::CON_VARS, "MsgConVars"),
            (id::PLAYER_LIST_REQ, "MsgPlayerListReq"),
            (id::PLAYER_LIST, "MsgPlayerList"),
            (id::SYNC_TIME_BASE, "MsgSyncTimeBase"),
            (id::CON_CMD_REG, "MsgConCmdReg"),
        ] {
            assert_eq!(message_name(constant), Some(name));
        }
    }

    #[test]
    fn con_vars_round_trip_unaligned() {
        let vars = vec![
            CVar::new("net.interp", CVarValue::Bool(true)),
            CVar::new("net.buffer_size", CVarValue::Int(2)),
            CVar::new("a.long", CVarValue::Long(-5)),
            CVar::new("a.text", CVarValue::String("τεστ".into())),
            CVar::new("a.float", CVarValue::Float(0.25)),
            CVar::new("a.double", CVarValue::Double(91.5)),
        ];
        let mut buffer = NetBuffer::new();
        write_con_vars(&mut buffer, 7, &vars);
        assert_eq!(read_con_vars(&mut buffer), Ok((7, vars)));
        assert_eq!(buffer.remaining_bits(), 0);
    }

    #[test]
    fn con_vars_limits() {
        let long_name = "x".repeat(129);
        let mut buffer = NetBuffer::new();
        write_con_vars(&mut buffer, 0, &[CVar::new(&long_name, CVarValue::Int(1))]);
        assert!(read_con_vars(&mut buffer).is_err());
        let mut buffer = NetBuffer::new();
        write_con_vars(
            &mut buffer,
            0,
            &[CVar::new("a", CVarValue::String("y".repeat(1025)))],
        );
        assert!(read_con_vars(&mut buffer).is_err());
        let mut buffer = NetBuffer::new();
        buffer.write_var_u32(0);
        buffer.write_i16(30_000);
        assert!(read_con_vars(&mut buffer).is_err());
        let mut buffer = NetBuffer::new();
        buffer.write_var_u32(0);
        buffer.write_i16(1);
        buffer.write_string("a");
        buffer.write_u8(9);
        buffer.write_u8(0);
        assert!(read_con_vars(&mut buffer).is_err());
    }
}
