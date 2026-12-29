//! ask 面板的行布局与绘制。

use super::*;

/// ask 面板的行布局。**渲染与命中测试共用**，两边调同一个函数就不会出现
/// "看着在这行、点着在那行"。行号是 `inner` 内的相对行号（0 起，未计滚动）。
pub(super) fn ask_rows(
    panel: &AskPanel,
    inner_width: usize,
    theme: &Theme,
    mouse: MouseState,
) -> Vec<ModalRow> {
    let total = panel.questions.len().max(1);
    let focus = panel.focus.min(total.saturating_sub(1));
    let Some(question) = panel.questions.get(focus) else {
        return Vec::new();
    };

    let mut rows: Vec<ModalRow> = Vec::new();
    let mut question_lines = Vec::new();
    push_wrapped(
        &mut question_lines,
        "  ",
        &question.question,
        inner_width,
        Style::new()
            .fg(theme.text.primary)
            .add_modifier(Modifier::BOLD),
    );
    rows.extend(
        question_lines
            .into_iter()
            .map(|line| ModalRow { line, target: None }),
    );
    rows.push(ModalRow {
        line: Line::default(),
        target: None,
    });

    let cursor = panel.option_cursor(focus);
    for (index, option) in question.options.iter().enumerate() {
        let selected = panel.is_selected(focus, index);
        let focused = cursor == index;
        // 多选画方框（☑/☐），单选画圆点（◉/○）：用户一眼能看出能不能多勾。
        let marker = if question.multiple {
            if selected { "☑" } else { "☐" }
        } else if selected {
            "◉"
        } else {
            "○"
        };
        let shortcut = option_shortcut_label(index).unwrap_or('·');
        let option_style = if selected {
            Style::new()
                .fg(theme.accent.assistant)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme.text.primary)
        };
        let target = ModalHit::AskOption {
            question: focus,
            option: index,
        };
        // 前缀固定 7 列：`" ▶ "`(3) + `"{shortcut} "`(2) + `"{marker} "`(2)。
        // 选项**折行**（延续前缀缩进），不再 `truncate_width` 截断——长选项
        // （含命令/路径）截掉就永远看不到了。命中登记沿用同一份行向量，
        // 每个折行行都指向同一目标，不会错位。
        const CONTINUATION: &str = "       ";
        for (segment_index, segment) in
            crate::app::render_line::wrap_text(option, inner_width.saturating_sub(7).max(1))
                .into_iter()
                .enumerate()
        {
            let prefix = if segment_index == 0 {
                if focused { " ▶ " } else { "   " }
            } else {
                CONTINUATION
            };
            let shortcut_span = if segment_index == 0 {
                vec![Span::styled(
                    format!("{shortcut} "),
                    Style::new().fg(theme.text.dim),
                )]
            } else {
                Vec::new()
            };
            let mut spans = vec![Span::styled(prefix, Style::new().fg(theme.accent.user))];
            spans.extend(shortcut_span);
            spans.push(Span::styled(
                if segment_index == 0 {
                    format!("{marker} ")
                } else {
                    "  ".to_owned()
                },
                option_style,
            ));
            spans.push(Span::styled(segment, option_style));
            rows.push(ModalRow {
                line: button_line(spans, inner_width, mouse.visual(target), theme),
                target: Some(target),
            });
        }
    }

    if question.allow_custom {
        let custom_focused = cursor == question.options.len();
        let custom = panel.customs[focus].trim();
        let marker = if custom.is_empty() { "○" } else { "◉" };
        let text = if panel.editing_custom == Some(focus) {
            format!("自定义> {}_", panel.input)
        } else if custom.is_empty() {
            "自定义输入".to_string()
        } else {
            format!("自定义: {custom}")
        };
        let target = ModalHit::AskCustom { question: focus };
        let custom_style = Style::new().fg(theme.accent.assistant);
        // 自定义行同样折行：长自定义答案不该被一个 `…` 吃掉。
        let wrapped_custom =
            crate::app::render_line::wrap_text(&text, inner_width.saturating_sub(7).max(1));
        for (segment_index, segment) in wrapped_custom.into_iter().enumerate() {
            let prefix = if segment_index == 0 {
                if custom_focused { " ▶ " } else { "   " }
            } else {
                "       "
            };
            let mut spans = vec![Span::styled(prefix, Style::new().fg(theme.accent.user))];
            if segment_index == 0 {
                spans.push(Span::styled("z ", Style::new().fg(theme.text.dim)));
                spans.push(Span::styled(format!("{marker} "), custom_style));
            } else {
                spans.push(Span::styled("   ", custom_style));
            }
            spans.push(Span::styled(segment, custom_style));
            rows.push(ModalRow {
                line: button_line(spans, inner_width, mouse.visual(target), theme),
                target: Some(target),
            });
        }
    }

    if let Some(error) = &panel.error {
        rows.push(ModalRow {
            line: Line::from(Span::styled(
                format!("  ✗ {error}"),
                Style::new().fg(theme.accent.error),
            )),
            target: None,
        });
    }
    rows.push(ModalRow {
        line: Line::default(),
        target: None,
    });
    let hint = if panel.editing_custom.is_some() {
        footer(&[("Enter", "提交并继续"), ("Esc", "取消输入")], theme)
    } else {
        footer(
            &[
                ("←→", "切换问题"),
                ("↑↓", "选择选项"),
                ("Enter/Space", "选择"),
                ("1-9/a-f", "快捷键"),
                ("e/z", "自定义"),
                ("Esc", "跳过"),
            ],
            theme,
        )
    };
    rows.push(ModalRow {
        line: hint,
        target: None,
    });
    rows
}

