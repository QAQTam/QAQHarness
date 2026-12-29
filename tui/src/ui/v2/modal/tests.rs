use super::*;
use crate::app::session::PermissionPanel;
use crate::app::session::{
    AskMode, AskQuestion as DomainAskQuestion, PermissionCategory, PermissionRisk,
};
use crate::theme::{ColorSupport, ThemeKind};
use crate::ui::v2::hit::{FrameHitMap, FrameId, HitRegion};
use crate::ui::v2::route::ScreenRoute;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

/// 造一个空 HitMapBuilder；测试直接调 `draw_*` 时用它吸收登记结果。
fn scratch_map(route: ModalRoute, width: u16, height: u16) -> HitMapBuilder {
    HitMapBuilder::new(
        FrameId::new(1),
        ScreenRoute::Modal(route),
        ratatui::layout::Size::new(width, height),
        0,
    )
}

/// 跑真实 `modal::draw` 并把这一帧的 HitMap 取出来。
fn draw_modal_to_map(
    app: &App,
    area: Rect,
    route: ModalRoute,
    theme: &Theme,
) -> (FrameHitMap, TestBackend) {
    let backend = TestBackend::new(area.width, area.height);
    let mut terminal = Terminal::new(backend).expect("terminal");
    let mut builder = scratch_map(route, area.width, area.height);
    terminal
        .draw(|frame| {
            let drawn = draw(frame, app, frame.area(), theme, route, &mut builder);
            assert!(drawn, "modal 应当渲染出内容");
        })
        .expect("draw modal");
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

fn region_for<'a>(map: &'a FrameHitMap, target: &PointerTarget) -> &'a HitRegion {
    map.regions
        .iter()
        .find(|region| &region.target == target)
        .unwrap_or_else(|| panic!("HitMap 必须登记 {target:?}"))
}

/// 每个登记区的视觉锚点在真实 buffer 里必须非空——这是 P0-C strict probe 的
/// 最小预演，锚点选错（落在空格/裁剪区）这里就会红。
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

fn panel() -> AskPanel {
    AskPanel::new(
        "interaction-1".into(),
        AskMode::Batch,
        vec![
            DomainAskQuestion {
                id: "q1".into(),
                question: "第一题".into(),
                options: vec!["A".into(), "B".into()],
                allow_custom: true,
                multiple: false,
            },
            DomainAskQuestion {
                id: "q2".into(),
                question: "第二题：请选择完整方案".into(),
                options: vec!["方案一".into(), "方案二".into(), "方案三".into()],
                allow_custom: true,
                multiple: false,
            },
        ],
    )
}

/// 造一个「带挂起 ask」的 App：`hit_test` 要从 `app.active_session()` 取面板。
fn app_with_ask(panel: AskPanel) -> App {
    let (mut app, _rx) = App::new_for_test();
    let session_id = "session-ask".to_string();
    let mut session = crate::app::session::SessionState::new(session_id.clone());
    session.pending_ask = Some(panel);
    app.tabs.push(session_id.clone());
    app.sessions.insert(session_id, session);
    app
}

fn single_ask() -> AskPanel {
    AskPanel::new(
        "interaction-1".into(),
        AskMode::Single,
        vec![DomainAskQuestion {
            id: "q1".into(),
            question: "选哪个？".into(),
            options: vec!["方案甲".into(), "方案乙".into(), "方案丙".into()],
            allow_custom: false,
            multiple: false,
        }],
    )
}

/// 命中区四角可达、外扩一格不可达——这是 spec §9.3/§10 的最小验收面。
fn assert_region_reachable(map: &FrameHitMap, target: &PointerTarget) {
    let rect = region_for(map, target).rect;
    assert!(!rect.is_empty(), "{target:?} 的矩形不能为空");
    let points = [
        (rect.x, rect.y),
        (rect.right() - 1, rect.y),
        (rect.x, rect.bottom() - 1),
        (rect.right() - 1, rect.bottom() - 1),
        (rect.x + rect.width / 2, rect.y + rect.height / 2),
    ];
    for (x, y) in points {
        let hit = map
            .resolve(x, y, MouseButton::Left)
            .expect("同 z 区域不得重叠");
        assert_eq!(
            hit.map(|region| &region.target),
            Some(target),
            "({x},{y}) 应命中 {target:?}"
        );
    }

    // 外扩一格：横向与纵向各取一次，必须落空或落到别的目标上。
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
            Some(target),
            "({x},{y}) 在 {target:?} 外扩一格内，不该命中"
        );
    }
}

