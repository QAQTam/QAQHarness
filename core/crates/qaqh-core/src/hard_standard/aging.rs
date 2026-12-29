use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use qaqh_engine::{ExecSessionManager, QaqhService};
use qaqh_protocol::{
    BlockId, BlockKind, BlockView, ContentRef, ExecOutcomeView, ExecOutputSource, ExecSessionId,
    ExecSessionSnapshot, ExecSessionStateView, SessionEvent, SessionId, ToolCallId, ToolCallStatus,
    ToolCallView,
};
use qaqh_tool_core::ExecSessionId as CoreExecSessionId;
use qaqh_tool_core::v2::ArtifactBlobStore as _;
use qaqh_tool_exec::exec_session::capture::ExecOutputWatermark;
use qaqh_tool_exec::exec_session::{
    ExecSessionPublisher, ExecSessionResult, ExecSessionStart, ExecSessionView,
};

use super::MockProvider;
use super::concurrency::{ProcMemory, proc_memory, ptmx_fd_count};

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
                    backend_kind: "native".into(),
                    acp_agent_id: None,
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
                wire: qaqh_config_schema::provider::Wire::Chat,
                credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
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
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("provider_model_upsert");

    let revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config_schema::profile::ModelSelection {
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
        call: Box::new(ToolCallView {
            tool_call_id: ToolCallId::new(format!("call_hs03_{ordinal:08}")).expect("call id"),
            turn_id: None,
            tool_name: "exec_command".to_string(),
            description: None,
            target_summary: None,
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
        }),
    }
}

fn exec_session_updated(session_id: &SessionId, ordinal: usize) -> SessionEvent {
    SessionEvent::ExecSessionUpdated {
        session_id: session_id.clone(),
        exec: Box::new(ExecSessionSnapshot {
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
        }),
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
                matches!(stopped, qaqh_tool_exec::exec_session::StopResult::StopRequested),
                "第 {round} 轮取消必须真正请求停摆，实际 {stopped:?}"
            );
            manager
                .poll(qaqh_tool_exec::exec_session::ExecSessionPoll {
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
                block: Box::new(view),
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
