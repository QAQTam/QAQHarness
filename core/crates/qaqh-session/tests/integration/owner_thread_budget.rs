
use std::sync::Arc;

use qaqh_session::owner::OwnerDirectory;

fn os_thread_count() -> usize {
    #[cfg(unix)]
    {
        std::fs::read_dir("/proc/self/task")
            .expect("/proc/self/task readable")
            .filter_map(Result::ok)
            .count()
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        type Dword = u32;
        type Bool = i32;
        type Handle = *mut c_void;
        const TH32CS_SNAPTHREAD: Dword = 0x00000004;
        #[repr(C)]
        struct ThreadEntry32 {
            dw_size: Dword,
            cnt_usage: Dword,
            th32_thread_id: Dword,
            th32_owner_process_id: Dword,
            pri_class_base: i32,
            delta_pri: i32,
            dw_flags: Dword,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateToolhelp32Snapshot(flags: Dword, pid: Dword) -> Handle;
            fn Thread32First(snap: Handle, entry: *mut ThreadEntry32) -> Bool;
            fn Thread32Next(snap: Handle, entry: *mut ThreadEntry32) -> Bool;
            fn CloseHandle(handle: Handle) -> Bool;
            fn GetCurrentProcessId() -> Dword;
        }
        let mut count = 0usize;

        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            assert!(
                !snap.is_null() && (snap as isize != -1),
                "CreateToolhelp32Snapshot 失败，线程计数不可信"
            );
            let pid = GetCurrentProcessId();
            let mut entry = ThreadEntry32 {
                dw_size: std::mem::size_of::<ThreadEntry32>() as Dword,
                cnt_usage: 0,
                th32_thread_id: 0,
                th32_owner_process_id: 0,
                pri_class_base: 0,
                delta_pri: 0,
                dw_flags: 0,
            };
            if Thread32First(snap, &mut entry) != 0 {
                loop {
                    if entry.th32_owner_process_id == pid {
                        count += 1;
                    }
                    if Thread32Next(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        count
    }
    #[cfg(not(any(unix, windows)))]
    {
        compile_error!("owner_thread_budget 需要能枚举本进程 OS 线程的平台");
    }
}

#[test]
fn creating_owners_does_not_add_os_threads() {
    const SESSIONS: usize = 100;

    let probe_before = os_thread_count();
    let hold = std::thread::spawn(|| std::thread::sleep(std::time::Duration::from_secs(30)));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        os_thread_count(),
        probe_before + 1,
        "线程计数器必须能观察到一条已知新建线程"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let owners = Arc::new(
        OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open owner directory db"),
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current_thread runtime");

    let (baseline, delta) = runtime.block_on(async move {
        let baseline = os_thread_count();
        let mut kept = Vec::with_capacity(SESSIONS);
        for index in 0..SESSIONS {
            kept.push(owners.get_or_create(&format!("ses_BENCH{index:03}")));
        }
        assert_eq!(kept.len(), SESSIONS, "全部会话 owner 都应建立");
        let delta = os_thread_count().saturating_sub(baseline);
        drop(kept);
        (baseline, delta)
    });

    assert_eq!(
        delta, 0,
        "创建 {SESSIONS} 个会话 owner（基线 {baseline} 线程）后进程内 OS 线程增量 {delta}\
         （旧实现每会话一条 `qaqh-owner-*` 泵线程；Actor 化后泵必须是宿主 runtime 上的任务）"
    );
    drop(hold);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_owners_reclaim_their_pump_tasks() {
    const SESSIONS: usize = 20;
    let dir = tempfile::tempdir().expect("tempdir");
    let owners = Arc::new(
        OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open owner directory db"),
    );

    owners
        .ensure_session("ses_WARMUP", None, false)
        .expect("warm row");
    let warm = owners.get_or_create("ses_WARMUP");
    let warm_lifecycle = warm.lifecycle();
    drop(warm);
    owners
        .delete_session_tree("ses_WARMUP")
        .expect("warm delete");
    drop(warm_lifecycle);
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    let baseline = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();

    let mut lingering_lifecycles = Vec::with_capacity(SESSIONS);
    let mut ids = Vec::with_capacity(SESSIONS);
    for index in 0..SESSIONS {
        let session_id = format!("ses_RECYCLE{index:02}");
        owners
            .ensure_session(&session_id, None, false)
            .expect("business row");
        let owner = owners.get_or_create(&session_id);
        lingering_lifecycles.push(owner.lifecycle());
        drop(owner);
        ids.push(session_id);
    }
    assert_eq!(lingering_lifecycles.len(), SESSIONS);
    for session_id in &ids {
        owners
            .delete_session_tree(session_id)
            .expect("delete session tree");
    }

    let mut after;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(250);
    loop {
        after = tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks();
        if after == baseline || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(
        after, baseline,
        "{SESSIONS} 个 owner 回收后仍有 {}/基线 {baseline} 之外的泵任务存活：\
         lifecycle 克隆句柄还持有 sender 时,泵必须靠 Drop::abort 回收,不能只靠通道断开",
        after
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn evicted_owners_reclaim_pump_tasks() {
    const SESSIONS: usize = 20;
    let dir = tempfile::tempdir().expect("tempdir");
    let owners = Arc::new(
        OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open owner directory db"),
    );

    owners
        .ensure_session("ses_WARMUP", None, false)
        .expect("warm row");
    let warm = owners.get_or_create("ses_WARMUP");
    let warm_lifecycle = warm.lifecycle();
    drop(warm);
    drop(owners.take_session("ses_WARMUP").expect("warm owner"));
    drop(warm_lifecycle);
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let baseline = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();

    let mut lingering_lifecycles = Vec::with_capacity(SESSIONS);
    let mut ids = Vec::with_capacity(SESSIONS);
    for index in 0..SESSIONS {
        let session_id = format!("ses_EVICT{index:02}");
        owners
            .ensure_session(&session_id, None, false)
            .expect("business row");
        let owner = owners.get_or_create(&session_id);
        lingering_lifecycles.push(owner.lifecycle());
        drop(owner);
        ids.push(session_id);
    }

    let taken: Vec<_> = ids
        .iter()
        .map(|session_id| owners.take_session(session_id))
        .collect();
    for (session_id, owner) in ids.iter().zip(taken.iter()) {
        let owner = owner.as_ref().unwrap_or_else(|| panic!("{session_id} 首次 take 必须摘出条目"));
        assert_eq!(
            Arc::strong_count(owner),
            1,
            "{session_id} 的 owner 摘出目录后必须只剩这一个引用（close 路径之外不得有长持有者）"
        );
    }
    for session_id in ids.iter().chain(std::iter::once(&"ses_WARMUP".to_string())) {
        assert!(
            owners.take_session(session_id).is_none(),
            "重复 take 是幂等 None，不是错误"
        );
    }

    let before = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();
    assert!(
        before >= baseline + SESSIONS,
        "take 出但未 drop 时泵任务必须仍存活（观察面自检：基线 {baseline}，应 >= {}，实得 {before}）",
        baseline + SESSIONS
    );

    drop(taken);
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    let after = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();
    assert_eq!(
        after, baseline,
        "{SESSIONS} 个 owner drop 后仍有基线 {baseline} 之外的泵任务存活：         take 出的 Arc drop 即应触发 SessionOwner::drop → pump_task.abort()         （MUST 铁闸 3：unload 后任务句柄立即 drop 回收）"
    );

    let revived = owners.get_or_create(&ids[0]);
    assert_eq!(revived.session_id(), ids[0]);
    drop(owners.take_session(&ids[0]));
    drop(lingering_lifecycles);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn pump_db_wait_yields_the_host_worker() {
    use std::time::Instant;

    use qaqh_session::owner::ToolSettlement;

    let dir = tempfile::tempdir().expect("tempdir");
    let owners = Arc::new(
        OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open owner directory db"),
    );
    owners
        .ensure_session("SES-YIELD", None, false)
        .expect("business row");
    let owner = owners.get_or_create("SES-YIELD");
    let lifecycle = owner.lifecycle();

    owner.start_turn("T-YIELD", None).await.expect("start turn");

    let db = Arc::clone(owners.db());
    let (gate_tx, gate_rx) = tokio::sync::oneshot::channel::<()>();
    let blocker = tokio::task::spawn_blocking(move || {
        db.read_blocking(move |_conn| {

            let _ = gate_tx.send(());
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok::<_, qaqh_session::db::DbError>(())
        })
    });
    gate_rx.await.expect("blocker holds the read connection");

    lifecycle.settled(
        "call-yield",
        "probe",
        None,
        ToolSettlement {
            call_id: "call-yield".into(),
            tool_name: "probe".into(),
            args_json: None,
            status: "succeeded",
            output_text: None,
            output_truncated: false,
            diff_text: None,
            metrics: None,
            code_delta: None,
            effects: vec![],
            view: None,
            failure: None,
            exec_session_id: None,
            interaction_id: None,
        },
    );

    let started = Instant::now();
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(150),
        "泵在等 DB 时占住了宿主 worker:60ms 计时任务实际 {elapsed:?} 才醒(容忍 150ms, \
         慢 DB 窗口 300ms)。泵内部对共享只读/写连接的等待必须是 `db.read/db.write` 的 \
         await 形态(等锁发生在阻塞池),不能是 `read_blocking/write_blocking`(在 worker 上等锁)",
    );

    blocker
        .await
        .expect("blocker join")
        .expect("blocker held the read connection cleanly");

    owner.flush().await.expect("flush barrier");
    let rows = owners
        .db()
        .read_blocking(|conn| {
            qaqh_session::db::tool_calls::tool_calls_by_ids(
                conn,
                "SES-YIELD",
                &["call-yield".to_string()],
            )
            .map_err(qaqh_session::db::DbError::from)
        })
        .expect("read tool_calls");
    assert!(
        rows.iter()
            .any(|call| call.call_id == "call-yield" && call.status == "succeeded"),
        "让出 worker 后泵仍须完成 Settle 落库"
    );
}
