
#![cfg_attr(not(test), deny(unsafe_code))]
pub mod apply_patch;
pub mod apply_patch_engine;
pub mod arg_estimate;
pub mod copy_range;
pub mod edit;
#[cfg(feature = "explore")]
pub mod explore;
pub mod file_glob;
pub mod file_mutate;
pub mod file_query;
pub mod file_shared;
pub mod file_state;
pub mod grep_tool;
pub mod journal;
pub(crate) mod match_diag;
pub mod read_image;
pub(crate) mod sandbox_fs;
pub mod support;
pub mod v2;
pub(crate) mod walk_limit;

pub use qaqh_tool_core::ToolRisk;

pub use qaqh_tool_core::tool_api;
pub use qaqh_tool_core::ToolOutputPayload;
pub use qaqh_tool_core::tool_payload::ToolStatus;

pub use file_shared::{
    LineIndex, READ_MAX_BYTES, READ_MAX_LINE_CHARS, READ_MAX_LINES, content_hash,
    is_binary_read_error, normalize_newlines,
};

pub use file_state::{FileRuntime, ledger_key};

pub use crate::permission::permission;

pub use qaqh_config::platform::now_utc8;
pub use support::{json_err, json_err_string, json_ok};
