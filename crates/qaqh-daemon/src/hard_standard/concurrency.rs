use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use qaqh_engine::{ExecSessionManager, QaqhService};
use qaqh_protocol::{
    BlockId, BlockKind, BlockView, ContentRef, ControlRequest, ExecOutcomeView,
    ExecOutputSource, ExecSessionId,
    ExecSessionSnapshot, ExecSessionStateView, SessionEvent, SessionId, SessionRequest,
    SystemRequest, SystemResponse, ToolCallId, ToolCallStatus, ToolCallView,
};
use qaqh_tools::process::exec_session::capture::ExecOutputWatermark;
use qaqh_tool_core::ExecSessionId as CoreExecSessionId;
use qaqh_tool_core::v2::ArtifactBlobStore as _;
use qaqh_tools::process::exec_session::{
    ExecSessionPublisher, ExecSessionResult, ExecSessionStart, ExecSessionView,
};

use super::{Harness, MockProvider, ScriptedReply, drain_turn};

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
            assert!(peers >= 1, "控制探针必须报告至少一个在线 peer，实际 {peers}")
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

    let _ = harness.attach(&SessionId::new(ROOT_B).expect("root b id")).await;
    harness.shutdown().await;
}

const FLOOD_BYTES: u64 = 32 * 1024 * 1024;

const FLOOD_SESSION: &str = "01JHS03FLOODSESSION00000000";

const FLOOD_PATTERN: &[u8] = b"HS03-32MIB-FLOOD-PATTERN\n";

const MODEL_FACE_BUDGET: u64 = qaqh_engine::spill_gate::MODEL_FACE_BUDGET_BYTES;

const RSS_NET_MAX_BYTES: u64 = 128 * 1024 * 1024;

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

fn assert_flood_log_matches(path: &std::path::Path) -> u64 {
    use std::io::Read as _;

    let mut file = std::fs::File::open(path)
        .unwrap_or_else(|error| panic!("泄洪日志 {} 不可读：{error}", path.display()));
    let len = file.metadata().expect("日志元数据").len();
    assert_eq!(
        len, FLOOD_BYTES,
        "泄洪日志长度必须逐字节等于 {FLOOD_BYTES}，实际 {len}"
    );
    let mut offset = 0u64;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).expect("读泄洪日志");
        if read == 0 {
            break;
        }
        for (index, byte) in buffer[..read].iter().enumerate() {
            let position = offset + index as u64;
            let expected = FLOOD_PATTERN[(position % FLOOD_PATTERN.len() as u64) as usize];
            assert_eq!(
                *byte, expected,
                "泄洪日志在偏移 {position} 处与原文不一致（零截断丢失被破坏）"
            );
        }
        offset += read as u64;
    }
    assert_eq!(
        offset, FLOOD_BYTES,
        "泄洪日志实际可读字节数 {offset} 与声明的 {FLOOD_BYTES} 不符"
    );
    len
}

fn tool_message_content(request_body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(request_body).ok()?;
    value
        .get("messages")?
        .as_array()?
        .iter()
        .filter(|message| message.get("role").and_then(|role| role.as_str()) == Some("tool"))
        .find_map(|message| message.get("content")?.as_str().map(str::to_string))
}