/// 真实 `draw` 生成的 HitMap 必须能把 ask 的选项/自定义行映射成语义目标，
/// 且四角可达、外扩不可达。
#[test]
fn ask_draw_registers_reachable_option_regions() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let app = app_with_ask(panel());
    let area = Rect::new(0, 0, 100, 30);
    let (map, backend) = draw_modal_to_map(&app, area, ModalRoute::Ask, &theme);
    assert_anchors_non_empty(&backend, &map);

    let option = PointerTarget::Modal(ModalHit::AskOption {
        question: 0,
        option: 1,
    });
    let custom = PointerTarget::Modal(ModalHit::AskCustom { question: 0 });
    assert_region_reachable(&map, &option);
    assert_region_reachable(&map, &custom);

    // 问题正文所在行不是按钮：命中它只能拿到阻断层。
    let question_row = inner_rect(ask_rect(area)).y;
    let hit = map
        .resolve(
            inner_rect(ask_rect(area)).x + 4,
            question_row,
            MouseButton::Left,
        )
        .expect("同 z 区域不得重叠");
    assert_eq!(
        hit.map(|region| &region.target),
        Some(&PointerTarget::ModalRoot),
        "正文不该命中任何按钮"
    );
}

/// 滚动后的 ask 只登记**当前视口**里的行，坐标随之整体上移。
///
/// 用 100x11 的小终端：内容 7 行（题/空/选项0/选项1/自定义/空/提示），
/// 视口只有 5 行，scroll=2 不会被 clamp，滚动语义才被真实测到。
#[test]
fn ask_draw_follows_scroll_when_registering() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let mut ask = panel();
    ask.scroll = 2;
    let app = app_with_ask(ask);
    let area = Rect::new(0, 0, 100, 11);
    let (map, _backend) = draw_modal_to_map(&app, area, ModalRoute::Ask, &theme);

    let target = PointerTarget::Modal(ModalHit::AskOption {
        question: 0,
        option: 1,
    });
    let region = region_for(&map, &target);
    // 行序：题目(0) / 空行(1) / 选项 0(2) / 选项 1(3) / 自定义(4)。
    // 滚动 2 行后选项 1 画在视口第 2 行（下标 1）。
    let expected_y = inner_rect(ask_rect(area)).y + 1;
    assert_eq!(region.rect.y, expected_y, "滚动后命中区必须跟着上移");
}

/// 大终端上 ask 内容全可见：scroll 超供时必须被 clamp 回 0，不得画出
/// 一屏空白（旧实现键入/绘制路径都不 clamp，PgDn 多按就滚穿）。
#[test]
fn ask_scroll_clamps_when_content_fits() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let mut ask = panel();
    ask.scroll = 2;
    let app = app_with_ask(ask);
    let area = Rect::new(0, 0, 100, 30);
    let (map, backend) = draw_modal_to_map(&app, area, ModalRoute::Ask, &theme);
    assert_anchors_non_empty(&backend, &map);

    // 没有溢出 → 没有徽标，且选项 1 停在未滚动的位置。
    let target = PointerTarget::Modal(ModalHit::AskOption {
        question: 0,
        option: 1,
    });
    let region = region_for(&map, &target);
    let expected_y = inner_rect(ask_rect(area)).y + 3;
    assert_eq!(
        region.rect.y, expected_y,
        "内容放得下时 scroll 必须 clamp 到 0"
    );
    let text: String = buffer_text_of(&backend)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    assert!(!text.contains("▼"), "内容全可见时不该出现溢出徽标：{text}");
}

