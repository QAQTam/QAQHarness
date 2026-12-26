//! 协议出口：**唯一**允许出现协议类型路径的模块。
//!
//! 本仓不再镜像任何线缆形状（历史上手抄 `snapshot.rs`/`session_meta.rs` 各漏了
//! 六到九个字段，且漏了不会报错——手抄的失败模式是静默的）。这里只做两件事：
//!
//! 1. 把 RingingV3 契约**整 crate**转出：`qaqh-protocol` 本身就是单一强类型源
//!    （`ADR-0042`），本仓再精选一份清单只会制造「清单漏项 → 下游自己 import」
//!    的第二条路径。接缝在 crate 边界，不在手工清单；
//! 2. 把配置契约（`ConfigDto`/`ConfigPatch`/`ExecPatch`）从 `qaqh-config` 的
//!    DTO 面转出，与 `ConfigRequest`/`ConfigResponse` 的原始 JSON 文本
//!    （`JsonText`）两侧对齐。
//!
//! 纪律：**别指望 `dead_code` 指出残留**——私有模块里的 `pub` re-export 能让死
//! 镜像零警告地活着。改动依赖时逐项 grep 真实调用点。

// ── RingingV3 契约（`qaqh-protocol`，唯一强类型源）──────────────────────
pub use qaqh_protocol::*;

// ── 配置契约（`qaqh-config` 的 DTO 面，无 runtime 依赖）────────────────
// `profile::dto` 是 `qaqh-config` 里唯一不被 `runtime` feature 门控的 DTO 模块：
// `default-features = false` 仍能拿到读模型（`ConfigDto`）与写模型
// （`ConfigPatch`/`ExecPatch`），而 tokio/reqwest/磁盘加载一概不进来。
pub use qaqh_config_schema::profile::{ConfigDto, ConfigPatch, ExecPatch};

#[cfg(test)]
mod tests {
    use super::*;

    /// **消费侧契约闸**：本仓真正读的字段必须真的存在于权威类型上。
    ///
    /// 与上面那条纪律同款用意：断言贴着「本仓实际读的字段」写，若有人把依赖换
    /// 成缩小版、或本仓又接回手抄件，这里立刻红。它**不**复制上游测试——上游测
    /// 的是上游的意图，这里测的是本仓的用量。
    #[test]
    fn session_snapshot_exposes_fields_tui_renders() {
        let snapshot = SessionSnapshot {
            session_id: SessionId::new("s1").expect("session id"),
            title: Some("Bun 引导 daemon".into()),
            workspace_id: None,
            cwd: Some("/home/x/Projects/qaqh".into()),
            archived: false,
            settings_revision: 7,
            model_selection: None,
            activity: ActivityState::Running,
            timeline_epoch: 3,
            seq: 42,
            turns: Vec::new(),
            tail_blocks: Vec::new(),
            tool_calls: Vec::new(),
            pending_interactions: Vec::new(),
            exec_sessions: Vec::new(),
            subagents: Vec::new(),
            goal: None,
            pinned_compaction: None,
            tool_mode: ToolMode::Standard,
            custom_tools: Vec::new(),
            handoff_from: None,
            created_at_ms: 1_757_800_000_000,
            surfaces: Vec::new(),
            backend: MemberBackend::NativeSession,
            acp_options: None,
        };
        // 侧栏/首页/会话头真正读的每个字段。
        assert_eq!(snapshot.session_id.as_str(), "s1");
        assert_eq!(snapshot.title.as_deref(), Some("Bun 引导 daemon"));
        assert_eq!(snapshot.settings_revision, 7);
        assert_eq!(snapshot.timeline_epoch, 3);
        assert_eq!(snapshot.seq, 42);
        assert_eq!(snapshot.activity, ActivityState::Running);
        assert_eq!(snapshot.created_at_ms, 1_757_800_000_000);
    }

    /// **事件词表闸**：`SessionEvent` 的投递分级由事件语义决定，调用方不得自选
    /// ——本仓的帧去重与「Reliable 必达」假设都建立在它上面。
    #[test]
    fn streaming_deltas_are_replaceable_and_terminal_states_are_reliable() {
        let delta = SessionEvent::AnswerDelta {
            session_id: SessionId::new("s1").expect("session id"),
            block_id: BlockId::new("b1").expect("block id"),
            text: "hi".into(),
        };
        assert_eq!(
            delta.delivery(),
            DeliveryClass::Replaceable,
            "答案增量允许后端合帧"
        );
        let finished = SessionEvent::TurnFinished {
            session_id: SessionId::new("s1").expect("session id"),
            turn_id: TurnId::new("t1").expect("turn id"),
            terminal: TurnTerminal::Completed,
            usage: UsageInfo::default(),
        };
        assert_eq!(
            finished.delivery(),
            DeliveryClass::Reliable,
            "终态绝不允许被合帧丢掉"
        );
    }
}