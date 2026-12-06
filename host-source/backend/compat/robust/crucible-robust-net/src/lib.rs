//! Robust transport: Lidgren port (MIT), bit buffer, network thread.
//!
//! The Robust layer is written clean-room: see `docs/architecture/clean-room.md`. The Lidgren gen3
//! protocol was ported from the sources of the Space Wizards fork (MIT, `4a111ba`); the ported files carry an
//! `@provenance` header and the MIT notice, with a summary in `backend/THIRD_PARTY_NOTICES.md`.
//!
//! Layers:
//! - [`NetBuffer`]: bit buffer (bool is 1 bit, alignment, zigzag varint, strings);
//! - [`protocol`], [`fragment`]: message header, types, delivery methods, fragmentation;
//! - [`NetPeer`]: the protocol without I/O: connection without approval, `ReliableOrdered`,
//!   `ReliableUnordered`, `Unreliable` with acknowledgements, resends, ping/pong, timeout, entry protection;
//!   time is passed explicitly, so the protocol is tested with deterministic tests;
//! - [`NetHost`]: UDP on `tokio` in a separate thread and channels to the simulation loop.
//!
//! What is absent (Robust does not use it): connection approval, MTU auto-expansion, sequenced delivery methods
//! (`UnreliableSequenced`, `ReliableSequenced`), NAT, discovery, encryption.

pub mod buffer;
mod channels;
pub mod config;
mod connection;
pub mod fragment;
pub mod host;
mod peer;
pub mod protocol;

pub use buffer::{NetBuffer, ReadError, bytes_to_hold_bits};
pub use channels::{NetSendResult, ReceiveCounters, ResendCounters};
pub use config::{NetPeerConfiguration, ROBUST_APP_IDENTIFIER, ROBUST_DEFAULT_PORT};
pub use connection::{ConnectionId, ConnectionInfo, ConnectionStatistics, NetConnectionStatus};
pub use host::{HostStatistics, NetHost, NetHostConfig};
pub use peer::{IncomingMessage, NetEvent, NetPeer, PeerStatistics, SendError, Transmit};
pub use protocol::{NetDeliveryMethod, NetMessageType};
