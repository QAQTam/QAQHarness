#![allow(clippy::unwrap_used)]

use super::*;

fn mcp_args(server: &str, tool: &str) -> serde_json::Value {
    serde_json::json!({ "server": server, "tool": tool, "args": {} })
}

#[test]
fn mcp_call_session_approval_is_scoped_to_one_server() {
    let mut store = SessionApprovalStore::default();
    store.grant("mcp_call", "exec", &mcp_args("docs", "search"));

    assert!(
        store.allows_mcp_server("docs"),
        "被批准的 server 必须免批"
    );
    assert!(
        !store.allows_mcp_server("ops"),
        "同会话其他 server 仍须独立审批"
    );
    assert!(
        !store.allow_exec,
        "mcp_call 的会话批准绝不能顺带放行 exec_command"
    );
    assert!(!store.allow_escalated_exec);
    assert!(!store.allow_write);
    assert!(!store.allow_net);
}

#[test]
fn exec_session_approval_still_grants_exec_only() {
    let mut store = SessionApprovalStore::default();
    store.grant(
        "exec_command",
        "exec",
        &serde_json::json!({ "cmd": "ls", "with_escalated_permissions": true }),
    );
    assert!(store.allow_exec);
    assert!(store.allow_escalated_exec);
    assert!(
        store.allowed_mcp_servers.is_empty(),
        "exec 批准不得反向放行任何 MCP server"
    );
}

#[test]
fn malformed_mcp_call_arguments_grant_nothing() {
    let mut store = SessionApprovalStore::default();
    store.grant("mcp_call", "exec", &serde_json::json!({ "server": "   " }));
    store.grant("mcp_call", "exec", &serde_json::json!({}));
    store.grant("mcp_call", "exec", &serde_json::json!({ "server": 42 }));
    assert!(store.allowed_mcp_servers.is_empty());
    assert!(!store.allow_exec);
}

#[test]
fn server_names_are_compared_exactly_not_by_prefix() {
    let mut store = SessionApprovalStore::default();
    store.grant("mcp_call", "exec", &mcp_args("docs", "search"));
    assert!(!store.allows_mcp_server("docs-evil"));
    assert!(!store.allows_mcp_server("doc"));
    assert!(store.allows_mcp_server("docs"));
}