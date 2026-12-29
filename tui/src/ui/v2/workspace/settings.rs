//! 设置卡片（自 `workspace.rs` 拆出，行为不变）。

use super::*;

/// 设置卡片：悬浮在对话上的居中面板（F10 / Ctrl+, / /settings）。
///
/// 设置项数量固定，但小终端 + 全部展开值时内容可能超过整屏，所以卡片高度
/// 向终端可用高度收口，内容统一滚动。旧全屏版只能「跟随焦点滚」，这里改为
/// 焦点移动自动跟随 + 用户滚轮/PgUp/PgDn 自由滚动。
pub fn draw_settings_card(
    f: &mut Frame,
    app: &App,
    area: Rect,
    theme: &Theme,
    hit_map: &mut HitMapBuilder,
) {
    let Some(Overlay::Settings(state)) = app.overlays.last() else {
        return;
    };
    const CARD_WIDTH: u16 = 78;
    const FOOTER_ROWS: u16 = 1;
    let width = CARD_WIDTH.min(area.width.saturating_sub(4));
    let max_height = area.height.saturating_sub(4);
    if width < 20 || max_height < 5 {
        return;
    }
    // 内容行数（含分区头与空行）决定卡片高度，向可用高度收口。
    let title = if !state.has_changes() {
        " ⚙ 设置 ".to_owned()
    } else {
        " ⚙ 设置 · ● 未保存（Esc 丢弃） ".to_owned()
    };
    let content_total = state.total_lines() as u16;
    let card_height = (content_total + FOOTER_ROWS + 2).clamp(8, max_height);
    let rect = centered_card_rect(width, card_height, area);
    let inner = Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    };

    f.render_widget(Clear, rect);
    f.render_widget(
        // 字形出自 theme.border（与 modal::card 同一纪律，老终端退回 ┌┐└┘）。
        crate::ui::v2::modal::settings_card_block(
            title,
            Style::new().fg(theme.chrome.border_active),
        ),
        rect,
    );

    let [content_area, footer_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(FOOTER_ROWS)]).areas(inner);
    let (mut lines, row_lines) = settings_lines(
        state,
        app.config.as_ref(),
        usize::from(content_area.width),
        theme,
    );
    let height = usize::from(content_area.height).max(1);
    let total = lines.len();
    let focus = state.focus.min(ROWS.len().saturating_sub(1));
    let focus_line = row_lines.get(focus).copied().unwrap_or(0);
    // 自由滚动 + 焦点跟随：先尊重 state.scroll，再保证焦点行可见。
    let mut scroll = state.scroll.min(total.saturating_sub(height));
    if focus_line < scroll {
        scroll = focus_line;
    } else if focus_line >= scroll.saturating_add(height) {
        scroll = focus_line.saturating_sub(height.saturating_sub(1));
    }
    for (index, line_index) in row_lines.iter().enumerate() {
        // 设置页的键盘焦点由 `▶` 前缀表达，不靠底色（spec §5.2 的 Focused 档
        // 在这里刻意留空），所以 `focused = false`。
        let visual = workspace_visual(app, WorkspaceHit::SettingsRow(index), false);
        if visual.state() != ButtonState::Idle
            && let Some(line) = lines.get_mut(*line_index)
        {
            *line = line
                .clone()
                .style(visual.surface_style(theme, Color::Reset));
        }
    }
    for (index, line_index) in row_lines.iter().enumerate() {
        if *line_index < scroll || *line_index >= scroll.saturating_add(height) {
            continue;
        }
        let Some(line) = lines.get(*line_index) else {
            continue;
        };
        register_workspace_region(
            hit_map,
            row_rect(content_area, line_index.saturating_sub(scroll)),
            content_area,
            WorkspaceHit::SettingsRow(index),
            z::WORKSPACE_ROW,
            line,
        );
    }
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll).take(height).collect();
    f.render_widget(Paragraph::new(visible), content_area);

    // 溢出徽标（▼N 贴顶边框右缘）+ footer 操作行。
    let hidden_below = total.saturating_sub(scroll + height);
    if hidden_below > 0 {
        let text = format!("▼{hidden_below}");
        let badge_width = text.len() as u16;
        let x = rect.right().saturating_sub(1 + badge_width);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                text,
                Style::new().fg(theme.semantic.warning),
            ))),
            Rect::new(x, rect.y, badge_width, 1),
        );
    }
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            " ↑↓ 选择 · Enter 编辑/切换 · s 保存 · r 刷新 · Esc 关闭 ",
            Style::new().fg(theme.text.dim),
        ))),
        footer_area,
    );

    if let Some(buffer) = &state.editing
        // Secret 编辑态整个值都是掩码，硬件光标定位反而泄漏输入长度（审计 F5）。
        && ROWS.get(focus).map(|row| row.kind) != Some(FieldKind::Secret)
    {
        let line = row_lines.get(focus).copied().unwrap_or(0);
        if line >= scroll && line < scroll.saturating_add(height) {
            let value_x = content_area.x.saturating_add(22);
            let value_width = usize::from(content_area.width).saturating_sub(22).max(1);
            let (_, offset) = edit_window(&buffer.buf, buffer.cursor, value_width);
            let x = value_x.saturating_add(offset as u16);
            let y = content_area.y.saturating_add((line - scroll) as u16);
            if x < content_area.x.saturating_add(content_area.width) {
                f.set_cursor_position((x, y));
            }
        }
    }
}

