//! 工具结算助手与 V3 视图转换(v4.10 P5-2 自 tool_job.rs 拆出)。
//!
//! - `ToolSettlement` 生产点(失败卡经 [`v3_failure`] 统一脱敏);
//! - tool-core `V3ToolView`/`V3ToolFailure` → ringing-v3 线缆视图的逐变体
//!   直填转换(P5-0 冻结 1:1;`ContentRef2` → vocab `ContentRef` 同构直换)。

use qaqh_ringing_v3::{CodeDeltaView, ToolArtifactView, ToolEffectView, ToolFailureView, ToolMetricsView};
use qaqh_core_vocab::SessionId;
use qaqh_session::owner::{ToolRun, ToolSettlement};
use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, project_v3_failure};


/// 契约 outcome(qaqh_types)→ V3 结算词表:终态字与脱敏失败卡。
/// `Completed`/`Yielded` 都是一次成功返回 → "succeeded"(yielded 的后台进程
/// 由 `exec_session_id` 关联的执行会话另行上报);`Interrupted` 是事实无法
/// 确认 → "indeterminate"。
pub(crate) fn outcome_status_and_failure(
    outcome: &qaqh_types::ToolCallOutcome,
) -> (&'static str, Option<ToolFailureView>) {
    match outcome {
        qaqh_types::ToolCallOutcome::Completed | qaqh_types::ToolCallOutcome::Yielded { .. } => {
            ("succeeded", None)
        }
        qaqh_types::ToolCallOutcome::Failed { error } => (
            "failed",
            Some(v3_failure(ErrorStage::Execution, &error.code, &error.message)),
        ),
        qaqh_types::ToolCallOutcome::Cancelled { .. } => ("cancelled", None),
        qaqh_types::ToolCallOutcome::Interrupted { .. } => ("indeterminate", None),
    }
}

/// 由 stage/code/message 构造 v2 失败契约,经 [`project_v3_failure`]
/// 生成 V3 脱敏失败卡(`ToolSettlement.failure` 的唯一生产路径)。
pub(crate) fn v3_failure(stage: ErrorStage, code: &str, message: &str) -> ToolFailureView {
    let detail = if code == "permission_denied" {
        ErrorDetail::PolicyDenied {
            reason: message.to_string(),
        }
    } else {
        ErrorDetail::IoFault {
            reason: message.to_string(),
        }
    };
    // tool-core 的 V3ToolFailure 与 qaqh_ringing_v3::ToolFailureView 同型
    // (P5-0 冻结对齐);逐字段直填,不跨 crate 借类型。
    let failure = project_v3_failure(&qaqh_tool_core::v2::ToolFailure::new(
        stage,
        ToolErrorCode::new(code),
        detail,
    ));
    ToolFailureView {
        stage: failure.stage,
        code: failure.code,
        retryable: failure.retryable,
        summary: failure.summary,
        recovery_hint: failure.recovery_hint,
    }
}

/// 执行期错误 → 业务终态:错误进脱敏失败卡,正文保留完整输出。
/// 优先透传 `dispatch_authorized_v2_with_causal` 产出的脱敏失败卡(`result.failure`),
/// 保留真实 `ErrorStage`/`retryable`/`recovery_hint`/脱敏摘要;仅当本地路径未产
/// 失败卡时回落 [`v3_failure`]。
pub(crate) fn exec_error_terminal(
    run: &ToolRun,
    result: &qaqh_workspace::execution::ToolExecResult,
) -> ToolSettlement {
    let code = result
        .result
        .error
        .as_ref()
        .map(|e| e.code.as_str().to_string())
        .unwrap_or_else(|| "tool_failed".into());
    let mut settlement = failed_settlement(
        &code,
        &result.content,
        Some(result.content.clone()),
        Some(run_metrics(run)),
    );
    if let Some(failure) = result.failure.clone() {
        settlement.failure = Some(failure_view(failure));
    }
    settlement
}

