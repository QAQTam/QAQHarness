//! `AgentRegistry::handoff_fork` —— handoff 内核 fork 引擎 + 兜底扫描
//! （ADR-0016 切片 1/3）。
//!
//! 封箱续推的所有权在内核（ADR-0016 §决策 1/2）：封箱会话的 `sessions` 行就是
//! fork 的全部继承源（cwd / model_selection / tool_mode / custom_tools 全在行上），
//! 内核读行回放建后继，交接文档经 canonical `send_input` 投成后继第一回合。
//! 延时调度在 service 层的终态路由挂钩（`FORK_DELAY_MS` 阅读窗，默认口径 10s）；
//! daemon 60s sweep（§切片 3）兜底超窗 / 失败 / 重启丢定时器。
//! 窗口常量在 `qaqh_agent_runtime::handoff::FORK_DELAY_MS`（唯一真相源）。
//!
//! 幂等与并发：建行、血缘写入与「链头必须仍停在封箱会话」的原子闸在同一写锁
//! 闭包内（`handoff::create_handoff_successor`），定时任务与 sweep 撞车也只会开出
//! 一条后继。fork 失败若发生在建行之后（spawn 起不来），删行回滚——链头退回
//! 封箱会话，sweep 稍后重试；文档投递失败仅记日志（行已在、链已接，B 会话
//! 可被用户手动继续）。

use std::time::{SystemTime, UNIX_EPOCH};

use qaqh_session::db::handoff::{self, HandoffCallTrace};
use qaqh_session::db::sessions;

/// 后继会话标题上限（与前端 `handoffTitle` 同口径：摘要优先、首行回退、72 字截断）。
const SUCCESSOR_TITLE_CHARS: usize = 72;

/// fork 的全部输入：封箱行回放 + 封箱调用的交接文档。
/// （v4.10 P5-3：fork 编排上移 RootDirectory，本结构改目录层消费。）
pub(crate) struct ForkSnapshot {
    /// 链根（事件与 goal 挂靠点；`handoff_from` 写的是直接前驱 `sealed`）。
    pub(crate) root: String,
    /// 封箱会话（直接前驱，后继行的 `handoff_from_session_id`）。
    pub(crate) sealed: String,
    /// 封箱调用所在回合（文档投递的 message_id 溯源用）。
    pub(crate) turn_id: String,
    /// 交接文档正文（模型亲手写的 `handoff_doc`）。
    pub(crate) doc: String,
    /// 一句话工作简述（`work_summary`，可为空）。
    pub(crate) work_summary: String,
    /// 封箱行回放的继承四项。
    pub(crate) cwd: Option<String>,
    pub(crate) model_selection: Option<qaqh_core_vocab::ModelSelection>,
    pub(crate) tool_mode: Option<String>,
    pub(crate) custom_tools: Option<Vec<String>>,
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// 后继标题：摘要优先，空则回退文档首个非空行；72 字截断加省略号。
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
}

/// 从最近的已结算 handoff 调用里挑出封箱那条。优先 `status == "succeeded"`;
/// 封箱写库先于工具结算(切片 0 的回执顺序)留下的 running 行在 declare 时已带
/// 完整 `args_json`,照样可取——封箱事实只能来自成功路径,failed 参数不拦这条
/// 回退。(v4.10 P5-1:tool_calls 改结构化状态列,不再解析 state_json。)
fn pick_sealing_call(calls: &[HandoffCallTrace]) -> Option<SealingCall> {
    let parse = |trace: &HandoffCallTrace| -> Option<(String, String, String, bool)> {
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
        let completed = trace.status == "succeeded";
        Some((trace.turn_id.clone(), doc, work_summary, completed))
    };
    let mut fallback = None;
    for trace in calls {
        let Some((turn_id, doc, work_summary, completed)) = parse(trace) else {
            continue;
        };
        if completed {
            return Some(SealingCall {
                turn_id,
                doc,
                work_summary,
            });
        }
        if fallback.is_none() {
            fallback = Some(SealingCall {
                turn_id,
                doc,
                work_summary,
            });
        }
    }
    fallback
}

/// 读封箱行回放 + 挑封箱调用（v4.10 P5-3：目录层 fork 编排消费的自由函数）。
/// 未封箱 / 行不存在 → `Ok(None)`。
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
                let root = handoff::handoff_chain_root(conn, &sealed)?;
                Ok::<_, qaqh_session::db::DbError>(Some((row, sealed_flag, calls, root)))
            }
        })
        .map_err(|error| error.to_string())?;
    let Some((row, sealed_flag, calls, root)) = found else {
        return Ok(None);
    };
    if !sealed_flag {
        return Ok(None);
    }
    let Some(sealing) = pick_sealing_call(&calls) else {
        // 封箱但找不到任何带正文的 handoff 调用 = 存量不一致（fail-closed，
        // 宪法 5）：不猜文档，不 fork，sweep 每轮显式告警。
        log::error!(
            "[handoff-fork] sealed session {sealed_session_id} has no handoff call with a doc; fork stalled"
        );
        return Ok(None);
    };
    Ok(Some(ForkSnapshot {
        root,
        sealed: sealed_session_id.to_string(),
        turn_id: sealing.turn_id,
        doc: sealing.doc,
        work_summary: sealing.work_summary,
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
            status: status.into(),
        }
    }

    #[test]
    fn sealing_call_prefers_completed_and_falls_back_to_running() {
        // 崩溃窗(running)+ 更旧的 succeeded:新→旧扫描里 succeeded 命中即回。
        let calls = vec![
            trace(r#"{"handoff_doc":"崩溃窗"}"#, "running"),
            trace(r#"{"handoff_doc":"旧文档"}"#, "succeeded"),
        ];
        let picked = pick_sealing_call(&calls).expect("picked");
        assert_eq!(picked.doc, "旧文档");

        // 只有 running(新)与 running(旧):无 succeeded 就回退到带正文的行。
        let calls = vec![
            trace(r#"{"handoff_doc":"失败参数"}"#, "running"),
            trace(r#"{"handoff_doc":"running 正文"}"#, "running"),
        ];
        let picked = pick_sealing_call(&calls).expect("fallback");
        assert_eq!(picked.doc, "失败参数");

        // 无正文/无参数:整条不成立。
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
