use std::collections::HashMap;
use std::time::{Duration, Instant};

use qaqh_protocol::{ContentRef, ControlRequest, SessionEvent, SessionId, ToolCallStatus};

use super::concurrency::ptmx_fd_count;
use super::{Harness, MockProvider, ScriptedReply, drain_turn};

const BATCH_SESSION: &str = "01JHS03CONCURRENTBATCH0000";

const BATCH_FIXTURE_BYTES: usize = 16 * 1024 * 1024;

const SERIAL_EXTRA_MIN: Duration = Duration::from_millis(100);

const SINGLE_READ_TURN_MIN: Duration = Duration::from_millis(60);

const CANCEL_EXEC_SLEEP_MS: u64 = 3_000;

struct ToolResultArrival {
    call_id: String,
    text: String,
}

fn is_terminal_tool_status(status: ToolCallStatus) -> bool {
    matches!(
        status,
        ToolCallStatus::Succeeded
            | ToolCallStatus::Failed
            | ToolCallStatus::Cancelled
            | ToolCallStatus::Indeterminate
    )
}

fn tool_result_arrivals(frames: &[qaqh_protocol::SessionEventFrame]) -> Vec<ToolResultArrival> {
    let mut arrivals: Vec<ToolResultArrival> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for frame in frames {
        if let SessionEvent::ToolCallUpdated { call, .. } = &frame.event
            && is_terminal_tool_status(call.status)
            && let Some(output) = &call.output
        {
            let call_id = call.tool_call_id.as_str().to_string();
            let text = match output {
                ContentRef::Inline { text } => text.clone(),
                other => format!("{other:?}"),
            };
            if let Some(&idx) = positions.get(&call_id) {
                arrivals[idx].text = text;
            } else {
                positions.insert(call_id.clone(), arrivals.len());
                arrivals.push(ToolResultArrival { call_id, text });
            }
        }
    }
    arrivals
}

fn batch_tool_calls(prefix: &str, calls: &[(&str, serde_json::Value)]) -> Vec<String> {
    let mut frames = Vec::new();
    for (index, (name, args)) in calls.iter().enumerate() {
        let args = serde_json::to_string(args).expect("tool args json");
        frames.push(ScriptedReply::tool_call(
            index as u32,
            &format!("call-{prefix}-{index}"),
            name,
            &args,
        ));
    }
    frames.push(
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n"
            .to_string(),
    );
    frames.push("data: [DONE]\n\n".to_string());
    frames
}

fn batch_final_reply(text: &str) -> Vec<String> {
    vec![ScriptedReply::text(text)]
        .into_iter()
        .chain(ScriptedReply::chat_stop())
        .collect()
}

