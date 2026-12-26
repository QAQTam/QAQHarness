//! Real Windows MXC ProcessContainer end-to-end test for built-in file tools
//! routed through `fs-worker` (ADR-0088 S6 + ADR-0090 M1-2).

#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use qaqh_config_schema::policy::PermissionLevel;
use qaqh_sandbox::{NetworkPolicy, SandboxBackend, SandboxSpec};
use qaqh_tools::file::FileRuntime;
use qaqh_tools::file::file_mutate::{WriteArgs, WriteTool};
use qaqh_tools::file::file_query::{ReadArgs, ReadTool};
use qaqh_tools::file::tool_api::{
    CancellationToken, SandboxMode, ToolCallContext, ToolCallSource,
};

fn configure_helper_exe() {
    qaqh_sandbox::set_helper_path(PathBuf::from(env!(
        "CARGO_BIN_EXE_qaqh-tools-sandbox-exec"
    )));
}

fn sandbox_ctx(workspace: &Path, session_id: &str) -> ToolCallContext {
    ToolCallContext {
        call_id: "win-fs-tool-sbx-call".to_owned(),
        session_id: session_id.to_owned(),
        workspace_root: workspace.to_path_buf(),
        permission_level: PermissionLevel::WorkspaceWrite,
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec {
            enabled: true,
            backend: SandboxBackend::WindowsProcessContainer,
            writable_roots: vec![workspace.to_path_buf()],
            writable_files: Vec::new(),
            deny_write_paths: Vec::new(),
            network: NetworkPolicy::Deny,
            max_open_files: Some(1024),
            redirect: false,
            workspace_root: Some(workspace.to_path_buf()),
        },
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(30),
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    }
}

#[test]
fn windows_write_and_read_tools_enforce_mxc_sandbox_via_fs_worker() {
    configure_helper_exe();

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let outside = base.path().join("outside");
    fs::create_dir_all(ws.join(".git")).expect("create .git");
    fs::write(ws.join(".git").join("config"), b"keep-git").expect("seed .git/config");
    fs::create_dir_all(ws.join(".qaqh")).expect("create .qaqh");
    fs::write(ws.join(".qaqh").join("hooks.toml"), b"keep-hooks").expect("seed .qaqh/hooks.toml");
    fs::create_dir_all(&outside).expect("create outside");

    let user_profile = PathBuf::from(std::env::var("USERPROFILE").expect("USERPROFILE"));
    let canary = user_profile.join(format!(
        ".qaqh-tools-fs-worker-canary-{}.txt",
        std::process::id()
    ));
    fs::write(&canary, b"TOP-SECRET-HOST-CANARY").expect("seed canary");

    let files = FileRuntime::default();
    let ctx = sandbox_ctx(&ws, "ses-win-fs-tool-sbx");
    let writer = WriteTool {
        files: files.clone(),
    };
    let reader = ReadTool { files };

    // 1. Positive: workspace write + read succeed through sandboxed MXC fs-worker.
    let inside = ws.join("note.txt");
    writer
        .execute(
            &ctx,
            WriteArgs {
                path: inside.to_string_lossy().into_owned(),
                content: "hello from windows mxc fs-worker\n".to_owned(),
                append: false,
            },
        )
        .expect("workspace write must succeed");
    let read_out = reader
        .execute(
            &ctx,
            ReadArgs {
                path: inside.to_string_lossy().into_owned(),
                start_line: None,
                end_line: None,
            },
        )
        .expect("workspace read must succeed");
    assert_eq!(read_out.files.len(), 1);
    assert_eq!(read_out.files[0].total_lines, Some(1));

    // 2. Negative: `.git` write blocked by MXC container even when bypassing permission layer.
    let git_target = ws.join(".git").join("pwn.txt");
    assert!(
        writer
            .execute(
                &ctx,
                WriteArgs {
                    path: git_target.to_string_lossy().into_owned(),
                    content: "pwned".to_owned(),
                    append: false,
                },
            )
            .is_err(),
        "write into .git must be rejected by MXC fs-worker"
    );
    assert!(!git_target.exists());

    // 3. Negative: write outside workspace blocked by MXC container.
    let escape = outside.join("escape.txt");
    assert!(
        writer
            .execute(
                &ctx,
                WriteArgs {
                    path: escape.to_string_lossy().into_owned(),
                    content: "escaped".to_owned(),
                    append: false,
                },
            )
            .is_err(),
        "write outside workspace must be rejected by MXC fs-worker"
    );
    assert!(!escape.exists());

    // 4. Negative: reading host %USERPROFILE% canary blocked by MXC container.
    assert!(
        reader
            .execute(
                &ctx,
                ReadArgs {
                    path: canary.to_string_lossy().into_owned(),
                    start_line: None,
                    end_line: None,
                },
            )
            .is_err(),
        "reading host canary must be rejected by MXC fs-worker"
    );

    qaqh_tools::file::sandbox_fs::evict_session("ses-win-fs-tool-sbx");
    let _ = fs::remove_file(&canary);
}
