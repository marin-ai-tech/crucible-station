//! Lobby and chat in the client's form: lobby events (`Ticker*Event`), preferences
//! (`MsgPreferencesAndSettings`), out-of-game chat (`MsgChatMessage`) and console command parsing
//! (robust-protocol §14.3, §15, §16).
//!
//! The module only builds messages; when and to whom to send them is decided by [`RobustServer`](crate::RobustServer)
//! from the state of sessions and the core's round flow.

use std::time::Duration;

use crucible_ecs::{NetEntity, Tick};
use crucible_players::PlayerProfile;
use crucible_robust_net::{NetBuffer, NetDeliveryMethod};
use crucible_schema::{Codec, Schema, WireValue};

use crate::character_preferences::{
    CHARACTER_PROFILE, MAX_CHARACTER_SLOTS, character_roles, character_slots, saved_wire,
    selected_slot,
};
use crate::client_value::{BuildError, ClientValue, ValueBuilder};
use crate::game_state::msg_entity_event;
use crate::messages::Outgoing;

/// Lobby and chat message IDs (the [`crate::messages::MESSAGE_TABLE`] table).
pub mod id {
    pub const PREFERENCES_AND_SETTINGS: u8 = 31;
    pub const SELECT_CHARACTER: u8 = 32;
    pub const UPDATE_CHARACTER: u8 = 33;
    pub const CON_CMD: u8 = 44;
    pub const CON_CMD_ACK: u8 = 45;
    pub const CHAT_MESSAGE: u8 = 62;
    pub const UPDATE_ADMIN_STATUS: u8 = 64;
}

/// Time on the wire: units of 100 ns of the server's game time (§12.7).
pub type WireTime = i64;

/// Game time of tick `tick` with the base "tick 1 is time 0" (`MsgSyncTimeBase(1, 0)`, §12.7):
/// `(tick − 1) × ⌊10⁷ / rate⌋`.
pub fn game_time(tick: Tick, tick_rate: u32) -> WireTime {
    let period = 10_000_000 / i64::from(tick_rate.max(1));
    (i64::from(tick.0) - 1).max(0) * period
}

/// Duration in units of 100 ns.
pub fn wire_duration(d: Duration) -> WireTime {
    i64::try_from(d.as_nanos() / 100).unwrap_or(i64::MAX)
}

/// Builder of lobby and chat messages from the client schema.
#[derive(Clone, Copy)]
pub struct LobbyMessages {
    schema: &'static Schema,
}

const CONNECTION_STATUS: &str = "Content.Shared.GameTicking.TickerConnectionStatusEvent";
const JOIN_LOBBY: &str = "Content.Shared.GameTicking.TickerJoinLobbyEvent";
const LOBBY_STATUS: &str = "Content.Shared.GameTicking.TickerLobbyStatusEvent";
const LOBBY_INFO: &str = "Content.Shared.GameTicking.TickerLobbyInfoEvent";
const LOBBY_COUNTDOWN: &str = "Content.Shared.GameTicking.TickerLobbyCountdownEvent";
const LATE_JOIN_STATUS: &str = "Content.Shared.GameTicking.TickerLateJoinStatusEvent";
const STATIONS_UPDATED: &str = "Content.Shared.Station.StationsUpdatedEvent";
const JOBS_AVAILABLE: &str = "Content.Shared.GameTicking.TickerJobsAvailableEvent";
const JOIN_GAME: &str = "Content.Shared.GameTicking.TickerJoinGameEvent";
const PLAYER_PREFERENCES: &str = "Content.Shared.Preferences.PlayerPreferences";
const GAME_SETTINGS: &str = "Content.Shared.Preferences.GameSettings";
const CHAT_MESSAGE: &str = "Content.Shared.Chat.ChatMessage";

/// Lobby state for `TickerLobbyStatusEvent` (§15.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyStatus {
    pub round_started: bool,
    pub you_are_ready: bool,
    /// Game time of the round start (the lobby countdown).
    pub start_time: WireTime,
    /// Game time of the start of the round in progress (0 before the round).
    pub round_start_time: WireTime,
    pub paused: bool,
}

