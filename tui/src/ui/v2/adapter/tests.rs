use super::*;
use crate::app::timeline_model::TimelineModel;
use crate::app::v3_fixtures as fx;
use crate::protocol::SessionEvent;

fn model_with_tool(view: crate::protocol::ToolArtifactView, name: &str) -> TimelineModel {
    model_with_tool_status(view, name, crate::protocol::ToolCallStatus::Succeeded)
}

fn model_with_tool_status(
    view: crate::protocol::ToolArtifactView,
    name: &str,
    status: crate::protocol::ToolCallStatus,
) -> TimelineModel {
    let mut model = TimelineModel::default();
    let mut snapshot = fx::snapshot();
    snapshot.turns = vec![fx::turn_summary("t1", 1, None)];
    snapshot.tail_blocks = vec![fx::tool_block("b1", "t1", 1, "c1")];
    let mut call = fx::tool_view("c1", "t1", name, status);
    call.view = Some(view);
    snapshot.tool_calls = vec![call];
    model.replace_from_snapshot(&snapshot, &HashMap::new());
    model
}

fn tool_of(model: &TimelineModel) -> ToolBlock {
    let blocks = from_turns(&model.turns);
    blocks
        .into_iter()
        .find_map(|block| match block.kind {
            BlockKind::Tool(tool) => Some(*tool),
            _ => None,
        })
        .expect("工具卡必须被渲染")
}

/// **用户消息单投影**：权威 User 块只经 `turn.user_text` 画一次「❯」行；
/// 若 User 块还落进 `round.blocks` 被投影成 Assistant 文本，同一段用户
/// 输入就会在消息区出现两条。反证：恢复 `upsert_block_view` 对 User 块
/// 的落盘（或 `Block::from_view` 放行 User），本测试变红。
#[test]
fn user_message_projects_exactly_once() {
    let mut model = TimelineModel::default();
    let cache = HashMap::new();
    model.apply_event(&fx::turn_started("t1", 1), &cache);
    model.apply_event(
        &SessionEvent::TimelineAppended {
            session_id: fx::session_id(),
            block: Box::new(fx::user_block("b0", "t1", 1, "跑一下测试")),
        },
        &cache,
    );
    model.apply_event(
        &SessionEvent::TimelineAppended {
            session_id: fx::session_id(),
            block: Box::new(fx::answer_block("b1", "t1", 2, "好的")),
        },
        &cache,
    );
    let blocks = from_turns(&model.turns);
    let user_lines = blocks
        .iter()
        .filter(|block| matches!(block.kind, BlockKind::User { .. }))
        .count();
    assert_eq!(user_lines, 1, "用户行只能有一条");
    let dupes = blocks
        .iter()
        .filter(|block| match &block.kind {
            BlockKind::Assistant { text } => text == "跑一下测试",
            _ => false,
        })
        .count();
    assert_eq!(dupes, 0, "用户输入不得再以 Assistant 文本投影一次");
}

/// **运行中 exec 工具卡指针化**（ADR-0087）：运行中且 exec 支撑的卡收敛为
/// 单行指针（正文唯一出口是底部尾窗面板），终态卡照常渲染输出正文。
/// 反证：去掉 `from_tool` 的 live-exec 折叠分支，第一条断言变红。
#[test]
fn running_exec_card_collapses_to_pointer_line() {
    let theme = crate::theme::Theme::resolve(
        crate::theme::ThemeKind::QaqhNight,
        crate::theme::ColorSupport::TrueColor,
    );
    let mut model = TimelineModel::default();
    let mut snapshot = fx::snapshot();
    snapshot.turns = vec![fx::turn_summary("t1", 1, None)];
    snapshot.tail_blocks = vec![fx::tool_block("b1", "t1", 1, "c1")];
    let mut running = fx::tool_view("c1", "t1", "bash", crate::protocol::ToolCallStatus::Running);
    running.exec_session_id = Some(crate::protocol::ExecSessionId::new("e1").expect("exec id"));
    running.description = Some("跑全量测试".into());
    running.output = Some(crate::protocol::ContentRef::Inline {
        text: "compiling foo\ncompiling bar".into(),
    });
    snapshot.tool_calls = vec![running];
    model.replace_from_snapshot(&snapshot, &HashMap::new());

    let blocks = from_turns(&model.turns);
    let tool = blocks
        .iter()
        .find_map(|block| match &block.kind {
            BlockKind::Tool(tool) => Some(tool.as_ref()),
            _ => None,
        })
        .expect("工具卡必须被渲染");
    assert_eq!(tool.state, ToolState::Running);
    let lines = super::super::transcript::render_block(blocks.first().unwrap(), 60, &theme);
    assert_eq!(lines.len(), 1, "运行中 exec 卡必须收敛为单行指针");
    let rendered = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<String>();
    assert!(rendered.contains("跑全量测试"), "指针卡保留意图摘要");

    // 终态回归：同一调用转成功后正文照常渲染（不得被折叠误伤）。
    let mut model = TimelineModel::default();
    let mut snapshot = fx::snapshot();
    snapshot.turns = vec![fx::turn_summary("t1", 1, None)];
    snapshot.tail_blocks = vec![fx::tool_block("b1", "t1", 1, "c1")];
    let mut done = fx::tool_view(
        "c1",
        "t1",
        "bash",
        crate::protocol::ToolCallStatus::Succeeded,
    );
    done.exec_session_id = Some(crate::protocol::ExecSessionId::new("e1").expect("exec id"));
    done.description = Some("跑全量测试".into());
    done.output = Some(crate::protocol::ContentRef::Inline {
        text: "test result: ok".into(),
    });
    snapshot.tool_calls = vec![done];
    model.replace_from_snapshot(&snapshot, &HashMap::new());
    let blocks = from_turns(&model.turns);
    let lines = super::super::transcript::render_block(blocks.first().unwrap(), 60, &theme);
    assert!(lines.len() > 1, "终态卡必须保留输出正文，不受指针化影响");
}