pub(super) fn draw_ask(
    f: &mut Frame,
    panel: &AskPanel,
    area: Rect,
    theme: &Theme,
    mouse: MouseState,
    hit_map: &mut HitMapBuilder,
) {
    let total = panel.questions.len().max(1);
    let focus = panel.focus.min(total.saturating_sub(1));

    let rect = ask_rect(area);
    if rect.width < 8 || rect.height < 4 {
        return;
    }
    register_modal_root(hit_map, area, rect);

    f.render_widget(Clear, rect);
    let mode = match panel.mode {
        crate::app::session::AskMode::Single => "single",
        crate::app::session::AskMode::Batch => "batch",
    };
    f.render_widget(
        card(
            &format!("❓ 问题 {}/{} · {mode}", focus + 1, total),
            Style::new().fg(theme.chrome.border_active),
        ),
        rect,
    );

    let inner = inner_rect(rect);
    let rows = ask_rows(panel, usize::from(inner.width), theme, mouse);
    // 行号是 `inner` 内的相对行号（0 起，未计滚动）；`Paragraph` 按
    // `panel.scroll` 上滚，所以第 `index` 行画在 `inner.y + (index - scroll)`。
    // 只有落进视口的那一段才登记。scroll 先 clamp 到内容底部——旧实现键入
    // 路径与绘制路径都不 clamp，PgDn 多按几次就滚出一屏空白。
    let total_rows = rows.len();
    let visible = usize::from(inner.height);
    let max_scroll = total_rows.saturating_sub(visible);
    let scroll = usize::from(panel.scroll).min(max_scroll);
    for (index, row) in rows.iter().enumerate().skip(scroll).take(visible) {
        let Some(target) = row.target else {
            continue;
        };
        let row_rect = Rect {
            x: inner.x,
            y: inner.y.saturating_add((index - scroll) as u16),
            width: inner.width,
            height: 1,
        };
        register_modal_region(
            hit_map,
            row_rect,
            inner,
            target,
            z::MODAL_CONTENT,
            &row.line,
        );
    }
    let lines: Vec<Line<'static>> = rows
        .into_iter()
        .skip(scroll)
        .take(visible)
        .map(|row| row.line)
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
    draw_scroll_edge(f, inner, scroll, visible, total_rows);
    // 底部还有内容时在标题栏右侧挂 `▼N` 徽标——ask 曾经是唯一没有溢出
    // 提示的阻塞弹窗，用户以为「看不全 = 就这点内容」。
    let hidden_below = total_rows.saturating_sub(scroll + visible);
    if hidden_below > 0 {
        draw_badge(
            f,
            rect,
            &format!("▼{hidden_below}"),
            Style::new().fg(theme.semantic.warning),
        );
    }
}