/// Station for the late-join window: entity, name, roles with slots (`None` means unlimited).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StationJobs {
    pub station: NetEntity,
    pub name: String,
    pub jobs: Vec<(String, Option<i32>)>,
}

/// Chat channel `OOC` (the `ChatChannel` bit flags, §15.3).
pub const CHANNEL_OOC: u64 = 64;
/// Chat channel `Server`.
pub const CHANNEL_SERVER: u64 = 4;

impl LobbyMessages {
    pub fn new(schema: &'static Schema) -> Self {
        Self { schema }
    }

    pub(crate) fn event(
        &self,
        tick: Tick,
        type_name: &str,
        value: ClientValue,
    ) -> Result<Outgoing, BuildError> {
        let builder = ValueBuilder::new(self.schema);
        let wire = builder.object(type_name, &ClientValue::typed(type_name, value))?;
        msg_entity_event(tick, &wire, self.schema)
    }

    /// `TickerConnectionStatusEvent`: round start time (0 before the round).
    pub fn connection_status(
        &self,
        tick: Tick,
        round_start: WireTime,
    ) -> Result<Outgoing, BuildError> {
        self.event(
            tick,
            CONNECTION_STATUS,
            ClientValue::Struct(vec![("RoundStartTimeSpan", ClientValue::Int(round_start))]),
        )
    }

    /// `TickerJoinLobbyEvent`: the client switches to the lobby screen.
    pub fn join_lobby(&self, tick: Tick) -> Result<Outgoing, BuildError> {
        self.event(tick, JOIN_LOBBY, ClientValue::Null)
    }

    /// `TickerJoinGameEvent`: the client switches to the game screen.
    pub fn join_game(&self, tick: Tick) -> Result<Outgoing, BuildError> {
        self.event(tick, JOIN_GAME, ClientValue::Null)
    }

    /// `TickerLobbyStatusEvent`. The lobby background is not set (null means no picture).
    pub fn lobby_status(&self, tick: Tick, status: &LobbyStatus) -> Result<Outgoing, BuildError> {
        self.event(
            tick,
            LOBBY_STATUS,
            ClientValue::Struct(vec![
                ("IsRoundStarted", ClientValue::Bool(status.round_started)),
                ("LobbyBackground", ClientValue::Null),
                ("Paused", ClientValue::Bool(status.paused)),
                (
                    "RoundStartTimeSpan",
                    ClientValue::Int(status.round_start_time),
                ),
                ("StartTime", ClientValue::Int(status.start_time)),
                ("YouAreReady", ClientValue::Bool(status.you_are_ready)),
            ]),
        )
    }

    /// `TickerLobbyInfoEvent`: markup of the round text.
    pub fn lobby_info(&self, tick: Tick, text: &str) -> Result<Outgoing, BuildError> {
        self.event(
            tick,
            LOBBY_INFO,
            ClientValue::Struct(vec![("TextBlob", ClientValue::Str(text.to_owned()))]),
        )
    }

    /// `TickerLobbyCountdownEvent`: countdown pause and start delay.
    pub fn lobby_countdown(
        &self,
        tick: Tick,
        start_time: WireTime,
        paused: bool,
    ) -> Result<Outgoing, BuildError> {
        self.event(
            tick,
            LOBBY_COUNTDOWN,
            ClientValue::Struct(vec![
                ("Paused", ClientValue::Bool(paused)),
                ("StartTime", ClientValue::Int(start_time)),
            ]),
        )
    }

    /// `TickerLateJoinStatusEvent`.
    pub fn late_join_status(&self, tick: Tick, disallowed: bool) -> Result<Outgoing, BuildError> {
        self.event(
            tick,
            LATE_JOIN_STATUS,
            ClientValue::Struct(vec![("Disallowed", ClientValue::Bool(disallowed))]),
        )
    }

    pub fn stations_updated(
        &self,
        tick: Tick,
        stations: &[StationJobs],
    ) -> Result<Outgoing, BuildError> {
        let entries = stations
            .iter()
            .map(|station| {
                ClientValue::Struct(vec![
                    ("Item1", ClientValue::Str(station.name.clone())),
                    ("Item2", ClientValue::Int(i64::from(station.station.raw()))),
                ])
            })
            .collect();
        self.event(
            tick,
            STATIONS_UPDATED,
            ClientValue::Struct(vec![("Stations", ClientValue::List(entries))]),
        )
    }