/// **文件改动族**：路径与动词来自 `FileMutation.op`，行数来自权威增量。
#[test]
fn file_mutation_renders_path_op_and_lines() {
    let model = model_with_tool(
        crate::protocol::ToolArtifactView::FileMutation {
            path: "src/main.rs".into(),
            op: crate::protocol::ToolFileOp::Patched,
            lines_added: 7,
            lines_removed: 2,
            diff: crate::protocol::ContentRef::Inline {
                text: "@@ -1 +1 @@\n-a\n+b".into(),
            },
        },
        "apply_patch",
    );
    let tool = tool_of(&model);
    match tool.header.as_ref().expect("文件改动必须有头部") {
        ToolHeader::Path { path, op } => {
            assert_eq!(path, "src/main.rs");
            assert_eq!(*op, PathOp::Patch);
        }
        other => panic!("头部应为 Path：{other:?}"),
    }
    let stats = tool.line_stats.expect("权威行差必须上屏");
    assert_eq!((stats.add, stats.del, stats.estimating), (7, 2, false));
    assert!(tool.diff.as_deref().is_some_and(|diff| diff.contains("+b")));
}

/// **执行输出**：退出码进状态行，输出进正文。
#[test]
fn exec_output_renders_exit_code_and_body() {
    let model = model_with_tool(
        crate::protocol::ToolArtifactView::ExecOutput {
            exit_code: Some(3),
            output: crate::protocol::ContentRef::Inline {
                text: "boom".into(),
            },
            exec_session_id: None,
            yielded: false,
            line_count: Some(1),
            output_bytes: Some(4),
        },
        "bash",
    );
    let tool = tool_of(&model);
    assert_eq!(tool.exit_code, Some(3));
    assert_eq!(tool.output.as_deref(), Some("boom"));
    assert_eq!(tool.outcome.as_deref(), Some("1 行 · 4 B"));
    assert!(matches!(tool.header, Some(ToolHeader::Shell { .. })));
}

/// **失败退出码**：非零退出码进状态行（不是塞进正文里让人找）。
#[test]
fn failed_exec_labels_exit_code() {
    let model = model_with_tool_status(
        crate::protocol::ToolArtifactView::ExecOutput {
            exit_code: Some(3),
            output: crate::protocol::ContentRef::Inline {
                text: "boom".into(),
            },
            exec_session_id: None,
            yielded: false,
            line_count: Some(1),
            output_bytes: Some(4),
        },
        "bash",
        crate::protocol::ToolCallStatus::Failed,
    );
    let tool = tool_of(&model);
    assert_eq!(tool.failure.as_deref(), Some("exit 3"));
}

/// **检索命中**：查询词进头部，命中列表进正文（不解析 JSON）。
#[test]
fn search_hits_render_query_and_lines() {
    let model = model_with_tool(
        crate::protocol::ToolArtifactView::SearchHits {
            query: "fn main".into(),
            scope_path: Some("src/".into()),
            glob: Some("*.rs".into()),
            context_lines: None,
            files_only: false,
            hits: vec![crate::protocol::ToolSearchHitView {
                path: "src/main.rs".into(),
                line: Some(12),
                excerpt: "fn main() {".into(),
            }],
            total_matches: Some(9),
            file_count: None,
            files_scanned: Some(10),
            files_searched: Some(5),
            truncated: true,
        },
        "grep",
    );
    let tool = tool_of(&model);
    match tool.header.as_ref().expect("检索必须有头部") {
        ToolHeader::Query { query, scope } => {
            assert_eq!(query, "fn main");
            assert_eq!(scope.as_deref(), Some("src/ (*.rs)"));
        }
        other => panic!("头部应为 Query：{other:?}"),
    }
    let body = tool.output.as_deref().unwrap_or_default();
    assert!(body.contains("src/main.rs:12"), "{body}");
    assert!(!body.contains("处命中"), "摘要不得混进正文：{body}");
    assert_eq!(
        tool.outcome.as_deref(),
        Some("9 处命中 · 显示前 1 条 · 截断"),
        "截断结论必须进徽标且可见"
    );
}

