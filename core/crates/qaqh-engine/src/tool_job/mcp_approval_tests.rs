#![allow(clippy::unwrap_used)]

use super::*;

fn mcp_args(server: &str, tool: &str) -> serde_json::Value {
    serde_json::json!({ "server": server, "tool": tool, "args": {} })
}

fn exec_args(cmd: &str, escalated: bool) -> serde_json::Value {
    if escalated {
        serde_json::json!({ "cmd": cmd, "escalate_reason": "mcp approval probe" })
    } else {
        serde_json::json!({ "cmd": cmd })
    }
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
        !store.matches_exec(&exec_args("ls", false)),
        "mcp_call 的会话批准绝不能顺带放行 exec_command"
    );
    assert!(!store.matches_exec(&exec_args("ls", true)));
    assert!(
        !store.covers_write_targets(&[std::path::PathBuf::from("/tmp/qaqh-mcp-grant-probe")]),
        "mcp_call 的会话批准绝不能顺带放行 write 路径"
    );
}

#[test]
fn exec_session_approval_records_only_a_narrow_prefix_grant() {
    let mut store = SessionApprovalStore::default();
    store.grant("exec_command", "exec", &exec_args("ls", true));

    assert!(
        store.matches_exec(&exec_args("ls", true)),
        "同前缀 + 同提权维度的命令仍可命中"
    );
    assert!(
        !store.matches_exec(&exec_args("ls", false)),
        "提权批准不得顺带放开非提权 exec"
    );
    assert!(
        !store.matches_exec(&exec_args("dir", true)),
        "不同前缀仍须独立审批"
    );
    assert!(
        store.allowed_mcp_servers.is_empty(),
        "exec 批准不得反向放行任何 MCP server"
    );
    assert!(!store.covers_write_targets(&[std::path::PathBuf::from("/tmp/qaqh-exec-grant-probe")]));
}

#[test]
fn malformed_mcp_call_arguments_grant_nothing() {
    let mut store = SessionApprovalStore::default();
    store.grant("mcp_call", "exec", &serde_json::json!({ "server": "   " }));
    store.grant("mcp_call", "exec", &serde_json::json!({}));
    store.grant("mcp_call", "exec", &serde_json::json!({ "server": 42 }));
    assert!(store.allowed_mcp_servers.is_empty());
    assert!(!store.matches_exec(&exec_args("ls", false)));
    assert!(!store.covers_write_targets(&[std::path::PathBuf::from("/tmp/qaqh-mcp-grant-probe")]));
}

#[test]
fn server_names_are_compared_exactly_not_by_prefix() {
    let mut store = SessionApprovalStore::default();
    store.grant("mcp_call", "exec", &mcp_args("docs", "search"));
    assert!(!store.allows_mcp_server("docs-evil"));
    assert!(!store.allows_mcp_server("doc"));
    assert!(store.allows_mcp_server("docs"));
}