    /// `TickerJobsAvailableEvent`: stations and roles (empty dictionaries before the round).
    pub fn jobs_available(
        &self,
        tick: Tick,
        stations: &[StationJobs],
    ) -> Result<Outgoing, BuildError> {
        let net = |n: NetEntity| ClientValue::Int(i64::from(n.raw()));
        self.event(
            tick,
            JOBS_AVAILABLE,
            ClientValue::Struct(vec![
                (
                    "JobWeightsByStation",
                    ClientValue::Map(
                        stations
                            .iter()
                            .map(|s| (net(s.station), ClientValue::Null))
                            .collect(),
                    ),
                ),
                (
                    "JobsAvailableByStation",
                    ClientValue::Map(
                        stations
                            .iter()
                            .map(|s| {
                                (
                                    net(s.station),
                                    ClientValue::Map(
                                        s.jobs
                                            .iter()
                                            .map(|(job, slots)| {
                                                (
                                                    ClientValue::Str(job.clone()),
                                                    slots.map_or(ClientValue::Null, |n| {
                                                        ClientValue::Int(n.into())
                                                    }),
                                                )
                                            })
                                            .collect(),
                                    ),
                                )
                            })
                            .collect(),
                    ),
                ),
                (
                    "StationNames",
                    ClientValue::Map(
                        stations
                            .iter()
                            .map(|s| (net(s.station), ClientValue::Str(s.name.clone())))
                            .collect(),
                    ),
                ),
            ]),
        )
    }

    /// `MsgPreferencesAndSettings` from the core profile (§15.2). A new player gets one default character
    /// in slot 0 with the name `name`.
    pub fn preferences(&self, profile: &PlayerProfile, name: &str) -> Result<Outgoing, BuildError> {
        let builder = ValueBuilder::new(self.schema);
        let mut characters: Vec<_> = character_slots(profile)
            .into_iter()
            .map(|(slot, character)| {
                let value = saved_wire(self.schema, character)
                    .map(ClientValue::DecodedObject)
                    .unwrap_or_else(|| fallback_character(profile, Some(character), name));
                (ClientValue::Int(slot as i64), value)
            })
            .collect();
        if characters.is_empty() {
            characters.push((ClientValue::Int(0), fallback_character(profile, None, name)));
        }
        let prefs = ClientValue::Struct(vec![
            ("AdminOOCColor", ClientValue::color(0.0, 0.0, 0.0, 0.0)),
            ("ConstructionFavorites", ClientValue::List(Vec::new())),
            (
                "SelectedCharacterIndex",
                ClientValue::Int(selected_slot(profile) as i64),
            ),
            ("_characters", ClientValue::Map(characters)),
        ]);
        let settings = ClientValue::Struct(vec![(
            "_maxCharacterSlots",
            ClientValue::Int(MAX_CHARACTER_SLOTS as i64),
        )]);
        let codec = Codec::new(self.schema);
        let prefs = codec
            .encode_direct(
                PLAYER_PREFERENCES,
                &builder.body(PLAYER_PREFERENCES, &prefs)?,
            )
            .map_err(|e| BuildError(format!("PlayerPreferences: {e}")))?;
        let settings = codec
            .encode_direct(GAME_SETTINGS, &builder.body(GAME_SETTINGS, &settings)?)
            .map_err(|e| BuildError(format!("GameSettings: {e}")))?;
        let mut buffer = NetBuffer::new();
        buffer.write_u8(id::PREFERENCES_AND_SETTINGS);
        buffer.write_var_i32(prefs.len() as i32);
        buffer.write_bytes(&prefs);
        buffer.write_var_i32(settings.len() as i32);
        buffer.write_bytes(&settings);
        Ok(Outgoing {
            data: buffer,
            method: NetDeliveryMethod::ReliableUnordered,
            channel: 0,
        })
    }

