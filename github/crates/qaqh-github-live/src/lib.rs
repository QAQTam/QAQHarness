#![forbid(unsafe_code)]

pub mod actions;
pub mod alive;
pub mod error;
pub mod http;
pub mod page_data;
pub mod tail;

pub use actions::{
    JobHandle, channel_tokens_from_html, decode_channel_token, get_backscroll, list_jobs,
    list_steps, list_workflow_runs, parse_job_groups_attempt, resolve_job_handle, step_log_text,
};
pub use alive::{AliveClient, AliveFrame, AliveOptions, parse_alive_records, refresh_socket_url};
pub use error::LiveError;
pub use http::{DEFAULT_WEB_BASE_URL, GetOptions, GetResult, WebHttpClient};
pub use page_data::{
    DiffstatSummary, StatusChecksSnapshot, pull_diffstat, pull_merge_box, pull_status_checks,
    pull_tab_counts,
};
pub use tail::{HybridJobTailer, TailConfig};
