//! 命令信封共用业务值对象（v4.10 P5-4 自已退役的公共契约 crate 原样迁入）。
//!
//! 线缆形状（serde 命名、TS 导出名）逐字节冻结：这些类型是移动端命令 wire
//! 与内核 `ConversationSendMessage` 的共同词表，任何字段/变体变更都是命令面
//! 契约实变（`COMMAND_CONTRACT_REVISION` 记账）。跨代理信封与投递模式是
//! ADR-0014/ADR-0019 的命令层形状；`qaqh-core-vocab` 里的同名重设计类型
//! （from/to Actor 路由头）属新协议词表，不回填本层。

use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

/// ask_user 表单中的单个答案。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct AskAnswer {
    pub question_id: String,
    pub answer: String,
}

/// 用户消息中的图片附件(multimodal)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ImageBlock {
    /// MIME type(如 "image/png")。
    pub mime_type: String,
    /// Base64 编码的图像数据(不含 data URI 前缀)。
    pub data: String,
}

/// inter-agent 投递模式（ADR-0019）。
#[cfg_attr(
    feature = "ts",
    derive(TS),
    ts(export, export_to = "qaqh/", rename = "SessionInterAgentDelivery")
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentDelivery {
    Queue,
    #[default]
    Trigger,
    Interrupt,
    Steer,
    Interject,
}

impl InterAgentDelivery {
    pub const fn triggers_idle_turn(self) -> bool {
        matches!(self, Self::Trigger | Self::Interrupt)
    }

    pub const fn interrupts_turn(self) -> bool {
        matches!(self, Self::Interrupt)
    }

    pub const fn is_safe_point_only(self) -> bool {
        matches!(self, Self::Queue | Self::Steer | Self::Interject)
    }
}

/// 代理间通信元数据;命令的 `text` 即 canonical 正文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct InterAgentEnvelope {
    pub message_id: String,
    pub root_session_id: String,
    pub author: String,
    pub recipient: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_id: Option<String>,
    #[serde(default)]
    pub delivery: InterAgentDelivery,
    pub created_at_ms: i64,
}

/// 待处理输入的目的地（命令层四态；与 ADR-0014 的投递模式配套）。
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputPurpose {
    #[default]
    TriggerTurn,
    QueueOnly,
    Steer,
    Interject,
}

/// 会话持久目标状态机（六态；`goal.set` 命令的 status 入参线缆形状）。
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
}

/// 工具权限批准的作用域（ADR-0040 决策 4；`tool.permission.respond` 线缆形状）。
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionGrantScope {
    #[default]
    Once,
    Session,
    Persistent,
}

/// 子代理终态种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalKind {
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

/// 随子代理结果注入携带的结构化终态通知。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct SubagentTerminalNotification {
    pub child_session_id: String,
    pub parent_call_id: String,
    pub terminal: SubagentTerminalKind,
}

/// widget-directive §4：fragment 的身份引用（marker payload 的 path/title 原样）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct WidgetRef {
    /// daemon 侧绝对路径（`.qaqh/widgets/<session>/…html`）。
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// widget-directive §4：widget→模型的结构化状态回流。user-send 一等字段，
/// daemon 把它落库为 durable Input 并作为提醒通道注入 provider 上下文——
/// 与发出的消息同字节、下一回合逐字节重建（零反转）；缺失/版本不符只少上下文。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct WidgetContext {
    pub session_id: String,
    pub widget: WidgetRef,
    /// 用户确认 follow-up 时 iframe 的**当下最新** modelContent 快照（任意 JSON）。
    pub model_content: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 迁入时线缆形状冻结钉：JSON 命名与 ts 导出名不得漂移。
    #[test]
    fn wire_shapes_are_frozen() {
        let envelope = InterAgentEnvelope {
            message_id: "m".into(),
            root_session_id: "s".into(),
            author: "a".into(),
            recipient: "b".into(),
            other_recipients: vec![],
            task_id: None,
            reply_to: None,
            causation_id: None,
            delivery: InterAgentDelivery::default(),
            created_at_ms: 0,
        };
        let value = serde_json::to_value(&envelope).expect("serialize envelope");
        assert_eq!(value["delivery"], "trigger");
        assert_eq!(value["message_id"], "m");
        assert!(value.get("task_id").is_none());

        let purpose: InputPurpose =
            serde_json::from_value(serde_json::json!("steer")).expect("deserialize purpose");
        assert_eq!(purpose, InputPurpose::Steer);
        assert_eq!(
            serde_json::to_value(purpose).expect("serialize purpose"),
            serde_json::json!("steer")
        );

        let kind: SubagentTerminalKind =
            serde_json::from_value(serde_json::json!("timed_out")).expect("deserialize kind");
        assert_eq!(kind, SubagentTerminalKind::TimedOut);
    }
}
