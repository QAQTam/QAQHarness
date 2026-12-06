//! Agent 域词汇：跨代理投递枚举与队友/子会话视图。
//!
//! `ADR-0053` 起层级代理路径词汇及其树语义已随 `ADR-0053` 物理退役：成员身份只由
//! `(team_id, member_id, name)` 扁平三元组与链头 `head_session_id` 决定，
//! 跨代理消息的收发方一律以 [`SessionId`] 寻址。

use crate::ids::SessionId;
use serde::{Deserialize, Serialize};

/// 跨代理消息的发送者身份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentActor {
    /// 用户。
    User,
    /// 某个会话（队友经其当前链头会话发言）。
    SessionId(SessionId),
}

/// 跨代理消息的投递方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentDelivery {
    /// 排队到下一回合边界，不唤醒空闲接收者。
    Queue,
    /// 默认：接收者空闲时开启新回合。
    #[default]
    Trigger,
    /// 打断接收者当前回合。
    Interrupt,
    /// 合并进接收者当前回合的下一个安全点。
    Steer,
    /// `Steer` 的别名口径（历史命名，语义同 [`InterAgentDelivery::Steer`]）。
    Interject,
}

impl InterAgentDelivery {
    /// 该方式在接收者空闲时是否会开启新回合。
    pub const fn triggers_idle_turn(self) -> bool {
        matches!(self, Self::Trigger | Self::Interrupt)
    }

    /// 该方式是否会打断接收者正在进行的回合。
    pub const fn interrupts_turn(self) -> bool {
        matches!(self, Self::Interrupt)
    }
}

/// 子代理终态种类（全仓唯一定义）。
///
/// `SubagentTerminalNotification`（跨代理通知）与
/// [`crate::session::SubagentTerminalView`]（时间线视图）共同引用本枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalKind {
    /// 正常完成。
    Completed,
    /// 失败。
    Failed,
    /// 被取消。
    Cancelled,
    /// 超时。
    ///
    /// `postcard` 位置编码下这是第 4 变体（索引 3）：前三个变体索引不变，
    /// 老读者遇到该索引会解码失败而不是错位解释。
    TimedOut,
}

/// 成员/子会话终态通知（随跨代理消息投递给回执目标成员）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentTerminalNotification {
    /// 子会话 id。
    pub child_session_id: SessionId,
    /// 终态种类。
    pub kind: SubagentTerminalKind,
    /// 面向回执目标的结果摘要。
    pub summary: String,
}

/// 队友派生配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSpawnConfig {
    /// 队内成员名（`ADR-0053` 扁平路由，同队唯一）。
    pub name: String,
    /// 覆盖模型名（`None` 表示继承发起方）。
    pub model: Option<String>,
    /// 允许成员使用的工具白名单。
    pub allow_tools: Vec<String>,
}

/// 队友概况视图（团队面板薄投影）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentView {
    /// 成员当前链头会话 id。
    pub session_id: SessionId,
    /// 队内成员名。
    pub name: String,
    /// 展示用状态文案。
    pub status: String,
}
