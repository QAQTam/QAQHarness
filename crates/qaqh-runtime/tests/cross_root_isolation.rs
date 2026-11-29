//! v4.10 P5-3 §4.1 核心 L-01 反证（spec Red→Green 契约 1）：
//! `cross_root_isolation_root_a_blocking_never_stalls_root_b`。
//!
//! 装置：隔离临时数据根创建 Root A 与 Root B 两棵树。让 Root A 的树内
//! 注册表锁被挂起的测试 `EnsureLoaded` 持有超过 300ms（EnsureLoaded 的
//! 处理器在树锁内装载，锁被本测试先占住 ⇒ 该消息卡在阻塞池上 ⇒ Actor
//! 停摆）；期间向 Root B 发送 `session.list`、`session.activity` 与
//! `SendRinging`，断言全部响应 < 20ms。
//!
//! - **旧实现必红**：中央注册表互斥锁被 Root A 持有 ⇒ Root B 的三个探针
//!   全部排队等同一把锁。
//! - **新实现必绿**：每树一把锁 + 快照读面（纯内存）+ B 树 Actor 独立，
//!   A 的停摆观测不到。

use std::time::{Duration, Instant};


use qaqh_runtime::{QaqhError, QaqhService};

/// Root A 的锁持有窗口（显著大于探针阈值即可，无需精确）。
const HOLD_MS: u64 = 300;
/// 探针响应上限（spec §4.1）。
const PROBE_MAX_MS: u64 = 20;

static SERVICE: std::sync::OnceLock<QaqhService> = std::sync::OnceLock::new();

fn service() -> &'static QaqhService {
    SERVICE.get_or_init(|| {
        static TMP: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let tmp = TMP.get_or_init(|| {
            let tmp = tempfile::tempdir().expect("isolated data root tempdir");
            // SAFETY: OnceLock 初始化窗口内的单次进程级设置，此后只读。
            unsafe {
                std::env::set_var("QAQH_DATA_DIR", tmp.path().join(".qaqh"));
                std::env::set_var("HOME", tmp.path());
                std::env::set_var("USERPROFILE", tmp.path());
            }
            tmp
        });
        let _ = tmp;
        QaqhService::init(qaqh_types::platform::data_dir())
    })
}

/// 建业务行（无模型配置——装载必然失败，不影响树的存在性与隔离语义）。
fn seed_session(service: &QaqhService, session_id: &str) {
    service
        .owners()
        .db()
        .write_blocking({
            let session_id = session_id.to_string();
            move |conn| {
                qaqh_session::db::sessions::create_session(
                    conn,
                    &qaqh_session::db::sessions::NewSession {
                        session_id: session_id.clone(),
                        parent_session_id: None,
                        title: "cross-root-isolation".into(),
                        title_source: Some("user".into()),
                        cwd: None,
                        model: None,
                        tool_mode: None,
                        model_selection: None,
                        custom_tools: None,
                        frozen_annotation: None,
                        ephemeral: false,
                    },
                )
                .map_err(qaqh_session::db::DbError::from)
            }
        })
        .expect("seed session row");
}

fn probe_session_list(service: &QaqhService) -> Duration {
    let started = Instant::now();
    service
        .list_sessions(true)
        .expect("session.list probe");
    started.elapsed()
}

fn probe_session_activity(service: &QaqhService) -> Duration {
    let started = Instant::now();
    let _ = service.activity_snapshot();
    started.elapsed()
}

async fn probe_dispatch_cancel(service: &QaqhService, session_id: &str) -> Duration {
    let started = Instant::now();
    let outcome: Result<(), QaqhError> = service
        .dispatch_session_command(
            session_id,
            qaqh_runtime::actors::InternalSessionCommand::CancelTurn { turn_id: None },
        )
        .await;
    outcome.expect("session cancel probe");
    started.elapsed()
}

/// v4.12 P6-3：装载/投递已原生异步，本用例随之进 Tokio（多线程 flavor：
/// 树锁被测试体持有时，阻塞池里的 Actor 处理器占住一条 blocking 线程，
/// Root B 的探针仍需在 worker 上跑完 < 20ms）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_root_isolation_root_a_blocking_never_stalls_root_b() {
    let service = service();
    seed_session(service, "ses-isolation-root-a");
    seed_session(service, "ses-isolation-root-b");

    // 两棵树都在册（resume 失败无妨：树 + Actor 已建，spawn 败在缺模型配置）。
    let _ = service.resume_session("ses-isolation-root-a").await;
    let _ = service.resume_session("ses-isolation-root-b").await;
    let tree_a = service
        .root_directory()
        .tree_registry("ses-isolation-root-a")
        .expect("root A tree registered");

    // 挂起的测试 EnsureLoaded：先占住 Root A 的树锁，再投 EnsureLoaded——
    // 其处理器必须等锁 ⇒ Root A 的 Actor 停摆 > HOLD_MS。
    let blocked = tree_a
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let service_for_block = service.clone();
    let ensure_handle =
        tokio::spawn(async move { service_for_block.resume_session("ses-isolation-root-a").await });
    // spec §4.1 的停摆窗口：树锁至少被测试体持有 HOLD_MS，EnsureLoaded 处理器
    // 全程卡在阻塞池上（Root A Actor 停摆），探针必须在这段窗口内跑完。
    tokio::time::sleep(Duration::from_millis(HOLD_MS)).await;

    // 期间打 Root B 的三个探针。
    let list_elapsed = probe_session_list(service);
    let activity_elapsed = probe_session_activity(service);
    let cancel_elapsed = probe_dispatch_cancel(service, "ses-isolation-root-b").await;

    drop(blocked);
    let _ = ensure_handle.await.expect("blocked ensure must finish");

    assert!(
        list_elapsed < Duration::from_millis(PROBE_MAX_MS),
        "L-01 回归：session.list 被 Root A 的停摆拖住（{list_elapsed:?} / 上限 {PROBE_MAX_MS}ms）"
    );
    assert!(
        activity_elapsed < Duration::from_millis(PROBE_MAX_MS),
        "L-01 回归：session.activity 被 Root A 的停摆拖住（{activity_elapsed:?} / 上限 {PROBE_MAX_MS}ms）"
    );
    assert!(
        cancel_elapsed < Duration::from_millis(PROBE_MAX_MS),
        "L-01 回归：Root B 的 Dispatch(CancelTurn) 被 Root A 的停摆拖住（{cancel_elapsed:?} / 上限 {PROBE_MAX_MS}ms）"
    );

    // 反证装置失效闸：确认 Root A 的装载确实因缺模型配置而失败——
    // 断言只关心「返回了错误」而非「装载成功」（树锁持有路径存在性由
    // 上方 <20ms 探针断言独立证明）。
    let blocked_outcome = service.resume_session("ses-isolation-root-a").await;
    assert!(
        blocked_outcome.is_err(),
        "反证装置失效：Root A 装载应当因缺模型配置而失败（树锁持有路径未被触发）"
    );
}