fn notice_log_path(content: &str) -> std::path::PathBuf {
    let line = content
        .lines()
        .find(|line| line.trim_start().starts_with("路径: "))
        .unwrap_or_else(|| panic!("泄洪通告必须携带外置引用路径，实际正文：{content}"));
    std::path::PathBuf::from(line.trim_start().trim_start_matches("路径: ").trim())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hs03_32mib_exec_flood_spill_gate_bounds_rss_and_preserves_full_log() {
    let exec_args = serde_json::json!({
        "cmd": "yes HS03-32MIB-FLOOD-PATTERN | head -c 33554432",
        "tty": false,
        "timeout_ms": 120_000,
        "max_output_chars": 200_000,
    })
    .to_string();
    let tool_frames = vec![
        ScriptedReply::tool_call(0, "call-hs03-flood", "exec_command", &exec_args),
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n"
            .to_string(),
        "data: [DONE]\n\n".to_string(),
    ];
    let final_frames = vec![ScriptedReply::text("32 MiB 洪峰已收口。")]
        .into_iter()
        .chain(ScriptedReply::chat_stop())
        .collect();

    let provider = MockProvider::start(vec![
        ScriptedReply::sse(tool_frames, Duration::from_millis(2)),
        ScriptedReply::sse(final_frames, Duration::from_millis(2)),
    ])
    .await;
    let harness = Harness::start().await;
    harness.seed_chat_provider(&provider.url).await;
    harness.insert_session(FLOOD_SESSION, "hs03 flood");

    let session_id = SessionId::new(FLOOD_SESSION).expect("session id");
    let mut events = harness.attach(&session_id).await;
    let before = proc_memory();
    harness
        .send_prompt(&session_id, "hs03-in-flood", "跑一次 32 MiB 洪峰")
        .await;
    let frames = drain_turn(&mut events, Duration::from_secs(180)).await;
    let after = proc_memory();
    drop(events);

    let delta = after.delta(before);
    println!(
        "[hs03][32MiB] RssAnon+VmSwap 净增 = {:.1} MiB（样本 {} 帧，上限 {} MiB）",
        delta as f64 / (1024.0 * 1024.0),
        frames.len(),
        RSS_NET_MAX_BYTES / (1024 * 1024)
    );

    let bodies = provider
        .requests
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    assert_eq!(
        bodies.len(),
        2,
        "32 MiB 洪峰必须经两次真实供应商往返（工具卡 → 终态回答），实际 {}",
        bodies.len()
    );
    let model_face = tool_message_content(&bodies[1])
        .expect("第二次供应商请求必须携带工具结果（模型面真值源）");
    println!(
        "[hs03][32MiB] 模型面 {} B，首行 = {:?}",
        model_face.len(),
        model_face.lines().take(2).collect::<Vec<_>>().join(" / ")
    );
    let delta_frames = frames
        .iter()
        .filter(|frame| matches!(&frame.event, qaqh_protocol::SessionEvent::ExecOutputDelta { .. }))
        .count();
    assert!(
        delta_frames >= 2,
        "32 MiB 洪峰必须真的下发多帧 ExecOutputDelta，实际 {delta_frames} 帧"
    );
    let mut flood_bytes = 0u64;
    for frame in &frames {
        if let qaqh_protocol::SessionEvent::ExecOutputDelta { end_offset, .. } = &frame.event
        {
            flood_bytes = flood_bytes.max(*end_offset);
        }
    }
    println!(
        "[hs03][32MiB] 线缆 ExecOutputDelta {delta_frames} 帧，水位 {flood_bytes} B（进程未停、界面不受影响）"
    );
    assert!(
        flood_bytes > 0,
        "ExecOutputDelta 的偏移水位必须真实推进，实际 {flood_bytes} B"
    );
    assert!(
        model_face.contains("[exec 模型面泄洪 · ADR-0035]"),
        "模型面必须收到泄洪通告，实际：{model_face}"
    );
    assert!(
        model_face.len() as u64 <= MODEL_FACE_BUDGET,
        "模型面输出越界：{} B > {MODEL_FACE_BUDGET} B 预算",
        model_face.len()
    );
    let log_path = notice_log_path(&model_face);
    let logged = assert_flood_log_matches(&log_path);
    println!(
        "[hs03][32MiB] 模型面 {} B（预算 {MODEL_FACE_BUDGET} B），外置日志 {} B 逐字节相等：{}",
        model_face.len(),
        logged,
        log_path.display()
    );

    assert!(
        delta < RSS_NET_MAX_BYTES,
        "32 MiB 洪峰净增匿名内存 {delta} B 越过 {RSS_NET_MAX_BYTES} B 上限"
    );

    harness.shutdown().await;
}

const AGING_SESSIONS: usize = 20;

const AGING_ROUNDS: usize = 1_000;

const AGING_WORKERS: usize = 4;

const AGING_EVENTS: usize = 50_000;

const AGING_BLOBS: usize = 64;

const AGING_BLOB_BYTES: usize = 512 * 1024;

const AGING_PEAK_MAX_BYTES: u64 = 90 * 1024 * 1024;

const AGING_SLOPE_MAX_BYTES: u64 = 12 * 1024 * 1024;

const AGING_WALL_MAX_MS: u128 = 60_000;

const AGING_IDLE_SECS: u64 = 1;

#[derive(Debug)]
struct AgingPublisher {
    exec_sessions: AtomicUsize,
}

impl ExecSessionPublisher for AgingPublisher {
    fn upsert(&self, _view: ExecSessionView) {}

    fn output(
        &self,
        _exec_session_id: &CoreExecSessionId,
        _start_offset: u64,
        _end_offset: u64,
        _source: ExecOutputSource,
        _text: String,
        _watermark: &ExecOutputWatermark,
        _stream_dropped_bytes: u64,
    ) {
    }

    fn finish(&self, _view: ExecSessionView, _transcript: String, _truncated: bool) {
        self.exec_sessions.fetch_add(1, Ordering::SeqCst);
    }
}

fn aging_session_id(index: usize) -> String {
    format!("01JHS03AGINGSESSION{index:08}")
}

fn aging_request(owner: &str, command: &str, tty: bool, timeout_ms: Option<u64>) -> ExecSessionStart {
    ExecSessionStart {
        owner_session_id: owner.to_string(),
        origin_turn_id: "turn-hs03-aging".to_string(),
        origin_call_id: format!("call-hs03-aging-{}", std::process::id()),
        command: command.to_string(),
        cwd: None,
        argv: vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            command.to_string(),
        ],
        env: Vec::new(),
        tty,
        timeout_ms,
        yield_time_ms: 10_000,
        max_output_bytes: 8 * 1024,
        cancellation: Arc::new(AtomicBool::new(false)),
        sandbox_spec: None,
    }
}

