//! Ringing 观测面 wire DTO（v4.10 P5-4 自公共契约 crate `state` 域原样迁入）。
//!
//! 这些形状是 daemon `/activity` 观测端点与服务面方法的**活线缆契约**：
//! serde 命名与 TS 导出逐字节冻结，任何字段变更都属线缆实变并须同步
//! `../qaqh-gpui` 客户端（v4.11 联调清单）。会话状态四变体与
//! `qaqh_core_vocab::ActivityState` 同构；vocab 版面向 postcard 强类型面，
//! 本模块面向 JSON 观测面（snake_case 命名），两版并存是词表世代而非漂移。

use qaqh_types::execution_contract::{ContentHash, ExecSessionId, SessionContentRef};
use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

/// 回合活动状态:由活动回合的 phase 直接派生的统一词表(spec §4.4)。
/// 失败/中断记录在回合 outcome,不能用活动状态替代历史结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum SessionActivityState {
    Idle,
    Running,
    WaitingUser,
    Cancelling,
}

/// Typed `session.activity` and `/activity` result entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct SessionActivity {
    #[serde(rename = "session_id")]
    pub session_id: String,
    pub state: SessionActivityState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub seq: u64,
    pub updated_at: u64,
}

/// 线上内容值:内联正文、引用或不可用标记（exec 读模型 `output` 列的形状）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ContentValue {
    Inline { text: String },
    Ref { content_ref: SessionContentRef },
    Unavailable(ContentUnavailable),
}

/// 内容不可用标记（GC 后引用悬空的事实记录;当前生产端零构造，保留变体
/// 以维持线缆枚举形状）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ContentUnavailable {
    pub content_ref: SessionContentRef,
    pub reason: ContentUnavailableReason,
    pub observed_at_logical_ms: i64,
    pub source_fact_seq: Option<u64>,
    pub gc_event_seq: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ContentUnavailableReason {
    GarbageCollected,
    Missing,
    HashMismatch,
    Offloaded,
}

/// 执行会话生命周期状态（观测面词表;进程内权威状态机在
/// `qaqh_core_vocab::ExecSessionState`,两版并存是词表世代而非漂移）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecSessionState {
    Running,
    /// 已请求停止;实际退出与有界输出收尾完成后才进入 finished。
    Stopping {
        reason: ExecStopReason,
    },
    Finished {
        outcome: ExecSessionOutcome,
    },
}

impl ExecSessionState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, ExecSessionState::Finished { .. })
    }
}

/// 发起停止的原因;发起者与停止原因分开记录。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ExecStopReason {
    Interrupt,
    Terminate,
    TurnCancel,
    Timeout,
    Shutdown,
}

/// 执行会话终态结果。正常退出码非零用 exited{exit_code != 0} 记录事实;
/// 不为取消/超时伪造退出码,已知的 OS 退出码可作为附加事实保存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecSessionOutcome {
    Exited {
        exit_code: i32,
    },
    Cancelled {
        reason: ExecCancelReason,
        exit_code: Option<i32>,
    },
    TimedOut {
        exit_code: Option<i32>,
    },
    Interrupted {
        reason: ExecInterruptReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ExecCancelReason {
    Interrupt,
    Terminate,
    TurnCancel,
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ExecInterruptReason {
    DaemonRestart,
    LostExecution,
    UpgradeStateUnknown,
}

/// 执行会话读模型（`exec_session.list` 观测面形状;原契约同名类型原样迁入,
/// 透明 String 身份列的 JSON 逐字节不变）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ExecSessionView {
    pub id: ExecSessionId,
    pub owner_session_id: String,
    pub origin_turn_id: String,
    pub origin_call_id: String,
    pub state: ExecSessionState,
    pub tty: bool,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    /// 捕获流下一个 offset;客户端按 offset 去重输出块。
    pub next_offset: u64,
    /// UTF-8 边界上的连续尾窗(≤16 KiB)。
    pub output_preview: String,
    /// 尾窗起始 offset。
    pub preview_start_offset: u64,
    /// 捕获是否完整(EOF 已收尾);与进程 outcome 独立。
    pub output_complete: bool,
    pub capture_omitted_bytes: u64,
    pub stream_dropped_bytes: u64,
    /// 终态权威输出(ContentValue 引用);非终态为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<ContentValue>,
}

/// `"sha256:<64hex>"` 规范内容 id（原契约 `fact::ContentHash` 等价直替）。
pub(crate) fn canonical_hash(raw: &str) -> Result<ContentHash, String> {
    let raw = raw.trim();
    let hex = raw.strip_prefix("sha256:").unwrap_or(raw);
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!(
            "content ref {raw:?} must be a 64-hex sha256 content id"
        ));
    }
    Ok(ContentHash::new(format!("sha256:{}", hex.to_ascii_lowercase())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 迁入时线缆形状冻结钉：字段命名与 snake_case 变体不得漂移。
    #[test]
    fn activity_wire_shape_is_frozen() {
        let activity = SessionActivity {
            session_id: "s1".into(),
            state: SessionActivityState::WaitingUser,
            turn_id: None,
            seq: 7,
            updated_at: 42,
        };
        let value = serde_json::to_value(&activity).expect("serialize activity");
        assert_eq!(value["session_id"], "s1");
        assert_eq!(value["state"], "waiting_user");
        assert_eq!(value["seq"], 7);
        assert!(value.get("turn_id").is_none());
    }

    #[test]
    fn exec_view_wire_shape_is_frozen() {
        let view = ExecSessionView {
            id: ExecSessionId::new("execs_01"),
            owner_session_id: "s1".into(),
            origin_turn_id: String::new(),
            origin_call_id: String::new(),
            state: ExecSessionState::Finished {
                outcome: ExecSessionOutcome::Cancelled {
                    reason: ExecCancelReason::TurnCancel,
                    exit_code: None,
                },
            },
            tty: false,
            command: "cargo test".into(),
            cwd: None,
            started_at_ms: 1,
            finished_at_ms: Some(2),
            next_offset: 0,
            output_preview: String::new(),
            preview_start_offset: 0,
            output_complete: true,
            capture_omitted_bytes: 0,
            stream_dropped_bytes: 0,
            output: Some(ContentValue::Inline { text: "done".into() }),
        };
        let value = serde_json::to_value(&view).expect("serialize exec view");
        assert_eq!(value["id"], "execs_01");
        assert_eq!(value["state"]["kind"], "finished");
        assert_eq!(value["state"]["outcome"]["kind"], "cancelled");
        assert_eq!(value["state"]["outcome"]["reason"], "turn_cancel");
        assert_eq!(value["output"]["kind"], "inline");
    }
}