/// 已确认取消(只读工具/调度前):取消原因按回合取消记录。
pub(crate) fn cancelled_settlement(message: &str) -> ToolSettlement {
    ToolSettlement {
        call_id: String::new(),
        tool_name: String::new(),
        args_json: None,
        status: "cancelled",
        output_text: Some(message.to_string()),
        output_truncated: false,
        diff_text: None,
        metrics: None,
        code_delta: None,
        effects: Vec::new(),
        view: None,
        failure: None,
        exec_session_id: None,
        interaction_id: None,
    }
}

pub(crate) fn failed_settlement(
    code: &str,
    message: &str,
    output_text: Option<String>,
    metrics: Option<ToolMetricsView>,
) -> ToolSettlement {
    // 拒绝面(权限闸/hook deny/用户拒绝)归 Permission 阶段,其余按执行期处理;
    // 失败卡由 project_v3_failure 统一脱敏生产。
    let stage = if code == "permission_denied" {
        ErrorStage::Permission
    } else {
        ErrorStage::Execution
    };
    ToolSettlement {
        call_id: String::new(),
        tool_name: String::new(),
        args_json: None,
        status: "failed",
        output_text,
        output_truncated: false,
        diff_text: None,
        metrics,
        code_delta: None,
        effects: Vec::new(),
        view: None,
        failure: Some(v3_failure(stage, code, message)),
        exec_session_id: None,
        interaction_id: None,
    }
}

/// 终态指标:retry_count 恒 0(此 runner 从不重跑),progress 总量来自直通通道。
pub(crate) fn run_metrics(run: &ToolRun) -> ToolMetricsView {
    let finished_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default();
    ToolMetricsView {
        started_at_ms: run.started_at_ms().max(0) as u64,
        finished_at_ms: finished_at_ms.max(0) as u64,
        retry_count: 0,
        output_bytes: 0,
        progress_bytes_total: run.progress_totals().total_bytes(),
    }
}

/// workspace 结构化效果 → V3 效果词表;SubagentSpawned 的执行面字段留在 runtime。
pub(crate) fn effect_infos(result: &qaqh_workspace::execution::ToolExecResult) -> Vec<ToolEffectView> {
    result
        .effects
        .iter()
        .map(|effect| match effect {
            qaqh_workspace::ToolEffect::SubagentSpawned {
                child_session_id,
                name,
                task_text,
                ..
            } => ToolEffectView::SubagentSpawned {
                child_session_id: SessionId::new(child_session_id.clone())
                    .expect("child session id is kernel-generated"),
                name: name.clone(),
                task_text: task_text.clone(),
            },
        })
        .collect()
}

pub(crate) fn code_delta_of(result: &qaqh_workspace::execution::ToolExecResult) -> Option<CodeDeltaView> {
    result.code_delta.as_ref().map(|delta| CodeDeltaView {
        lines_added: u32::try_from(delta.lines_added).unwrap_or(u32::MAX),
        lines_removed: u32::try_from(delta.lines_removed).unwrap_or(u32::MAX),
        files_created: u32::try_from(delta.files_created).unwrap_or(u32::MAX),
        files_deleted: u32::try_from(delta.files_deleted).unwrap_or(u32::MAX),
        file: delta.file.clone(),
    })
}

pub(crate) fn diff_of(result: &qaqh_workspace::execution::ToolExecResult) -> Option<String> {
    result
        .result
        .diff
        .clone()
        .filter(|diff| !diff.trim().is_empty())
}


