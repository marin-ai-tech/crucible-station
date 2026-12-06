//! Robust protocol adapter on top of the core: connecting an SS14 client, then
//! game state and the lobby.
//!
//! The Robust layer is written clean-room: see `docs/architecture/clean-room.md`. The sources
//! of this crate are behavior descriptions of the protocol (robust-protocol §3, §4, §12, §16),
//! the encoding notes (`ENCODING.md`) and traffic captures used as the reference in tests; there is no RobustToolbox or
//! SS14 code here.
//!
//! | What | Where |
//! |---|---|
//! | Adapter: network thread, connection state machine, core sessions | [`RobustServer`], [`Phase`] |
//! | Settings: address, authentication mode, limits, timeouts, CVars | [`RobustConfig`], [`AuthMode`] |
//! | Message table and layouts of connection messages | [`messages`] |
//! | Valid guest name, suffixes `_2`, `_3`... | [`login`] |
//! | Guest UserId, `Guid` in the .NET layout | [`guid`] |
//! | Serializer string package, BLAKE2b-256 | [`strings`] |
//! | Values shaped like client types, by schema | [`client_value`] |
//! | Core frame → `GameState`, `MsgState`, `MsgStateLeavePvs` | [`game_state`] |
//! | Grid chunks, chunk fixtures, `CachedBounds` | [`grid`] |
//! | Core `Physics`/`InputMover` states for prediction | [`core_states`] |
//! | Lobby events, preferences, OOC chat, command parsing | [`lobby`] |
//!
//! The stream of states and the lobby is [`RobustServer::pump_round`] (with the core's round flow) or
//! [`RobustServer::pump`] (without the lobby).
//!
//! The server is assembled in `backend/apps/server` (`crucible-server`): the game loop calls
//! [`RobustServer::pump`] between iterations.

mod bound_ui;
mod character_preferences;
pub mod client_value;
mod combat;
mod comms;
pub mod config;
pub mod core_states;
mod crafting;
mod damage;
mod do_after;
mod door;
mod environment;
mod examine;
mod fixtures;
pub mod game_state;
pub mod grid;
pub mod guid;
mod hands;
mod light;
pub mod lobby;
pub mod login;
pub mod messages;
mod projection;
mod puddle;
mod roles;
mod round_admissions;
mod rounds;
mod server;
mod ssd;
mod status;
mod storage;
mod stream;
pub mod strings;
mod substances;
mod vitals;

pub use config::{AuthMode, ConfigError, RobustConfig};
pub use game_state::{SessionEntry, StateTranslator};
pub use guid::{Guid, guest_user_id};
pub use round_admissions::RoundAdmissions;
pub use server::{
    CommandInbox, ConnectionView, PendingCommand, Phase, RobustServer, StartError, reason,
};
pub use stream::{
    AgentLobbyNotice, AgentOoc, AgentOocQueue, CHAT_RATE_COUNT, LlmHiddenRolesSource,
    MAX_CHAT_LENGTH,
};
