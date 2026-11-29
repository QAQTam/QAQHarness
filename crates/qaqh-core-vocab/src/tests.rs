//! JSON 面 golden 表驱动反证（D1-1 §4）：凡出现在 JSON 序列化面的业务枚举
//! 一律 `snake_case` 单一口径；`cargo tree -e normal,build` 仍零 `serde_json`
//! （本依赖仅 dev-deps，不进线缆依赖树）。

use serde_json::to_string;

use crate::domain::*;
use crate::agent::{InterAgentActor, SubagentTerminalKind};
use crate::exec::{ExecSessionState, ExecStopReason};
use crate::tool_catalog::{
    ToolAvailability, ToolConcurrency, ToolGroup, ToolOrigin, ToolRiskLevel,
    ToolUnavailableReason,
};
use crate::tool_mode::ToolMode;

/// 断言序列化产物包含 snake_case tag 且不含 PascalCase 变体名（unit 变体
/// 产物即 `"tag"` 本身；数据变体为 `{"tag":{...}}` 外部标记形态）。
fn assert_snake_case(json: &str, snake_tag: &str, pascal_variant: &str) {
    assert!(
        json.contains(&format!("\"{snake_tag}\"")),
        "期望 snake_case tag `{snake_tag}`: {json}"
    );
    assert!(
        !json.contains(pascal_variant),
        "禁止 PascalCase 变体名 `{pascal_variant}` 残留: {json}"
    );
}

#[test]
fn json_face_vocab_enums_are_snake_case() {
    // domain.rs
    assert_snake_case(&to_string(&ActivityState::WaitingUser).unwrap(), "waiting_user", "WaitingUser");
    assert_snake_case(&to_string(&ActivityState::Running).unwrap(), "running", "Running");
    assert_snake_case(&to_string(&TurnTerminal::Completed).unwrap(), "completed", "Completed");
    assert_snake_case(
        &to_string(&TurnTerminal::Cancelled { code: "turn_cancelled".into() }).unwrap(),
        "cancelled",
        "Cancelled",
    );
    assert_snake_case(
        &to_string(&ContentRef::Inline { text: "x".into() }).unwrap(),
        "inline",
        "Inline",
    );
    assert_snake_case(
        &to_string(&ContentRef::Blob { hash: crate::ids::ContentHash::from_bytes([0u8; 32]), len: 1 }).unwrap(),
        "blob",
        "Blob",
    );
    assert_snake_case(&to_string(&PermissionGrantScope::Persistent).unwrap(), "persistent", "Persistent");
    assert_snake_case(&to_string(&GoalStatus::UsageLimited).unwrap(), "usage_limited", "UsageLimited");
    assert_snake_case(&to_string(&TurnPhase::WaitingUser).unwrap(), "waiting_user", "WaitingUser");
    assert_snake_case(&to_string(&CredentialSource::ChatgptPlan).unwrap(), "chatgpt_plan", "ChatgptPlan");
    assert_snake_case(&to_string(&ExecOutputSource::Stderr).unwrap(), "stderr", "Stderr");
    assert_snake_case(&to_string(&InteractionEndStatus::Resolved).unwrap(), "resolved", "Resolved");
    assert_snake_case(&to_string(&HookRunStatus::Succeeded).unwrap(), "succeeded", "Succeeded");
    assert_snake_case(&to_string(&ProviderFinish::MaxTokens).unwrap(), "max_tokens", "MaxTokens");
    assert_snake_case(&to_string(&AssistantBlockKind::Reasoning).unwrap(), "reasoning", "Reasoning");
    assert_snake_case(
        &to_string(&PermissionDecisionKind::ApprovedForSession).unwrap(),
        "approved_for_session",
        "ApprovedForSession",
    );
    assert_snake_case(&to_string(&ActorKind::Subagent).unwrap(), "subagent", "Subagent");
    assert_snake_case(&to_string(&InputPurpose::TriggerTurn).unwrap(), "trigger_turn", "TriggerTurn");
    assert_snake_case(&to_string(&InputPurpose::QueueOnly).unwrap(), "queue_only", "QueueOnly");
    assert_snake_case(&to_string(&TitleSource::Auto).unwrap(), "auto", "Auto");
    assert_snake_case(&to_string(&TodoStatus::InProgress).unwrap(), "in_progress", "InProgress");
    // exec.rs
    assert_snake_case(&to_string(&ExecSessionState::TimedOut).unwrap(), "timed_out", "TimedOut");
    assert_snake_case(&to_string(&ExecStopReason::TurnCancelled).unwrap(), "turn_cancelled", "TurnCancelled");
    // tool_catalog.rs
    assert_snake_case(&to_string(&ToolGroup::Exec).unwrap(), "exec", "Exec");
    assert_snake_case(&to_string(&ToolRiskLevel::ReadOnly).unwrap(), "read_only", "ReadOnly");
    assert_snake_case(&to_string(&ToolConcurrency::Parallel).unwrap(), "parallel", "Parallel");
    assert_snake_case(&to_string(&ToolOrigin::DynamicMcp { server: "srv".into() }).unwrap(), "dynamic_mcp", "DynamicMcp");
    assert_snake_case(&to_string(&ToolAvailability::Unavailable { reason: ToolUnavailableReason::ExcludedByToolMode }).unwrap(), "unavailable", "Unavailable");
    assert_snake_case(
        &to_string(&ToolUnavailableReason::ModelLacksToolCalls).unwrap(),
        "model_lacks_tool_calls",
        "ModelLacksToolCalls",
    );
    // tool_mode.rs
    assert_snake_case(&to_string(&ToolMode::Standard).unwrap(), "standard", "Standard");
    // agent.rs
    assert_snake_case(&to_string(&InterAgentActor::User).unwrap(), "user", "User");
    assert_snake_case(
        &to_string(&SubagentTerminalKind::Completed).unwrap(),
        "completed",
        "Completed",
    );
}
