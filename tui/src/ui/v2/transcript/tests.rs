//! Transcript 渲染回归（自 `transcript.rs` 拆出）。

    use super::*;
    use crate::theme::{ColorSupport, ThemeKind};

    /// 工具块测试构造器：默认无类型化头部/流/截断（legacy summary 路径）。
    fn tool_block(name: &str, summary: Option<&str>, state: ToolState) -> ToolBlock {
        ToolBlock {
            name: name.to_string(),
            summary: summary.map(str::to_string),
            todo: None,
            state,
            output: None,
            diff: None,
            progress: None,
            failure: None,
            duration: None,
            bytes: None,
            expanded: false,
            header: None,
            streams: None,
            exit_code: None,
            truncated: false,
            line_stats: None,
            outcome: None,
        }
    }

    /// 实测入参：取自 `~/.qaqh/sessions/01a1055a-.../messages.jsonl`。
    /// 字段名是 `items`，`description` 只在变化时出现。
    /// `title` 自 2026-10-04 起可选：带既有 `id` 时省略 = 后端沿用原标题。
    const REAL_TODO_ARGS: &str = r#"{"items":[
        {"description":"用 codegraph + 源码定位 runtime 内最重模块及其职责边界","status":"in_progress","title":"重区地图：qaqh-runtime 模块职责与体量分布"},
        {"description":"registry.rs / timeline.rs / engine_turn.rs / ringing/hub.rs 的解耦候选","status":"pending","title":"耦合热点：god file 的扇入扇出与可拆点"},
        {"description":"fallback、降级、双路径、legacy 兼容、文本再解析等","status":"pending","title":"防御性/兼容设计清单（带证据）"}
    ]}"#;

    /// 服务端成功返回（`tool.output` / `model.text`）就是这串记账 JSON——
    /// 也就是现在会被直接铺到屏幕上的那串东西。
    const REAL_TODO_OUTPUT: &str = r#"{"replaced":0,"total":3,"assigned":["T1","T2","T3"],"current_id":"T1","message":"Plan updated: 3 item(s) (3 new).","timeis":"UTC+8 2026-10-04 13:24","status":"ok"}"#;

    fn todo_tool(args: &str, state: ToolState) -> ToolBlock {
        let mut tool = tool_block("todo_write", None, state);
        tool.todo = TodoBlock::parse(args);
        tool
    }

    fn todo_text(tool: &ToolBlock) -> String {
        text_of(&render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool.clone()))),
            60,
            &theme(),
        ))
    }

    #[test]
    fn todo_block_parses_real_wire_payload() {
        let todo = TodoBlock::parse(REAL_TODO_ARGS).expect("parse");
        assert_eq!(todo.items.len(), 3);
        assert_eq!(todo.items[0].status, TodoStatus::InProgress);
        assert_eq!(
            todo.items[0].title,
            "重区地图：qaqh-runtime 模块职责与体量分布"
        );
        assert_eq!(todo.counts(), (2, 1, 0));

        // 契约是 `items`——不是 Claude Code 的 `todos`，也不是 Codex 的 `plan`。
        assert!(TodoBlock::parse(r#"{"todos":[{"title":"a","status":"pending"}]}"#).is_none());
        assert!(TodoBlock::parse(r#"{"plan":[{"step":"a","status":"pending"}]}"#).is_none());
        // 既没 title 也没 id：这条指代不了任何东西，按畸形整体回退。
        assert!(TodoBlock::parse(r#"{"items":[{"status":"pending"}]}"#).is_none());
        // 未知状态不接受（服务端只认三态）。
        assert!(TodoBlock::parse(r#"{"items":[{"title":"a","status":"open"}]}"#).is_none());
        // 空清单与畸形 JSON 都不接管渲染。
        assert!(TodoBlock::parse(r#"{"items":[]}"#).is_none());
        assert!(TodoBlock::parse("not json").is_none());
    }

    /// 带既有 id、省略 title 的条目是**合法入参**（后端沿用原标题）。
    ///
    /// 卡片只有本次入参、看不到上一版清单，所以退回显示 id；id 的三种写法
    /// （`"T1"` / `"1"` / `1`）必须归一化成同一个键，否则面板继承标题会落空。
    #[test]
    fn todo_block_accepts_title_less_items_and_normalizes_ids() {
        let todo =
            TodoBlock::parse(r#"{"items":[{"id":"T1","status":"completed"}]}"#).expect("parse");
        assert_eq!(todo.items[0].title, "");
        assert_eq!(todo.items[0].id.as_deref(), Some("T1"));
        assert!(
            todo_text(&todo_tool(
                r#"{"items":[{"id":"T1","status":"completed"}]}"#,
                ToolState::Success
            ))
            .contains("[x] T1")
        );

        for raw in [
            r#"{"items":[{"id":"T1","status":"pending"}]}"#,
            r#"{"items":[{"id":"1","status":"pending"}]}"#,
            r#"{"items":[{"id":1,"status":"pending"}]}"#,
        ] {
            let todo = TodoBlock::parse(raw).expect(raw);
            assert_eq!(todo.items[0].id.as_deref(), Some("T1"), "{raw}");
        }
        // 非法 id 不能当成「没有 id」蒙混过关：它和空标题一起构成畸形条目。
        assert!(TodoBlock::parse(r#"{"items":[{"id":"nope","status":"pending"}]}"#).is_none());
    }

    /// 成功态：画清单，**不画那串记账 JSON**；头部只报进度，不再堆
    /// `N 项 · N 进行中 · N 待办`，也不另起一行 `✓ done`。
    #[test]
    fn todo_write_success_renders_checklist_instead_of_json() {
        let mut tool = todo_tool(REAL_TODO_ARGS, ToolState::Success);
        tool.output = Some(REAL_TODO_OUTPUT.to_string());
        let text = todo_text(&tool);

        assert!(text.contains("Updated Plan · 0/3 完成"), "{text}");
        assert!(!text.contains("done"), "成功态不再另起状态行：{text}");
        assert!(text.contains("[>] 重区地图"), "{text}");
        assert!(text.contains("[ ] 耦合热点"), "{text}");

        // 记账 JSON 一个字都不该上屏。
        assert!(!text.contains("replaced"), "{text}");
        assert!(!text.contains("assigned"), "{text}");
        assert!(!text.contains("current_id"), "{text}");
        assert!(!text.contains("Plan updated"), "{text}");

        // 服务端 `display.header.label` 就是 `"todo"`，拼进头部会得到重复。
        assert!(!text.contains("Todo Write todo"), "{text}");
    }

    /// 失败态：错误正文是证据，照常显示；此时**不能**画清单——那会让人以为
    /// 计划更新成功了。实测 4 次调用挂了 2 次，其中一次入参本身是可解析的
    /// （id 引用了不存在的项），所以必须靠状态判定而不是"参数能不能解析"。
    #[test]
    fn todo_write_failure_keeps_error_body_and_hides_checklist() {
        let mut tool = todo_tool(REAL_TODO_ARGS, ToolState::Failed);
        tool.failure = Some("not_found".to_string());
        tool.output = Some(
            "items[0] references unknown id T1\nHint: Omit \"id\" to assign a new one, or use todo_list to inspect existing IDs."
                .to_string(),
        );
        let text = todo_text(&tool);

        assert!(text.contains("references unknown id T1"), "{text}");
        assert!(text.contains("Hint: Omit"), "{text}");
        assert!(!text.contains("[>] 重区地图"), "{text}");
        // 头部 = 状态词 + 分类 code + 工具名；失败态不报进度（清单没画）。
        assert!(text.contains("Failed (not_found) Todo Write"), "{text}");
        assert!(!text.contains("完成"), "{text}");
    }

    /// 成功但参数解析不出来（契约漂移）：退回通用正文，宁可露出原始返回，
    /// 也不静默吞掉一次计划更新。
    #[test]
    fn todo_write_unparsable_args_fall_back_to_raw_body() {
        let mut tool = tool_block("todo_write", None, ToolState::Success);
        tool.output = Some(REAL_TODO_OUTPUT.to_string());
        assert!(tool.todo.is_none());
        let text = todo_text(&tool);
        assert!(text.contains("replaced"), "{text}");
    }

    /// 排序按 Codex plan cell 的优先级（进行中 → 待办 → 已完成），折叠时
    /// 只留前三行并把溢出交给「点击展开」。
    #[test]
    fn todo_write_orders_active_first_and_folds_overflow() {
        let args = r#"{"items":[
            {"title":"已完成甲","status":"completed"},
            {"title":"待办乙","status":"pending"},
            {"title":"进行中丙","status":"in_progress"},
            {"title":"待办丁","status":"pending"},
            {"title":"已完成戊","status":"completed"}
        ]}"#;
        let collapsed = todo_text(&todo_tool(args, ToolState::Success));
        let active = collapsed.find("进行中丙").expect("active");
        let pending = collapsed.find("待办乙").expect("pending");
        assert!(active < pending, "进行中必须排在待办之前：{collapsed}");
        assert!(
            !collapsed.contains("已完成甲"),
            "折叠时不该画已完成的尾部：{collapsed}"
        );
        assert!(collapsed.contains("… +2 行（点击展开）"), "{collapsed}");

        let mut expanded = todo_tool(args, ToolState::Success);
        expanded.expanded = true;
        let full = todo_text(&expanded);
        assert!(full.contains("已完成甲"), "{full}");
        assert!(!full.contains("点击展开"), "{full}");
    }

    /// sticky 面板：进行中的那项钉在第一行，行数由 `max_rows` 封顶。
    #[test]
    fn todo_panel_pins_active_item_and_folds_to_budget() {
        let args = r#"{"items":[
            {"title":"已完成甲","status":"completed"},
            {"title":"待办乙","status":"pending"},
            {"title":"进行中丙","status":"in_progress"},
            {"title":"待办丁","status":"pending"},
            {"title":"已完成戊","status":"completed"}
        ]}"#;
        let todo = TodoBlock::parse(args).expect("parse");

        let lines = compose_todo_panel(&todo, 40, 4, &theme());
        assert_eq!(lines.len(), 4, "标题 + 2 项 + 溢出提示");
        let text = text_of(&lines);
        assert!(text.starts_with("待办 · 2/5 完成"), "{text}");
        assert!(text.contains("[>] 进行中丙"), "{text}");
        let active = text.find("进行中丙").expect("active");
        let pending = text.find("待办乙").expect("pending");
        assert!(active < pending, "进行中必须排在待办之前：{text}");
        assert!(text.contains("还有 3 项"), "{text}");

        // 行数够时不留溢出提示。
        let full = compose_todo_panel(&todo, 40, 6, &theme());
        assert_eq!(full.len(), 6);
        assert!(!text_of(&full).contains("还有"), "{}", text_of(&full));
    }

    /// 全部完成后面板让位（那条「全部打勾」的记录留在 transcript 卡片里）；
    /// 行数连标题 + 一项都放不下时也不画——半截面板比没有更糟。
    #[test]
    fn todo_panel_hides_when_everything_is_done_or_too_short() {
        let done = TodoBlock::parse(
            r#"{"items":[{"title":"甲","status":"completed"},{"title":"乙","status":"completed"}]}"#,
        )
        .expect("parse");
        assert!(compose_todo_panel(&done, 40, 6, &theme()).is_empty());

        let mixed = TodoBlock::parse(r#"{"items":[{"title":"甲","status":"in_progress"}]}"#)
            .expect("parse");
        assert!(compose_todo_panel(&mixed, 40, 1, &theme()).is_empty());
        assert_eq!(compose_todo_panel(&mixed, 40, 2, &theme()).len(), 2);
    }

    /// 面板是定高摘要：超宽标题按**显示宽度**截断补省略号，不折行、不溢出
    /// （中文按两格算，按字符数截断会撑破边框）。
    #[test]
    fn todo_panel_truncates_long_titles_to_width() {
        let todo = TodoBlock::parse(
            r#"{"items":[{"title":"这是一条特别特别长的待办标题用来验证截断行为","status":"in_progress"}]}"#,
        )
        .expect("parse");
        for width in 20..40usize {
            let lines = compose_todo_panel(&todo, width, 4, &theme());
            assert_eq!(lines.len(), 2, "width={width}");
            for line in &lines {
                assert!(
                    line.width() <= width,
                    "width={width} 面板行超出预算：{}",
                    line.width()
                );
            }
            let item = text_of(&lines[1..]);
            assert!(item.ends_with('…'), "width={width} 未截断：{item}");
        }
    }

    /// 行差是**头部徽标**（跟在路径后面），不再和时长/字节混成一条指标带。
    #[test]
    fn line_stats_render_as_a_header_badge() {
        let render = |tool: &ToolBlock| {
            text_of(&render_block(
                &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool.clone()))),
                60,
                &theme(),
            ))
        };
        let mut tool = tool_block("edit", None, ToolState::Success);
        tool.line_stats = Some(LineStats {
            add: 4,
            del: 2,
            estimating: false,
        });
        let text = render(&tool);
        let header = text.lines().next().unwrap_or_default();
        assert!(header.contains("+4"), "{text}");
        assert!(header.contains("−2"), "{text}");
        assert!(!header.contains("估算"), "终态权威值不得带估算角标: {text}");

        tool.line_stats = Some(LineStats {
            add: 4,
            del: 2,
            estimating: true,
        });
        let text = render(&tool);
        assert!(text.contains("估算"), "流式估算必须自报家门: {text}");
    }

    /// **结论徽标上头行**：outcome 投影到头部（折叠态先扫结论），不占正文行。
    ///
    /// 反证：把 `tool_header` 里的 outcome span 删掉，头行断言变红。
    #[test]
    fn outcome_badge_renders_on_header() {
        let mut tool = tool_block("read", None, ToolState::Success);
        tool.header = Some(ToolHeader::Path {
            path: "src/lib.rs".into(),
            op: PathOp::Read,
        });
        tool.outcome = Some("240 行".into());
        let text = text_of(&render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            80,
            &theme(),
        ));
        let header = text.lines().next().unwrap_or_default();
        assert!(header.contains("240 行"), "结论徽标必须上头行：{text}");
    }

    /// 无正文的成功调用**只占一行**。
    ///
    /// 旧形状每次调用强制两行（头 + `✓ done`），而 `✓ done` 在成功态是零信息量
    /// ——三家参考都把它并进头部。
    #[test]
    fn successful_tool_without_output_is_a_single_line() {
        let mut tool = tool_block("glob", None, ToolState::Success);
        tool.header = Some(ToolHeader::Other {
            label: "**/*.rs".into(),
        });
        let lines = render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            60,
            &theme(),
        );
        assert_eq!(lines.len(), 1, "{}", text_of(&lines));
        assert_eq!(text_of(&lines), "✓ Listed **/*.rs");
    }

    /// 正文挂 `└` 连接符、整体降一档亮度：三档左边缘（0/2/4）收成两档。
    #[test]
    fn tool_body_hangs_off_the_header_with_a_connector() {
        let theme = theme();
        let mut tool = tool_block("read", None, ToolState::Success);
        tool.output = Some("first\nsecond".into());
        let lines = render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            60,
            &theme,
        );
        assert_eq!(
            text_of(&lines),
            "✓ Read\n  └ first\n    second",
            "{}",
            text_of(&lines)
        );
        // 头部 primary（加粗），正文 muted——权重分层。
        assert_eq!(
            lines[1].spans.last().unwrap().style.fg,
            Some(theme.text.muted)
        );
    }

    /// 头部**裁剪**而不是折行：折成两行、第二行还不对齐的头部比截断更难看。
    #[test]
    fn tool_header_clips_instead_of_wrapping() {
        let mut tool = tool_block("exec", None, ToolState::Success);
        tool.header = Some(ToolHeader::Shell {
            command: "cargo test --workspace --all-features -- --nocapture".into(),
        });
        let lines = render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            40,
            &theme(),
        );
        assert_eq!(lines.len(), 1, "头部不得折行");
        let text = text_of(&lines);
        assert!(text.width() <= 40, "头部不得超宽：{text}");
        assert!(text.contains('…'), "超宽头部应截断：{text}");
    }

    fn read_block(id: &str, path: &str) -> TranscriptBlock {
        read_block_in(id, path, ToolState::Success, false)
    }

    fn read_block_in(id: &str, path: &str, state: ToolState, expanded: bool) -> TranscriptBlock {
        let mut tool = tool_block("read", None, state);
        tool.header = Some(ToolHeader::Path {
            path: path.into(),
            op: PathOp::Read,
        });
        tool.expanded = expanded;
        TranscriptBlock::new(id, BlockKind::Tool(Box::new(tool)))
    }

    fn grep_block(id: &str, query: &str) -> TranscriptBlock {
        let mut tool = tool_block("grep", None, ToolState::Success);
        tool.header = Some(ToolHeader::Query {
            query: query.into(),
            scope: None,
        });
        TranscriptBlock::new(id, BlockKind::Tool(Box::new(tool)))
    }

    /// 连续读文件合并成一张卡：一行结论 + 一份清单。
    ///
    /// 旧形状：3 张卡 = 3 行头 + 3 行正文 + 2 个空行；合并后 4 行。
    #[test]
    fn consecutive_reads_collapse_into_one_card() {
        let blocks = vec![
            read_block("r1", "src/a.rs"),
            read_block("r2", "src/b.rs"),
            read_block("r3", "src/c.rs"),
        ];
        let text = text_of(&render_transcript(&blocks, 60, &theme()));
        let expected = "✓ Read 3 files（点击展开）\n  └ src/a.rs\n    src/b.rs\n    src/c.rs";
        assert_eq!(text, expected, "{text}");
    }

    /// 合并的三个前提：**同工具、全成功、未展开**。破一个就拆回独立卡——失败、
    /// 运行中、展开态各自的卡片形状本身就是信息。
    #[test]
    fn lookup_group_needs_same_tool_success_and_collapsed() {
        // 不同工具不合并（read 与 grep 回答的是不同问题）。
        assert_eq!(
            lookup_group_len(&[read_block("r1", "a.rs"), grep_block("g1", "x")]),
            0
        );
        // 中间夹失败：首块自己就不成组（len 1）。
        assert_eq!(
            lookup_group_len(&[
                read_block("r1", "a.rs"),
                read_block_in("r2", "b.rs", ToolState::Failed, false),
            ]),
            0
        );
        // 失败**之前**的两张照常合并。
        assert_eq!(
            lookup_group_len(&[
                read_block("r1", "a.rs"),
                read_block("r2", "b.rs"),
                read_block_in("r3", "c.rs", ToolState::Failed, false),
            ]),
            2
        );
        // 展开态不合并。
        assert_eq!(
            lookup_group_len(&[
                read_block_in("r1", "a.rs", ToolState::Success, true),
                read_block("r2", "b.rs"),
            ]),
            0
        );
        // 单张不成组。
        assert_eq!(lookup_group_len(&[read_block("r1", "a.rs")]), 0);
    }

    /// 展开即拆组：展开的那张回到独立卡，**其余连续的照常合并**（展开的意图
    /// 就是「给我看这一次调用」，不该把邻居也一起炸开）。
    #[test]
    fn expanded_member_drops_out_of_the_group() {
        let blocks = vec![
            read_block_in("r1", "src/a.rs", ToolState::Success, true),
            read_block("r2", "src/b.rs"),
            read_block("r3", "src/c.rs"),
        ];
        let text = text_of(&render_transcript(&blocks, 60, &theme()));
        assert!(text.contains("✓ Read src/a.rs"), "{text}");
        assert!(text.contains("✓ Read 2 files（点击展开）"), "{text}");
        assert_eq!(text.matches("✓ Read").count(), 2, "{text}");
    }

    /// diff 段头 `@@` 是**元数据**：用 gutter 色（比正文暗）退到背景里，而不是拿
    /// `semantic.command`（命令黄）喊出来。
    #[test]
    fn diff_hunk_header_uses_the_gutter_token() {
        let theme = theme();
        let mut tool = tool_block("edit", None, ToolState::Success);
        tool.diff = Some("@@ -1,2 +1,2 @@\n-old\n+new".into());
        let lines = render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            60,
            &theme,
        );
        let hunk = lines
            .iter()
            .find(|line| line.spans.iter().any(|span| span.content.starts_with("@@")))
            .and_then(|line| line.spans.last())
            .map(|span| span.style)
            .expect("hunk header line");
        assert_eq!(hunk.fg, Some(theme.diff.gutter_fg));
    }

    /// diff 增删行带背景色带（GitHub 式）：`add_bg`/`del_bg` token 此前定义了
    /// 却从未接入渲染，这里锁住「+ 行配 add_bg、- 行配 del_bg」的成对关系。
    #[test]
    fn diff_add_del_lines_carry_background_bands() {
        let theme = theme();
        let mut tool = tool_block("edit", None, ToolState::Success);
        tool.diff = Some("@@ -1,2 +1,2 @@\n-old\n+new\n context".into());
        // 预览窗口只取 3 行，context 行会被裁掉；展开看全量才能断言到它。
        tool.expanded = true;
        let lines = render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            60,
            &theme,
        );
        let style_of = |needle: &str| {
            lines
                .iter()
                .find(|line| {
                    line.spans
                        .iter()
                        .any(|span| span.content.trim_start().starts_with(needle))
                })
                .and_then(|line| line.spans.last())
                .map(|span| span.style)
                .unwrap_or_else(|| panic!("{needle} line missing"))
        };
        assert_eq!(style_of("+new").bg, Some(theme.diff.add_bg));
        assert_eq!(style_of("-old").bg, Some(theme.diff.del_bg));
        // 上下文行与段头不铺色带：背景只标记增删，避免整屏染色。
        assert_eq!(style_of("context").bg, None);
        assert_eq!(style_of("@@").bg, None);
    }

    fn theme() -> Theme {
        Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor)
    }

    fn text_of(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn user_block_wraps_cjk_without_exceeding_width() {
        let block = TranscriptBlock::new(
            "u1",
            BlockKind::User {
                text: "解释一下 v2 的终端渲染设计，并确保中文宽字符不会被切裂。".to_string(),
            },
        );
        let lines = render_block(&block, 24, &theme());
        assert!(lines.len() > 1);
        assert!(text_of(&lines).contains("❯"));
        assert!(lines.iter().all(|line| line.width() <= 24));
    }

    #[test]
    fn sent_user_band_matches_composer_including_blank_lines_and_trailing_cells() {
        use ratatui::{Terminal, backend::TestBackend, style::Color, widgets::Paragraph};
        for kind in [
            ThemeKind::QaqhNight,
            ThemeKind::QaqhDay,
            ThemeKind::Terminal,
        ] {
            let theme = Theme::resolve(kind, ColorSupport::TrueColor);
            let block = TranscriptBlock::new(
                "u",
                BlockKind::User {
                    text: "hello 中文\n\n长消息换行测试测试测试".into(),
                },
            );
            let lines = render_block(&block, 24, &theme);
            assert!(lines.len() > 2);
            let mut terminal = Terminal::new(TestBackend::new(24, lines.len() as u16 + 1)).unwrap();
            terminal
                .draw(|frame| frame.render_widget(Paragraph::new(lines.clone()), frame.area()))
                .unwrap();
            for y in 0..lines.len() as u16 {
                // 宽字符的尾格由 ratatui 复位为占位；检查字形起格与行尾空白。
                for x in [0, 4, 22] {
                    assert_eq!(
                        terminal.backend().buffer()[(x, y)].bg,
                        theme.chrome.composer_bg,
                        "{kind:?} cell ({x},{y}), line {:?}",
                        lines[usize::from(y)]
                    );
                }
            }
            assert_eq!(
                terminal.backend().buffer()[(23, lines.len() as u16)].bg,
                Color::Reset
            );
        }
    }

    /// 全宽度扫描：1..=60 列逐列渲染各块型，断言不 panic 且不超出预算。
    ///
    /// `MIN_WIDTH=20` 钳制的契约：终端窄于 20 列时仍按 20 列渲染，横向超出
    /// 由 Paragraph 截断兜底（极窄下降级为横截而不是版面破碎/panic）；
    /// ≥20 列时必须完整收敛在给定宽度内。中文宽字符在每个宽度档都不能被切裂。
    #[test]
    fn render_block_sweeps_widths_without_overflow() {
        let theme = theme();
        let blocks = [
            TranscriptBlock::new(
                "u1",
                BlockKind::User {
                    text: "中文宽度扫描：解释终端渲染设计的边界条件与 CJK 宽字符处理。".into(),
                },
            ),
            TranscriptBlock::new(
                "a1",
                BlockKind::Assistant {
                    text: "# 标题\n\n正文段落，中英 mixed words、`inline code`。\n\n```rust\nfn main() { println!(\"你好世界\"); }\n```\n\n| 列一 | 列二 |\n| --- | --- |\n| 甲 | 乙 |\n"
                        .into(),
                },
            ),
            TranscriptBlock::new(
                "t1",
                BlockKind::Thinking {
                    text: "思考链第一行\n第二行更长的思考内容".into(),
                    duration: None,
                    expanded: true,
                },
            ),
            TranscriptBlock::new(
                "s1",
                BlockKind::System {
                    text: "系统提示：压缩完成".into(),
                },
            ),
            TranscriptBlock::new(
                "tool1",
                BlockKind::Tool(Box::new(tool_block(
                    "exec",
                    Some("cargo test --workspace"),
                    ToolState::Running,
                ))),
            ),
            TranscriptBlock::new(
                "tool2",
                BlockKind::Tool(Box::new({
                    let mut tool =
                        tool_block("exec", Some("cargo test --workspace"), ToolState::Success);
                    tool.output = Some("stdout 全文正文，很长的一段工具输出用来压测换行……".into());
                    tool
                })),
            ),
        ];
        for width in 1..=60 {
            for block in &blocks {
                let lines = render_block(block, width, &theme);
                let budget = width.max(MIN_WIDTH);
                for line in &lines {
                    assert!(
                        line.width() <= budget,
                        "width {width}（budget {budget}）溢出：{:?}",
                        text_of(std::slice::from_ref(line))
                    );
                }
            }
        }
    }

    #[test]
    fn assistant_markdown_uses_theme_tokens() {
        let block = TranscriptBlock::new(
            "a1",
            BlockKind::Assistant {
                text: "# 标题\n\n正文 `inline`".to_string(),
            },
        );
        let lines = render_block(&block, 40, &theme());
        let heading = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.as_ref() == "标题")
            .expect("heading span");
        assert_eq!(heading.style.fg, Some(theme().markdown.h1));
        let code = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.as_ref() == "inline")
            .expect("inline code span");
        assert_eq!(code.style.fg, Some(theme().markdown.code));
    }

    #[test]
    fn live_thinking_shows_latest_line() {
        let block = TranscriptBlock::new(
            "t1",
            BlockKind::Thinking {
                text: "first\nlatest thought".to_string(),
                duration: None,
                expanded: false,
            },
        );
        let text = text_of(&render_block(&block, 40, &theme()));
        assert!(text.contains("Thinking…"));
        assert!(text.contains("latest thought"));
        assert!(!text.contains("first"));
    }

    #[test]
    fn expanded_thinking_reveals_full_history() {
        let block = TranscriptBlock::new(
            "thinking-history",
            BlockKind::Thinking {
                text: "first line\nsecond line".to_string(),
                duration: Some(Duration::from_millis(1200)),
                expanded: true,
            },
        )
        .with_state(BlockState::Sealed);
        let text = text_of(&render_block(&block, 60, &theme()));
        assert!(text.contains("first line"), "{text}");
        assert!(text.contains("second line"), "{text}");
        assert!(text.contains("点击收起"), "{text}");
    }

    /// 工具卡的**去冗余**回归锁。`[OK]` 标记拆解已随旧会话兼容臂删除
    /// （2026-10-03），这里保留仍然成立的两条。
    #[test]
    fn tool_card_does_not_repeat_what_summary_already_says() {
        let theme = theme();

        // ① wire 名展示为大写形（Edit）；摘要与正文逐字相同时不重复正文。
        let mut tool = tool_block("read", Some("L1: timeout = 30"), ToolState::Success);
        tool.output = Some("L1: timeout = 30".into());
        tool.duration = Some(Duration::from_millis(500));
        let text = text_of(&render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            100,
            &theme,
        ));
        assert_eq!(
            text.matches("Read").count(),
            1,
            "工具名只能说一次：\n{text}"
        );
        assert!(!text.contains("read "), "wire 名不应以小写形上屏：\n{text}");
        assert_eq!(
            text.matches("L1: timeout = 30").count(),
            1,
            "摘要与正文重复时应只留一处：\n{text}"
        );

        // ② 失败态**保留**原因（`exit 1` 不是重复的结论，是信息）。
        let mut tool = tool_block("bash", Some("cargo clippy"), ToolState::Failed);
        tool.output = Some("error: unused import".into());
        tool.failure = Some("exit 1".into());
        tool.duration = Some(Duration::from_millis(900));
        let text = text_of(&render_block(
            &TranscriptBlock::new("t2", BlockKind::Tool(Box::new(tool))),
            100,
            &theme,
        ));
        assert!(text.contains("exit 1"), "失败原因不能被去重吃掉：\n{text}");
    }

    /// 工具卡**不打时间戳**。
    ///
    /// 参考三家都不给工具调用盖墙钟：转录本身按时间顺序读，每个调用再挂一个
    /// `MM-DD HH:MM` 只是把时间信息重复 N 遍。权威墙钟仍用在用户行上。
    #[test]
    fn tool_card_carries_no_wall_clock() {
        let theme = theme();
        let ts: u64 = 1_759_488_000_000;
        let stamp = format_wall_clock(ts).expect("固定 epoch 必须可格式化");

        let tool = tool_block("exec", None, ToolState::Success);
        let with_ts = TranscriptBlock {
            at_ms: Some(ts),
            ..TranscriptBlock::new("w1", BlockKind::Tool(Box::new(tool.clone())))
        };
        let text = text_of(&render_block(&with_ts, 90, &theme));
        assert!(!text.contains(&stamp), "工具卡不该带墙钟：\n{text}");
    }

    /// 失败态**单显示**回归锁（2026-10-03 双重显示事故）：legacy 摘要首行 =
    /// 失败理由，头部只放分类 code——理由再放一遍就是重复。正文完整承载理由
    /// （失败态不做逐字去重，那是**证据**）。
    #[test]
    fn failed_tool_shows_the_reason_exactly_once() {
        let theme = theme();
        let reason = "file changed since read";
        let mut tool = tool_block("edit", Some(reason), ToolState::Failed);
        tool.output = Some(format!(
            "{reason}
Hint: re-read the file"
        ));
        // 适配器最终产出：正文有证据 → 状态行只放分类 code。
        tool.failure = Some("stale_file".into());
        let text = text_of(&render_block(
            &TranscriptBlock::new("f1", BlockKind::Tool(Box::new(tool))),
            100,
            &theme,
        ));
        let header = text.lines().next().unwrap_or_default();
        assert_eq!(
            header,
            format!("{} Failed (stale_file) Edit", theme.glyph.failure),
            "失败态头部只放分类 code + 工具名，不重复理由：\n{text}"
        );
        assert_eq!(
            text.matches(reason).count(),
            1,
            "错误理由只能出现一次（状态行）：
{text}"
        );
        assert!(
            text.contains("Hint: re-read the file"),
            "正文证据保留：
{text}"
        );
    }

    /// 旧 journal 回放（failure.message 曾是整段 output）：标签已由 adapter
    /// 压成单行，渲染层靠「正文逐字去重 + 头部抑制」保证首行不再三处出现。
    #[test]
    fn replayed_failure_reason_appears_once_not_thrice() {
        let theme = theme();
        let reason = "error: could not compile";
        let mut tool = tool_block("bash", Some(reason), ToolState::Failed);
        tool.output = Some(format!(
            "{reason}
more context follows"
        ));
        // 旧 journal 回放 + 适配器产出：正文有证据 → 裸 code。
        tool.failure = Some("tool_execution_failed".into());
        let text = text_of(&render_block(
            &TranscriptBlock::new("f2", BlockKind::Tool(Box::new(tool))),
            100,
            &theme,
        ));
        assert_eq!(
            text.matches(reason).count(),
            1,
            "旧数据回放也不得三重显示：
{text}"
        );
        assert!(
            text.contains("more context follows"),
            "证据后续行保留：
{text}"
        );
    }

    /// typed header 是「做了什么」的真相字段：失败态照常保留命令，错误只在
    /// 正文（stderr）出现一次。
    #[test]
    fn typed_header_failure_keeps_command_and_single_error_display() {
        let theme = theme();
        let mut tool = tool_block("exec", None, ToolState::Failed);
        tool.header = Some(ToolHeader::Shell {
            command: "cargo build".into(),
        });
        tool.streams = Some(ToolStreams {
            stdout: String::new(),
            stderr: "error: could not compile".into(),
        });
        tool.exit_code = Some(101);
        tool.failure = Some("exit 101".into());
        let text = text_of(&render_block(
            &TranscriptBlock::new("f3", BlockKind::Tool(Box::new(tool))),
            90,
            &theme,
        ));
        let header = text.lines().next().unwrap_or_default();
        assert!(
            header.contains("cargo build"),
            "typed 头部保留命令真相字段：{header}"
        );
        assert_eq!(text.matches("could not compile").count(), 1, "{text}");
    }

    /// 头部路径缩短：home 前缀换 `~`，过长中段省略；**正文不动**（正文是证据）。
    ///
    /// 与环境无关：home 取自渲染路径同一处（`HOME` → `USERPROFILE`）。取不到就只验
    /// 那两条不依赖它的断言——测试不该因为机器缺某个环境变量而红。
    #[test]
    fn tool_header_shortens_paths_but_body_keeps_them() {
        let theme = theme();
        let home = home_dir();
        let root = home.clone().unwrap_or_else(|| "/home/u".into());
        let long = format!("{root}/projects/very/deep/tree/with/many/segments/file.txt");
        // 现行 wire：write 走 typed Path 头（op=Write）；summary 为 None → 正文无逐字去重。
        let mut tool = tool_block("write", None, ToolState::Success);
        tool.header = Some(ToolHeader::Path {
            path: long.clone(),
            op: PathOp::Write,
        });
        tool.output = Some(long.clone());
        let text = text_of(&render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            60,
            &theme,
        ));
        let header = text.lines().next().unwrap_or_default();
        assert!(
            header.starts_with(&format!("{} ", theme.glyph.success)),
            "{text}"
        );
        assert!(header.contains("Wrote"), "op 是动词事实源：{header}");
        if let Some(home) = home.as_deref() {
            assert!(
                !header.contains(&format!("{home}/projects")),
                "头部应把 home 换成 ~：{header}"
            );
        }
        assert!(header.contains('…'), "头部过长路径应中段省略：{header}");
        // 正文照旧完整（它是对齐/复制的依据，不能被缩写出错）。正文按宽度折行，
        // 折行位置随终端宽度与 home 长度变化，所以剥掉空白后再比对。
        let unwrapped: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            unwrapped.contains(&format!("{root}/projects/very")),
            "正文不得被缩短（home 前缀应原样保留）：\n{text}"
        );
        assert!(
            unwrapped.contains("file.txt"),
            "正文不得被缩短（尾部应原样保留）：\n{text}"
        );
    }

    /// `~` 语义的**确定性**断言：home 显式注入，不读进程环境。
    ///
    /// 同时钉住边界：`/home/uu` 不是 `/home/u` 的子路径，不得被缩成 `~u/...`。
    #[test]
    fn header_shortening_tilde_is_explicit_and_boundary_safe() {
        let shortened = shorten_header_paths_with_home(
            "/home/u/projects/very/deep/tree/with/many/segments/file.txt",
            24,
            Some("/home/u"),
        );
        assert!(shortened.starts_with('~'), "{shortened}");
        assert!(
            !shortened.contains("/home/u"),
            "home 前缀必须已经换成 ~：{shortened}"
        );
        assert!(shortened.contains('…'), "仍过长就该中段省略：{shortened}");
        assert_eq!(
            shorten_header_paths_with_home("/home/uu/x.txt", 40, Some("/home/u")),
            "/home/uu/x.txt",
            "前缀相似但不是目录边界：不得误缩"
        );
    }

    #[test]
    fn expanded_tool_body_reveals_the_folded_middle() {
        let mut tool = tool_block("exec", Some("cargo test"), ToolState::Success);
        tool.output = Some("one\ntwo\nthree\nfour\nfive\nsix\nseven\neight".into());
        tool.expanded = true;
        let text = text_of(&render_block(
            &TranscriptBlock::new("tool-expanded", BlockKind::Tool(Box::new(tool))),
            60,
            &theme(),
        ));
        assert!(text.contains("four"), "展开后必须看到中段：\n{text}");
        assert!(!text.contains("点击展开"), "展开态不应再画折叠提示：{text}");
    }

    #[test]
    fn tool_failure_is_inline_and_fold_is_visible() {
        let mut tool = tool_block("exec", Some("cargo test"), ToolState::Failed);
        tool.output = Some("one\ntwo\nthree\nfour\nfive\nsix\nseven\neight".into());
        tool.failure = Some("exit 1".into());
        tool.duration = Some(Duration::from_millis(1200));
        tool.bytes = Some(18 * 1024);
        let block = TranscriptBlock::new("tool1", BlockKind::Tool(Box::new(tool)));
        let text = text_of(&render_block(&block, 60, &theme()));
        // 失败态头部只放分类 code + 工具名（legacy 摘要与它重复，见
        // failed_tool_shows_the_reason_exactly_once）；折叠提示照旧。
        let header = text.lines().next().unwrap_or_default();
        assert!(
            header.starts_with(&format!("{} Failed (exit 1) Exec", theme().glyph.failure)),
            "{text}"
        );
        // ≥1s 的耗时值得报（亚秒的由 `shell_header_reads_as_a_sentence` 锁掉）。
        assert!(header.contains("1.2s"), "{text}");
        assert!(text.contains("… +5 行（点击展开）"), "{text}");
    }

    /// display 契约的 Shell 头部：`Ran $ <命令>`——命令是真相字段，动词承担状态，
    /// 亚秒耗时不上屏（`0.8s` 对每个快工具都是噪声）。
    #[test]
    fn shell_header_reads_as_a_sentence() {
        let mut tool = tool_block("exec", None, ToolState::Success);
        tool.header = Some(ToolHeader::Shell {
            command: "cargo check --tests".into(),
        });
        tool.output = Some("warning: unused import".into());
        tool.duration = Some(Duration::from_millis(800));
        let text = text_of(&render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            90,
            &theme(),
        ));
        let header = text.lines().next().unwrap_or_default();
        assert_eq!(header, "✓ Ran cargo check --tests", "{text}");
        assert!(!text.contains("done"), "成功态不再另起状态行：{text}");
        assert!(!text.contains("0.8s"), "亚秒耗时不上屏：{text}");
        assert!(
            !text.contains("exit 0"),
            "成功退出码是噪声，不该上屏：\n{text}"
        );
        assert!(!text.contains("exec"), "wire 名不上屏：\n{text}");
    }

    /// 文件改动族动词矩阵：**op 是唯一事实源**，四个 wire 语义各出一词，不再
    /// 折并成一个 "Edited"；运行中给中性现在时（此刻没有 diff 证据可显示，
    /// 过去式的进行时版是伪形态）；失败态照旧让位给 `Failed (code)` 状态词。
    #[test]
    fn path_op_drives_file_mutation_verbs() {
        let cases = [
            (PathOp::Edit, "edit", ("Edit", "Edited")),
            (PathOp::Write, "write", ("Write", "Wrote")),
            (PathOp::Patch, "apply_patch", ("Patch", "Patched")),
            (PathOp::Delete, "delete", ("Delete", "Deleted")),
        ];
        for (op, name, (present, past)) in cases {
            for (state, expected) in [(ToolState::Running, present), (ToolState::Success, past)] {
                let mut tool = tool_block(name, None, state);
                tool.header = Some(ToolHeader::Path {
                    path: "src/lib.rs".into(),
                    op,
                });
                let text = text_of(&render_block(
                    &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
                    80,
                    &theme(),
                ));
                let header = text.lines().next().unwrap_or_default();
                assert!(
                    header.contains(expected),
                    "{op:?} × {state:?} 应读作 `{expected}`：{text}"
                );
                assert!(
                    !header.contains("Editing") || expected == "Edit",
                    "{op:?} 运行中不得读作 Edited 家族统称：{text}"
                );
            }
        }
    }

    /// 无 Path 头的文件族（legacy 会话 / Other 头兜底）：回退名字臂而不是编造
    /// 家族词——但比 op 缺席前更诚实的是，Unknown op 明确不给动词。
    #[test]
    fn file_family_without_path_header_falls_back_to_name_arm() {
        for name in ["edit", "write", "apply_patch", "delete"] {
            let mut tool = tool_block(name, None, ToolState::Success);
            tool.header = Some(ToolHeader::Other {
                label: "legacy".into(),
            });
            let text = text_of(&render_block(
                &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
                80,
                &theme(),
            ));
            let header = text.lines().next().unwrap_or_default();
            assert!(
                header.contains("Edited"),
                "{name} 无 op 时回退名字臂（现行 wire 兼容）：{text}"
            );
        }
    }

    /// 未入词表的新工具：实名兜底是稳态（Grok 治理纪律——词表每加一项必须
    /// 有配套文案，否则裸实名比编造的家族词诚实）。`copy_range` 发 Write op
    /// 但名字不在任何折并臂里，正好钉住这条边界。
    #[test]
    fn unknown_tools_fall_back_to_display_name() {
        let mut tool = tool_block("copy_range", None, ToolState::Success);
        tool.header = Some(ToolHeader::Path {
            path: "src/a.rs".into(),
            op: PathOp::Write,
        });
        let text = text_of(&render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            80,
            &theme(),
        ));
        let header = text.lines().next().unwrap_or_default();
        // op 在手：op 赢过名字兜底——这是路径首刀的语义。
        assert!(header.contains("Wrote"), "op 在手则 op 是动词源：{text}");

        let tool = tool_block("copy_range", None, ToolState::Success);
        let text = text_of(&render_block(
            &TranscriptBlock::new("t2", BlockKind::Tool(Box::new(tool))),
            80,
            &theme(),
        ));
        let header = text.lines().next().unwrap_or_default();
        assert!(
            header.contains("Copy Range"),
            "无 op 无词表 → 实名兜底（不编造家族词）：{text}"
        );
    }

    /// 分离流正文：stdout/stderr 都进正文，**stderr 只换色不占行**（参考三家
    /// 都不额外打标签——颜色本身就是区分）。
    #[test]
    fn streams_body_colors_stderr_without_a_label() {
        let theme = theme();
        let mut tool = tool_block("exec", None, ToolState::Failed);
        tool.streams = Some(ToolStreams {
            stdout: "compiling qaqh-tui".into(),
            stderr: "error: could not compile".into(),
        });
        tool.failure = Some("exit 101".into());
        let lines = render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            80,
            &theme,
        );
        let text = text_of(&lines);
        assert!(text.contains("compiling qaqh-tui"), "{text}");
        assert!(!text.contains("stderr"), "不再占一行打标签：{text}");
        assert!(text.contains("error: could not compile"), "{text}");
        assert!(text.contains("exit 101"), "{text}");
        assert!(
            !text.contains("{\"status\""),
            "模型向 JSON 不得上屏：\n{text}"
        );

        // 颜色是 stderr 的唯一出口：那一行必须是警示色。
        let stderr_style = lines
            .iter()
            .find(|line| {
                line.spans
                    .iter()
                    .any(|span| span.content.contains("could not compile"))
            })
            .and_then(|line| line.spans.last())
            .map(|span| span.style)
            .expect("stderr line");
        assert_eq!(stderr_style.fg, Some(theme.semantic.warning));
    }

    #[test]
    fn truncated_body_announces_itself() {
        let mut tool = tool_block("read", Some("plan.md"), ToolState::Success);
        tool.output = Some("L1\nL2\nL3\nL4\nL5\nL6\nL7".into());
        tool.truncated = true;
        let text = text_of(&render_block(
            &TranscriptBlock::new("t1", BlockKind::Tool(Box::new(tool))),
            60,
            &theme(),
        ));
        assert!(text.contains("已截断"), "{text}");
    }

    #[test]
    fn tool_names_display_in_title_case() {
        assert_eq!(display_tool_name("exec"), "Exec");
        assert_eq!(display_tool_name("read"), "Read");
        assert_eq!(display_tool_name("write"), "Write");
        assert_eq!(display_tool_name("todo_write"), "Todo Write");
        assert_eq!(display_tool_name(""), "");
        assert_eq!(display_tool_name("_a"), "A");
    }

    #[test]
    fn render_sanitizes_terminal_control_sequences() {
        let block = TranscriptBlock::new(
            "u2",
            BlockKind::User {
                text: "\x1b[31mred\x1b[0m\x07\nok".to_string(),
            },
        );
        let rendered = text_of(&render_block(&block, 40, &theme()));
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\x07'));
        assert!(rendered.contains("red"));
        assert!(rendered.contains("ok"));
    }

    #[test]
    fn sealed_block_rejects_text_mutation() {
        let mut block = TranscriptBlock::new(
            "a2",
            BlockKind::Assistant {
                text: "one".to_string(),
            },
        );
        assert!(block.seal());
        assert!(!block.replace_text("two"));
        assert!(matches!(block.kind, BlockKind::Assistant { ref text } if text == "one"));
    }

    #[test]
    fn all_themes_render_without_color_leaks() {
        for kind in [
            ThemeKind::QaqhNight,
            ThemeKind::QaqhDay,
            ThemeKind::Terminal,
        ] {
            let theme = Theme::resolve(kind, ColorSupport::TrueColor);
            let blocks = vec![
                TranscriptBlock::new(
                    "u",
                    BlockKind::User {
                        text: "hello 世界".to_string(),
                    },
                ),
                TranscriptBlock::new(
                    "a",
                    BlockKind::Assistant {
                        text: "# title\nbody".to_string(),
                    },
                ),
            ];
            assert!(!render_transcript(&blocks, 40, &theme).is_empty());
        }
    }

    #[test]
    fn long_transcript_render_is_bounded() {
        let blocks: Vec<_> = (0..500)
            .map(|idx| {
                TranscriptBlock::new(
                    format!("b{idx}"),
                    BlockKind::Assistant {
                        text: "streaming text".to_string(),
                    },
                )
            })
            .collect();
        let rendered = render_transcript(&blocks, 80, &theme());
        assert!(rendered.len() >= 500);
    }

    #[test]
    fn transcript_snapshot_is_stable() {
        let blocks = vec![
            TranscriptBlock::new(
                "u",
                BlockKind::User {
                    text: "hello 世界".to_string(),
                },
            ),
            TranscriptBlock::new(
                "a",
                BlockKind::Assistant {
                    text: "# Title\nbody".to_string(),
                },
            )
            .with_state(BlockState::Sealed),
            TranscriptBlock::new(
                "t",
                BlockKind::Thinking {
                    text: String::new(),
                    duration: Some(Duration::from_millis(1200)),
                    expanded: false,
                },
            )
            .with_state(BlockState::Sealed),
            TranscriptBlock::new(
                "tool",
                BlockKind::Tool(Box::new({
                    let mut tool = tool_block("read", Some("plan.md"), ToolState::Success);
                    tool.output = Some("line one\nline two".into());
                    tool.duration = Some(Duration::from_millis(800));
                    tool.bytes = Some(1024);
                    tool
                })),
            ),
            TranscriptBlock::new(
                "s",
                BlockKind::System {
                    text: "note".to_string(),
                },
            ),
        ];
        assert_eq!(
            text_of(&render_transcript(&blocks, 40, &theme())),
            format!(
                "  ❯ hello 世界{}\n\n◆ Title\n  \n  body\n\n◇ Thought for 1.2s\n\n\
             ✓ Read plan.md\n  └ line one\n    line two\n\n· note",
                " ".repeat(40 - "  ❯ hello 世界".width())
            )
        );
    }
