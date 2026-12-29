#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_protocol::{
    CodeDeltaView, ImageRefView, SessionId, ToolArtifactView, ToolEffectView, ToolFailureView,
    ToolMetricsView, TurnId,
};
use qaqh_session::owner::{ToolRun, ToolSettlement};

pub(crate) async fn persist_tool_result(
    owner: &qaqh_session::owner::SessionOwner,
    turn: &TurnId,
    call_id: &str,
    ok: bool,
    text: String,
    images: Vec<ImageRefView>,
) -> Result<(), qaqh_session::db::DbError> {
    owner
        .append_tool_result_entry(turn.as_str(), call_id, ok, text, images)
        .await
}
use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, project_v3_failure};

pub(crate) fn outcome_status_and_failure(
    outcome: &qaqh_tool_core::ToolCallOutcome,
) -> (&'static str, Option<ToolFailureView>) {
    match outcome {
        qaqh_tool_core::ToolCallOutcome::Completed | qaqh_tool_core::ToolCallOutcome::Yielded { .. } => {
            ("succeeded", None)
        }
        qaqh_tool_core::ToolCallOutcome::Failed { error } => (
            "failed",
            Some(v3_failure(ErrorStage::Execution, &error.code, &error.message)),
        ),
        qaqh_tool_core::ToolCallOutcome::Cancelled { .. } => ("cancelled", None),
        qaqh_tool_core::ToolCallOutcome::Interrupted { .. } => ("indeterminate", None),
    }
}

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

pub(crate) fn exec_error_terminal(
    run: &ToolRun,
    result: &qaqh_tools::workspace::execution::ToolExecResult,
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
        None,
        Some(run_metrics(run)),
    );
    if let Some(failure) = result.failure.clone() {
        settlement.failure = Some(failure_view(failure));
    }
    settlement
}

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