fn buffer_text_of(backend: &TestBackend) -> String {
    backend
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn app_with_permission(panel: PermissionPanel) -> App {
    let (mut app, _rx) = App::new_for_test();
    let session_id = "session-permission".to_string();
    let mut session = crate::app::session::SessionState::new(session_id.clone());
    session.pending_permissions.push(panel);
    app.tabs.push(session_id.clone());
    app.sessions.insert(session_id, session);
    app
}

fn permission_panel() -> PermissionPanel {
    PermissionPanel {
        tool_call_id: "tool-1".into(),
        interaction_id: "int_test".into(),
        tool_name: "bash".into(),
        action_summary: Some("cargo test --all-targets".into()),
        reason: "运行测试".into(),
        paths: vec!["/tmp/project".into()],
        category: PermissionCategory::Exec,
        level: 2,
        risk: PermissionRisk::High,
        consequence: "会执行本地命令".into(),
        trust_folder: false,
        scroll: 0,
    }
}

/// permission：footer 按钮 + 「信任此目录」行都要在真实 draw 里登记。
#[test]
fn permission_draw_registers_footer_and_trust_regions() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let app = app_with_permission(permission_panel());
    let area = Rect::new(0, 0, 100, 30);
    let (map, backend) = draw_modal_to_map(&app, area, ModalRoute::Permission, &theme);
    assert_anchors_non_empty(&backend, &map);

    for hit in [
        ModalHit::PermissionApprove,
        ModalHit::PermissionDeny,
        ModalHit::PermissionTrust,
    ] {
        assert_region_reachable(&map, &PointerTarget::Modal(hit));
    }
}

/// 点在弹窗外命中 `ModalRoot`：Modal 不得穿透到底层（spec §3.4 / §12）。
#[test]
fn modal_root_blocks_click_through() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let app = app_with_ask(single_ask());
    let area = Rect::new(0, 0, 100, 30);
    let (map, _backend) = draw_modal_to_map(&app, area, ModalRoute::Ask, &theme);

    for (x, y) in [(0, 0), (area.width - 1, 0), (0, area.height - 1)] {
        let hit = map
            .resolve(x, y, MouseButton::Left)
            .expect("同 z 区域不得重叠");
        assert_eq!(
            hit.map(|region| &region.target),
            Some(&PointerTarget::ModalRoot),
            "({x},{y}) 在弹窗外必须被阻断层吃掉"
        );
    }
}

/// 非左键（右键/中键）不得命中任何 Modal 目标。
#[test]
fn modal_regions_only_answer_left_button() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let app = app_with_permission(permission_panel());
    let area = Rect::new(0, 0, 100, 30);
    let (map, _backend) = draw_modal_to_map(&app, area, ModalRoute::Permission, &theme);
    let rect = region_for(&map, &PointerTarget::Modal(ModalHit::PermissionApprove)).rect;

    for button in [MouseButton::Right, MouseButton::Middle] {
        let hit = map
            .resolve(rect.x + 1, rect.y, button)
            .expect("同 z 区域不得重叠");
        assert_eq!(hit, None, "{button:?} 不该命中 Modal 目标");
    }
}

/// spec §5.4：按钮宽度按 **Unicode 显示宽度** 算，不是按 char 个数。
#[test]
fn button_row_rects_use_unicode_display_width() {
    let area = Rect::new(0, 0, 40, 1);
    let rects = button_row_rects(&[("批准", ModalHit::PermissionApprove)], area);
    // "批准" 显示宽 4（两个 CJK 各占两列），加左右各一格 padding = 6。
    assert_eq!(rects[0].0.width, 6, "CJK 按钮必须按显示宽度算");
}

/// spec §5.4：放不下的按钮既不绘制也**不登记**（幽灵 HitRegion 反例）。
#[test]
fn narrow_modal_footer_drops_buttons_and_hit_regions() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let app = app_with_permission(permission_panel());
    // 16 列 → 弹窗宽 12、inner 宽 10：只放得下「a 批准」(8)，放不下「d/Esc 拒绝」(12)。
    let area = Rect::new(0, 0, 16, 12);
    let (map, backend) = draw_modal_to_map(&app, area, ModalRoute::Permission, &theme);
    assert_anchors_non_empty(&backend, &map);

    assert_region_reachable(&map, &PointerTarget::Modal(ModalHit::PermissionApprove));
    assert!(
        !map.regions
            .iter()
            .any(|region| region.target == PointerTarget::Modal(ModalHit::PermissionDeny)),
        "放不下的按钮不能留下可点区域"
    );
}

