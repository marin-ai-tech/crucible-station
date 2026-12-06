//! UDP message frames and bounded fragment reassembly.
//!
//! The reassembler yields ready messages. The connection tracks packet acknowledgements,
//! retries and delivery order on the reliable ordered channel.

mod connection;
mod frame;
mod reassembly;

pub use connection::{Connection, ConnectionLimits, QueueError, ReceiveError};
pub use frame::{
    DataPacket, DataPacketError, FRAGMENT_BYTES, Fragment, Frame, FrameError, Frames,
    MAX_MESSAGE_BYTES,
};
pub use reassembly::{
    Message, RELIABLE_WINDOW, Reassembler, ReassemblyError, ReassemblyLimits, ReceiveOutcome,
};
