//! 首页品牌区与 exec 尾窗面板。

use super::render::NARROW_VIEWPORT_WIDTH;
use super::*;

/// 普通启动的品牌首屏：品牌标识 + 输入框 + 一行状态提示。
///
/// 这里不预造 session；`Enter` 由 app 层转成 `SessionCreate`，首条消息在 session_id
/// 确认后补发。
pub(super) fn render_brand(
    app: &App,
    width: u16,
    height: u16,
    theme: &Theme,
    rail_visible: bool,
) -> AgentRender {
    let height = usize::from(height.max(1));
    let width = usize::from(width.max(1));
    let mut lines = brand_lines(app, width, theme);

    // 宽屏且左侧工作区树已常驻时不再重复堆 5 行旧列表；仅窄屏/收折时作为兜底。
    let mut home_rows = Vec::new();
    if !rail_visible {
        lines.extend(home_recent_lines(app, width, theme, &mut home_rows));
    } else {
        lines.push(Line::default());
    }

    let box_width = width;
    let inner_width = box_width.saturating_sub(4).max(1);
    let composer = composer_lines(
        &app.draft_composer.input,
        app.draft_composer.cursor,
        u16::try_from(inner_width).unwrap_or(u16::MAX),
        theme,
        3,
    );
    let border_style = Style::new().fg(theme.chrome.border);
    let composer_start = lines.len();
    lines.push(Line::from(Span::styled(
        format!("╭{}╮", "─".repeat(box_width.saturating_sub(2))),
        border_style,
    )));
    // 草稿为空时首行正文换成 shimmer 扫光的示例 prompt（每 6s 轮换）：
    // 「这个框是干嘛的」不需要文档，占位符自己会说话。
    let prefix_width = theme.glyph.user.width() + 1;
    let example =
        (app.draft_composer.input.is_empty() && app.pending_creates.is_empty()).then(|| {
            let budget = inner_width.saturating_sub(prefix_width + 1).max(4);
            brand_example_spans(app, theme, budget)
        });
    for (row, line) in composer.lines.into_iter().enumerate() {
        let mut spans = Vec::with_capacity(line.spans.len() + 2);
        spans.push(Span::styled("│ ".to_string(), border_style));
        if row == 0 {
            if let Some(example) = &example {
                spans.extend(line.spans.iter().take(1).cloned());
                spans.extend(example.iter().cloned());
            } else {
                spans.extend(line.spans);
            }
        } else {
            spans.extend(line.spans);
        }
        spans.push(Span::styled(" │".to_string(), border_style));
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(Span::styled(
        format!("╰{}╯", "─".repeat(box_width.saturating_sub(2))),
        border_style,
    )));
    lines.push(Line::default());

    let hint = if !app.pending_creates.is_empty() {
        " 正在创建会话…"
    } else {
        " Enter 创建会话并发送 · Alt+Enter 换行 · Alt+S 侧栏 · Ctrl+, 设置 · F1 帮助"
    };
    lines.push(Line::from(Span::styled(
        hint,
        Style::new().fg(theme.text.dim),
    )));
    lines.truncate(height);
    home_rows.retain(|row| row.row < height);

    let cursor_y = composer_start
        .saturating_add(1)
        .saturating_add(composer.cursor_row);
    let cursor_x = 2u16.saturating_add(composer.cursor_x);
    let cursor = (cursor_y < height && usize::from(cursor_x) < width)
        .then_some(Position::new(cursor_x, cursor_y as u16));
    AgentRender {
        lines,
        cursor,
        subagent_strip: None,
        a2ui_dock: None,
        home_rows,
    }
}

