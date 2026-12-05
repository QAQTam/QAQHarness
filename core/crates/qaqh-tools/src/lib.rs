#![cfg_attr(not(test), deny(unsafe_code))]

pub mod arg;
pub mod code_delta;
pub mod file;
pub mod permission;
#[cfg(feature = "local-exec")]
pub mod process;
#[cfg(feature = "ptc")]
pub mod ptc;
#[cfg(feature = "local-exec")]
pub mod pty;
pub mod workspace;

pub use arg::{parse_arg, parse_arg_or, parse_opt};
pub use code_delta::CodeDeltaRecord;