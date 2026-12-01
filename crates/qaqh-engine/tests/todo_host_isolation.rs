
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Barrier};

use qaqh_engine::ExecSessionManager;
use qaqh_engine::tool_job::{ToolPolicySnapshot, ToolRequest, WorkspaceToolPort};
use qaqh_session::owner::OwnerDirectory;
use qaqh_tools::workspace::todo::{MemoryTodoHost, TodoHost};

fn call_todo_write(port: &WorkspaceToolPort, session_id: &str, text: &str) -> String {
    let req = ToolRequest {
        execution_id: format!("exec-{session_id}"),
        call_id: format!("call-{session_id}"),
        turn_id: format!("turn-{session_id}"),
        tool_name: "todo_write".to_string(),
        read_only: false,
        args: serde_json::to_vec(&serde_json::json!({ "list": text })).expect("args"),
    };
tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test rt")
        .block_on(port.execute(&req, qaqh_tools::workspace::tool_api::CancellationToken::new()))
        .unwrap_or_else(|err| panic!("todo_write({session_id}) failed: {err:?}"))
        .text
}

#[test]
fn two_todo_hosts_never_cross_contaminate() {
    let temp_root = tempfile::tempdir().expect("tempdir");
    let owners = Arc::new(
        OwnerDirectory::open(temp_root.path().join("qaqh.db")).expect("open OwnerDirectory"),
    );
    let exec_sessions = Arc::new(ExecSessionManager::new());

    let owner_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("owner runtime");
    let owner_handle = owner_rt.handle().clone();

    let host_a: Arc<dyn TodoHost> = Arc::new(MemoryTodoHost::default());
    let host_b: Arc<dyn TodoHost> = Arc::new(MemoryTodoHost::default());
    let barrier = Arc::new(Barrier::new(2));
    let sessions: Vec<(String, Arc<dyn TodoHost>)> = vec![
        ("iso-A".to_string(), Arc::clone(&host_a)),
        ("iso-B".to_string(), Arc::clone(&host_b)),
    ];
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (session_id, host) in sessions {
            let owners = Arc::clone(&owners);
            let exec_sessions = Arc::clone(&exec_sessions);
            let barrier = Arc::clone(&barrier);
            let root = temp_root.path().to_path_buf();
            let owner_handle = owner_handle.clone();
            handles.push(scope.spawn(move || {
                let _entered = owner_handle.enter();
                let ws = root.join(format!("ws-{session_id}"));
                std::fs::create_dir_all(&ws).expect("mkdir ws");
                let owner = owners.get_or_create(&session_id);
                let port = WorkspaceToolPort::new(
                    &session_id,
                    qaqh_tools::workspace::registration::build_tool_manager(Arc::clone(&host)),
                    ToolPolicySnapshot::workspace_write(&ws),
                    owner.lifecycle(),
                    exec_sessions,
                );
                barrier.wait();
                for round in 0..6 {
                    let lines: Vec<String> = (0..=round)
                        .map(|i| format!("- [ ] {session_id} task {i}"))
                        .collect();
                    let out = call_todo_write(&port, &session_id, &lines.join("\n"));
                    assert!(
                        out.contains(&format!("[todos] {} items", round + 1)),
                        "输出必须反映本会话宿主的清单规模: {out}"
                    );
                    assert!(
                        out.contains(&format!("{session_id} task {round}")),
                        "输出必须携带本会话写入的任务标题而非对方内容: {out}"
                    );
                }
            }));
        }
        for handle in handles {
            handle.join().expect("worker thread panicked");
        }
    });

    let store_a = qaqh_tools::workspace::todo::load_todo_for(&*host_a, "iso-A").expect("load A");
    let store_b = qaqh_tools::workspace::todo::load_todo_for(&*host_b, "iso-B").expect("load B");
    assert_eq!(store_a.items.len(), 6, "todo_write 全量覆写：A 只剩最后一轮的 6 行");
    assert!(
        store_a.items.iter().all(|item| item.title.starts_with("iso-A ")),
        "A 宿主不得混入对方条目: {:?}",
        store_a.items
    );
    assert_eq!(store_b.items.len(), 6);
    assert!(
        store_b.items.iter().all(|item| item.title.starts_with("iso-B ")),
        "B 宿主不得混入对方条目: {:?}",
        store_b.items
    );

    assert!(
        host_b.load_todo("iso-A").expect("probe B/A").is_none(),
        "host B must never hold session iso-A's list"
    );
    assert!(
        host_a.load_todo("iso-B").expect("probe A/B").is_none(),
        "host A must never hold session iso-B's list"
    );
}
