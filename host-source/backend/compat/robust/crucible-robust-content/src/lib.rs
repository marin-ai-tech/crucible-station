//! SS14 client input and events: KeyFunctionId, MsgEntity, console commands.
//!
//! The Robust layer is written clean-room: see `docs/architecture/clean-room.md`.

mod commands;
mod input;

pub use commands::{
    COMMANDS, Command, CommandCall, CommandExecutor, dispatch_command, parse_command_line,
};
pub use input::{
    DecodeFailure, DecodedEntity, EmergencyConsoleAction, EmergencyConsoleRequest, EntityQuery,
    ExamineRequest, InputError, LatheAction, LatheRequest, MAX_FUTURE_SECONDS, decode_entity,
    key_function, validate_input_references,
};
