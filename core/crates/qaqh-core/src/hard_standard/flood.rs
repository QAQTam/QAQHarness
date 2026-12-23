use std::time::Duration;

use qaqh_protocol::SessionId;

use super::concurrency::proc_memory;
use super::{Harness, MockProvider, ScriptedReply};

const FLOOD_BYTES: u64 = 32 * 1024 * 1024;

const FLOOD_SESSION: &str = "01JHS03FLOODSESSION00000000";

const FLOOD_PATTERN: &[u8] = b"HS03-32MIB-FLOOD-PATTERN\n";

const MODEL_FACE_BUDGET: u64 = qaqh_engine::spill_gate::MODEL_FACE_BUDGET_BYTES;

const RSS_NET_MAX_BYTES: u64 = 128 * 1024 * 1024;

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

#[derive(Default)]
struct Census {
    frames: usize,
    delta_frames: usize,
    max_end_offset: u64,
    text_bytes: u64,
}

async fn drain_turn_census(events: &mut super::Events, budget: Duration) -> Census {
    let deadline = tokio::time::Instant::now() + budget;
    let mut census = Census::default();
    loop {
        let frame = match tokio::time::timeout_at(deadline, events.next_frame()).await {
            Ok(Ok(frame)) => frame,
            Ok(Err(error)) => panic!("会话事件流中断：{error:?}"),
            Err(_) => panic!("回合未在 {budget:?} 内收口，已收 {} 帧", census.frames),
        };
        let terminal = matches!(frame.event, qaqh_protocol::SessionEvent::TurnFinished { .. });
        census.frames += 1;
        if let qaqh_protocol::SessionEvent::ExecOutputDelta {
            end_offset, text, ..
        } = &frame.event
        {
            census.delta_frames += 1;
            census.max_end_offset = census.max_end_offset.max(*end_offset);
            census.text_bytes = census.text_bytes.saturating_add(text.len() as u64);
        }
        drop(frame);
        if terminal {
            return census;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hs03_32mib_exec_flood_spill_gate_bounds_rss_and_preserves_full_log() {
    let exec_args = serde_json::json!({
        "cmd": "stty -onlcr 2>/dev/null || true; yes HS03-32MIB-FLOOD-PATTERN | head -c 33554432",
        "timeout_ms": 120_000,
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
    let harness =
        Harness::start_with_config("permission_tier = 3\n\n[sandbox]\nenabled = false\n").await;
    harness.seed_chat_provider(&provider.url).await;
    harness.insert_session(FLOOD_SESSION, "hs03 flood");

    let session_id = SessionId::new(FLOOD_SESSION).expect("session id");
    let mut events = harness.attach(&session_id).await;
    let baseline = super::probe::snap();
    let peak_probe = super::probe::PeakProbe::start(Duration::from_millis(20));
    let before = proc_memory();
    harness
        .send_prompt(&session_id, "hs03-in-flood", "跑一次 32 MiB 洪峰")
        .await;
    let census = drain_turn_census(&mut events, Duration::from_secs(180)).await;
    let after = proc_memory();
    let peak = peak_probe.stop().await;
    let finished = super::probe::snap();
    drop(events);

    let delta = after.delta(before);
    println!("[hs03][probe] {}", baseline.line("基线"));
    println!(
        "[hs03][probe] 峰值 retained={} MiB（RssAnon={} MiB），采样 {} 次 / 20ms",
        super::probe::Snap::mib(peak.retained),
        super::probe::Snap::mib(peak.rss_anon),
        peak.samples
    );
    println!("[hs03][probe] {}", finished.line("收口"));
    println!(
        "[hs03][32MiB] RssAnon+VmSwap 净增 = {:.1} MiB（样本 {} 帧，上限 {} MiB）",
        delta as f64 / (1024.0 * 1024.0),
        census.frames,
        RSS_NET_MAX_BYTES / (1024 * 1024)
    );
    println!(
        "[hs03][probe] 边收边弃的 ExecOutputDelta 文本 = {} MiB（{} 帧）",
        super::probe::Snap::mib(census.text_bytes),
        census.delta_frames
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
    let delta_frames = census.delta_frames;
    assert!(
        delta_frames >= 2,
        "32 MiB 洪峰必须真的下发多帧 ExecOutputDelta，实际 {delta_frames} 帧"
    );
    let flood_bytes = census.max_end_offset;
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