fn big_fixture(needle: &str) -> String {
    let mut text = String::with_capacity(BATCH_FIXTURE_BYTES + 128);
    let line = "hs03 batch fixture 中文样板行 hs03-batch-filler\n";
    while text.len() < BATCH_FIXTURE_BYTES {
        text.push_str(line);
    }
    text.push_str(&format!("{needle} 唯一命中行\n"));
    text
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hs03_concurrent_tool_batch_read_parallel_write_serial_and_cancel_shortcircuit() {
    let read_args_a = serde_json::json!({ "pattern": "hs03-needle-a", "path": "batch-scan-a.txt" });
    let read_args_b = serde_json::json!({ "pattern": "hs03-needle-b", "path": "batch-scan-b.txt" });
    let sleep_args_a = serde_json::json!({
        "cmd": "sleep 0.2 && printf hs03-write-a",
        "timeout_ms": 60_000,
    });
    let sleep_args_b = serde_json::json!({
        "cmd": "sleep 0.2 && printf hs03-write-b",
        "timeout_ms": 60_000,
    });

    let provider = MockProvider::start(vec![
        ScriptedReply::sse(
            batch_tool_calls("single-read", &[("grep", read_args_a.clone())]),
            Duration::from_millis(2),
        ),
        ScriptedReply::sse(batch_final_reply("单读收口。"), Duration::from_millis(2)),
        ScriptedReply::sse(
            batch_tool_calls(
                "parallel-read",
                &[("grep", read_args_a.clone()), ("grep", read_args_b.clone())],
            ),
            Duration::from_millis(2),
        ),
        ScriptedReply::sse(batch_final_reply("并发读收口。"), Duration::from_millis(2)),
        ScriptedReply::sse(
            batch_tool_calls("baseline-write", &[("exec_command", sleep_args_a.clone())]),
            Duration::from_millis(2),
        ),
        ScriptedReply::sse(batch_final_reply("基线写收口。"), Duration::from_millis(2)),
        ScriptedReply::sse(
            batch_tool_calls(
                "serial-write",
                &[("exec_command", sleep_args_a), ("exec_command", sleep_args_b)],
            ),
            Duration::from_millis(2),
        ),
        ScriptedReply::sse(batch_final_reply("串行写收口。"), Duration::from_millis(2)),
        ScriptedReply::sse(
            batch_tool_calls(
                "short-circuit",
                &[
                    (
                        "edit",
                        serde_json::json!({
                            "path": "batch-target.txt",
                            "old_str": "hs03-never-present-token",
                            "new_str": "hs03-replaced",
                        }),
                    ),
                    (
                        "write",
                        serde_json::json!({
                            "path": "batch-after-failure.txt",
                            "content": "hs03 must never be written after a failed write wave",
                        }),
                    ),
                ],
            ),
            Duration::from_millis(2),
        ),
        ScriptedReply::sse(batch_final_reply("短路收口。"), Duration::from_millis(2)),
        ScriptedReply::sse(
            batch_tool_calls(
                "cancel",
                &[
                    (
                        "exec_command",
                        serde_json::json!({
                            "cmd": format!("sleep {}", CANCEL_EXEC_SLEEP_MS as f64 / 1000.0),
                            "timeout_ms": 60_000,
                        }),
                    ),
                    (
                        "write",
                        serde_json::json!({
                            "path": "batch-cancelled-tail.txt",
                            "content": "hs03 取消后绝不允许落盘",
                        }),
                    ),
                ],
            ),
            Duration::from_millis(2),
        ),
        ScriptedReply::sse(batch_final_reply("取消收口。"), Duration::from_millis(2)),
    ])
    .await;

    let harness =
        Harness::start_with_config("permission_tier = 3\n\n[sandbox]\nenabled = false\n").await;
    harness.seed_chat_provider(&provider.url).await;
    harness.insert_session(BATCH_SESSION, "hs03 batch");
    std::fs::write(
        harness.workspace().join("batch-scan-a.txt"),
        big_fixture("hs03-needle-a"),
    )
    .expect("fixture a");
    std::fs::write(
        harness.workspace().join("batch-scan-b.txt"),
        big_fixture("hs03-needle-b"),
    )
    .expect("fixture b");
    std::fs::write(
        harness.workspace().join("batch-target.txt"),
        "hs03 batch target line\n",
    )
    .expect("fixture target");

    let session_id = SessionId::new(BATCH_SESSION).expect("session id");
    let mut events = harness.attach(&session_id).await;
    let ptmx_before = ptmx_fd_count();

    let single_started = Instant::now();
    harness
        .send_prompt(&session_id, "hs03-batch-0", "先单读一份大文件")
        .await;
    let single = drain_turn(&mut events, Duration::from_secs(120)).await;
    let single_finished = Instant::now();
    let single_results = tool_result_arrivals(&single);
    assert_eq!(single_results.len(), 1, "单读必须只落一张工具结果卡");

    let parallel_started = Instant::now();
    harness
        .send_prompt(&session_id, "hs03-batch-1", "再并发读两份大文件")
        .await;
    let parallel = drain_turn(&mut events, Duration::from_secs(120)).await;
    let parallel_finished = Instant::now();
    let parallel_results = tool_result_arrivals(&parallel);
    assert_eq!(
        parallel_results.len(),
        2,
        "同波次两个只读工具必须各落一张结果卡，实际 {}",
        parallel_results.len()
    );
    assert_eq!(
        parallel_results[0].call_id, "call-parallel-read-0",
        "并发只读波次的结果卡必须按声明顺序收口"
    );
    assert_eq!(
        parallel_results[1].call_id, "call-parallel-read-1",
        "并发只读波次的结果卡必须按声明顺序收口"
    );
    let single_elapsed = single_finished.saturating_duration_since(single_started);
    let parallel_elapsed = parallel_finished.saturating_duration_since(parallel_started);
    println!(
        "[hs03][batch] 单读回合 {single_elapsed:?} / 双读并发回合 {parallel_elapsed:?}（并发上限 1.5×单读）"
    );
    assert!(
        single_elapsed >= SINGLE_READ_TURN_MIN,
        "夹具不足以度量并发：单读回合仅 {single_elapsed:?} < {SINGLE_READ_TURN_MIN:?}"
    );
    assert!(
        parallel_elapsed < single_elapsed + single_elapsed / 2,
        "只读工具未真实并发重叠：双读回合 {parallel_elapsed:?} 明显慢于单读回合 {single_elapsed:?}"
    );
    for result in &parallel_results {
        assert!(
            result.text.contains("hs03-needle"),
            "并发只读工具必须真的扫到夹具内容，实际 {}",
            result.text.chars().take(120).collect::<String>()
        );
    }

    let baseline_started = Instant::now();
    harness
        .send_prompt(&session_id, "hs03-batch-2", "先下发一个写工具")
        .await;
    let baseline_write = drain_turn(&mut events, Duration::from_secs(120)).await;
    let baseline_finished = Instant::now();
    assert_eq!(
        tool_result_arrivals(&baseline_write).len(),
        1,
        "基线写回合必须只落一张结果卡"
    );
    let baseline_elapsed = baseline_finished.saturating_duration_since(baseline_started);

    let serial_started = Instant::now();
    harness
        .send_prompt(&session_id, "hs03-batch-3", "同波次下发两个写工具")
        .await;
    let serial = drain_turn(&mut events, Duration::from_secs(120)).await;
    let serial_finished = Instant::now();
    let serial_results = tool_result_arrivals(&serial);
    assert_eq!(
        serial_results.len(),
        2,
        "同波次两个写工具必须各落一张结果卡，实际 {}",
        serial_results.len()
    );
    assert_eq!(serial_results[0].call_id, "call-serial-write-0", "写波次结果卡顺序");
    assert_eq!(serial_results[1].call_id, "call-serial-write-1", "写波次结果卡顺序");
    for (index, result) in serial_results.iter().enumerate() {
        assert!(
            result.text.contains(&format!("hs03-write-{}", ["a", "b"][index])),
            "串行写工具 {index} 必须真实执行，实际 {}",
            result.text.chars().take(160).collect::<String>()
        );
    }
    let serial_elapsed = serial_finished.saturating_duration_since(serial_started);
    println!(
        "[hs03][batch] 单写回合 {baseline_elapsed:?} / 双写回合 {serial_elapsed:?}（串行须多 {SERIAL_EXTRA_MIN:?}）"
    );
    assert!(
        serial_elapsed >= baseline_elapsed + SERIAL_EXTRA_MIN,
        "写工具未严格串行：双写回合 {serial_elapsed:?} 未比单写回合 {baseline_elapsed:?} 多出 {SERIAL_EXTRA_MIN:?}"
    );

    harness
        .send_prompt(&session_id, "hs03-batch-4", "先失败写再写第二份")
        .await;
    let short_circuit = drain_turn(&mut events, Duration::from_secs(120)).await;
    let short_results = tool_result_arrivals(&short_circuit);
    assert_eq!(short_results.len(), 2, "短路波次必须两张结果卡都在");
    assert!(
        !short_results[0].text.contains("[SKIPPED]"),
        "首个写工具必须真的执行（失败卡而非跳过卡）"
    );
    assert!(
        short_results[1].text.contains("[SKIPPED]")
            && short_results[1]
                .text
                .contains("call-short-circuit-0"),
        "写工具失败后同波次后续调用必须确定性短路，实际 {}",
        short_results[1].text.chars().take(200).collect::<String>()
    );
    assert!(
        !harness.workspace().join("batch-after-failure.txt").exists(),
        "被短路的写工具绝不允许产生副作用落盘"
    );

    harness
        .send_prompt(&session_id, "hs03-batch-5", "起一个长 exec 然后取消")
        .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    harness
        .client
        .call(ControlRequest::Command(qaqh_protocol::CommandRequest::CancelTurn {
            session_id: session_id.clone(),
        }))
        .await
        .expect("CancelTurn 必须被接受");
    let cancelled = drain_turn(&mut events, Duration::from_secs(120)).await;
    let cancel_results = tool_result_arrivals(&cancelled);
    assert!(
        !cancel_results.is_empty(),
        "取消回合仍必须为已下发的工具落卡（不允许静默吞掉）"
    );
    let tail_ran = harness.workspace().join("batch-cancelled-tail.txt").exists();
    assert!(
        !tail_ran,
        "取消后同波次后续写工具绝不允许落盘"
    );
    let ptmx_after = ptmx_fd_count();
    assert_eq!(
        ptmx_after, ptmx_before,
        "取消后不得残留在飞 exec 的 /dev/ptmx（基线 {ptmx_before}，实测 {ptmx_after}）"
    );
    println!(
        "[hs03][batch] 取消收口：结果卡 {} 张，ptmx {ptmx_before}->{ptmx_after}",
        cancel_results.len()
    );

    drop(events);
    harness.shutdown().await;
}