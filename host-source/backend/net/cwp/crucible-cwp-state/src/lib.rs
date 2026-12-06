//! Adapter from player frames of neutral replication to CWP snapshots.

pub mod core_schema;
pub mod map_grid;
pub mod station_crew;
pub mod station_device;
pub mod station_hud;
pub mod station_interact;
pub mod station_lobby;
pub mod station_round;
pub mod station_world;

mod history;
mod projection;
mod session;

pub use core_schema::product_schema;
pub use history::SnapshotHistory;
pub use projection::{ProjectionError, SnapshotProjector};
pub use session::{
    ClientMessage, FrameDisposition, QueueUpdateError, RawInput, SessionCodec, SessionError,
    StateSession,
};
