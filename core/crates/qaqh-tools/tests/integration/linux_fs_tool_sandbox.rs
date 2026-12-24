use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use qaqh_config::policy::PermissionLevel;
use qaqh_sandbox::{NetworkPolicy, SandboxBackend, SandboxCapabilities, SandboxSpec};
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
        call_id: "fs-tool-sbx-call".to_owned(),
        session_id: session_id.to_owned(),
        workspace_root: workspace.to_path_buf(),
        permission_level: PermissionLevel::WorkspaceWrite,
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec {
            enabled: true,
            backend: SandboxBackend::LinuxBubblewrap,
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
fn write_and_read_tools_enforce_os_sandbox_without_permission_layer() {
    let caps = SandboxCapabilities::detect();
    if !caps.bubblewrap {
        eprintln!("skipping linux_fs_tool_sandbox: bubblewrap unavailable");
        return;
    }
    configure_helper_exe();

    let ws_dir = tempfile::tempdir().expect("ws tempdir");
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let ws = fs::canonicalize(ws_dir.path()).expect("canonical ws");
    let outside = fs::canonicalize(outside_dir.path()).expect("canonical outside");

    fs::create_dir_all(ws.join(".git")).expect("create .git");
    fs::write(ws.join(".git/config"), b"keep-git").expect("seed .git/config");
    fs::create_dir_all(ws.join(".qaqh")).expect("create .qaqh");
    fs::write(ws.join(".qaqh/hooks.toml"), b"keep-hooks").expect("seed .qaqh/hooks.toml");

    let files = FileRuntime::default();
    let ctx = sandbox_ctx(&ws, "ses-linux-fs-tool-sbx");
    let writer = WriteTool {
        files: files.clone(),
    };
    let reader = ReadTool { files };

    // 1. Positive: workspace write + read succeed through sandboxed fs-worker.
    let inside = ws.join("note.txt");
    writer
        .execute(
            &ctx,
            WriteArgs {
                path: inside.to_string_lossy().into_owned(),
                content: "hello from sandboxed write tool\n".to_owned(),
                append: false,
            },
        )
        .expect("workspace write must succeed");
    assert_eq!(
        fs::read_to_string(&inside).expect("read written file"),
        "hello from sandboxed write tool\n"
    );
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

    // 2. Negative: write outside workspace is blocked by the OS kernel.
    let escaped = outside.join("escaped.txt");
    let err = writer
        .execute(
            &ctx,
            WriteArgs {
                path: escaped.to_string_lossy().into_owned(),
                content: "should fail".to_owned(),
                append: false,
            },
        )
        .expect_err("outside write must be blocked by OS sandbox");
    let _ = err;
    assert!(!escaped.exists(), "outside file must never be created");

    // 3. Negative: protected .git/config and .qaqh/hooks.toml stay intact.
    for protected in [ws.join(".git/config"), ws.join(".qaqh/hooks.toml")] {
        let _ = writer
            .execute(
                &ctx,
                WriteArgs {
                    path: protected.to_string_lossy().into_owned(),
                    content: "pwned".to_owned(),
                    append: false,
                },
            )
            .expect_err("protected path write must be blocked by OS sandbox");
    }
    assert_eq!(fs::read(ws.join(".git/config")).unwrap(), b"keep-git");
    assert_eq!(fs::read(ws.join(".qaqh/hooks.toml")).unwrap(), b"keep-hooks");
}