pub(crate) fn effect_infos(result: &qaqh_tools::workspace::execution::ToolExecResult) -> Vec<ToolEffectView> {
    result
        .effects
        .iter()
        .map(|effect| match effect {
            qaqh_tools::workspace::ToolEffect::SubagentSpawned {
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

pub(crate) fn code_delta_of(result: &qaqh_tools::workspace::execution::ToolExecResult) -> Option<CodeDeltaView> {
    result.code_delta.as_ref().map(|delta| CodeDeltaView {
        lines_added: u32::try_from(delta.lines_added).unwrap_or(u32::MAX),
        lines_removed: u32::try_from(delta.lines_removed).unwrap_or(u32::MAX),
        files_created: u32::try_from(delta.files_created).unwrap_or(u32::MAX),
        files_deleted: u32::try_from(delta.files_deleted).unwrap_or(u32::MAX),
        file: delta.file.clone(),
    })
}

pub(crate) fn diff_of(result: &qaqh_tools::workspace::execution::ToolExecResult) -> Option<String> {
    result
        .result
        .diff
        .clone()
        .filter(|diff| !diff.trim().is_empty())
}

pub(crate) fn v3_view(view: qaqh_tool_core::v2::V3ToolView) -> ToolArtifactView {
    use qaqh_protocol::{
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
        } => ToolArtifactView::FileMutation {
            path,
            op: match op {
                FileOp::Created => ToolFileOp::Created,
                FileOp::Updated => ToolFileOp::Updated,
                FileOp::Patched => ToolFileOp::Patched,
                FileOp::Deleted => ToolFileOp::Deleted,
                FileOp::RangeCopy => ToolFileOp::RangeCopy,
            },
            lines_added,
            lines_removed,
            diff: content_ref(diff),
        },
        qaqh_tool_core::v2::V3ToolView::ImageArtifact { source, mime, image } => {
            ToolArtifactView::ImageArtifact { source, mime, image: content_ref(image) }
        }
        qaqh_tool_core::v2::V3ToolView::SearchHits {
            query,
            scope_path,
            glob,
            context_lines,
            files_only,
            hits,
            total_matches,
            file_count,
            files_scanned,
            files_searched,
            truncated,
        } => {
            ToolArtifactView::SearchHits {
                query,
                scope_path,
                glob,
                context_lines,
                files_only,
                hits: hits
                    .into_iter()
                    .map(|hit| ToolSearchHitView { path: hit.path, line: hit.line, excerpt: hit.excerpt })
                    .collect(),
                total_matches,
                file_count,
                files_scanned,
                files_searched,
                truncated,
            }
        }
        qaqh_tool_core::v2::V3ToolView::ExecOutput {
            exit_code,
            output,
            exec_session_id,
            yielded,
            line_count,
            output_bytes,
        } => {
            ToolArtifactView::ExecOutput {
                exit_code,
                output: content_ref(output),
                exec_session_id,
                yielded,
                line_count,
                output_bytes,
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
        qaqh_tool_core::v2::V3ToolView::SurfaceAck { surface_id, revision } => {
            ToolArtifactView::SurfaceAck { surface_id, revision }
        }
        qaqh_tool_core::v2::V3ToolView::McpCatalog { servers } => ToolArtifactView::McpCatalog {
            servers: servers
                .into_iter()
                .map(|server| qaqh_protocol::McpServerView {
                    server: server.server,
                    tools: server
                        .tools
                        .into_iter()
                        .map(|tool| qaqh_protocol::McpToolView {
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
        qaqh_tool_core::v2::V3ToolView::ExploreMap {
            root,
            query,
            files_scanned,
            files_parsed,
            total_bytes,
            truncated,
            languages,
            manifests,
            hotspots,
        } => ToolArtifactView::ExploreMap {
            root,
            query,
            files_scanned,
            files_parsed,
            total_bytes,
            truncated,
            languages: languages
                .into_iter()
                .map(|lang| qaqh_protocol::ExploreLangCountView {
                    label: lang.label,
                    count: lang.count,
                })
                .collect(),
            manifests: manifests
                .into_iter()
                .map(|entry| qaqh_protocol::ExploreEntryView {
                    path: entry.path,
                    lines: entry.lines,
                    refs: entry.refs,
                    summary: entry.summary,
                })
                .collect(),
            hotspots: hotspots
                .into_iter()
                .map(|entry| qaqh_protocol::ExploreEntryView {
                    path: entry.path,
                    lines: entry.lines,
                    refs: entry.refs,
                    summary: entry.summary,
                })
                .collect(),
        },
        qaqh_tool_core::v2::V3ToolView::External { server, tool, payload, preview } => {
            ToolArtifactView::External { server, tool, payload: content_ref(payload), preview }
        }
    }
}

pub(crate) fn content_ref(reference: qaqh_tool_core::v2::ContentRef2) -> qaqh_protocol::ContentRef {
    match reference {
        qaqh_tool_core::v2::ContentRef2::Inline { text } => {
            qaqh_protocol::ContentRef::Inline { text }
        }
        qaqh_tool_core::v2::ContentRef2::Blob { hash, len } => {
            qaqh_protocol::ContentRef::Blob { hash, len }
        }
    }
}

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

    use super::v3_view;

    #[test]
    fn todo_item_view_single_shape_end_to_end() {
        let items = vec![qaqh_protocol::TodoItemView {
            id: "t-1".into(),
            title: "冻结契约".into(),
            description: "四合一收敛".into(),
            status: qaqh_protocol::TodoStatus::InProgress,
            evidence: Some("todo_item_view_single_shape_end_to_end".into()),
            owner: Some("SES-MAIN".into()),
        }];
        let view = v3_view(qaqh_tool_core::v2::V3ToolView::TodoSnapshot {
            items: items.clone(),
        });
        let qaqh_protocol::ToolArtifactView::TodoSnapshot { items: out } = view else {
            panic!("v3_view must produce TodoSnapshot");
        };
        assert_eq!(out, items, "四合一后必须逐字段直通(旧实现丢 id/description/evidence)");
    }
}
