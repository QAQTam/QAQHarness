//! P2-1b 反证：`GitxHost` 随工具实例构造，同一进程两套宿主互不串台。
//! 旧全局槽实现下第二次 `install_host` 被 `OnceLock` 静默忽略、且工具读取
//! 的是唯一进程级槽——宿主 B 的 worktree 只会建进宿主 A 的仓库、B 也收不到
//! 任何调用记录，本文件必红。
//!
//! v4.9 P4-4：v1 `register`/`TypedTool::run` 已处决——隔离判据改经
//! `v2_tools(host)`（宿主按装配参数化，结构性隔离）+ 擦除层 `run` 驱动。

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use qaqh_gitx::tools::GitxHost;
use qaqh_tool_core::tool_api::{SandboxMode, SandboxSpec, ToolCallContext, ToolCallSource};
use qaqh_workspace::tool_api::CancellationToken;

struct RecordingHost {
    root: PathBuf,
    calls: Mutex<Vec<String>>,
}

impl GitxHost for RecordingHost {
    fn source_workspace(&self, session_id: &str) -> Option<PathBuf> {
        self.calls.lock().unwrap().push(session_id.to_string());
        Some(self.root.clone())
    }
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).expect("mkdir repo");
    let ok = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(path)
            .args([
                "-c",
                "user.email=iso@test",
                "-c",
                "user.name=iso@test",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .status()
            .expect("git on PATH");
        assert!(status.success(), "git {args:?} failed");
    };
    ok(&["init", "-q"]);
    std::fs::write(path.join("README.md"), "iso\n").expect("seed file");
    ok(&["add", "."]);
    ok(&["commit", "-q", "-m", "init"]);
}

fn model_ctx(session_id: &str) -> Arc<ToolCallContext> {
    Arc::new(ToolCallContext {
        call_id: "call-iso".to_string(),
        session_id: session_id.to_string(),
        workspace_root: PathBuf::from("/tmp/qaqh-gitx-iso"),
        permission_level: qaqh_workspace::PermissionLevel::WorkspaceWrite,
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec::disabled(),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(30),
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    })
}

#[test]
fn two_gitx_hosts_route_per_instance_under_concurrency() {
    let temp_root = tempfile::tempdir().expect("tempdir");
    let host_a = Arc::new(RecordingHost {
        root: temp_root.path().join("iso-root-A"),
        calls: Mutex::new(Vec::new()),
    });
    let host_b = Arc::new(RecordingHost {
        root: temp_root.path().join("iso-root-B"),
        calls: Mutex::new(Vec::new()),
    });
    init_repo(&host_a.root);
    init_repo(&host_b.root);

    let dyn_a: Arc<dyn GitxHost> = host_a.clone();
    let dyn_b: Arc<dyn GitxHost> = host_b.clone();

    // 两套 v2 注册表各自装配——同一词表，宿主随装配期注入（结构性隔离）。
    let tools_a = qaqh_gitx::v2::v2_tools(Arc::clone(&dyn_a));
    let tools_b = qaqh_gitx::v2::v2_tools(Arc::clone(&dyn_b));
    let names = |tools: &[qaqh_tool_core::v2::ErasedAsyncTool]| {
        let mut names: Vec<String> = tools
            .iter()
            .map(|tool| tool.spec().name.as_str().to_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(&tools_a), names(&tools_b), "两套宿主词表必须一致");
    for name in [
        "worktree_list",
        "worktree_create",
        "worktree_bind",
        "worktree_unbind",
        "worktree_remove",
    ] {
        assert!(
            names(&tools_a).iter().any(|candidate| candidate == name),
            "gitx v2 surface missing {name}"
        );
    }

    let workers: Vec<_> = [
        ("ses-a", "A", tools_a),
        ("ses-b", "B", tools_b),
    ]
    .into_iter()
    .map(|(session, tag, tools)| {
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("thread runtime");
            rt.block_on(async move {
                // 判据 1：list 走自己宿主（fresh 仓库无 managed 条目 → 空表
                // 且调用记录落在自己的宿主上——旧全局槽下 B 的调用会打到 A）。
                let list = tools
                    .iter()
                    .find(|tool| tool.spec().name.as_str() == "worktree_list")
                    .expect("worktree_list on the gitx v2 surface");
                let listed = list
                    .run(model_ctx(session), &serde_json::json!({}))
                    .expect("decode ok")
                    .await
                    .unwrap_or_else(|failure| panic!("host-{tag} list must succeed: {failure:?}"));
                match &listed {
                    qaqh_tool_core::v2::ToolArtifact::WorktreeOp {
                        op: qaqh_tool_core::v2::artifact::WorktreeOpKind::Listed,
                        summary,
                        ..
                    } => {
                        // fresh 仓库无 managed 条目：summary 不得声称有 worktree。
                        assert!(
                            !summary.contains("attached"),
                            "fresh repo must list empty: {summary}"
                        );
                    }
                    other => panic!("worktree_list must produce Listed op, got {other:?}"),
                }
                // 数据面判据 2：create 的 worktree 落在自己宿主的仓库下。
                let create = tools
                    .iter()
                    .find(|tool| tool.spec().name.as_str() == "worktree_create")
                    .expect("worktree_create on the gitx v2 surface");
                let created = create
                    .run(
                        model_ctx(session),
                        &serde_json::json!({ "branch_name": format!("b-{tag}") }),
                    )
                    .expect("decode ok")
                    .await
                    .unwrap_or_else(|failure| panic!("host-{tag} create must succeed: {failure:?}"));
                match &created {
                    qaqh_tool_core::v2::ToolArtifact::WorktreeOp {
                        op,
                        worktree_id,
                        branch,
                        summary,
                    } => {
                        assert!(
                            matches!(
                                op,
                                qaqh_tool_core::v2::artifact::WorktreeOpKind::Created
                                    
                            ),
                            "create must report a creation op, got {op:?}"
                        );
                        assert!(
                            branch.as_deref() == Some(&format!("b-{tag}")),
                            "branch mismatch: {branch:?}"
                        );
                        let _ = (worktree_id, summary);
                    }
                    other => panic!("worktree_create must produce WorktreeOp, got {other:?}"),
                }
            });
        })
    })
    .collect();
    for worker in workers {
        worker.join().expect("worker");
    }

    assert_eq!(
        *host_a.calls.lock().unwrap(),
        vec!["ses-a".to_string(), "ses-a".to_string()],
        "host A must have served only its own session (list+create)"
    );
    assert_eq!(
        *host_b.calls.lock().unwrap(),
        vec!["ses-b".to_string(), "ses-b".to_string()],
        "host B must have served only its own session (list+create)"
    );
}