/// 视觉：悬停必须真的把**整行**刷上底色（不是只给文字上色）。
#[test]
fn ask_hover_paints_full_row_background() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let target = ModalHit::AskOption {
        question: 0,
        option: 1,
    };
    let mut app = app_with_ask(single_ask());
    app.modal_hover = Some(target);
    let area = Rect::new(0, 0, 100, 30);

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    let mut hit_map = scratch_map(ModalRoute::Ask, 100, 30);
    terminal
        .draw(|frame| {
            let panel = app.active_session().unwrap().pending_ask.as_ref().unwrap();
            draw_ask(
                frame,
                panel,
                frame.area(),
                &theme,
                MouseState::from_app(&app),
                &mut hit_map,
            );
        })
        .expect("draw ask");

    let panel = app.active_session().unwrap().pending_ask.as_ref().unwrap();
    let inner = inner_rect(ask_rect(area));
    let rows = ask_rows(
        panel,
        usize::from(inner.width),
        &theme,
        MouseState::from_app(&app),
    );
    let index = rows
        .iter()
        .position(|row| row.target == Some(target))
        .expect("选项行");
    let row_y = inner.y + index as u16;

    let buffer = terminal.backend().buffer();
    let hovered_cell = &buffer[(inner.x + 2, row_y)];
    assert_eq!(
        hovered_cell.bg, theme.surface.hover,
        "悬停行整行底色应为 surface.hover，实测 {:?}",
        hovered_cell.bg
    );
    // 反例：非悬停行不得被刷上悬停底色。
    let other_y = inner.y + index as u16 + 1;
    assert_ne!(
        buffer[(inner.x + 2, other_y)].bg,
        theme.surface.hover,
        "未悬停的行不该有悬停底色"
    );
}

/// 无彩色终端（`NO_COLOR` / `terminal` 主题）下，底色全是 `Reset`：
/// 必须退回**反显**，否则悬停完全不可见（本机 `NO_COLOR=1` 实测过）。
#[test]
fn hover_falls_back_to_reversed_without_colors() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::NoColor);
    assert_eq!(theme.surface.hover, ratatui::style::Color::Reset);

    let hovered = button_style(ButtonVisual::derive(true, false, true, false), &theme);
    assert!(
        hovered.add_modifier.contains(Modifier::REVERSED),
        "无彩色时悬停必须可见（反显）"
    );
    assert_eq!(hovered.bg, None, "不该硬塞一个不存在的底色");

    let pressed = button_style(ButtonVisual::derive(true, false, true, true), &theme);
    assert!(pressed.add_modifier.contains(Modifier::BOLD));
    assert!(pressed.add_modifier.contains(Modifier::REVERSED));

    // 有彩色的主题仍然走底色，不该被反显顶掉。
    let colorful = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let style = button_style(ButtonVisual::derive(true, false, true, false), &colorful);
    assert_eq!(style.bg, Some(colorful.surface.hover));
    assert!(!style.add_modifier.contains(Modifier::REVERSED));
}

/// 按下态要求同时悬停：按下后拖出去 → 视觉立刻回常态（松手也不会提交）。
#[test]
fn button_pressed_requires_hover() {
    let target = ModalHit::PermissionApprove;
    let other = ModalHit::PermissionDeny;

    // 在 target 上按下、然后把指针拖到 other 上：target 立刻回常态（不再"按着"）。
    let dragged_out = MouseState {
        hover: Some(other),
        pressed: Some(target),
    };
    let target_visual = dragged_out.visual(target);
    assert_ne!(
        target_visual.state(),
        ButtonState::Pressed,
        "指针离开后不该还是按下态"
    );
    assert_ne!(target_visual.state(), ButtonState::Hovered);

    // other 只是被悬停；按下的不是它，不该显示按下态。
    let other_visual = dragged_out.visual(other);
    assert_eq!(other_visual.state(), ButtonState::Hovered);
    assert_ne!(other_visual.state(), ButtonState::Pressed, "按下的不是它");

    // 指针回到按下时的那个目标上 → 恢复按下态（此时松手才提交）。
    let back = MouseState {
        hover: Some(target),
        pressed: Some(target),
    };
    assert_eq!(back.visual(target).state(), ButtonState::Pressed);
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn ask_modal_renders_current_question_with_one_based_shortcuts() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let mut panel = panel();
    panel.focus = 1;
    panel.selections[1] = Some(1);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    let mut hit_map = scratch_map(ModalRoute::Ask, 100, 30);
    terminal
        .draw(|frame| {
            draw_ask(
                frame,
                &panel,
                frame.area(),
                &theme,
                MouseState::default(),
                &mut hit_map,
            )
        })
        .expect("draw ask");
    let text: String = buffer_text(&terminal)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    assert!(text.contains("问题2/2"), "{text}");
    assert!(text.contains("第二题：请选择完整方案"), "{text}");
    assert!(text.contains("2◉方案二"), "{text}");
    assert!(!text.contains("[0]"), "{text}");
    assert!(!text.contains("第一题"), "{text}");
}