pub(crate) fn v3_view(view: qaqh_tool_core::v2::V3ToolView) -> ToolArtifactView {
    use qaqh_ringing_v3::{
        ToolFileOp, ToolSearchHitView, ToolSubagentOpKind, ToolTaskBoardOpKind,
        ToolWorktreeOpKind,
    };
    use qaqh_tool_core::v2::artifact::{
        FileOp, SubagentOpKind, TaskBoardOpKind, WorktreeOpKind,
    };
    match view {
        qaqh_tool_core::v2::V3ToolView::FileRead { path, content, line_count } => {
            ToolArtifactView::FileRead { path, content: content_ref(content), line_count }
        }
        qaqh_tool_core::v2::V3ToolView::FileMutation {
            path,
            op,
            lines_added,
            lines_removed,
            diff,
            pending_id,
        } => ToolArtifactView::FileMutation {
            path,
            op: match op {
                FileOp::Created => ToolFileOp::Created,
                FileOp::Updated => ToolFileOp::Updated,
                FileOp::Patched => ToolFileOp::Patched,
                FileOp::Deleted => ToolFileOp::Deleted,
                FileOp::RangeCopy => ToolFileOp::RangeCopy,
                FileOp::Preview => ToolFileOp::Preview,
            },
            lines_added,
            lines_removed,
            diff: content_ref(diff),
            pending_id,
        },
        qaqh_tool_core::v2::V3ToolView::ImageArtifact { source, mime, image } => {
            ToolArtifactView::ImageArtifact { source, mime, image: content_ref(image) }
        }
        qaqh_tool_core::v2::V3ToolView::SearchHits { query, hits, total_matches } => {
            ToolArtifactView::SearchHits {
                query,
                hits: hits
                    .into_iter()
                    .map(|hit| ToolSearchHitView { path: hit.path, line: hit.line, excerpt: hit.excerpt })
                    .collect(),
                total_matches,
            }
        }
        qaqh_tool_core::v2::V3ToolView::ExecOutput { exit_code, output, exec_session_id, yielded } => {
            ToolArtifactView::ExecOutput {
                exit_code,
                output: content_ref(output),
                exec_session_id,
                yielded,
            }
        }
        qaqh_tool_core::v2::V3ToolView::SubagentOp { op, session_id, name, summary, task_text } => {
            ToolArtifactView::SubagentOp {
                op: match op {
                    SubagentOpKind::Spawned => ToolSubagentOpKind::Spawned,
                    SubagentOpKind::Messaged => ToolSubagentOpKind::Messaged,
                    SubagentOpKind::Waited => ToolSubagentOpKind::Waited,
                    SubagentOpKind::Listed => ToolSubagentOpKind::Listed,
                    SubagentOpKind::Interrupted => ToolSubagentOpKind::Interrupted,
                },
                session_id,
                name,
                summary,
                task_text,
            }
        }
        qaqh_tool_core::v2::V3ToolView::TaskBoardOp { op, task_id, summary } => {
            ToolArtifactView::TaskBoardOp {
                op: match op {
                    TaskBoardOpKind::Created => ToolTaskBoardOpKind::Created,
                    TaskBoardOpKind::Claimed => ToolTaskBoardOpKind::Claimed,
                    TaskBoardOpKind::Updated => ToolTaskBoardOpKind::Updated,
                    TaskBoardOpKind::Closed => ToolTaskBoardOpKind::Closed,
                    TaskBoardOpKind::Listed => ToolTaskBoardOpKind::Listed,
                },
                task_id,
                summary,
            }
        }
        qaqh_tool_core::v2::V3ToolView::WorktreeOp { op, worktree_id, branch, summary } => {
            ToolArtifactView::WorktreeOp {
                op: match op {
                    WorktreeOpKind::Listed => ToolWorktreeOpKind::Listed,
                    WorktreeOpKind::Created => ToolWorktreeOpKind::Created,
                    WorktreeOpKind::Bound => ToolWorktreeOpKind::Bound,
                    WorktreeOpKind::Unbound => ToolWorktreeOpKind::Unbound,
                    WorktreeOpKind::Removed => ToolWorktreeOpKind::Removed,
                },
                worktree_id,
                branch,
                summary,
            }
        }
        qaqh_tool_core::v2::V3ToolView::GoalState { status, summary } => {
            ToolArtifactView::GoalState { status, summary }
        }
        qaqh_tool_core::v2::V3ToolView::TodoSnapshot { items } => ToolArtifactView::TodoSnapshot {
            // D1-1 §3.1 四合一收敛:tool-core 与 ringing-v3 视图同持 core-vocab
            // 权威形状,原双形状分歧(P5-1 交接注记 1)闭合,直接透传。
            items,
        },
        qaqh_tool_core::v2::V3ToolView::AskCard { question_count, document_preview } => {
            ToolArtifactView::AskCard { question_count, document_preview }
        }
        qaqh_tool_core::v2::V3ToolView::WebDocument { url, content } => {
            ToolArtifactView::WebDocument { url, content: content_ref(content) }
        }
        qaqh_tool_core::v2::V3ToolView::SkillListing { names, resources, entries } => {
            ToolArtifactView::SkillListing { names, resources, entries }
        }
        qaqh_tool_core::v2::V3ToolView::VisualizationAck { widget, message } => {
            ToolArtifactView::VisualizationAck { widget, message }
        }
        qaqh_tool_core::v2::V3ToolView::McpCatalog { servers } => ToolArtifactView::McpCatalog {
            servers: servers
                .into_iter()
                .map(|server| qaqh_ringing_v3::McpServerView {
                    server: server.server,
                    tools: server
                        .tools
                        .into_iter()
                        .map(|tool| qaqh_ringing_v3::McpToolView {
                            name: tool.name,
                            description: tool.description,
                            params: tool.params,
                        })
                        .collect(),
                })
                .collect(),
        },
        qaqh_tool_core::v2::V3ToolView::ControlAck { tool, message } => {
            ToolArtifactView::ControlAck { tool, message }
        }
        qaqh_tool_core::v2::V3ToolView::External { server, tool, payload, preview } => {
            ToolArtifactView::External { server, tool, payload: content_ref(payload), preview }
        }
    }
}