fn seed_aging_session(service: &QaqhService, session_id: &str) {
    let session_id = session_id.to_string();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id,
                    parent_session_id: None,
                    title: "hs03 aging".into(),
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
        })
        .expect("seed aging session");
}

async fn seed_aging_provider(service: &QaqhService, base_url: &str) {
    use qaqh_engine::service::providers::{ProviderUpsertDto, SecretWrite};

    let revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_upsert(
            "hs03-aging-provider",
            &ProviderUpsertDto {
                name: "HS03 Aging Provider".to_string(),
                base_url: base_url.to_string(),
                wire: qaqh_config::provider::Wire::Chat,
                credential: qaqh_config::provider::CredentialSource::ApiKey,
                api_key: SecretWrite::Set("sk-hs03-aging".to_string()),
                headers: Default::default(),
                compat: None,
            },
            Some(revision),
        )
        .await
        .expect("provider_upsert");

    let revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_model_upsert(
            "hs03-aging-provider",
            "hs03-aging-model",
            Some(revision),
            qaqh_config::profile::ModelDef::default(),
        )
        .await
        .expect("provider_model_upsert");

    let revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config::profile::ModelSelection {
                provider_id: "hs03-aging-provider".into(),
                model_id: "hs03-aging-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("set_default_model_selection");
}

fn answer_delta(session_id: &SessionId, ordinal: usize) -> SessionEvent {
    SessionEvent::AnswerDelta {
        session_id: session_id.clone(),
        block_id: BlockId::new(format!("block_hs03_{ordinal:08}")).expect("block id"),
        text: format!("hs03 老化分片 {ordinal} ✓"),
    }
}

fn tool_call_updated(session_id: &SessionId, ordinal: usize) -> SessionEvent {
    SessionEvent::ToolCallUpdated {
        session_id: session_id.clone(),
        call: ToolCallView {
            tool_call_id: ToolCallId::new(format!("call_hs03_{ordinal:08}")).expect("call id"),
            turn_id: None,
            tool_name: "exec_command".to_string(),
            status: ToolCallStatus::Succeeded,
            started_at_ms: ordinal as u64,
            finished_at_ms: Some(ordinal as u64 + 1),
            args: None,
            output: None,
            output_truncated: false,
            diff: None,
            code_delta: None,
            metrics: None,
            exec_session_id: None,
            interaction_id: None,
            effects: Vec::new(),
            view: None,
            failure: None,
        },
    }
}

fn exec_session_updated(session_id: &SessionId, ordinal: usize) -> SessionEvent {
    SessionEvent::ExecSessionUpdated {
        session_id: session_id.clone(),
        exec: ExecSessionSnapshot {
            exec_session_id: ExecSessionId::new(format!("execs_hs03_{ordinal:08}"))
                .expect("exec id"),
            command: "printf hs03-aging".to_string(),
            tty: ordinal % 2 == 0,
            finished: true,
            exit_code: Some(0),
            next_offset: 16,
            output: None,
            state: ExecSessionStateView::Finished {
                outcome: ExecOutcomeView::Exited { exit_code: 0 },
            },
            owner_session_id: session_id.clone(),
            origin_turn_id: None,
            origin_call_id: None,
            cwd: None,
            started_at_ms: ordinal as u64,
            finished_at_ms: Some(ordinal as u64 + 1),
            output_preview: "hs03 aging".to_string(),
            preview_start_offset: 0,
            output_complete: true,
            capture_omitted_bytes: 0,
            stream_dropped_bytes: 0,
        },
    }
}

fn timeline_block(
    session_id: &SessionId,
    session_index: usize,
    ordinal: usize,
) -> (qaqh_session::db::timeline::NewBlock, BlockView) {
    let block_id = format!("block_hs03_tl_{session_index:04}_{ordinal:08}");
    let text = format!("hs03 老化落库块 {ordinal}");
    let row = qaqh_session::db::timeline::NewBlock {
        block_id: block_id.clone(),
        session_id: session_id.as_str().to_string(),
        turn_id: None,
        kind: "answer".to_string(),
        text: Some(text.clone()),
        call_id: None,
        payload_json: serde_json::json!({
            "content": { "inline": { "text": text } }
        })
        .to_string(),
    };
    let view = BlockView {
        block_id: BlockId::new(block_id).expect("block id"),
        turn_id: None,
        ord: ordinal as u64 + 1,
        kind: BlockKind::Answer,
        content: ContentRef::Inline { text },
        tool_call_id: None,
        created_at_ms: ordinal as u64,
        actor: None,
        purpose: None,
        model: None,
        usage: None,
        generated_ms: None,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    };
    (row, view)
}

fn sample_slot() -> &'static std::sync::Mutex<Vec<(usize, ProcMemory)>> {
    static SAMPLES: std::sync::OnceLock<std::sync::Mutex<Vec<(usize, ProcMemory)>>> =
        std::sync::OnceLock::new();
    SAMPLES.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn record_sample(round: usize) {
    if round != 200 && round != AGING_ROUNDS {
        return;
    }
    let memory = proc_memory();
    sample_slot()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push((round, memory));
}

fn exec_round(
    manager: &ExecSessionManager,
    publisher: &Arc<dyn ExecSessionPublisher>,
    owner: &str,
    round: usize,
) -> ExecSessionResult {
    match round % 40 {
        0 => {
            let mut request = aging_request(owner, "sleep 5", false, None);
            request.yield_time_ms = 250;
            let started = manager
                .start(request, Arc::clone(publisher))
                .expect("cancelled exec must start");
            let exec_session_id = started.exec_session_id.clone().expect("exec id");
            let stopped = manager.stop(owner, &exec_session_id, qaqh_protocol::ExecStopReason::UserStop);
            assert!(
                matches!(stopped, qaqh_tools::process::exec_session::StopResult::StopRequested),
                "第 {round} 轮取消必须真正请求停摆，实际 {stopped:?}"
            );
            manager
                .poll(qaqh_tools::process::exec_session::ExecSessionPoll {
                    exec_session_id,
                    owner_session_id: owner.to_string(),
                    chars: String::new(),
                    yield_time_ms: 5_000,
                    max_output_bytes: 8 * 1024,
                    cancellation: Arc::new(AtomicBool::new(false)),
                })
                .expect("cancelled exec must settle")
        }
        1..=3 => manager
            .start(
                aging_request(owner, "sleep 5", false, Some(40)),
                Arc::clone(publisher),
            )
            .expect("timeout exec must start"),
        _ => {
            let tty = round % 8 == 0;
            manager
                .start(
                    aging_request(owner, "printf hs03-aging-ok", tty, None),
                    Arc::clone(publisher),
                )
                .expect("short exec must start")
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hs03_100h_aging_memory_and_fd_plateau() {
    let wall_start = Instant::now();
    let dir = tempfile::tempdir().expect("aging tempdir");
    let env = super::EnvGuard::acquire(dir.path());
    let provider = MockProvider::start(Vec::new()).await;
    let service = QaqhService::init(dir.path().to_path_buf());
    seed_aging_provider(&service, &provider.url).await;
    for index in 0..AGING_SESSIONS {
        seed_aging_session(&service, &aging_session_id(index));
    }
    for index in 0..AGING_SESSIONS {
        service
            .resume_session(&aging_session_id(index))
            .await
            .unwrap_or_else(|error| panic!("resume {}: {error}", aging_session_id(index)));
        assert!(
            service
                .root_directory()
                .tree_registry(&aging_session_id(index))
                .is_some(),
            "老化会话 {} 必须在压测前真实装载（否则卸载断言形同虚设）",
            aging_session_id(index)
        );
    }
    println!("[hs03][100h] 装载完成 {} ms", wall_start.elapsed().as_millis());

    let artifacts = qaqh_tool_core::v2::DiskArtifactBlobStore::new(dir.path().join("artifacts"));
    let mut blob_refs = Vec::with_capacity(AGING_BLOBS);
    for index in 0..AGING_BLOBS {
        let mut payload = vec![b'#'; AGING_BLOB_BYTES];
        payload[..8].copy_from_slice(&(index as u64).to_le_bytes());
        let reference = artifacts
            .put(&payload, "application/octet-stream")
            .expect("blob put");
        match reference {
            qaqh_tool_core::v2::ContentRef2::Blob { hash, len } => {
                assert_eq!(len, AGING_BLOB_BYTES as u64, "blob 长度必须真实落盘");
                blob_refs.push((hash, payload));
            }
            other => panic!("512 KiB 载荷必须外置成 blob 引用，实际 {other:?}"),
        }
    }
    assert_eq!(
        artifacts.resident_bytes(),
        0,
        "内容寻址 blob store 不允许把载荷驻留内存"
    );
    let (sample_hash, sample_payload) = blob_refs.last().expect("blob sample").clone();
    let readback = artifacts.get(&sample_hash).expect("blob get");
    assert_eq!(readback, sample_payload, "blob 回读必须逐字节等于原载荷");
    let externalized = qaqh_tool_core::v2::extern_text_if_large(
        String::from_utf8(vec![b'x'; AGING_BLOB_BYTES]).expect("ascii"),
        &artifacts,
    )
    .expect("模型面外置");
    assert!(
        matches!(externalized, qaqh_tool_core::v2::ContentRef2::Blob { .. }),
        "512 KiB 模型面文本必须外置成 blob 引用，实际 {externalized:?}"
    );

    println!("[hs03][100h] blob 阶段完成 {} ms", wall_start.elapsed().as_millis());
    let owners: Vec<Arc<qaqh_session::owner::SessionOwner>> = (0..AGING_SESSIONS)
        .map(|index| service.owners().get_or_create(&aging_session_id(index)))
        .collect();
    let per_session = AGING_EVENTS / AGING_SESSIONS;
    let mut published = 0usize;
    for (index, owner) in owners.iter().enumerate() {
        let session_id = SessionId::new(aging_session_id(index)).expect("session id");
        let timeline_count = 200usize;
        let answer_count = 800usize;
        let tool_count = 1_200usize;
        let exec_count = per_session - timeline_count - answer_count - tool_count;
        for ordinal in 0..answer_count {
            owner.publish_now(answer_delta(&session_id, published + ordinal));
        }
        published += answer_count;
        for ordinal in 0..tool_count {
            owner.publish_now(tool_call_updated(&session_id, published + ordinal));
        }
        published += tool_count;
        for ordinal in 0..exec_count {
            owner.publish_now(exec_session_updated(&session_id, published + ordinal));
        }
        published += exec_count;
        let rows: Vec<_> = (0..timeline_count)
            .map(|ordinal| timeline_block(&session_id, index, ordinal).0)
            .collect();
        service
            .owners()
            .db()
            .write_blocking(move |conn| {
                for row in &rows {
                    qaqh_session::db::timeline::append_block(conn, row)
                        .map_err(qaqh_session::db::DbError::from)?;
                }
                Ok::<(), qaqh_session::db::DbError>(())
            })
            .expect("append aging timeline blocks");
        for ordinal in 0..timeline_count {
            let (_, view) = timeline_block(&session_id, index, ordinal);
            owner.publish_now(SessionEvent::TimelineAppended {
                session_id: session_id.clone(),
                block: view,
            });
        }
        published += timeline_count;
    }
    assert_eq!(
        published, AGING_EVENTS,
        "老化必须真的推入 {AGING_EVENTS} 帧流式事件，实际 {published}"
    );

    println!("[hs03][100h] 事件阶段完成 {} ms", wall_start.elapsed().as_millis());
    let manager = Arc::new(ExecSessionManager::new());
    let aging = Arc::new(AgingPublisher {
        exec_sessions: AtomicUsize::new(0),
    });
    let publisher: Arc<dyn ExecSessionPublisher> = aging.clone();
    let ptmx_baseline = ptmx_fd_count();
    let rounds = Arc::new(AtomicUsize::new(0));
    let terminal = Arc::new(AtomicUsize::new(0));
    let per_worker = AGING_ROUNDS / AGING_WORKERS;
    let mut workers = Vec::with_capacity(AGING_WORKERS);
    for worker in 0..AGING_WORKERS {
        let manager = Arc::clone(&manager);
        let publisher = Arc::clone(&publisher);
        let rounds = Arc::clone(&rounds);
        let terminal = Arc::clone(&terminal);
        workers.push(tokio::task::spawn_blocking(move || {
            for local in 0..per_worker {
                let round = worker * per_worker + local;
                let owner = aging_session_id(round % AGING_SESSIONS);
                let result = exec_round(&manager, &publisher, &owner, round);
                assert!(
                    result.exit_code.is_some() || result.cancelled || result.timed_out,
                    "第 {round} 轮 exec 必须收口到终态，实际 outcome={:?}",
                    result.outcome
                );
                terminal.fetch_add(1, Ordering::SeqCst);
                let done = rounds.fetch_add(1, Ordering::SeqCst) + 1;
                record_sample(done);
            }
        }));
    }
    for worker in workers {
        worker.await.expect("aging worker must finish");
    }
    assert_eq!(
        terminal.load(Ordering::SeqCst),
        AGING_ROUNDS,
        "老化必须真的跑满 {AGING_ROUNDS} 次短命 exec"
    );
    assert_eq!(
        aging.exec_sessions.load(Ordering::SeqCst),
        AGING_ROUNDS,
        "每次 exec 都必须经真实 publisher 收口"
    );

    println!("[hs03][100h] exec 阶段完成 {} ms", wall_start.elapsed().as_millis());
    let samples = sample_slot()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    assert_eq!(samples.len(), 2, "必须在第 200 轮与第 1000 轮各采样一次");
    let round_200 = samples
        .iter()
        .find(|(round, _)| *round == 200)
        .expect("round 200 sample")
        .1;
    let round_1000 = samples
        .iter()
        .find(|(round, _)| *round == AGING_ROUNDS)
        .expect("round 1000 sample")
        .1;
    let peak = round_200.total().max(round_1000.total());
    let slope = round_1000.total().saturating_sub(round_200.total());
    println!(
        "[hs03][100h] round200={:.1} MiB round1000={:.1} MiB peak={:.1} MiB 斜率={:.2} MiB",
        round_200.total() as f64 / 1048576.0,
        round_1000.total() as f64 / 1048576.0,
        peak as f64 / 1048576.0,
        slope as f64 / 1048576.0
    );

    let ptmx_after = ptmx_fd_count();
    assert_eq!(
        ptmx_after, ptmx_baseline,
        "/dev/ptmx 净增量必须为 0（基线 {ptmx_baseline}，实测 {ptmx_after}）"
    );

    for index in 0..AGING_SESSIONS {
        let owner = aging_session_id(index);
        let views = manager.list(&owner);
        assert!(
            views.iter().all(|view| view.is_terminal()),
            "会话 {owner} 仍有未收口的 exec 会话"
        );
    }

    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let unloaded = service.unload_idle_sessions(AGING_IDLE_SECS);
    assert!(
        !unloaded.is_empty(),
        "空闲卸载必须真实回收会话，实际 {unloaded:?}"
    );
    let (_, activities) = service.activity_snapshot();
    assert!(
        activities.is_empty(),
        "空闲卸载后活跃 RootDirectory 根数必须为 0，实际 {}",
        activities.len()
    );
    for index in 0..AGING_SESSIONS {
        let owner = aging_session_id(index);
        assert!(
            service.root_directory().tree_registry(&owner).is_none(),
            "会话 {owner} 的根树在空闲卸载后仍然活跃"
        );
        assert!(
            service.owners().peek(&owner).is_none(),
            "会话 {owner} 的 SessionOwner 在空闲卸载后仍然驻留（无订阅者计数非 0）"
        );
    }

    for index in 0..AGING_SESSIONS {
        let owner = aging_session_id(index);
        manager
            .shutdown_session(&owner)
            .unwrap_or_else(|error| panic!("shutdown_session({owner}): {error}"));
        assert!(
            manager.list(&owner).is_empty(),
            "会话 {owner} 的 ExecSessionManager 终态记录未释放（Capture 残余非 0）"
        );
    }
    manager.shutdown();

    println!(
        "[hs03][100h] exec={AGING_ROUNDS} 帧={AGING_EVENTS} blob={AGING_BLOBS}×{} KiB 墙钟={} ms",
        AGING_BLOB_BYTES / 1024,
        wall_start.elapsed().as_millis()
    );
    assert!(
        wall_start.elapsed().as_millis() < AGING_WALL_MAX_MS,
        "加速老化墙钟必须保持在 {} ms 以内，实际 {} ms",
        AGING_WALL_MAX_MS,
        wall_start.elapsed().as_millis()
    );
    assert!(
        peak < AGING_PEAK_MAX_BYTES,
        "老化峰值 RssAnon+VmSwap {peak} B 越过 {AGING_PEAK_MAX_BYTES} B 上限"
    );
    assert!(
        slope < AGING_SLOPE_MAX_BYTES,
        "后 800 轮匿名内存增长 {slope} B 越过 {AGING_SLOPE_MAX_BYTES} B 斜率上限（非水平平台）"
    );

    drop(env);
}