    /// `MsgChatMessage` (§15.3): a direct `ChatMessage` in the blob, `ReliableUnordered`.
    pub fn chat(&self, message: &ChatLine) -> Result<Outgoing, BuildError> {
        self.chat_from(message, None, None)
    }

    pub(crate) fn chat_from(
        &self,
        message: &ChatLine,
        sender: Option<NetEntity>,
        color: Option<[f32; 4]>,
    ) -> Result<Outgoing, BuildError> {
        let builder = ValueBuilder::new(self.schema);
        let value = ClientValue::Struct(vec![
            ("Channel", ClientValue::UInt(message.channel)),
            ("Message", ClientValue::Str(message.message.clone())),
            ("WrappedMessage", ClientValue::Str(message.wrapped.clone())),
            (
                "MessageColorOverride",
                color.map_or(ClientValue::Null, |[r, g, b, a]| {
                    ClientValue::Struct(vec![
                        ("R", ClientValue::F32(r)),
                        ("G", ClientValue::F32(g)),
                        ("B", ClientValue::F32(b)),
                        ("A", ClientValue::F32(a)),
                    ])
                }),
            ),
            (
                "SenderEntity",
                ClientValue::Int(sender.map_or(0, |net| i64::from(net.raw()))),
            ),
            (
                "SenderKey",
                message
                    .sender_key
                    .map_or(ClientValue::Null, |k| ClientValue::Int(k.into())),
            ),
            ("HideChat", ClientValue::Bool(false)),
        ]);
        let body = Codec::new(self.schema)
            .encode_direct(CHAT_MESSAGE, &builder.body(CHAT_MESSAGE, &value)?)
            .map_err(|e| BuildError(format!("ChatMessage: {e}")))?;
        let mut buffer = NetBuffer::new();
        buffer.write_u8(id::CHAT_MESSAGE);
        buffer.write_var_i32(body.len() as i32);
        buffer.write_bytes(&body);
        Ok(Outgoing {
            data: buffer,
            method: NetDeliveryMethod::ReliableUnordered,
            channel: 0,
        })
    }
}

/// Default character: species and voice are existing client prototypes (as in the reference, the
/// `cold` capture, §15.2), no markup, the role is from the profile preferences or `Passenger`.
fn fallback_character(
    profile: &PlayerProfile,
    character: Option<&crucible_players::CharacterProfile>,
    name: &str,
) -> ClientValue {
    let (name, data) = character.map_or((name, &serde_json::Value::Null), |character| {
        (character.name.as_str(), &character.data)
    });
    let text = |key: &str, default: &str| {
        data.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or(default)
            .to_owned()
    };
    let mut jobs: Vec<(ClientValue, ClientValue)> = character_roles(profile, character)
        .into_iter()
        .map(|(job, p)| {
            let code = match p {
                crucible_players::RolePriority::Never => 0,
                crucible_players::RolePriority::Low => 1,
                crucible_players::RolePriority::Medium => 2,
                crucible_players::RolePriority::High => 3,
            };
            (ClientValue::Str(job), ClientValue::Int(code))
        })
        .collect();
    if jobs.is_empty() {
        jobs.push((ClientValue::Str("Passenger".into()), ClientValue::Int(3)));
    }
    let typed = ClientValue::typed;
    typed(
        CHARACTER_PROFILE,
        ClientValue::Struct(vec![
            (
                "Age",
                ClientValue::Int(
                    data.get("age")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(24),
                ),
            ),
            (
                "Appearance",
                ClientValue::Struct(vec![
                    ("EyeColor", ClientValue::color(0.2, 0.4, 0.6, 1.0)),
                    ("Markings", ClientValue::Map(Vec::new())),
                    ("SkinColor", ClientValue::color(0.75, 0.59, 0.5, 1.0)),
                ]),
            ),
            ("FlavorText", ClientValue::Str(String::new())),
            ("Gender", ClientValue::UInt(3)),
            (
                "Name",
                ClientValue::Str(if name.is_empty() {
                    "Crew".into()
                } else {
                    name.to_owned()
                }),
            ),
            ("PreferenceUnavailable", ClientValue::Int(1)),
            ("Sex", ClientValue::UInt(0)),
            ("SpawnPriority", ClientValue::Int(0)),
            ("Species", ClientValue::Str(text("species", "Reptilian"))),
            ("Voice", ClientValue::Str(text("voice", "MaleReptilian"))),
            ("_antagPreferences", ClientValue::List(Vec::new())),
            ("_jobPriorities", ClientValue::Map(jobs)),
            ("_loadouts", ClientValue::Map(Vec::new())),
            ("_traitPreferences", ClientValue::List(Vec::new())),
        ]),
    )
}

