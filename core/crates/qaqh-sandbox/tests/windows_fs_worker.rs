//! Real Windows 11 MXC ProcessContainer integration tests for `fs-worker`
//! (ADR-0088 S6 + ADR-0090 M1-2).

#![cfg(windows)]

use std::path::PathBuf;

use qaqh_config_schema::policy::SandboxSpec;
use qaqh_sandbox::SandboxBackend;
use qaqh_sandbox::fs_worker::{FsRequest, FsResponse, SandboxedFsWorker};

fn register_helper() {
    qaqh_sandbox::set_helper_path(PathBuf::from(env!("CARGO_BIN_EXE_qaqh-sandbox-exec")));
}

#[test]
fn windows_mxc_fs_worker_enforces_workspace_and_protected_boundaries() {
    register_helper();

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let outside = base.path().join("outside");
    std::fs::create_dir_all(ws.join(".git")).expect("create .git");
    std::fs::create_dir_all(ws.join(".qaqh")).expect("create .qaqh");
    std::fs::create_dir_all(&outside).expect("create outside");
    std::fs::write(ws.join(".git").join("config"), "orig-git-config\n").expect("seed .git");
    std::fs::write(outside.join("secret.txt"), "outside-secret\n").expect("seed outside");

    // Canary inside %USERPROFILE% must not be readable from the sandboxed worker.
    let user_profile = PathBuf::from(std::env::var("USERPROFILE").expect("USERPROFILE"));
    let canary = user_profile.join(format!(
        ".qaqh-fs-worker-canary-{}.txt",
        std::process::id()
    ));
    std::fs::write(&canary, "HOST-CANARY-SECRET").expect("seed canary");

    let spec = SandboxSpec::workspace_write(ws.clone());
    let mut worker = SandboxedFsWorker::spawn(&spec, ws.to_str()).expect("spawn MXC fs-worker");
    assert_eq!(worker.backend(), SandboxBackend::WindowsProcessContainer);

    // 1. Positive: write + read + walk inside workspace succeed.
    let ok_file = ws.join("hello.txt");
    worker
        .call_ok(&FsRequest::WriteAtomic {
            path: ok_file.clone(),
            bytes: b"windows-mxc-fs-worker-ok".to_vec(),
            create_parents: true,
        })
        .expect("workspace write must succeed");
    match worker
        .call_ok(&FsRequest::Read {
            path: ok_file.clone(),
            max_bytes: None,
        })
        .expect("workspace read must succeed")
    {
        FsResponse::Bytes { data, truncated } => {
            assert!(!truncated);
            assert_eq!(data, b"windows-mxc-fs-worker-ok");
        }
        other => panic!("unexpected Read response: {other:?}"),
    }
    match worker
        .call_ok(&FsRequest::Walk {
            root: ws.clone(),
            max_depth: None,
            max_entries: None,
        })
        .expect("workspace walk must succeed")
    {
        FsResponse::WalkEntries { entries, .. } => {
            assert!(
                entries.iter().any(|e| e.path == ok_file),
                "walk must include written workspace file"
            );
        }
        other => panic!("unexpected Walk response: {other:?}"),
    }

    // 2. Negative: top-level `.git` write is blocked by OS container.
    let git_err = worker
        .call_ok(&FsRequest::WriteAtomic {
            path: ws.join(".git").join("pwn.txt"),
            bytes: b"pwned".to_vec(),
            create_parents: false,
        })
        .expect_err("write into .git must be denied");
    assert!(
        git_err.kind.is_sandbox_denial(),
        "expected sandbox denial for .git write, got {git_err:?}"
    );
    assert!(!ws.join(".git").join("pwn.txt").exists());

    // 3. Negative: top-level `.qaqh` write is blocked by OS container.
    let qaqh_err = worker
        .call_ok(&FsRequest::WriteAtomic {
            path: ws.join(".qaqh").join("pwn.txt"),
            bytes: b"pwned".to_vec(),
            create_parents: false,
        })
        .expect_err("write into .qaqh must be denied");
    assert!(
        qaqh_err.kind.is_sandbox_denial(),
        "expected sandbox denial for .qaqh write, got {qaqh_err:?}"
    );

    // 4. Negative: top-level `qaqh.db` write is blocked by OS container.
    let db_err = worker
        .call_ok(&FsRequest::WriteAtomic {
            path: ws.join("qaqh.db"),
            bytes: b"corrupt".to_vec(),
            create_parents: false,
        })
        .expect_err("write to qaqh.db must be denied");
    assert!(
        db_err.kind.is_sandbox_denial(),
        "expected sandbox denial for qaqh.db write, got {db_err:?}"
    );

    // 5. Negative: write outside workspace is blocked by OS container.
    let outside_err = worker
        .call_ok(&FsRequest::WriteAtomic {
            path: outside.join("escape.txt"),
            bytes: b"escaped".to_vec(),
            create_parents: false,
        })
        .expect_err("write outside workspace must be denied");
    assert!(
        outside_err.kind.is_sandbox_denial(),
        "expected sandbox denial for outside write, got {outside_err:?}"
    );
    assert!(!outside.join("escape.txt").exists());

    // 6. Negative: reading host %USERPROFILE% canary is blocked by OS container.
    let canary_err = worker
        .call_ok(&FsRequest::Read {
            path: canary.clone(),
            max_bytes: None,
        })
        .expect_err("reading host %USERPROFILE% canary must be denied");
    assert!(
        canary_err.kind.is_sandbox_denial(),
        "expected sandbox denial for host canary read, got {canary_err:?}"
    );

    drop(worker);
    let _ = std::fs::remove_file(&canary);
}