/// 首页「继续上次」块：标题行 + 最近会话行（`▸ 标题 · 相对时间`）。
/// 返回行内容的同时把可点行的下标写进 `home_rows`——渲染与命中登记共用
/// 这一份几何。
fn home_recent_lines(
    app: &App,
    width: usize,
    theme: &Theme,
    home_rows: &mut Vec<BrandRow>,
) -> Vec<Line<'static>> {
    let recent = app.home_recent_sessions();
    if recent.is_empty() || width < 48 {
        return Vec::new();
    }
    let dim = Style::new().fg(theme.text.dim);
    let marker = Style::new().fg(theme.accent.assistant);
    let title_style = Style::new().fg(theme.text.secondary);
    let mut lines = vec![Line::default(), Line::from(Span::styled("  继续上次", dim))];
    for entry in recent {
        let title = entry
            .title
            .clone()
            .unwrap_or_else(|| entry.session_id.as_str().to_owned());
        let time = chrome::relative_time(entry.updated_at_ms);
        // 布局：2 缩进 + "▸ " + 标题 + " · " + 时间；标题按剩余列数截断
        //（CJK 为主，字符预算按列数折半）。
        let used = 2 + 2 + 3 + time.width();
        let title_cols = width.saturating_sub(used).max(6);
        let title = crate::app::truncate_str(&title, (title_cols / 2).max(4));
        lines.push(Line::from(vec![
            Span::styled("  ", Style::new()),
            Span::styled("▸ ", marker),
            Span::styled(title, title_style),
            Span::styled(format!(" · {time}"), dim),
        ]));
        home_rows.push(BrandRow {
            row: lines.len() - 1,
            session_id: entry.session_id.as_str().to_owned(),
            anchor_x: 2,
        });
    }
    lines
}

/// 首页 composer 的示例 prompt：每 6s 轮换一条，正文走 shimmer 扫光。
const BRAND_EXAMPLES: [&str; 5] = [
    "帮我看看这个 crate 为什么编译慢",
    "给 utils 模块补上单元测试",
    "解释这段报错并给出修复方案",
    "审查最近的改动，找出潜在 bug",
    "把 README 的安装一节翻译成英文",
];

fn brand_example_spans(app: &App, theme: &Theme, budget_cols: usize) -> Vec<Span<'static>> {
    let elapsed = app.brand_shown_at.elapsed().as_millis();
    let index =
        (elapsed / crate::app::anim::BRAND_EXAMPLE_ROTATE_MS) % BRAND_EXAMPLES.len() as u128;
    let text = BRAND_EXAMPLES[index as usize];
    // 示例以 CJK 为主：按列预算折半成字符预算，超宽截断（预算列溢出比截断
    // 难看，宁可短两个字）。
    let shown = crate::app::truncate_str(text, (budget_cols / 2).max(4));
    if !crate::app::anim::enabled() || app.local_config.performance_mode {
        return vec![Span::styled(shown, Style::new().fg(theme.text.dim))];
    }
    super::shimmer_spans(&shown, crate::app::anim::frame_now(), theme)
}

/// ASCII 标志的入场扫光时长：亮带扫过一遍后静止在 accent。
const BRAND_SWEEP_MS: u128 = 900;

fn brand_sweep_t(app: &App) -> Option<f32> {
    if !crate::app::anim::enabled() || app.local_config.performance_mode {
        return None;
    }
    let ms = app.brand_shown_at.elapsed().as_millis();
    (ms < BRAND_SWEEP_MS).then(|| ms as f32 / BRAND_SWEEP_MS as f32)
}

fn brand_lines(app: &App, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let accent = Style::new()
        .fg(theme.accent.assistant)
        .add_modifier(ratatui::style::Modifier::BOLD);
    let muted = Style::new().fg(theme.text.dim);
    if width < usize::from(NARROW_VIEWPORT_WIDTH) {
        return vec![
            Line::from(Span::styled("  QAQH", accent)),
            Line::from(Span::styled("  QAQ-Harness Terminal", muted)),
            Line::default(),
        ];
    }

    const ART: [&str; 6] = [
        "  ██████╗  █████╗  ██████╗ ██╗  ██╗",
        " ██╔═══██╗██╔══██╗██╔═══██╗██║  ██║",
        " ██║   ██║███████║██║   ██║███████║",
        " ██║   ██║██╔══██║██║   ██║██╔══██║",
        " ╚██████╔╝██║  ██║╚██████╔╝██║  ██║",
        "  ╚═════╝ ╚═╝  ╚═╝ ╚═════╝ ╚═╝  ╚═╝",
    ];
    let sweep_t = brand_sweep_t(app);
    let mut lines: Vec<Line<'static>> = ART
        .into_iter()
        .map(|text| match sweep_t {
            Some(t) => centered_spans_line(text, width, art_sweep_spans(text, theme, accent, t)),
            None => chrome::centered_line(text, width, accent),
        })
        .collect();
    lines.push(chrome::centered_line(
        "Q A Q - H A R N E S S   ·   v 2 7 . 0",
        width,
        muted,
    ));
    lines.push(Line::default());
    lines.extend(chrome::brand_info_lines(app, width, theme));
    lines
}

