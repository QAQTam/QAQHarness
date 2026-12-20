//! P1-5：执行会话的归属与“沙箱外”标记查询。
//!
//! 拆分自 `manager.rs` 只为让超过 1,000 行的生产文件保持净行数不增（B11 / gate-10）。

use super::ExecSessionManager;
use qaqh_tool_core::ExecSessionId;

impl ExecSessionManager {
    /// P1-5：目标会话是否在沙箱外运行（发起时提权或沙箱未启用）。
    /// 仅同一 owner 的会话可被观察；不存在/归属不符返回 None。
    pub fn session_unconfined(&self, owner_session_id: &str, id: &ExecSessionId) -> Option<bool> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .get(id.as_str())
            .filter(|session| session.owner_session_id == owner_session_id)
            .map(|session| session.unconfined)
    }

    pub fn owner_session_id(&self, id: &ExecSessionId) -> Option<String> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .get(id.as_str())
            .map(|session| session.owner_session_id.clone())
    }
}
