//! Windows MXC ProcessContainer execution layer (ADR-0080).
//!
//! Public API consumed by `qaqh-tools`:
//! - [`MxcRunRequest`] / [`SandboxEnvironment`] describe one sandboxed request.
//! - [`run_blocking`] runs one command to completion and captures bytes.
//! - [`spawn`] returns an interactive piped [`MxcChild`] session handle.
//! - [`MxcError`] carries structured, redacted `code` / `operation` /
//!   `native_code`.
//!
//! SDK types never escape `mxc::policy`.

mod command_line;
mod elevation;
mod env;
mod error;
mod exec;
pub(crate) mod plan;
mod policy;
pub(crate) mod preflight;
mod request;

pub use env::SandboxEnvironment;
pub use error::{MxcError, MxcErrorCode};
pub use exec::{MxcChild, MxcExit, MxcRunOutcome, MxcRunOutput, run_blocking, spawn};
pub use request::{MxcRunRequest, resolve_backend};
pub(crate) use elevation::{is_interactive_session, is_process_elevated};
