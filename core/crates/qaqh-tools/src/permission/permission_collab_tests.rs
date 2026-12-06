
use crate::permission::permission::{needs_permission, PermissionDecision, PermissionLevel, ToolCategory};

#[test]
fn collaboration_tools_auto_approve_without_prompting() {
    let workspace = std::env::temp_dir().join("qaqh-permission-collab");
    let trusted = std::collections::HashSet::new();
    let cases: [(&str, serde_json::Value); 4] = [
        (
            "spawn_teammate",
            serde_json::json!({"task_description": "do it"}),
        ),
        (
            "send_message",
            serde_json::json!({"to": "/root/sub", "message": "act"}),
        ),
        (
            "interrupt_teammate",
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
