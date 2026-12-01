
use std::sync::Arc;

use qaqh_protocol::{SessionEvent, SessionEventFrame};

pub use crate::replay_ring::{AttachResult, ReplaySlice};

mod blocks;
mod directory;
mod events;
mod lifecycle;
mod pump;
mod tool_lifecycle;
mod turns;
mod types;

pub use directory::{OwnerDirectory, SessionRunState};
pub use lifecycle::SessionOwner;
pub use tool_lifecycle::{ToolLifecycle, ToolRun, read_exec_output_log_range};
pub use types::{ExecSessionSettlement, ExecSessionUpsert, MetadataPatchError, ToolSettlement};

pub(crate) use pump::run_pump_loop;

pub(crate) const EVENT_CHANNEL_CAPACITY: usize = 256;

pub type V3SessionEventFrame = Arc<SessionEventFrame>;

pub type V3SessionEvent = SessionEvent;