/// 入场扫光：亮带（accent → bright 的余弦混合）从左扫到右，t ∈ [0,1]。
/// 混不出来（非真彩）时整段退回 accent——入场动画本来就是装饰。
fn art_sweep_spans(text: &str, theme: &Theme, accent: Style, t: f32) -> Vec<Span<'static>> {
    let width = text.width() as f32;
    let half = 6.0_f32;
    let position = t.clamp(0.0, 1.0) * (width + 2.0 * half) - half;
    let mut column = 0.0_f32;
    text.chars()
        .map(|ch| {
            let glyph = ch.width().unwrap_or(0) as f32;
            let center = column + glyph / 2.0;
            column += glyph;
            let distance = ((center - position).abs() / half).min(1.0);
            let intensity = 0.5 * (1.0 + (std::f64::consts::PI * distance as f64).cos()) as f32;
            let style =
                crate::app::anim::mix_rgb(theme.accent.assistant, theme.text.bright, intensity)
                    .map(|fg| {
                        Style::new()
                            .fg(fg)
                            .add_modifier(ratatui::style::Modifier::BOLD)
                    })
                    .unwrap_or(accent);
            Span::styled(ch.to_string(), style)
        })
        .collect()
}

fn centered_spans_line(text: &str, width: usize, spans: Vec<Span<'static>>) -> Line<'static> {
    let padding = width.saturating_sub(text.width()) / 2;
    let mut all = Vec::with_capacity(spans.len() + 1);
    all.push(Span::styled(" ".repeat(padding), Style::new()));
    all.extend(spans);
    Line::from(all)
}

// ───────────── 运行中 exec 尾窗面板（ADR-0087 阶段一）─────────────

/// 面板高度规则：正文区 ≥10 行才划面板，高度 = clamp(正文/5, 4..=10)。
pub(super) fn exec_panel_height(body_height: u16) -> u16 {
    if body_height < 10 {
        return 0;
    }
    (body_height / 5).clamp(4, 10)
}

/// 尾窗面板行装配：头部（live 标记 + 命令 + gap/泄洪/截断标注）+ 跟随尾窗。
/// 输出经 ANSI 剥离（exec 原始字节可能带 VT 序列）。
pub(super) fn exec_panel_lines(
    entry: &crate::app::exec_panel::ExecPanelEntry,
    width: usize,
    height: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if height == 0 {
        return Vec::new();
    }
    let mut header = vec![
        Span::styled(
            theme.glyph.running.to_string(),
            Style::new().fg(theme.accent.running),
        ),
        Span::styled(" exec · ", Style::new().fg(theme.accent.system)),
        Span::styled(
            entry.command.clone(),
            Style::new().fg(theme.semantic.command),
        ),
    ];
    if entry.gap {
        header.push(Span::styled(" 断流", Style::new().fg(theme.accent.error)));
    }
    if entry.spilled {
        header.push(Span::styled(
            " 泄洪",
            Style::new().fg(theme.semantic.warning),
        ));
    }
    if entry.truncated {
        header.push(Span::styled(
            format!(" {}", theme.glyph.truncated),
            Style::new().fg(theme.accent.system),
        ));
    }
    let mut lines = vec![Line::from(header)];
    // 跟随尾窗：只留最后 body_rows 行；超宽行裁尾（终端列预算内不换行）。
    let tail = crate::app::timeline_model::strip_ansi_escapes(&entry.tail);
    let all: Vec<&str> = tail.lines().collect();
    let body_rows = height.saturating_sub(1);
    let skip = all.len().saturating_sub(body_rows);
    for row in &all[skip..] {
        let mut text = (*row).to_string();
        if text.chars().count() > width {
            text = text.chars().take(width).collect();
        }
        lines.push(Line::from(Span::raw(text)));
    }
    while lines.len() < height {
        lines.push(Line::default());
    }
    lines.truncate(height);
    lines
}
