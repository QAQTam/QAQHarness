
use std::time::Duration;

use qaqh_protocol::{BlockKind, ContentRef, SessionEvent, SessionId};

use super::{
    Harness, MockProvider, ScriptedReply, concat_answer, concat_reasoning, drain_prompt_turn,
    drain_turn,
};

const ANSWER: &str = "流式增量必须逐字等于终态，中文与 emoji 🚀 都不许在合帧里被吃掉。";
const REASONING: &str = "先核对分片边界，再核对最终落库文本是否与拼接结果逐字相同。";

fn split_chunks(text: &str, chunk_chars: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(chunk_chars)
        .map(|slice| slice.iter().collect::<String>())
        .collect()
}

fn persisted_inline_text(row: &qaqh_session::db::timeline::BlockRow) -> Option<String> {
    let payload = row.payload_json.as_deref()?;
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    value
        .get("content")?
        .get("inline")?
        .get("text")?
        .as_str()
        .map(|text| text.to_string())
}

fn wire_text(frames: &[qaqh_protocol::SessionEventFrame]) -> String {
    frames
        .iter()
        .map(|frame| format!("{:?}", frame.event))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn tool_args_delta(index: u32, args_chunk: &str) -> String {
    format!(
        "data: {}\n\n",
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [{
            "index": index,
            "function": { "arguments": args_chunk }
        }]}}]})
    )
}

fn tool_call_stop() -> Vec<String> {
    vec![
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n"
            .to_string(),
        "data: [DONE]\n\n".to_string(),
    ]
}

