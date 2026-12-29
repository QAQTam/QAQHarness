//! `/export`：会话 transcript → Markdown（M4）。
//!
//! 数据源 = **timeline 模型**（非渲染缓存）：输出与终端宽度无关、可跨端复用；
//! 展示投影（display）优先、H16 旧字段回退，与渲染层同一口径。
//!
//! 范围：仅当前窗口内的回合（`timeline.turns`）；更早回合的折叠/归档
//! 状态如实标注在头部（B1「丢弃必须可见」）。reasoning body 不驻留
//! （D1 有损客户端纪律）——思考信息以回合头的聚合计数呈现。

use crate::app::session::SessionState;
use crate::app::transcript_view::{TimelineBlockKind, TimelineToolState, TimelineTurnState};
use crate::app::timeline_model::{Block, ToolCard, Turn};
use crate::protocol::ToolArtifactView;

/// 渲染整个会话为 Markdown。
pub(crate) fn export_markdown(sess: &SessionState) -> String {
    let mut out = String::new();
    out.push_str("# qaqh 会话导出\n\n");
    out.push_str(&format!("- 会话：`{}`\n", sess.session_id));
    out.push_str(&format!(
        "- 回合数：{}（当前窗口内）\n",
        sess.timeline.turns.len()
    ));
    out.push_str(&format!(
        "- 导出时间：{}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    ));
    if sess.timeline.has_more {
        out.push_str("- ⚠ 更早回合已折叠（不在本文件内）\n");
    } else if sess.timeline.truncated_before {
        out.push_str("- ⚠ 更早回合未包含（仅存于 daemon 归档）\n");
    }
    out.push('\n');
    for (i, turn) in sess.timeline.turns.iter().enumerate() {
        export_turn(&mut out, i + 1, turn);
    }
    out
}

/// 单个回合的 Markdown（`/history` 的详情视图与「导出此回合」共用同一份文本，
/// 所以详情里看到的就是导出出去的内容）。
pub(crate) fn export_turn_markdown(turn: &Turn, number: usize) -> String {
    let mut out = String::new();
    export_turn(&mut out, number, turn);
    out
}

/// 默认导出路径：`./qaqh-export-{session_id 前 8 位}-{时间戳}.md`。
pub(crate) fn default_export_path(session_id: &str) -> std::path::PathBuf {
    let short: String = session_id.chars().take(8).collect();
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
    std::path::PathBuf::from(format!("qaqh-export-{short}-{ts}.md"))
}

fn export_turn(out: &mut String, n: usize, turn: &Turn) {
    let mut head = format!("## Turn {n} · {}", turn_state_label(turn.state));
    if turn.thinking.segments > 0 {
        head.push_str(&format!(
            " · 思考 {} 段/{} 行",
            turn.thinking.segments, turn.thinking.lines
        ));
    }
    let (total, failed) = tool_counts(turn);
    if total > 0 {
        head.push_str(&format!(" · {total} 工具"));
        if failed > 0 {
            head.push_str(&format!("（{failed}✗）"));
        }
    }
    out.push_str(&head);
    out.push_str("\n\n");

    if turn.offloaded {
        out.push_str("> ⚠ 本回合已 offload——正文仅剩预览壳，完整内容存于 daemon。\n\n");
    }
    if let Some(f) = &turn.failure {
        out.push_str(&format!("> ✗ 失败（{}）：{}\n\n", f.code, f.message));
    }

    // 用户消息引用化（保留原文换行）。
    out.push_str("**❯ 用户**\n\n");
    if turn.user_text.trim().is_empty() {
        out.push_str("> （空）\n\n");
    } else {
        for line in turn.user_text.lines() {
            out.push_str("> ");
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }

    for round in &turn.rounds {
        for block in &round.blocks {
            export_block(out, block);
        }
    }
    out.push_str("---\n\n");
}

fn export_block(out: &mut String, block: &Block) {
    match block.kind {
        TimelineBlockKind::Text => {
            if !block.text.trim().is_empty() {
                out.push_str(&block.text);
                out.push_str("\n\n");
            }
        }
        // D1：reasoning body 不驻留（聚合计数在回合头）；活动回合的 body 仅
        // 存在于 Ctrl+T 浮层，不进导出。
        TimelineBlockKind::Reasoning => {}
        TimelineBlockKind::Notice => {
            for line in block.text.lines() {
                out.push_str("> · ");
                out.push_str(line);
                out.push('\n');
            }
            out.push('\n');
        }
        TimelineBlockKind::Tool => {
            if let Some(tool) = &block.tool {
                export_tool(out, tool);
            }
        }
    }
}

fn export_tool(out: &mut String, tool: &ToolCard) {
    let mut head = format!("### ⚙ {} · {}", tool.name, tool_state_label(tool.state));
    if let Some(m) = tool.metrics.as_ref() {
        if m.elapsed_ms > 0 {
            head.push_str(&format!(" · {:.1}s", m.elapsed_ms as f64 / 1000.0));
        }
        if m.output_bytes > 0 {
            head.push_str(&format!(" · {}", human_bytes(m.output_bytes)));
        }
    }
    out.push_str(&head);
    out.push_str("\n\n");

    // header：`ToolArtifactView` 是后端直供的结构化产出视图（`ADR-0046`）；
    // 本仓不再解析工具正文，也不维护 header/body 第二套投影。
    if let Some(line) = tool.view.as_ref().and_then(artifact_header) {
        out.push_str(&line);
        out.push('\n');
    }
    let summary = tool.summary.as_deref().filter(|s| !s.is_empty());
    if let Some(s) = summary {
        out.push_str(&format!("- 摘要：{}", s.replace('\n', " ")));
        out.push('\n');
    }
    if let Some(args) = tool
        .args_json
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "{}")
    {
        out.push_str(&format!("- 参数：`{args}`"));
        out.push('\n');
    }
    out.push('\n');

    // body：diff 优先（补丁预览），否则原始输出。执行类产物沿用 `sh` 高亮。
    let lang = match tool.view {
        Some(ToolArtifactView::ExecOutput { .. }) => "sh",
        _ => "",
    };
    if let Some(diff) = tool.diff.as_deref().filter(|s| !s.trim().is_empty()) {
        push_fenced(out, "diff", diff);
    } else if let Some(output) = tool.output.as_deref().filter(|s| !s.trim().is_empty()) {
        push_fenced(out, lang, output);
    }

    if let Some(f) = &tool.failure {
        out.push_str(&format!("> ✗ 失败（{}）：{}\n\n", f.code, f.message));
    }
}

/// 结构化产出视图的头部摘要行（只读字段，不做推断）。
///
/// 只覆盖「导出时值得单列一行」的少量变体：路径、变更统计、查询命中、退出码与
/// 子代理/任务板动作。其余变体由 `ToolCard::summary` 承载，不在这里二次编故事。
fn artifact_header(view: &ToolArtifactView) -> Option<String> {
    match view {
        ToolArtifactView::FileRead { path, .. } => Some(format!("- 路径：`{path}`")),
        ToolArtifactView::FileMutation {
            path,
            lines_added,
            lines_removed,
            ..
        } => Some(format!(
            "- 路径：`{path}`（+{lines_added}/-{lines_removed}）"
        )),
        ToolArtifactView::SearchHits {
            query,
            total_matches,
            ..
        } => Some(match total_matches {
            Some(total) => format!("- 查询：`{query}`（{total} 命中）"),
            None => format!("- 查询：`{query}`"),
        }),
        ToolArtifactView::ExecOutput { exit_code, .. } => {
            exit_code.map(|code| format!("- 退出码：{code}"))
        }
        ToolArtifactView::SubagentOp { summary, .. } => Some(format!("- 子代理：{summary}")),
        ToolArtifactView::TaskBoardOp { summary, .. } => Some(format!("- 任务板：{summary}")),
        _ => None,
    }
}

fn push_fenced(out: &mut String, lang: &str, text: &str) {
    let t = text.trim_end();
    if t.is_empty() {
        return;
    }
    out.push_str("```");
    out.push_str(lang);
    out.push('\n');
    out.push_str(t);
    out.push_str("\n```\n\n");
}

fn tool_counts(turn: &Turn) -> (usize, usize) {
    let mut total = 0;
    let mut failed = 0;
    for round in &turn.rounds {
        for block in &round.blocks {
            if block.kind == TimelineBlockKind::Tool && block.tool.is_some() {
                total += 1;
                if block
                    .tool
                    .as_ref()
                    .is_some_and(|t| t.state == TimelineToolState::Failed)
                {
                    failed += 1;
                }
            }
        }
    }
    (total, failed)
}

fn turn_state_label(s: TimelineTurnState) -> &'static str {
    match s {
        TimelineTurnState::Running => "进行中",
        TimelineTurnState::Completed => "已完成",
        TimelineTurnState::Failed => "失败",
        TimelineTurnState::Cancelled => "已取消",
    }
}

fn tool_state_label(s: TimelineToolState) -> &'static str {
    match s {
        TimelineToolState::Prepared => "已准备",
        TimelineToolState::Running => "运行中",
        TimelineToolState::Succeeded => "已完成",
        TimelineToolState::Failed => "失败",
        TimelineToolState::Cancelled => "已取消",
        TimelineToolState::Backgrounded => "后台运行",
    }
}

