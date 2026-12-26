//! P1-14 / 包 A A3：自管理路径守卫的回归反证。

use qaqh_tools::permission::{is_exec_self_administration_path, is_self_administration_path};

#[test]
fn self_admin_guard_covers_db_trust_and_exec_session_data() {
    let data = qaqh_config_schema::platform::data_dir();
    if !data.is_absolute() {
        return;
    }

    for path in [
        data.join("qaqh.db"),
        data.join("qaqh.db-wal"),
        data.join("qaqh.db-shm"),
        data.join("security")
            .join("workspace-hook-trust-v1.json"),
        data.join("workspace")
            .join("sessions")
            .join("seed-a")
            .join("trusted_folders.json"),
    ] {
        assert!(
            is_self_administration_path(&path),
            "self-managed path must stay protected: {path:?}"
        );
    }

    let sessions = qaqh_config_schema::platform::sessions_dir();
    let session_file = sessions.join("seed-a").join("messages.jsonl");

    // Decision 1 (Option A): `sessions_dir()` 纳入自管理保护面，防止文件工具直接读取或改写会话凭据/记录。
    assert!(
        is_self_administration_path(&session_file),
        "sessions dir data must be protected as self-administration"
    );

    // exec 的 cwd / 参数落在会话数据目录时必须按自管理面处理（相对路径也不放行）。
    assert!(
        is_exec_self_administration_path(&session_file),
        "exec inside the sessions dir must require approval"
    );
    assert!(
        is_exec_self_administration_path(&sessions.join("seed-a")),
        "exec cwd inside the sessions dir must require approval"
    );
    assert!(
        !is_exec_self_administration_path(&std::env::temp_dir().join("qaqh-pkg-a-ordinary.txt")),
        "ordinary temp paths must not be classified as self-administration"
    );
}

#[test]
fn all_within_workspace_rejects_empty_set_and_prefix_siblings() {
    use qaqh_tools::permission::all_within_workspace;

    let ws = std::env::temp_dir().join("qaqh-pkg-a-ws");
    let inside = ws.join("src").join("main.rs");
    let sibling = ws
        .with_file_name("qaqh-pkg-a-wsx")
        .join("outside.txt");

    assert!(
        !all_within_workspace(&[], &ws),
        "an empty path set must not be treated as inside the workspace (fail-closed)"
    );
    assert!(all_within_workspace(&[inside], &ws));
    assert!(all_within_workspace(std::slice::from_ref(&ws), &ws));
    assert!(
        !all_within_workspace(&[sibling], &ws),
        "a sibling sharing the path string prefix must not count as inside"
    );
}
