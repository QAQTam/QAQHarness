
use std::time::{SystemTime, UNIX_EPOCH};

use qaqh_session::db::handoff::{self, HandoffCallTrace};
use qaqh_session::db::sessions;

const SUCCESSOR_TITLE_CHARS: usize = 72;

pub(crate) struct ForkSnapshot {

    pub(crate) root: String,

    pub(crate) sealed: String,

    pub(crate) turn_id: String,

    pub(crate) doc: String,

    pub(crate) work_summary: String,

    pub(crate) handoff_path: Option<String>,
    pub(crate) files: Vec<crate::handoff::FileNote>,

    pub(crate) cwd: Option<String>,
    pub(crate) model_selection: Option<qaqh_protocol::ModelSelection>,
    pub(crate) tool_mode: Option<String>,
    pub(crate) custom_tools: Option<Vec<String>>,
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn successor_title(work_summary: &str, doc: &str) -> String {
    let summary = work_summary
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let base = if summary.is_empty() {
        doc.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .to_string()
    } else {
        summary
    };
    let mut title: String = base.chars().take(SUCCESSOR_TITLE_CHARS).collect();
    if base.chars().count() > SUCCESSOR_TITLE_CHARS {
        title.push('…');
    }
    title
}

struct SealingCall {
    turn_id: String,
    doc: String,
    work_summary: String,
    handoff_path: Option<String>,
}

fn extract_handoff_path(output_text: Option<&str>) -> Option<String> {
    let text = output_text?;
    let start = text.find("```json")?;
    let body = &text[start + "```json".len()..];
    let end = body.find("```")?;
    let payload: serde_json::Value = serde_json::from_str(body[..end].trim()).ok()?;
    payload
        .get("handoff_path")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn pick_sealing_call(calls: &[HandoffCallTrace]) -> Option<SealingCall> {
    let parse = |trace: &HandoffCallTrace| -> Option<(String, String, String, Option<String>, bool)> {
        let args: serde_json::Value =
            serde_json::from_str(trace.args_json.as_deref().unwrap_or("")).ok()?;
        let doc = args.get("handoff_doc")?.as_str()?.trim().to_string();
        if doc.is_empty() {
            return None;
        }
        let work_summary = args
            .get("work_summary")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        let handoff_path = extract_handoff_path(trace.output_text.as_deref());
        let completed = trace.status == "succeeded";
        Some((trace.turn_id.clone(), doc, work_summary, handoff_path, completed))
    };
    let mut fallback = None;
    for trace in calls {
        let Some((turn_id, doc, work_summary, handoff_path, completed)) = parse(trace) else {
            continue;
        };
        if completed {
            return Some(SealingCall {
                turn_id,
                doc,
                work_summary,
                handoff_path,
            });
        }
        if fallback.is_none() {
            fallback = Some(SealingCall {
                turn_id,
                doc,
                work_summary,
                handoff_path,
            });
        }
    }
    fallback
}

pub(crate) fn fork_snapshot(
    owners: &qaqh_session::owner::OwnerDirectory,
    sealed_session_id: &str,
) -> Result<Option<ForkSnapshot>, String> {
    let found = owners
        .db()
        .read_blocking({
            let sealed = sealed_session_id.to_string();
            move |conn| {
                let row = sessions::session_row(conn, &sealed)?;
                let Some(row) = row else {
                    return Ok(None);
                };
                let sealed_flag = handoff::session_handed_off(conn, &sealed)?;
                let calls = handoff::recent_handoff_calls(conn, &sealed, 8)?;
                let deltas = qaqh_session::db::tool_calls::session_code_deltas(conn, &sealed)?;
                let root = handoff::handoff_chain_root(conn, &sealed)?;
                Ok::<_, qaqh_session::db::DbError>(Some((row, sealed_flag, calls, deltas, root)))
            }
        })
        .map_err(|error| error.to_string())?;
    let Some((row, sealed_flag, calls, deltas, root)) = found else {
        return Ok(None);
    };
    if !sealed_flag {
        return Ok(None);
    }
    let Some(sealing) = pick_sealing_call(&calls) else {

        log::error!(
            "[handoff-fork] sealed session {sealed_session_id} has no handoff call with a doc; fork stalled"
        );
        return Ok(None);
    };
    let files = crate::handoff::aggregate_file_notes(&deltas);
    Ok(Some(ForkSnapshot {
        root,
        sealed: sealed_session_id.to_string(),
        turn_id: sealing.turn_id,
        doc: sealing.doc,
        work_summary: sealing.work_summary,
        handoff_path: sealing.handoff_path,
        files,
        cwd: row.cwd,
        model_selection: row.model_selection,
        tool_mode: row.tool_mode,
        custom_tools: Some(row.custom_tools),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(args: &str, status: &'static str) -> HandoffCallTrace {
        HandoffCallTrace {
            call_id: "c".into(),
            turn_id: "t".into(),
            args_json: Some(args.into()),
            output_text: None,
            status: status.into(),
        }
    }

    #[test]
    fn extract_handoff_path_parses_fenced_report_json() {
        let output = "已封箱交接。\n\n```json\n{\"handoff_path\":\"/data/handoff-1.md\"}\n```";
        assert_eq!(
            extract_handoff_path(Some(output)).as_deref(),
            Some("/data/handoff-1.md")
        );
        assert_eq!(extract_handoff_path(Some("plain text")), None);
        assert_eq!(extract_handoff_path(None), None);
    }

    #[test]
    fn sealing_call_prefers_completed_and_falls_back_to_running() {

        let calls = vec![
            trace(r#"{"handoff_doc":"崩溃窗"}"#, "running"),
            trace(r#"{"handoff_doc":"旧文档"}"#, "succeeded"),
        ];
        let picked = pick_sealing_call(&calls).expect("picked");
        assert_eq!(picked.doc, "旧文档");

        let calls = vec![
            trace(r#"{"handoff_doc":"失败参数"}"#, "running"),
            trace(r#"{"handoff_doc":"running 正文"}"#, "running"),
        ];
        let picked = pick_sealing_call(&calls).expect("fallback");
        assert_eq!(picked.doc, "失败参数");

        let calls = vec![
            trace(r#"{"work_summary":"只有摘要"}"#, "succeeded"),
            trace("not-json", "succeeded"),
        ];
        assert!(pick_sealing_call(&calls).is_none());
    }

    #[test]
    fn successor_title_prefers_summary_and_truncates() {
        assert_eq!(successor_title("  多  空格 摘要  ", "正文"), "多 空格 摘要");
        assert_eq!(successor_title("   ", "首行\n第二行"), "首行");
        let long = "字".repeat(80);
        let title = successor_title(&long, "x");
        assert_eq!(title.chars().count(), SUCCESSOR_TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
    }
}
