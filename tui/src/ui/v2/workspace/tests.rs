//! Workspace 绘制回归（自 `workspace.rs` 拆出）。

    use super::*;
    use crate::app::session::SessionState;
    use crate::theme::{ColorSupport, ThemeKind};
    use crate::ui::v2::hit::{FrameHitMap, FrameId};
    use crate::ui::v2::route::ScreenRoute;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn theme() -> Theme {
        Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor)
    }

    /// 审计 F5 回归：密钥编辑态只回显掩码，不回显明文（已保存值本有掩码，
    /// 这里锁住的是**输入过程**）；普通 Text 字段仍明文可编辑。
    #[test]
    fn secret_edit_buffer_is_masked_in_settings_lines() {
        use crate::app::settings::{EditBuffer, FieldId};
        let api_key_row = ROWS
            .iter()
            .position(|row| row.id == FieldId::NewProviderApiKey)
            .expect("ROWS 必须包含目录表单的 Secret 行");

        let state = SettingsState {
            focus: api_key_row,
            editing: Some(EditBuffer {
                buf: "sk-super-secret".chars().collect(),
                cursor: 15,
            }),
            ..SettingsState::default()
        };
        let (lines, row_lines) = settings_lines(&state, None, 80, &theme());
        let text: String = lines[row_lines[api_key_row]]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(!text.contains("sk-super-secret"), "明文泄漏：{text}");
        assert!(text.contains("***************"), "应显示掩码：{text}");

        let state = SettingsState {
            focus: 0, // 模型（Text）
            editing: Some(EditBuffer {
                buf: "glm-5".chars().collect(),
                cursor: 5,
            }),
            ..SettingsState::default()
        };
        let (lines, row_lines) = settings_lines(&state, None, 80, &theme());
        let text: String = lines[row_lines[0]]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("glm-5"), "Text 字段编辑态应保持明文：{text}");
    }

    /// 造一个空 HitMapBuilder；测试直接调 `draw` 时用它吸收登记结果。
    fn scratch_map(route: &WorkspaceRoute, width: u16, height: u16) -> HitMapBuilder {
        HitMapBuilder::new(
            FrameId::new(1),
            ScreenRoute::Workspace(route.clone()),
            ratatui::layout::Size::new(width, height),
            0,
        )
    }

    /// 跑真实 `workspace::draw` 并把这一帧的 HitMap 取出来。
    fn draw_workspace_to_map(
        app: &App,
        route: &WorkspaceRoute,
        width: u16,
        height: u16,
    ) -> (FrameHitMap, TestBackend) {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut builder = scratch_map(route, width, height);
        terminal
            .draw(|frame| draw(frame, app, route, &theme(), &mut builder))
            .expect("draw workspace");
        let map = builder.finish();
        assert!(
            map.validate().is_ok(),
            "绘制阶段登记的 HitMap 必须通过几何校验：{:?}",
            map.validate().err()
        );
        let probe = map.probe(terminal.backend().buffer(), map.frame_id, &map.route);
        assert!(
            probe.is_ok(),
            "真实帧必须通过 strict 探针：{:?}",
            probe.err()
        );
        (map, terminal.backend().clone())
    }

    fn draw_account_to_map(app: &App, width: u16, height: u16) -> (FrameHitMap, TestBackend) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut builder = scratch_map(&WorkspaceRoute::Account, width, height);
        terminal
            .draw(|frame| {
                draw_account_card(frame, app, frame.area(), &theme(), &mut builder);
            })
            .unwrap();
        let map = builder.finish();
        map.validate().expect("账号控件几何不应重叠或越界");
        map.probe(terminal.backend().buffer(), map.frame_id, &map.route)
            .expect("账号控件锚点必须与实际绘制相符");
        (map, terminal.backend().clone())
    }

    #[test]
    fn account_mouse_controls_wrap_clip_and_keep_close_reachable() {
        use crate::app::account::{AccountAction as A, AccountKind, AccountState, Flow};
        for kind in [AccountKind::ChatGptPlan, AccountKind::DeepSeekAccount] {
            let (mut app, _rx) = App::new_for_test();
            let mut state = AccountState::new(kind);
            state.flow = Flow::Pending {
                id: "flow".into(),
                deadline_ms: u64::MAX,
            };
            state.authorize_url = Some("https://example.com/authorize".into());
            app.overlays.push(Overlay::Account(state));
            for (width, height) in [(100, 40), (80, 24), (40, 12), (24, 10), (12, 5)] {
                let (map, backend) = draw_account_to_map(&app, width, height);
                assert_region_reachable(&map, &WorkspaceHit::Account(A::Close));
                assert_anchors_non_empty(&backend, &map);
                let mut reached = std::collections::HashSet::new();
                for scroll in [0, 3, 8, 20, usize::MAX] {
                    if let Some(Overlay::Account(state)) = app.overlays.last_mut() {
                        state.scroll = scroll;
                    }
                    let (map, _) = draw_account_to_map(&app, width, height);
                    for region in &map.regions {
                        if let PointerTarget::Workspace(WorkspaceHit::Account(action)) =
                            region.target
                        {
                            reached.insert(format!("{action:?}"));
                            if region.enabled {
                                assert_region_reachable(&map, &WorkspaceHit::Account(action));
                            }
                        }
                    }
                }
                if width >= 24 && height >= 12 {
                    for action in [
                        A::Login,
                        A::Cancel,
                        A::OpenAuthorize,
                        A::CopyAuthorize,
                        A::Refresh,
                    ] {
                        assert!(
                            reached.contains(&format!("{action:?}")),
                            "{width}x{height} 未渲染 {action:?}"
                        );
                    }
                }
                if let Some(Overlay::Account(state)) = app.overlays.last_mut() {
                    state.scroll = 0;
                }
            }
        }
    }

    #[test]
    fn account_buttons_show_hover_pressed_and_disabled_feedback() {
        use crate::app::account::{AccountAction as A, AccountKind, AccountState};
        let (mut app, _rx) = App::new_for_test();
        app.overlays.push(Overlay::Account(AccountState::new(
            AccountKind::ChatGptPlan,
        )));
        let target = WorkspaceHit::Account(A::Login);
        let (idle_map, idle) = draw_account_to_map(&app, 100, 30);
        let rect = region_for(&idle_map, &target).rect;
        app.workspace_hover = Some(target);
        let (_, hovered) = draw_account_to_map(&app, 100, 30);
        app.workspace_pressed = Some(target);
        let (_, pressed) = draw_account_to_map(&app, 100, 30);
        assert_ne!(
            idle.buffer()[(rect.x, rect.y)].bg,
            hovered.buffer()[(rect.x, rect.y)].bg
        );
        assert_ne!(
            hovered.buffer()[(rect.x, rect.y)].bg,
            pressed.buffer()[(rect.x, rect.y)].bg
        );
        let cancel = region_for(&idle_map, &WorkspaceHit::Account(A::Cancel));
        assert!(!cancel.enabled);
        assert!(
            idle_map
                .resolve(cancel.rect.x, cancel.rect.y, MouseButton::Left)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            idle.buffer()[(cancel.rect.x, cancel.rect.y)].fg,
            theme().text.dim
        );
    }

    fn region_for<'a>(
        map: &'a FrameHitMap,
        target: &WorkspaceHit,
    ) -> &'a crate::ui::v2::hit::HitRegion {
        let wanted = PointerTarget::Workspace(*target);
        map.regions
            .iter()
            .find(|region| region.target == wanted)
            .unwrap_or_else(|| panic!("HitMap 必须登记 {target:?}"))
    }

    /// 每个登记区的视觉锚点在真实 buffer 里必须非空——P0-C strict probe 的预演。
    fn assert_anchors_non_empty(backend: &TestBackend, map: &FrameHitMap) {
        let buffer = backend.buffer();
        for region in &map.regions {
            let position = region.anchor.position;
            let cell = &buffer[(position.x, position.y)];
            assert!(
                !cell.symbol().trim().is_empty(),
                "目标 {:?} 的锚点 {:?} 落在空 cell 上",
                region.target,
                position
            );
        }
    }

    /// 命中区四角可达、外扩一格不可达。
    fn assert_region_reachable(map: &FrameHitMap, target: &WorkspaceHit) {
        let rect = region_for(map, target).rect;
        assert!(!rect.is_empty(), "{target:?} 的矩形不能为空");
        let wanted = PointerTarget::Workspace(*target);
        for (x, y) in [
            (rect.x, rect.y),
            (rect.right() - 1, rect.y),
            (rect.x, rect.bottom() - 1),
            (rect.right() - 1, rect.bottom() - 1),
            (rect.x + rect.width / 2, rect.y + rect.height / 2),
        ] {
            let hit = map
                .resolve(x, y, MouseButton::Left)
                .expect("同 z 区域不得重叠");
            assert_eq!(
                hit.map(|region| &region.target),
                Some(&wanted),
                "({x},{y}) 应命中 {target:?}"
            );
        }
        for (x, y) in [
            (rect.x.saturating_sub(1), rect.y),
            (rect.x, rect.y.saturating_sub(1)),
            (rect.right(), rect.y),
            (rect.x, rect.bottom()),
        ] {
            if x >= map.terminal_size.width
                || y >= map.terminal_size.height
                || crate::ui::v2::hit::contains(rect, x, y)
            {
                continue;
            }
            let hit = map
                .resolve(x, y, MouseButton::Left)
                .expect("同 z 区域不得重叠");
            assert_ne!(
                hit.map(|region| &region.target),
                Some(&wanted),
                "({x},{y}) 在 {target:?} 外扩一格内，不该命中"
            );
        }
    }

    fn text(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    /// 造一个带两回合的会话（第二回合带一个工具块）。
    fn app_with_turns() -> App {
        use crate::app::transcript_view::{
            TimelineBlockKind, TimelineBlockState, TimelineToolState, TimelineTurnState,
        };
        use crate::app::timeline_model::{Block, Round, ToolCard, Turn};

        let (mut app, _rx) = App::new_for_test();
        let session_id = "session-history".to_string();
        let mut session = SessionState::new(session_id.clone());
        session.timeline.turns = vec![
            Turn {
                turn_id: "t1".into(),
                turn_index: Some(1),
                started_at_ms: None,
                user_text: "第一个问题：读一下文件".into(),
                state: TimelineTurnState::Completed,
                failure: None,
                sealed: true,
                offloaded: false,
                thinking: Default::default(),
                rounds: vec![Round {
                    round_num: 0,
                    sealed: true,
                    is_final: true,
                    blocks: vec![Block {
                        block_id: "b1".into(),
                        block_order: 0,
                        kind: TimelineBlockKind::Text,
                        state: TimelineBlockState::Sealed,
                        text: "第一回合的回答".into(),
                        tool: None,
                        last_fragment: 0,
                        rev: 0,
                    }],
                }],
            },
            Turn {
                turn_id: "t2".into(),
                turn_index: Some(2),
                started_at_ms: None,
                user_text: "第二个问题：跑一下测试".into(),
                state: TimelineTurnState::Completed,
                failure: None,
                sealed: true,
                offloaded: false,
                thinking: Default::default(),
                rounds: vec![Round {
                    round_num: 0,
                    sealed: true,
                    is_final: true,
                    blocks: vec![
                        Block {
                            block_id: "b2".into(),
                            block_order: 0,
                            kind: TimelineBlockKind::Text,
                            state: TimelineBlockState::Sealed,
                            text: "第二回合的回答".into(),
                            tool: None,
                            last_fragment: 0,
                            rev: 0,
                        },
                        Block {
                            block_id: "b3".into(),
                            block_order: 1,
                            kind: TimelineBlockKind::Tool,
                            state: TimelineBlockState::Sealed,
                            text: String::new(),
                            tool: Some(ToolCard {
                                exit_code: None,
                                exec_session_id: None,
                                completed_at_ms: None,
                                tool_call_id: "tc2".into(),
                                name: "bash".into(),
                                state: TimelineToolState::Succeeded,
                                summary: None,
                                args_json: Some(r#"{"command":"cargo test"}"#.into()),
                                output: Some("ok".into()),
                                diff: None,
                                progress: String::new(),
                                progress_truncated: false,
                                progress_bytes_total: 0,
                                progress_stream: None,
                                failure: None,
                                permission: None,
                                view: None,
                                metrics: None,
                                stream_estimate: None,
                            }),
                            last_fragment: 0,
                            rev: 0,
                        },
                    ],
                }],
            },
        ];
        app.tabs.push(session_id.clone());
        app.sessions.insert(session_id, session);
        app
    }

    fn draw_history_route(app: &App, selected: usize, detail: bool, scroll: usize) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).expect("terminal");
        let route = WorkspaceRoute::History {
            selected,
            detail,
            scroll,
        };
        let mut hit_map = scratch_map(&route, 100, 24);
        terminal
            .draw(|frame| draw(frame, app, &route, &theme(), &mut hit_map))
            .expect("draw history");
        text(&terminal)
    }

    /// `/history` 列表：每个回合都要能看见它的**用户问题**（否则用户无法在
    /// 回合之间做选择），并且带回合号。
    #[test]
    fn history_workspace_lists_turn_previews() {
        let app = app_with_turns();
        // ⚠ 断言前必须去掉空白：TestBackend 的 buffer 里宽字符占一个续格，
        // 直接拼出来是「第 一 个 问 题」（续格被当成空格）。
        let rendered: String = draw_history_route(&app, 1, false, 0)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(rendered.contains("第一个问题"), "{rendered}");
        assert!(rendered.contains("第二个问题"), "{rendered}");
        assert!(rendered.contains("2个回合"), "头部应给出回合数\n{rendered}");
    }

    /// 详情：渲染的是**与 `e` 导出同一份** Markdown，所以内容必须真的出现
    /// （而不是"列表里有个编号、点进去空白"）。
    #[test]
    fn history_detail_renders_turn_markdown() {
        let app = app_with_turns();
        let rendered: String = draw_history_route(&app, 1, true, 0)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(rendered.contains("第二回合的回答"), "{rendered}");
        assert!(
            rendered.contains("cargotest"),
            "工具调用也要在详情里\n{rendered}"
        );
        assert!(rendered.contains("e导出此回合"), "底部键位提示\n{rendered}");
    }

    #[test]
    fn help_workspace_renders_all_entrypoints() {
        let (app, _rx) = App::new_for_test();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        let route = WorkspaceRoute::Help;
        let mut hit_map = scratch_map(&route, 100, 30);
        terminal
            .draw(|frame| draw(frame, &app, &route, &theme(), &mut hit_map))
            .expect("draw help");
        let output = text(&terminal);
        assert!(output.contains("/settings"));
        assert!(output.contains("/sessions"));
        assert!(output.contains("/workspace"));
    }

    #[test]
    fn subagents_workspace_renders_roster_inbox_and_unloaded_state() {
        let (mut app, _rx) = App::new_for_test();
        app.tabs.push("root".into());
        app.sessions.insert(
            "root".into(),
            crate::app::session::SessionState::new("root".into()),
        );
        let member = |member_id: &str,
                     name: &str,
                     role: &str,
                     head: &str,
                     reply_to: Option<&str>,
                     residency| crate::protocol::TeammateView {
            team_id: "team-root".into(),
            member_id: member_id.into(),
            name: name.into(),
            role: role.into(),
            interaction_policy: crate::protocol::InteractionPolicy::Interactive,
            backend: crate::protocol::MemberBackend::NativeSession,
            head_session_id: crate::protocol::SessionId::new(head).expect("head id"),
            reply_to_member_id: reply_to.map(str::to_owned),
            status: crate::protocol::TeamAgentStatus::Running,
            residency,
        };
        let snapshot = crate::protocol::TeamSnapshot {
            team_id: Some("team-root".into()),
            members: vec![
                member(
                    "m-lead",
                    "lead",
                    "lead",
                    "root",
                    None,
                    crate::protocol::TeamAgentResidency::Loaded,
                ),
                member(
                    "child",
                    "reviewer",
                    "teammate",
                    "child",
                    Some("m-lead"),
                    crate::protocol::TeamAgentResidency::Unloaded,
                ),
            ],
            unread_messages: vec![crate::protocol::TeamInboxSummary {
                message_id: "msg-1".into(),
                author: "m-lead".into(),
                recipient: "child".into(),
                task_id: Some("task-1".into()),
                delivery: "steer".into(),
                created_at_ms: 1,
            }],
            revision: 3,
            last_fact_seq: 9,
        };
        app.teams
            .entry("root".into())
            .or_default()
            .replace_from_snapshot(snapshot);
        let route = WorkspaceRoute::Subagents {
            selected: 1,
            filter: String::new(),
        };
        let (map, backend) = draw_workspace_to_map(&app, &route, 100, 24);
        let rendered: String = backend
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains("reviewer"), "{rendered}");
        assert!(rendered.contains("unloaded"), "{rendered}");
        assert!(rendered.contains("INBOX"), "{rendered}");
        assert!(rendered.contains("steer"), "{rendered}");
        assert!(rendered.contains("task-1"), "{rendered}");
        assert_region_reachable(&map, &WorkspaceHit::SubagentRow(0));
        assert_region_reachable(&map, &WorkspaceHit::SubagentRow(1));
    }

    fn app_with_session_list() -> App {
        let (mut app, _rx) = App::new_for_test();
        app.session_list_cache = (0..6)
            .map(|index| crate::protocol::SessionSummary {
                session_id: crate::protocol::SessionId::new(format!("session-{index}"))
                    .expect("session id"),
                title: Some(format!("session-{index}")),
                workspace_id: None,
                cwd: None,
                archived: false,
                model_selection: None,
                tool_mode: crate::protocol::ToolMode::Standard,
                custom_tools: Vec::new(),
                settings_revision: 0,
                handoff_from: None,
                backend: MemberBackend::NativeSession,
                activity: crate::protocol::ActivityState::Idle,
                created_at_ms: index,
                updated_at_ms: index,
                roster: None,
            })
            .collect();
        app.session_list_at = Some(std::time::Instant::now());
        app
    }

    /// 真实 `draw` 生成的 HitMap 必须把会话窗口里的每一行映射成语义目标，
    /// 且窗口外的行不登记（不可见即不可点）。
    #[test]
    fn sessions_draw_registers_visible_rows_and_back() {
        let app = app_with_session_list();
        let route = WorkspaceRoute::Sessions {
            selected: 5,
            show_archived: false,
            pick: None,
        };
        let (map, backend) = draw_workspace_to_map(&app, &route, 100, 5);
        assert_anchors_non_empty(&backend, &map);

        // body 只有 3 行，selected=5 居中后窗口是 3..6。
        for index in 3..6 {
            assert_region_reachable(&map, &WorkspaceHit::SessionRow(index));
        }
        assert_region_reachable(&map, &WorkspaceHit::Back);
        assert!(
            !map.regions.iter().any(
                |region| region.target == PointerTarget::Workspace(WorkspaceHit::SessionRow(0))
            ),
            "滚出视口的行不能登记"
        );
    }

    /// history 列表登记每个可见回合；detail 模式没有行目标，只剩 Back。
    #[test]
    fn history_draw_registers_rows_only_in_list_mode() {
        let app = app_with_turns();
        let list = WorkspaceRoute::History {
            selected: 0,
            detail: false,
            scroll: 0,
        };
        let (map, backend) = draw_workspace_to_map(&app, &list, 100, 8);
        assert_anchors_non_empty(&backend, &map);
        assert_region_reachable(&map, &WorkspaceHit::HistoryTurn(0));
        assert_region_reachable(&map, &WorkspaceHit::HistoryTurn(1));
        assert_region_reachable(&map, &WorkspaceHit::Back);

        let detail = WorkspaceRoute::History {
            selected: 0,
            detail: true,
            scroll: 0,
        };
        let (detail_map, detail_backend) = draw_workspace_to_map(&app, &detail, 100, 8);
        assert_anchors_non_empty(&detail_backend, &detail_map);
        assert!(
            !detail_map.regions.iter().any(|region| matches!(
                region.target,
                PointerTarget::Workspace(WorkspaceHit::HistoryTurn(_))
            )),
            "detail 视图不该登记回合行"
        );
        assert_region_reachable(&detail_map, &WorkspaceHit::Back);
    }

    /// settings 只登记可见的设置行；section 头不可点。
    ///
    /// 设置已卡片化：直接画 `draw_settings_card`（与生产路径
    /// `terminal::agent::draw` 的 Workspace(Settings) 分支一致），整帧过
    /// strict probe——背景 agent + 暗化 + 卡片的分层都不能破坏命中几何。
    #[test]
    fn settings_draw_registers_visible_rows() {
        let (mut app, _rx) = App::new_for_test();
        app.overlays
            .push(Overlay::Settings(SettingsState::default()));
        let route = WorkspaceRoute::Settings;
        let width = 100u16;
        let height = 24u16;
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut builder = scratch_map(&route, width, height);
        terminal
            .draw(|frame| draw_settings_card(frame, &app, frame.area(), &theme(), &mut builder))
            .expect("draw settings card");
        let map = builder.finish();
        assert!(
            map.validate().is_ok(),
            "绘制阶段登记的 HitMap 必须通过几何校验：{:?}",
            map.validate().err()
        );
        let probe = map.probe(terminal.backend().buffer(), map.frame_id, &map.route);
        assert!(
            probe.is_ok(),
            "设置卡片帧必须通过 strict 探针：{:?}",
            probe.err()
        );
        assert_anchors_non_empty(terminal.backend(), &map);

        assert_region_reachable(&map, &WorkspaceHit::SettingsRow(0));

        // 卡片外（左上角）不登记任何目标——设置卡片没有自己的阻断层语义，
        // 生产路径上外层 ScreenRoute 由键盘守卫兜底。
        assert_eq!(
            map.resolve(0, 0, MouseButton::Left)
                .expect("同 z 区域不得重叠"),
            None,
            "卡片外不该有可点目标"
        );
    }

    /// 设置卡片滚到底时的溢出徽标：内容行数超过卡片高度时出现 `▼N`。
    #[test]
    fn settings_card_overflow_badge_on_small_terminal() {
        let (mut app, _rx) = App::new_for_test();
        app.overlays
            .push(Overlay::Settings(SettingsState::default()));
        let backend = TestBackend::new(100, 16);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut builder = scratch_map(&WorkspaceRoute::Settings, 100, 16);
        terminal
            .draw(|frame| draw_settings_card(frame, &app, frame.area(), &theme(), &mut builder))
            .expect("draw settings card");
        let map = builder.finish();
        assert!(map.validate().is_ok());
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            text.contains("▼"),
            "16 行终端上设置内容必然溢出，必须出现 ▼ 徽标：{text}"
        );
    }

    /// 账号卡片：状态文案按品牌口径走，`sharing=false` 时**不得**出现计费事实陈述；
    /// 同时它不该 panic（没有命中区，绘制路径只有这一段）。
    #[test]
    fn account_card_never_fakes_the_plan_badge() {
        use crate::app::account::{AccountKind, AccountState};

        let (mut app, _rx) = App::new_for_test();
        let mut state = AccountState::new(AccountKind::ChatGptPlan);
        state.notice = Some("已取消本次登录".into());
        app.overlays.push(Overlay::Account(state));
        app.account.siwc = Some(
            serde_json::from_value(serde_json::json!({
                "status": "Connected",
                "sharing": false,
                "profiles": 1,
                "usage_url": "https://chatgpt.com/codex/settings/usage",
                "api_base": "https://api.openai.com/v1",
                "profile_id": "p_1",
                "label": "工作",
                "email": "a@b.c"
            }))
            .expect("siwc.status fixture"),
        );

        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| {
                let mut map = scratch_map(&WorkspaceRoute::Account, 100, 40);
                draw_account_card(frame, &app, frame.area(), &theme(), &mut map);
            })
            .expect("draw account card");
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        // 宽字符在 buffer 里占两格（第二格是占位空格），先去掉空白再比对。
        let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(compact.contains("已登录·套餐未启用"), "{text}");
        assert!(
            !compact.contains("在用ChatGPT套餐"),
            "sharing=false 是「登录了但没授权套餐」，不得出现计费事实陈述：{text}"
        );
        assert!(compact.contains("已取消本次登录"), "{text}");
        assert!(compact.contains("登录流程"), "{text}");
    }

    fn app_with_todo_tasks() -> App {
        let (mut app, _rx) = App::new_for_test();
        app.tabs.push("session".into());
        let mut session = SessionState::new("session".into());
        session.todos = Some(crate::protocol::TodoListSnapshot {
            items: vec![
                crate::protocol::TodoItemView {
                    id: "t1".into(),
                    title: "完成鼠标交互".into(),
                    description: String::new(),
                    status: crate::protocol::TodoStatus::InProgress,
                    evidence: None,
                    owner: None,
                },
                crate::protocol::TodoItemView {
                    id: "t2".into(),
                    title: "补齐命中测试".into(),
                    description: String::new(),
                    status: crate::protocol::TodoStatus::Pending,
                    evidence: None,
                    owner: None,
                },
            ],
            current_id: None,
            counts: crate::protocol::TodoCountsView {
                pending: 1,
                in_progress: 1,
                completed: 0,
                cancelled: 0,
                total: 2,
            },
        });
        app.sessions.insert("session".into(), session);
        app
    }

    /// todo 的每个任务行都要登记成独立目标。
    #[test]
    fn todo_draw_registers_task_rows() {
        let app = app_with_todo_tasks();
        let route = WorkspaceRoute::Todo;
        let (map, backend) = draw_workspace_to_map(&app, &route, 100, 12);
        assert_anchors_non_empty(&backend, &map);
        assert_region_reachable(&map, &WorkspaceHit::TodoTask(0));
        assert_region_reachable(&map, &WorkspaceHit::TodoTask(1));
        assert_region_reachable(&map, &WorkspaceHit::Back);
    }

    #[test]
    fn workspace_hover_paints_session_row_background() {
        let mut app = app_with_session_list();
        app.workspace_hover = Some(WorkspaceHit::SessionRow(0));
        let route = WorkspaceRoute::Sessions {
            selected: 0,
            show_archived: false,
            pick: None,
        };
        let theme = theme();
        let mut terminal = Terminal::new(TestBackend::new(100, 8)).expect("terminal");
        let mut hit_map = scratch_map(&route, 100, 8);
        terminal
            .draw(|frame| draw(frame, &app, &route, &theme, &mut hit_map))
            .expect("draw sessions");
        assert_eq!(
            terminal.backend().buffer()[(1, 1)].bg,
            theme.surface.hover,
            "悬停行应有 surface.hover 底色"
        );
    }

    #[test]
    fn narrow_todo_workspace_keeps_cjk_safe() {
        let (mut app, _rx) = App::new_for_test();
        app.tabs.push("session".into());
        let mut session = SessionState::new("session".into());
        session.todos = Some(crate::protocol::TodoListSnapshot {
            items: vec![crate::protocol::TodoItemView {
                id: "t1".into(),
                title: "完成视觉重构".into(),
                description: "中文描述不应越界".into(),
                status: crate::protocol::TodoStatus::InProgress,
                evidence: None,
                owner: None,
            }],
            current_id: None,
            counts: crate::protocol::TodoCountsView {
                pending: 0,
                in_progress: 1,
                completed: 0,
                cancelled: 0,
                total: 1,
            },
        });
        app.sessions.insert("session".into(), session);
        let mut terminal = Terminal::new(TestBackend::new(24, 8)).expect("terminal");
        let route = WorkspaceRoute::Todo;
        let mut hit_map = scratch_map(&route, 24, 8);
        terminal
            .draw(|frame| draw(frame, &app, &route, &theme(), &mut hit_map))
            .expect("draw todo");
        let output: String = text(&terminal)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(output.contains("完成视觉重构"));
    }
