
use std::sync::Arc;

use qaqh_protocol::{SessionEvent, SessionEventFrame};

pub use crate::replay_ring::{AttachResult, ReplaySlice};

mod blocks;
mod context;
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

/// 会话事件全局观察者：守护进程用它把会话级事件投影为 `DaemonEvents`。
pub type SessionEventSink = Arc<dyn Fn(&SessionEvent) + Send + Sync>;

/// 可共享的事件观察者槽位（`OwnerDirectory` 与每个 `SessionOwner`/`OwnerPump` 共持同一份）。
pub(crate) type SessionEventSinkSlot = Arc<std::sync::RwLock<Option<SessionEventSink>>>;

pub(crate) fn notify_event_sink(slot: &SessionEventSinkSlot, event: &SessionEvent) {
    let sink = slot
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if let Some(sink) = sink {
        sink(event);
    }
}

pub type V3SessionEventFrame = Arc<SessionEventFrame>;

pub type V3SessionEvent = SessionEvent;
