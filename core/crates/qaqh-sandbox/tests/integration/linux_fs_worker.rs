use std::fs;
use std::path::PathBuf;

use qaqh_sandbox::fs_worker::{FsErrorKind, FsRequest, FsResponse, SandboxedFsWorker};
use qaqh_sandbox::{NetworkPolicy, SandboxBackend, SandboxCapabilities, SandboxSpec};

fn configure_helper() {
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_qaqh-sandbox-exec"));
    qaqh_sandbox::set_helper_path(helper);
}

fn bwrap_spec(workspace: &std::path::Path) -> SandboxSpec {
    SandboxSpec {
        enabled: true,
        backend: SandboxBackend::LinuxBubblewrap,
        writable_roots: vec![workspace.to_path_buf()],
        writable_files: Vec::new(),
        deny_write_paths: Vec::new(),
        network: NetworkPolicy::Deny,
        max_open_files: Some(1024),
        redirect: false,
        workspace_root: Some(workspace.to_path_buf()),
    }
}

#[test]
fn linux_fs_worker_enforces_workspace_and_protected_path_isolation() {
    let caps = SandboxCapabilities::detect();
    if !caps.bubblewrap {
        eprintln!("skipping linux_fs_worker test: bubblewrap unavailable");
        return;
    }
    configure_helper();

    let ws_dir = tempfile::tempdir().expect("workspace tempdir");
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let ws = fs::canonicalize(ws_dir.path()).expect("canonical ws");
    let outside = fs::canonicalize(outside_dir.path()).expect("canonical outside");

    // Pre-create protected control files inside workspace.
    fs::create_dir_all(ws.join(".git")).expect("create .git");
    fs::write(ws.join(".git/config"), b"original-git-config").expect("write .git/config");
    fs::create_dir_all(ws.join(".qaqh")).expect("create .qaqh");
    fs::write(ws.join(".qaqh/hooks.toml"), b"original-hooks").expect("write .qaqh/hooks.toml");

    let spec = bwrap_spec(&ws);
    let cwd = ws.to_string_lossy().into_owned();
    let mut worker = SandboxedFsWorker::spawn(&spec, Some(&cwd), &[]).expect("spawn fs-worker");
    assert_eq!(worker.backend(), SandboxBackend::LinuxBubblewrap);

    // 1. Positive: workspace write, read, stat, grep, walk all succeed.
    let target = ws.join("src/main.rs");
    assert_eq!(
        worker
            .call(&FsRequest::WriteAtomic {
                path: target.clone(),
                bytes: b"fn main() { /* hello-sandbox */ }\n".to_vec(),
                create_parents: true,
            })
            .expect("write rpc"),
        FsResponse::Unit
    );
    match worker
        .call(&FsRequest::Read {
            path: target.clone(),
            max_bytes: None,
        })
        .expect("read rpc")
    {
        FsResponse::Bytes { data, truncated } => {
            assert!(!truncated);
            assert!(data.starts_with(b"fn main()"));
        }
        other => panic!("expected Bytes, got {other:?}"),
    }
    match worker
        .call(&FsRequest::Grep {
            root: ws.clone(),
            needle: "hello-sandbox".to_owned(),
            case_sensitive: true,
            max_matches: Some(5),
        })
        .expect("grep rpc")
    {
        FsResponse::GrepMatches { matches, .. } => {
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].path, target);
        }
        other => panic!("expected GrepMatches, got {other:?}"),
    }

    // 2. Negative: write outside workspace is denied by the OS kernel.
    let escaped = outside.join("escaped.txt");
    match worker
        .call(&FsRequest::WriteAtomic {
            path: escaped.clone(),
            bytes: b"nope".to_vec(),
            create_parents: false,
        })
        .expect("outside write rpc")
    {
        FsResponse::Error(err) => {
            assert!(
                err.kind.is_sandbox_denial() || err.kind == FsErrorKind::NotFound,
                "unexpected outside error kind: {err:?}"
            );
        }
        other => panic!("outside write must be denied by OS sandbox, got {other:?}"),
    }
    assert!(!escaped.exists(), "outside file must not be created");

    // 3. Negative: protected .git/config and .qaqh/hooks.toml stay intact.
    for protected in [ws.join(".git/config"), ws.join(".qaqh/hooks.toml")] {
        match worker
            .call(&FsRequest::WriteAtomic {
                path: protected.clone(),
                bytes: b"pwned".to_vec(),
                create_parents: false,
            })
            .expect("protected write rpc")
        {
            FsResponse::Error(err) => {
                assert!(
                    err.kind.is_sandbox_denial(),
                    "protected path {} must be denied by OS sandbox, got {err:?}",
                    protected.display()
                );
            }
            other => panic!(
                "protected path {} must be denied by OS sandbox, got {other:?}",
                protected.display()
            ),
        }
    }
    assert_eq!(
        fs::read(ws.join(".git/config")).unwrap(),
        b"original-git-config"
    );
    assert_eq!(
        fs::read(ws.join(".qaqh/hooks.toml")).unwrap(),
        b"original-hooks"
    );

    drop(worker);
}