/// 审计 F1 回归：内容超出视口时不得静默裁剪——必须出现「还有 N 行未显示」
/// 警示，且滚动后尾部（信任开关、最后一条路径）可达。
#[test]
fn permission_modal_overflow_warns_and_scrolls() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let mut panel = permission_panel();
    panel.paths = (1..=16).map(|index| format!("/tmp/p{index:02}")).collect();

    // 小终端（80x18）：卡片被压到 14 行，23 行内容必然溢出。
    let draw_once = |panel: &PermissionPanel| {
        let backend = TestBackend::new(80, 18);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut hit_map = scratch_map(ModalRoute::Permission, 80, 18);
        terminal
            .draw(|frame| {
                draw_permission(
                    frame,
                    panel,
                    frame.area(),
                    &theme,
                    MouseState::default(),
                    &mut hit_map,
                )
            })
            .expect("draw permission");
        terminal
    };

    // 23 行内容在小视口里：顶部可见、尾部不可见、溢出徽标出现。
    let terminal = draw_once(&panel);
    let text: String = buffer_text(&terminal)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    assert!(text.contains("▼"), "溢出时必须出现 ▼ 徽标：{text}");
    assert!(text.contains("/tmp/p01"), "{text}");
    assert!(
        !text.contains("信任此目录"),
        "视口外的信任开关不该被画出（旧实现直接裁掉且无提示）：{text}"
    );

    // 滚到底（scroll 12 = 23 行内容 - 11 行视口）：尾部可达，溢出徽标
    // 退场、警示降级为普通滚动提示。
    panel.scroll = 12;
    let terminal = draw_once(&panel);
    let text: String = buffer_text(&terminal)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    assert!(text.contains("信任此目录"), "{text}");
    assert!(text.contains("/tmp/p16"), "{text}");
}

/// 大终端 + 长路径列表：卡片按内容自适应到全部可见，无需滚动——
/// 旧实现 22 行硬顶做不到这一点（16 条路径挤在 19 行视口里盲滚）。
#[test]
fn permission_modal_expands_with_content_on_tall_terminals() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let mut panel = permission_panel();
    panel.paths = (1..=16).map(|index| format!("/tmp/p{index:02}")).collect();
    let backend = TestBackend::new(100, 40);
    let mut terminal = Terminal::new(backend).expect("terminal");
    let mut hit_map = scratch_map(ModalRoute::Permission, 100, 40);
    terminal
        .draw(|frame| {
            draw_permission(
                frame,
                &panel,
                frame.area(),
                &theme,
                MouseState::default(),
                &mut hit_map,
            )
        })
        .expect("draw permission");
    let text: String = buffer_text(&terminal)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    for marker in ["/tmp/p01", "/tmp/p16", "信任此目录"] {
        assert!(text.contains(marker), "大终端上应全可见：缺 {marker}");
    }
    assert!(!text.contains("▼"), "内容全可见时不该有溢出徽标：{text}");
}

#[test]
fn permission_modal_renders_action_and_risk() {
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
    let panel = PermissionPanel {
        tool_call_id: "tool-1".into(),
        interaction_id: "int_test".into(),
        tool_name: "bash".into(),
        action_summary: Some("cargo test --all-targets".into()),
        reason: "运行测试".into(),
        paths: vec!["/tmp/project".into()],
        category: PermissionCategory::Exec,
        level: 2,
        risk: PermissionRisk::High,
        consequence: "会执行本地命令".into(),
        trust_folder: false,
        scroll: 0,
    };
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    let mut hit_map = scratch_map(ModalRoute::Permission, 100, 30);
    terminal
        .draw(|frame| {
            draw_permission(
                frame,
                &panel,
                frame.area(),
                &theme,
                MouseState::default(),
                &mut hit_map,
            )
        })
        .expect("draw permission");
    let text: String = buffer_text(&terminal)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    assert!(text.contains("工具权限"));
    assert!(text.contains("cargotest--all-targets"));
    assert!(text.contains("High"));
    // 三档作用域都必须出现在页脚（鼠标与键盘 1/2/3 同一组语义）。
    assert!(text.contains("仅本次"), "缺「仅本次」作用域按钮：{text}");
    assert!(text.contains("本会话"), "缺「本会话」作用域按钮：{text}");
    assert!(text.contains("持久"), "缺「持久」作用域按钮：{text}");
    assert!(text.contains("拒绝"), "缺拒绝按钮：{text}");
}
