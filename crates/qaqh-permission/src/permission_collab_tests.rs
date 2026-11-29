//! 协作原语权限反证(自 permission.rs 内联测试迁出,宪法第 8 条)。

use crate::permission::{needs_permission, PermissionDecision, PermissionLevel, ToolCategory};

/// 反证（修复 4·2026-11-29）：会话内协同原语在 WorkspaceWrite 档自批。
/// 修复前它们按 Exec+Administrative 走 AskUser——主代理每步弹窗；子代理
/// 沙箱无审批通道，直接硬拒（与 tool_hosts 向子代理注入这些工具矛盾）。
/// 修复前本用例必红。
#[test]
fn collaboration_tools_auto_approve_without_prompting() {
    let workspace = std::env::temp_dir().join("qaqh-permission-collab");
    let trusted = std::collections::HashSet::new();
    let cases: [(&str, serde_json::Value); 4] = [
        (
            "spawn_subagent",
            serde_json::json!({"task_description": "do it"}),
        ),
        (
            "send_message",
            serde_json::json!({"to": "/root/sub", "message": "act"}),
        ),
        (
            "interrupt_agent",
            serde_json::json!({"target": "/root/sub"}),
        ),
        ("task_claim", serde_json::json!({"task_id": "t-1"})),
    ];
    for (tool_name, args) in cases {
        let decision = needs_permission(
            PermissionLevel::WorkspaceWrite,
            tool_name,
            &args,
            &workspace,
            &trusted,
            ToolCategory::Exec,
        );
        assert!(
            matches!(decision, PermissionDecision::AutoApprove),
            "{tool_name} 是会话内协同原语,不得弹审批: {decision:?}"
        );
    }
}