/// Workspace 的命中不再有独立入口：`draw` 在真实 render 位置把每个目标登记进
/// `HitMapBuilder`（P0-B-4 删掉了旧的 `workspace_hit_test` / `settings_hit_test`），
/// 事件只查已发布的 `FrameHitMap`。
pub(super) fn settings_lines(
    state: &SettingsState,
    loaded: Option<&ConfigDto>,
    width: usize,
    theme: &Theme,
) -> (Vec<Line<'static>>, Vec<usize>) {
    let mut lines = Vec::new();
    let mut row_lines = vec![0; ROWS.len()];
    let mut section = "";
    let value_width = width.saturating_sub(24).max(8);
    for (index, row) in ROWS.iter().enumerate() {
        if row.section != section {
            section = row.section;
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(Line::from(Span::styled(
                format!(" ── {section}"),
                Style::new()
                    .fg(theme.accent.assistant)
                    .add_modifier(Modifier::BOLD),
            )));
        }
        row_lines[index] = lines.len();
        let focused = index == state.focus;
        let marker = if focused { "▶" } else { " " };
        let label = pad_width(row.label, 18);
        let (value, value_style) = if focused {
            if let Some(buffer) = &state.editing {
                if row.kind == FieldKind::Secret {
                    // 审计 F5：密钥编辑态不得明文回显（肩窥/录屏即泄露）。
                    // 已保存值的掩码在 `app::settings`，这里补上输入过程；
                    // 超宽截断即可，长度本身就是低敏信息。
                    (
                        "*".repeat(buffer.buf.len().min(value_width)),
                        Style::new()
                            .fg(theme.text.primary)
                            .add_modifier(Modifier::REVERSED),
                    )
                } else {
                    let (window, _) = edit_window(&buffer.buf, buffer.cursor, value_width);
                    (
                        window,
                        Style::new()
                            .fg(theme.text.primary)
                            .add_modifier(Modifier::REVERSED),
                    )
                }
            } else {
                settings_value(state, loaded, row.id, value_width, theme)
            }
        } else {
            settings_value(state, loaded, row.id, value_width, theme)
        };
        let disabled = state.is_field_disabled(row.id, loaded);
        let label_style = if disabled {
            Style::new().fg(theme.text.dim)
        } else if focused {
            Style::new()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme.text.secondary)
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{marker} "),
                Style::new().fg(if focused {
                    theme.accent.user
                } else {
                    theme.text.dim
                }),
            ),
            Span::styled(label, label_style),
            Span::styled("  ", Style::new()),
            Span::styled(value, value_style),
        ]));
    }
    (lines, row_lines)
}

pub(super) fn settings_value(
    state: &SettingsState,
    loaded: Option<&ConfigDto>,
    id: crate::app::settings::FieldId,
    width: usize,
    theme: &Theme,
) -> (String, Style) {
    if state.is_field_disabled(id, loaded) {
        let raw = state.display(loaded, id);
        let text = format!("{raw} (由账号接管)");
        return (fit_width(&text, width), Style::new().fg(theme.text.dim));
    }
    let dirty = state.dirty(id);
    let value = fit_width(
        &state.display(loaded, id),
        width.saturating_sub(if dirty { 2 } else { 0 }),
    );
    let style = if dirty {
        Style::new().fg(theme.semantic.warning)
    } else {
        match ROWS.iter().find(|row| row.id == id).map(|row| row.kind) {
            Some(FieldKind::Secret | FieldKind::Port) => Style::new().fg(theme.text.dim),
            _ => Style::new().fg(theme.text.primary),
        }
    };
    (if dirty { format!("{value} *") } else { value }, style)
}