/// Chat line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatLine {
    pub channel: u64,
    pub message: String,
    pub wrapped: String,
    pub sender_key: Option<i32>,
}

/// Escaping of text in markup (§15.3): `\` → `\\`, `[` → `\[`.
pub fn escape_markup(text: &str) -> String {
    text.replace('\\', "\\\\").replace('[', "\\[")
}

impl ChatLine {
    /// OOC message from player `name` with author key `key`.
    pub fn ooc(name: &str, text: &str, key: i32) -> Self {
        Self {
            channel: CHANNEL_OOC,
            message: text.to_owned(),
            wrapped: format!("OOC: [bold]{name}:[/bold] {}", escape_markup(text)),
            sender_key: Some(key),
        }
    }

    /// Server message (channel `Server`).
    pub fn server(text: &str) -> Self {
        Self {
            channel: CHANNEL_SERVER,
            message: text.to_owned(),
            wrapped: format!("[bold]{}[/bold]", escape_markup(text)),
            sender_key: None,
        }
    }
}

/// Client `MsgConCmd` (a Lidgren client in tests).
pub fn con_cmd(text: &str) -> NetBuffer {
    let mut buffer = NetBuffer::new();
    buffer.write_u8(id::CON_CMD);
    buffer.write_string(text);
    buffer
}

/// Parsing of `MsgChatMessage` (tests): the `ChatMessage` body.
pub fn read_chat(buffer: &mut NetBuffer, schema: &Schema) -> Result<WireValue, String> {
    let length = buffer.read_var_i32().map_err(|e| e.to_string())?;
    let mut body = vec![0u8; usize::try_from(length).map_err(|_| "length".to_owned())?];
    buffer
        .read_bytes_into(&mut body)
        .map_err(|e| e.to_string())?;
    Codec::new(schema)
        .decode_direct(CHAT_MESSAGE, &body)
        .map_err(|e| e.to_string())
}

/// Parsing of `MsgEntity` S→C (tests): (`SourceTick`, event root).
pub fn read_entity_event(
    buffer: &mut NetBuffer,
    schema: &Schema,
) -> Result<(u32, WireValue), String> {
    let kind = buffer.read_u8().map_err(|e| e.to_string())?;
    if kind != 1 {
        return Err(format!("MsgEntity type {kind}"));
    }
    let tick = buffer.read_u32().map_err(|e| e.to_string())?;
    let _sequence = buffer.read_u32().map_err(|e| e.to_string())?;
    let length = buffer.read_var_i32().map_err(|e| e.to_string())?;
    let mut blob = vec![0u8; usize::try_from(length).map_err(|_| "length".to_owned())?];
    buffer
        .read_bytes_into(&mut blob)
        .map_err(|e| e.to_string())?;
    let value = Codec::new(schema)
        .decode_root(&blob)
        .map_err(|e| e.to_string())?;
    Ok((tick, value))
}

/// Full name of an event type by ID.
pub fn type_name(id: u16) -> Option<&'static str> {
    crucible_schema::TYPE_MAP
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, n)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ooc_markup_is_escaped() {
        let line = ChatLine::ooc("Rec1", "a [b] \\c", 1);
        assert_eq!(line.wrapped, "OOC: [bold]Rec1:[/bold] a \\[b] \\\\c");
        assert_eq!(line.channel, 64);
    }

    #[test]
    fn game_time_starts_at_tick_one() {
        assert_eq!(game_time(Tick(1), 30), 0);
        assert_eq!(game_time(Tick(31), 30), 30 * 333_333);
        assert_eq!(wire_duration(Duration::from_secs(600)), 6_000_000_000);
    }
}