#[tokio::test]
async fn hs02_structured_tool_artifact_and_sanitized_failure_verbatim() {
    use qaqh_protocol::{ToolArtifactView, ToolCallStatus};

    const FILE_BODY: &str = "hs02 真实读盘内容\n第二行\n";
    const FILE_RENDERED: &str = "L1: hs02 真实读盘内容\nL2: 第二行";
    let ok_args = "{\"path\":\"notes.txt\"}";

    let ok_frames = vec![
        ScriptedReply::tool_call(0, "call-hs02-ok", "read", "{\"path\":"),
        tool_args_delta(0, "\"notes"),
        tool_args_delta(0, ".txt\"}"),
    ]
    .into_iter()
    .chain(tool_call_stop())
    .collect();
    let bad_frames = vec![
        ScriptedReply::tool_call(0, "call-hs02-bad", "read", "{\"path\":"),
        tool_args_delta(0, "\"missing-notes.txt\"}"),
    ]
    .into_iter()
    .chain(tool_call_stop())
    .collect();
    let final_frames = vec![ScriptedReply::text("两次工具调用都收口了。")]
        .into_iter()
        .chain(ScriptedReply::chat_stop())
        .collect();

    let provider = MockProvider::start(vec![
        ScriptedReply::sse(ok_frames, Duration::from_millis(2)),
        ScriptedReply::sse(bad_frames, Duration::from_millis(2)),
        ScriptedReply::sse(final_frames, Duration::from_millis(2)),
    ])
    .await;
    let harness = Harness::start().await;
    harness.seed_chat_provider(&provider.url).await;
    harness.insert_session("01JHS02TOOLARTIFACT00000", "hs02 tools");
    std::fs::write(harness.workspace().join("notes.txt"), FILE_BODY).expect("write fixture");

    let session_id = SessionId::new("01JHS02TOOLARTIFACT00000").expect("session id");
    let mut events = harness.attach(&session_id).await;
    harness
        .send_prompt(&session_id, "hs02-in-tools", "读一份文件，再读一份不存在的")
        .await;
    let frames = drain_turn(&mut events, Duration::from_secs(30)).await;

    let mut ok_args_stream = String::new();
    let mut ok_arg_frames = 0usize;
    let mut ok_view: Option<ToolArtifactView> = None;
    let mut bad_failure: Option<qaqh_protocol::ToolFailureView> = None;
    let mut bad_status = None;
    for frame in &frames {
        match &frame.event {
            SessionEvent::ToolArgumentsDelta {
                tool_call_id,
                delta,
                ..
            } if tool_call_id.as_str() == "call-hs02-ok" => {
                ok_args_stream.push_str(delta);
                ok_arg_frames += 1;
            }
            SessionEvent::ToolCallUpdated { call, .. } => match call.tool_call_id.as_str() {
                "call-hs02-ok" if call.status == ToolCallStatus::Succeeded => {
                    ok_view = call.view.clone();
                }
                "call-hs02-bad" => {
                    if call.status == ToolCallStatus::Failed {
                        bad_status = Some(call.status);
                        bad_failure = call.failure.clone();
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    assert_eq!(
        ok_args_stream, ok_args,
        "ToolArgumentsDelta 拼接必须逐字等于供应商流式原文"
    );
    assert!(
        ok_arg_frames > 1,
        "工具参数必须是真增量（>= 2 帧），实际 {ok_arg_frames} 帧"
    );

    match ok_view.expect("成功工具必须下发产物视图") {
        ToolArtifactView::FileRead {
            path,
            content,
            line_count,
        } => {
            assert!(
                path.ends_with("notes.txt"),
                "产物视图路径必须指向真实读取的文件，实际 {path}"
            );
            match content {
                ContentRef::Inline { text } => assert_eq!(
                    text, FILE_RENDERED,
                    "ToolArtifactView 内联内容必须与工具执行结果逐字一致"
                ),
                other => panic!("小文件产物必须内联，实际 {other:?}"),
            }
            assert!(line_count.unwrap_or(0) >= 2, "行数必须由工具真实统计");
        }
        other => panic!("read 成功必须投影成 FileRead 产物视图，实际 {other:?}"),
    }

    assert_eq!(
        bad_status,
        Some(ToolCallStatus::Failed),
        "缺失文件必须收口成失败工具卡"
    );
    let failure = bad_failure.expect("失败工具必须下发结构化失败卡");
    assert!(
        !failure.code.is_empty() && !failure.summary.is_empty(),
        "失败卡必须携带结构化错误码与公开摘要：{failure:?}"
    );
    assert_eq!(failure.code, "resource_missing", "结构化错误码必须原样直达");
    assert_eq!(failure.stage, "execution", "错误阶段必须原样直达");
    assert!(!failure.retryable, "缺失文件不得标记为可重试");
    assert!(
        failure
            .recovery_hint
            .as_deref()
            .is_some_and(|hint| !hint.is_empty()),
        "恢复提示必须随失败卡下发"
    );

    const SECRET: &str = "INTERNAL_SECRET_HS02_NEVER_LEAK";
    let leaking = qaqh_tool_core::v2::ToolFailure::new(
        qaqh_tool_core::v2::ErrorStage::Execution,
        qaqh_tool_core::v2::ToolErrorCode::new("resource_missing"),
        qaqh_tool_core::v2::ErrorDetail::ResourceMissing {
            path: "missing-notes.txt".to_string(),
        },
    )
    .with_cause(SECRET);
    let card = qaqh_tool_core::v2::project_v3_failure(&leaking);
    assert!(
        !card.summary.contains(SECRET),
        "内部原因链绝不允许进公开失败卡：{}",
        card.summary
    );
    assert_eq!(card.code, failure.code, "真实失败卡必须与同源投影同码");
    assert_eq!(card.stage, failure.stage, "真实失败卡必须与同源投影同阶段");

    let rendered = wire_text(&frames);
    assert!(
        !rendered.contains("caused by"),
        "线缆帧绝不承载内部原因链（caused by）"
    );
    assert!(
        !rendered.contains(SECRET),
        "内部敏感上下文绝不允许出现在任何线缆帧里"
    );
    assert_eq!(
        provider.request_count(),
        3,
        "一次工具回合必须经三次真实供应商往返（工具卡 → 工具卡 → 终态回答）"
    );

    drop(events);
    harness.shutdown().await;
}

#[tokio::test]
async fn hs02_streaming_chinese_deltas_concat_equals_final_verbatim() {
    let reasoning_chunks = split_chunks(REASONING, 3);
    let answer_chunks = split_chunks(ANSWER, 2);
    assert!(
        reasoning_chunks.len() + answer_chunks.len() >= 10,
        "供应商侧必须真的切成 >= 10 个多字节分片"
    );

    let mut frames = Vec::new();
    for chunk in &reasoning_chunks {
        frames.push(ScriptedReply::reasoning(chunk));
    }
    for chunk in &answer_chunks {
        frames.push(ScriptedReply::text(chunk));
    }
    frames.extend(ScriptedReply::chat_stop());

    let provider = MockProvider::start(vec![
        ScriptedReply::sse(frames.clone(), Duration::from_millis(2)),
        ScriptedReply::sse(frames, Duration::from_millis(2)),
    ])
    .await;
    let harness = Harness::start().await;
    harness.seed_chat_provider(&provider.url).await;

    let session_raw = "01JHS02STREAMINGDELTA0000";
    harness.insert_session(session_raw, "hs02 streaming");
    let session_id = SessionId::new(session_raw).expect("session id");
    let mut events = harness.attach(&session_id).await;

    let mut timeline_ords = Vec::new();
    for (turn, prompt) in ["第一轮：请开始", "第二轮：继续"].iter().enumerate() {
        harness
            .send_prompt(&session_id, &format!("hs02-in-{turn}"), prompt)
            .await;
        let frames = drain_turn(&mut events, Duration::from_secs(30)).await;

        let answer = concat_answer(&frames);
        assert_eq!(
            answer, ANSWER,
            "第 {turn} 轮 AnswerDelta 拼接结果必须逐字等于供应商原文（禁止宽松断言）"
        );
        assert_eq!(
            concat_reasoning(&frames),
            REASONING,
            "第 {turn} 轮 ReasoningDelta 拼接结果必须逐字等于供应商原文"
        );
        let answer_frames = frames
            .iter()
            .filter(|frame| matches!(&frame.event, SessionEvent::AnswerDelta { text, .. } if !text.is_empty()))
            .count();
        assert!(
            answer_frames > 1,
            "第 {turn} 轮必须收到多帧独立增量，实际 {answer_frames} 帧（退化成单帧整包即为回归）"
        );

        let mut authoritative = None;
        let mut block_final = None;
        for frame in &frames {
            match &frame.event {
                SessionEvent::BlockFinal { content, .. } => {
                    if let ContentRef::Inline { text } = content {
                        block_final = Some(text.clone());
                    }
                }
                SessionEvent::TimelineAppended { block, .. } => {
                    if block.kind == BlockKind::Answer {
                        match &block.content {
                            ContentRef::Inline { text } => authoritative = Some(text.clone()),
                            other => panic!("Answer 块必须内联落库，实际 {other:?}"),
                        }
                    }
                    timeline_ords.push(block.ord);
                }
                _ => {}
            }
        }
        assert_eq!(
            authoritative.as_deref(),
            Some(ANSWER),
            "第 {turn} 轮 TimelineAppended 的 Answer 权威全文必须逐字等于拼接结果"
        );
        if let Some(block_final) = block_final {
            assert_eq!(
                block_final, ANSWER,
                "第 {turn} 轮 BlockFinal 全文一旦出现，必须与拼接结果逐字相等"
            );
        }

        let persisted = harness
            .service
            .owners()
            .db()
            .read_blocking({
                let session_raw = session_raw.to_string();
                move |conn| {
                    qaqh_session::db::timeline::read_transcript_from(conn, &session_raw, 0)
                }
            })
            .expect("read transcript");
        let answers: Vec<&qaqh_session::db::timeline::BlockRow> = persisted
            .iter()
            .filter(|row| row.kind == qaqh_session::db::timeline::block_kind_column(&BlockKind::Answer))
            .collect();
        assert_eq!(
            answers.len(),
            turn + 1,
            "第 {turn} 轮后 SQLite 里应恰有 {} 条 Answer 块",
            turn + 1
        );
        assert_eq!(
            answers
                .last()
                .and_then(|row| persisted_inline_text(row))
                .as_deref(),
            Some(ANSWER),
            "第 {turn} 轮 SQLite 落库文本必须逐字等于拼接结果（$O(n^2)$ 复读回归红线）"
        );
    }

    assert!(
        timeline_ords.windows(2).all(|pair| pair[0] < pair[1]),
        "TimelineAppended 的 ord 必须严格单调递增无跳号/回退：{timeline_ords:?}"
    );
    assert_eq!(
        provider.request_count(),
        2,
        "两轮对话必须各自打到供应商一次真实请求"
    );

    drop(events);
    harness.shutdown().await;
}
#[tokio::test]
async fn hs02_delete_session_delivers_session_removed_under_50ms() {
    use qaqh_protocol::{ControlRequest, SessionRequest};

    let provider = MockProvider::start(vec![ScriptedReply::sse(
        vec![ScriptedReply::text("ok")]
            .into_iter()
            .chain(ScriptedReply::chat_stop())
            .collect(),
        Duration::from_millis(1),
    )])
    .await;
    let harness = Harness::start().await;
    harness.seed_chat_provider(&provider.url).await;
    let session_raw = "01JHS02DELETESESSION0000";
    harness.insert_session(session_raw, "hs02 delete");
    let session_id = SessionId::new(session_raw).expect("session id");
    let mut events = harness.attach(&session_id).await;

    let started = std::time::Instant::now();
    harness
        .client
        .call(ControlRequest::Session(SessionRequest::Delete {
            session_id: session_id.clone(),
        }))
        .await
        .expect("DeleteSession accepted");
    let frame = tokio::time::timeout(Duration::from_millis(50), events.next_frame())
        .await
        .expect("SessionRemoved 必须在 50ms 内送达（证明走单总线直推而非轮询）")
        .expect("session event frame");
    assert!(
        matches!(&frame.event, SessionEvent::SessionRemoved { session_id: got } if got == &session_id),
        "首帧必须是 SessionRemoved，实际 {:?}",
        frame.event
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(50),
        "SessionRemoved 耗时 {elapsed:?} 必须 < 50ms"
    );

    drop(events);
    harness.shutdown().await;
}

#[tokio::test]
async fn hs02_idle_unload_and_cold_reload_preserves_timeline_and_order() {
    use qaqh_protocol::{ControlRequest, SessionRequest};

    const TURN_ONE: &str = "第一轮落库文本。";
    const TURN_TWO: &str = "第二轮续接文本。";
    let script = |text: &str| {
        ScriptedReply::sse(
            vec![ScriptedReply::text(text)]
                .into_iter()
                .chain(ScriptedReply::chat_stop())
                .collect(),
            Duration::from_millis(1),
        )
    };
    let provider = MockProvider::start(vec![script(TURN_ONE), script(TURN_TWO)]).await;
    let harness = Harness::start().await;
    harness.seed_chat_provider(&provider.url).await;
    let session_raw = "01JHS02IDLEUNLOAD0000000";
    harness.insert_session(session_raw, "hs02 idle unload");
    let session_id = SessionId::new(session_raw).expect("session id");

    let mut events = harness.attach(&session_id).await;
    harness
        .send_prompt(&session_id, "hs02-unload-1", "第一轮")
        .await;
    let first = drain_turn(&mut events, Duration::from_secs(30)).await;
    assert_eq!(concat_answer(&first), TURN_ONE, "第一轮回答必须逐字落库");
    let first_ords: Vec<u64> = first
        .iter()
        .filter_map(|frame| match &frame.event {
            SessionEvent::TimelineAppended { block, .. } => Some(block.ord),
            _ => None,
        })
        .collect();
    assert!(
        first_ords.windows(2).all(|pair| pair[0] < pair[1]),
        "第一轮 ord 必须严格递增：{first_ords:?}"
    );

    drop(events);
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let unloaded = harness.service.unload_idle_sessions(1);
    assert!(
        unloaded.iter().any(|id| id == session_raw),
        "会话必须被空闲卸载，实际卸载集合 {unloaded:?}"
    );

    let snapshot = match harness
        .client
        .call(ControlRequest::Session(SessionRequest::GetSessionSnapshot {
            session_id: session_id.clone(),
            tail_blocks: 50,
            tail_turns: 20,
        }))
        .await
        .expect("cold snapshot")
    {
        qaqh_protocol::ControlResponse::Session(qaqh_protocol::SessionResponse::Snapshot(snap)) => {
            snap
        }
        other => panic!("unexpected cold snapshot: {other:?}"),
    };
    let cold_answers: Vec<String> = snapshot
        .tail_blocks
        .iter()
        .filter(|block| block.kind == BlockKind::Answer)
        .filter_map(|block| match &block.content {
            ContentRef::Inline { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        cold_answers,
        vec![TURN_ONE.to_string()],
        "冷恢复必须把第一轮回答原样带回，零丢失、零重复"
    );

    let mut events = harness.attach(&session_id).await;
    harness
        .send_prompt(&session_id, "hs02-unload-2", "第二轮")
        .await;
    let second = drain_prompt_turn(&mut events, "hs02-unload-2", Duration::from_secs(30)).await;
    assert_eq!(concat_answer(&second), TURN_TWO, "第二轮回答必须逐字送达");
    let second_ords: Vec<u64> = second
        .iter()
        .filter_map(|frame| match &frame.event {
            SessionEvent::TimelineAppended { block, .. } => Some(block.ord),
            _ => None,
        })
        .collect();
    assert!(
        second_ords.windows(2).all(|pair| pair[0] < pair[1]),
        "第二轮 ord 必须严格递增：{second_ords:?}"
    );
    assert!(
        second_ords.first() > first_ords.last(),
        "冷恢复后 ord 必须续接上一轮（{:?} 之后），实际 {:?}",
        first_ords.last(),
        second_ords
    );

    let persisted = harness
        .service
        .owners()
        .db()
        .read_blocking({
            let session_raw = session_raw.to_string();
            move |conn| qaqh_session::db::timeline::read_transcript_from(conn, &session_raw, 0)
        })
        .expect("read transcript after reload");
    let answers: Vec<String> = persisted
        .iter()
        .filter(|row| row.kind == qaqh_session::db::timeline::block_kind_column(&BlockKind::Answer))
        .filter_map(persisted_inline_text)
        .collect();
    assert_eq!(
        answers,
        vec![TURN_ONE.to_string(), TURN_TWO.to_string()],
        "两轮回答必须各自只落库一次（零重复投递）"
    );
    let mut ords: Vec<i64> = persisted.iter().map(|row| row.ord).collect();
    let sorted = {
        let mut clone = ords.clone();
        clone.sort_unstable();
        clone
    };
    ords.dedup();
    assert_eq!(ords.len(), sorted.len(), "落库 ord 不得重复");
    assert_eq!(ords, sorted, "落库 ord 必须单调递增");

    assert_eq!(provider.request_count(), 2, "两轮各一次真实供应商往返");
    drop(events);
    harness.shutdown().await;
}