/// 人类可读字节（契约 P2 展示口径）。
fn human_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::transcript_view::{
        TimelineBlockState, TimelineFailure, TimelineToolState, TimelineTurnState,
    };
    use crate::app::timeline_model::{Block, Round, ToolCard, Turn};

    fn block_text(id: &str, order: u32, text: &str) -> Block {
        Block {
            block_id: id.into(),
            block_order: order,
            kind: TimelineBlockKind::Text,
            state: TimelineBlockState::Sealed,
            text: text.into(),
            tool: None,
            last_fragment: 0,
            rev: 1,
        }
    }

    fn block_tool(id: &str, order: u32, tool: ToolCard) -> Block {
        Block {
            block_id: id.into(),
            block_order: order,
            kind: TimelineBlockKind::Tool,
            state: TimelineBlockState::Sealed,
            text: String::new(),
            tool: Some(tool),
            last_fragment: 0,
            rev: 1,
        }
    }

    fn card(name: &str, state: TimelineToolState) -> ToolCard {
        ToolCard {
            exit_code: None,
            exec_session_id: None,
            completed_at_ms: None,
            tool_call_id: format!("{name}-1"),
            name: name.into(),
            state,
            summary: None,
            args_json: None,
            output: None,
            diff: None,
            progress: String::new(),
            progress_truncated: false,
            progress_bytes_total: 0,
            progress_stream: None,
            metrics: None,
            failure: None,
            permission: None,
            view: None,
            stream_estimate: None,
        }
    }

    /// 导出夹具用的会话身份：取**规范的 UUID-ish 形状**（首 8 位是纯十六进制），
    /// 这样 `default_export_path` 的「前 8 位」断言不会因为分隔符落进切片而变味。
    const SESSION: &str = "abcdef1234567890";

    fn sess_with(turns: Vec<Turn>) -> SessionState {
        let mut s = SessionState::new(SESSION.to_string());
        s.timeline.turns = turns;
        s
    }

    #[test]
    fn export_contains_turn_head_user_and_tool_card() {
        let mut t = Turn {
            turn_id: "t1".into(),
            turn_index: Some(1),
            started_at_ms: None,
            user_text: "修复登录 bug".into(),
            state: TimelineTurnState::Completed,
            failure: None,
            sealed: true,
            offloaded: false,
            thinking: crate::app::timeline_model::ThinkingStats {
                segments: 3,
                lines: 120,
            },
            rounds: vec![Round {
                round_num: 0,
                sealed: true,
                is_final: true,
                blocks: vec![
                    block_text("b1", 0, "已修复。"),
                    {
                        let mut c = card("bash", TimelineToolState::Succeeded);
                        c.summary = Some("cargo test 通过".into());
                        c.output = Some("202 passed".into());
                        c.view = Some(ToolArtifactView::ExecOutput {
                            exit_code: Some(0),
                            output: crate::protocol::ContentRef::Inline {
                                text: "202 passed".into(),
                            },
                            exec_session_id: None,
                            yielded: false,
                            line_count: Some(1),
                            output_bytes: Some(10),
                        });
                        block_tool("b2", 1, c)
                    },
                    {
                        let mut c = card("edit", TimelineToolState::Failed);
                        c.failure = Some(TimelineFailure {
                            code: "E1".into(),
                            message: "补丁不匹配".into(),
                            retryable: false,
                            recovery_hint: None,
                        });
                        block_tool("b3", 2, c)
                    },
                ],
            }],
        };
        t.sealed = true;
        let sess = sess_with(vec![t]);
        let md = export_markdown(&sess);

        assert!(md.contains("# qaqh 会话导出"), "{md}");
        assert!(md.contains("- 会话：`abcdef1234567890`"), "{md}");
        assert!(
            md.contains("## Turn 1 · 已完成 · 思考 3 段/120 行 · 2 工具（1✗）"),
            "回合头聚合：{md}"
        );
        assert!(md.contains("**❯ 用户**"), "{md}");
        assert!(md.contains("> 修复登录 bug"), "用户引用：{md}");
        assert!(md.contains("已修复。"), "{md}");
        assert!(md.contains("### ⚙ bash · 已完成"), "{md}");
        assert!(md.contains("- 退出码：0"), "{md}");
        assert!(md.contains("- 摘要：cargo test 通过"), "{md}");
        assert!(md.contains("```sh\n202 passed\n```"), "shell body：{md}");
        assert!(md.contains("> ✗ 失败（E1）：补丁不匹配"), "失败内联：{md}");
    }

    #[test]
    fn export_marks_folded_history_and_offload() {
        let mut sess = sess_with(vec![]);
        sess.timeline.has_more = true;
        let md = export_markdown(&sess);
        assert!(md.contains("更早回合已折叠"), "{md}");

        let mut sess2 = sess_with(vec![]);
        sess2.timeline.truncated_before = true;
        let md2 = export_markdown(&sess2);
        assert!(md2.contains("仅存于 daemon 归档"), "{md2}");
    }

    #[test]
    fn default_path_shape() {
        let p = default_export_path(SESSION);
        let s = p.to_string_lossy().to_string();
        assert!(s.starts_with("qaqh-export-abcdef12-"), "{s}");
        assert!(s.ends_with(".md"), "{s}");
    }
}
