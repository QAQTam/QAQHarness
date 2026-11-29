//! Per-Root Actor 的内部会话命令（v4.12 P6-2）。
//!
//! 取代 V2 的命令枚举 + 命令信封。本枚举**只收发往单个会话
//! `RootActor` 的 7 个变体**——非会话命令（配置保存 / provider 目录 /
//! workspace 增删 / todo / plan）本就不该经过会话 actor，V3 桥早已以强类型
//! 服务面直连（`QaqhService::provider_*` / `save_config_patch` / …）。
//!
//! 红线（spec §3）：
//! - 零 `AgentPath` 类型约束：任何 `session_id` 对称可达（ADR-0053）；
//! - 零 serde：进程内类型，不参与任何线缆契约（V2 tag 面随契约 crate 拆除）。

use qaqh_agent_runtime::session_input::SessionTurnInput;
use qaqh_ringing_v3::AskAnswer;

/// 发往单会话 `RootActor` 的命令。
#[derive(Debug, Clone)]
pub enum InternalSessionCommand {
    /// 用户/系统输入（跨代理消息也走这里，语义由 `inter_agent` 承载）。
    SendInput(SessionTurnInput),
    /// 取消活动回合；`None` = 取消当前回合。
    CancelTurn { turn_id: Option<String> },
    /// 撤回一个已完成回合（活动回合冲突/不存在由 loop 原样上抛）。
    Truncate { turn_id: String },
    /// 工具权限应答。`scope` 是**已折叠**的生效作用域
    /// （持久信任 = `Persistent`，其余 `Once`/`Session`）。
    RespondPermission {
        call_id: String,
        approved: bool,
        scope: qaqh_core_vocab::PermissionGrantScope,
    },
    /// `ask_user` 表单应答。
    RespondAsk {
        interaction_id: String,
        answers: Vec<AskAnswer>,
    },
    /// `ask_user` 表单撤回。
    DismissAsk { interaction_id: String },
    /// 会话级配置重载（provider + 工具环境双换血）。
    ReloadConfig,
}