/// `ContentRef2` → vocab `ContentRef`(同构直换;ContentHash 同源类型)。
pub(crate) fn content_ref(reference: qaqh_tool_core::v2::ContentRef2) -> qaqh_core_vocab::ContentRef {
    match reference {
        qaqh_tool_core::v2::ContentRef2::Inline { text } => {
            qaqh_core_vocab::ContentRef::Inline { text }
        }
        qaqh_tool_core::v2::ContentRef2::Blob { hash, len } => {
            qaqh_core_vocab::ContentRef::Blob { hash, len }
        }
    }
}

/// tool-core `V3ToolFailure` → ringing-v3 [`ToolFailureView`](同型直填)。
pub(crate) fn failure_view(failure: qaqh_tool_core::v2::V3ToolFailure) -> ToolFailureView {
    ToolFailureView {
        stage: failure.stage,
        code: failure.code,
        retryable: failure.retryable,
        summary: failure.summary,
        recovery_hint: failure.recovery_hint,
    }
}


#[cfg(test)]
mod todo_shape_tests {
    //! D1-1 §3 反证：`TodoItemView` 四合一收敛后，workspace 工具产出（6 字段
    //! 权威形状）经 `v3_view` 抵达 `ToolArtifactView` 零字段丢弃、零二次拷贝。
    //! 旧实现双形状映射 {status,title,description}→{title,status,owner}
    //! 丢弃 id/description/evidence，本用例必红。
    //! 另置源码单形状门禁：`rg "struct TodoItemView" crates/` 仅命中
    //! `qaqh-core-vocab/src/domain.rs` 一处（验收日志 D1-1-2 登记）。

    use super::v3_view;

    #[test]
    fn todo_item_view_single_shape_end_to_end() {
        let items = vec![qaqh_core_vocab::TodoItemView {
            id: "t-1".into(),
            title: "冻结契约".into(),
            description: "四合一收敛".into(),
            status: qaqh_core_vocab::TodoStatus::InProgress,
            evidence: Some("todo_item_view_single_shape_end_to_end".into()),
            owner: Some("SES-MAIN".into()),
        }];
        let view = v3_view(qaqh_tool_core::v2::V3ToolView::TodoSnapshot {
            items: items.clone(),
        });
        let qaqh_ringing_v3::ToolArtifactView::TodoSnapshot { items: out } = view else {
            panic!("v3_view must produce TodoSnapshot");
        };
        assert_eq!(out, items, "四合一后必须逐字段直通(旧实现丢 id/description/evidence)");
    }
}