/// **文件读取**：行数进结论徽标，正文是纯内容（不再拼「N 行」首行）。
///
/// 反证：把 `artifact_body` 的 FileRead 改回拼首行，`output` 断言变红；
/// 把 `artifact_outcome` 的 FileRead 臂删掉，`outcome` 断言变红。
#[test]
fn file_read_outcome_carries_line_count_not_body() {
    let model = model_with_tool(
        crate::protocol::ToolArtifactView::FileRead {
            path: "src/lib.rs".into(),
            content: crate::protocol::ContentRef::Inline {
                text: "L1\nL2\nL3".into(),
            },
            line_count: Some(3),
        },
        "read",
    );
    let tool = tool_of(&model);
    assert_eq!(tool.outcome.as_deref(), Some("3 行"));
    assert_eq!(tool.output.as_deref(), Some("L1\nL2\nL3"));
}

/// **子代理动作**：名称与摘要上屏（不依赖 timeline 文本）。
#[test]
fn subagent_op_renders_label_and_summary() {
    let model = model_with_tool(
        crate::protocol::ToolArtifactView::SubagentOp {
            op: crate::protocol::ToolSubagentOpKind::Spawned,
            session_id: "ses-child".into(),
            name: Some("explorer".into()),
            summary: "已派生".into(),
            task_text: Some("找一下入口".into()),
        },
        "spawn_agent",
    );
    let tool = tool_of(&model);
    match tool.header.as_ref().expect("子代理动作必须有头部") {
        ToolHeader::Other { label } => assert!(label.contains("explorer"), "{label}"),
        other => panic!("头部应为 Other：{other:?}"),
    }
    let body = tool.output.as_deref().unwrap_or_default();
    assert!(
        body.contains("已派生") && body.contains("找一下入口"),
        "{body}"
    );
}

/// **压缩分隔条**：锚点回合仍在窗口内 → 插在该回合块之后；锚点被淘汰 →
/// 顶到最前（分隔条不随锚点消失而消失）。
///
/// 反证：把 `splice_compaction_marks` 的 `None => 0` 改成直接跳过，第二条
/// 断言里的分隔条会消失。
#[test]
fn compaction_mark_splices_after_anchor_turn_or_at_head() {
    use crate::app::timeline_model::CompactionMark;
    let theme = crate::theme::Theme::current();
    let mut model = TimelineModel::default();
    let mut snapshot = fx::snapshot();
    snapshot.turns = vec![
        fx::turn_summary("t1", 1, Some(crate::protocol::TurnTerminal::Completed)),
        fx::turn_summary("t2", 2, Some(crate::protocol::TurnTerminal::Completed)),
    ];
    snapshot.tail_blocks = vec![
        fx::user_block("b1", "t1", 1, "第一轮"),
        fx::answer_block("b2", "t1", 2, "答"),
        fx::user_block("b3", "t2", 3, "第二轮"),
        fx::answer_block("b4", "t2", 4, "答"),
    ];
    model.replace_from_snapshot(&snapshot, &HashMap::new());
    model.compaction_marks = vec![
        CompactionMark {
            after_turn_id: Some("t1".into()),
            context_revision: 1,
        },
        CompactionMark {
            after_turn_id: Some("已淘汰".into()),
            context_revision: 2,
        },
    ];
    let blocks = from_model_with_expanded_blocks(&model, &HashSet::new(), &HashSet::new());
    let kinds: Vec<&BlockKind> = blocks.iter().map(|block| &block.kind).collect();
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, BlockKind::System { .. })),
        "压缩分隔条必须出现：{kinds:?}"
    );
    // 顶到最前的那条（锚点已淘汰）是第 0 块。
    assert!(
        matches!(kinds.first(), Some(BlockKind::System { .. })),
        "锚点被淘汰的分隔条必须顶到最前：{kinds:?}"
    );
    let _ = theme;
}

/// **思考块**：空思考在封口后不画（B1：丢弃必须可见的是「丢弃」，不是空壳）。
#[test]
fn sealed_empty_thinking_is_hidden() {
    let mut model = TimelineModel::default();
    let mut snapshot = fx::snapshot();
    snapshot.turns = vec![fx::turn_summary(
        "t1",
        1,
        Some(crate::protocol::TurnTerminal::Completed),
    )];
    snapshot.tail_blocks = vec![fx::text_block(
        "b1",
        "t1",
        1,
        crate::protocol::BlockKind::Reasoning,
        "",
    )];
    model.replace_from_snapshot(&snapshot, &HashMap::new());
    assert!(block_visible(&model.turns[0].rounds[0].blocks[0], BlockState::Sealed) == false);
}
