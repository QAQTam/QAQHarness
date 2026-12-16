use std::time::{Duration, Instant};

use qaqh_protocol::{ControlRequest, SessionId, SessionRequest, SystemRequest, SystemResponse};

use super::{Harness, MockProvider};

const ROOT_A: &str = "01JHS03PERROOTA0000000000";
const ROOT_B: &str = "01JHS03PERROOTB0000000000";

const STALL_HOLD: Duration = Duration::from_millis(300);

const PROBE_MAX: Duration = Duration::from_millis(20);

const PROBE_REPEATS: usize = 5;

fn worst(elapsed: &mut Duration, sample: Duration) {
    if sample > *elapsed {
        *elapsed = sample;
    }
}

async fn timed_list(harness: &Harness) -> Duration {
    let started = Instant::now();
    let listed = harness
        .client
        .call(ControlRequest::Session(SessionRequest::List {
            include_archived: true,
        }))
        .await
        .expect("Root B 的 session.list 必须被接受");
    let elapsed = started.elapsed();
    assert!(
        matches!(&listed, qaqh_protocol::ControlResponse::Session(_)),
        "session.list 必须回执会话域响应，实际 {listed:?}"
    );
    elapsed
}

async fn timed_create(harness: &Harness, title: &str) -> Duration {
    let started = Instant::now();
    let created = harness
        .client
        .call(ControlRequest::Session(SessionRequest::Create {
            title: Some(title.to_string()),
            cwd: None,
            tool_mode: None,
            model_selection: None,
            custom_tools: None,
            handoff_from: None,
            backend: None,
        }))
        .await
        .expect("Root B 的 session.create 必须被接受");
    let elapsed = started.elapsed();
    assert!(
        matches!(&created, qaqh_protocol::ControlResponse::Session(_)),
        "session.create 必须回执会话域响应，实际 {created:?}"
    );
    elapsed
}

async fn timed_health(harness: &Harness) -> Duration {
    let started = Instant::now();
    let health = harness
        .client
        .call(ControlRequest::System(SystemRequest::Health))
        .await
        .expect("控制探针必须被接受");
    let elapsed = started.elapsed();
    match health {
        qaqh_protocol::ControlResponse::System(SystemResponse::Health { peers, .. }) => {
            assert!(
                peers >= 1,
                "控制探针必须报告至少一个在线 peer，实际 {peers}"
            )
        }
        other => panic!("控制探针必须回执 Health，实际 {other:?}"),
    }
    elapsed
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hs03_per_root_zero_stall_and_v3_guard_matrix() {
    let provider = MockProvider::start(Vec::new()).await;
    let harness = Harness::start().await;
    harness.seed_chat_provider(&provider.url).await;
    harness.insert_session(ROOT_A, "hs03 root a");
    harness.insert_session(ROOT_B, "hs03 root b");

    let service = harness.service.clone();
    let _ = service.resume_session(ROOT_A).await;
    let _ = service.resume_session(ROOT_B).await;

    let tree_a = service
        .root_directory()
        .tree_registry(ROOT_A)
        .expect("Root A 的树必须已注册（否则停摆反证装置失效）");

    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let warmup_list = timed_list(&harness).await;
    let warmup_create = timed_create(&harness, "hs03 warmup create").await;
    let warmup_health = timed_health(&harness).await;
    println!(
        "[hs03][L-01] 预热（无停摆）：list={warmup_list:?} create={warmup_create:?} health={warmup_health:?}"
    );
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _guard = tree_a
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = held_tx.send(());
        let _ = release_rx.recv();
    });
    held_rx.recv().expect("Root A 树锁必须由停摆线程持有");

    let blocked_resume = {
        let service = service.clone();
        tokio::spawn(async move { service.resume_session(ROOT_A).await })
    };
    tokio::time::sleep(STALL_HOLD).await;

    assert!(
        !blocked_resume.is_finished(),
        "反证装置失效：Root A 在持锁 {STALL_HOLD:?} 期间应当仍被拖住"
    );

    let mut list_worst = Duration::ZERO;
    let mut create_worst = Duration::ZERO;
    let mut health_worst = Duration::ZERO;
    for round in 0..PROBE_REPEATS {
        let list = timed_list(&harness).await;
        let create = timed_create(&harness, &format!("hs03 root b create {round}")).await;
        let health = timed_health(&harness).await;
        println!(
            "[hs03][L-01] 停摆采样 round={round} list={list:?} create={create:?} health={health:?}"
        );
        worst(&mut list_worst, list);
        worst(&mut create_worst, create);
        worst(&mut health_worst, health);
    }

    release_tx.send(()).expect("释放 Root A 树锁");
    holder.join().expect("停摆线程必须干净退出");
    let _ = blocked_resume.await.expect("被拖住的 resume 必须收口");

    assert!(
        list_worst < PROBE_MAX,
        "L-01 回归：Root B 的 session.list 被 Root A 停摆拖住（最差 {list_worst:?} / 上限 {PROBE_MAX:?}）"
    );
    assert!(
        health_worst < PROBE_MAX,
        "L-01 回归：控制探针被 Root A 停摆拖住（最差 {health_worst:?} / 上限 {PROBE_MAX:?}）"
    );
    assert!(
        create_worst < warmup_create + PROBE_MAX,
        "L-01 回归：Root A 停摆给 Root B 的 session.create 附加了超出 {PROBE_MAX:?} 的等待（停摆最差 {create_worst:?} / 无停摆基线 {warmup_create:?}）"
    );

    let _ = harness
        .attach(&SessionId::new(ROOT_B).expect("root b id"))
        .await;
    harness.shutdown().await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProcMemory {
    rss_anon_bytes: u64,
    vm_swap_bytes: u64,
}

impl ProcMemory {
    pub(crate) fn total(self) -> u64 {
        self.rss_anon_bytes.saturating_add(self.vm_swap_bytes)
    }

    pub(crate) fn delta(self, before: Self) -> u64 {
        self.total().saturating_sub(before.total())
    }
}

pub(crate) fn proc_memory() -> ProcMemory {
    let status = std::fs::read_to_string("/proc/self/status").expect("读取 /proc/self/status");
    let field = |name: &str| -> u64 {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or_else(|| panic!("{name} 缺失，无法度量匿名内存"))
            .saturating_mul(1024)
    };
    ProcMemory {
        rss_anon_bytes: field("RssAnon:"),
        vm_swap_bytes: field("VmSwap:"),
    }
}

pub(crate) fn ptmx_fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .expect("读取 /proc/self/fd")
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter(|target| target == std::path::Path::new("/dev/ptmx"))
        .count()
}
