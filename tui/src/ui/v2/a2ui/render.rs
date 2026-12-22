use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use qaqh_protocol::a2ui::{
    A2uiComponent, A2uiComponentKind, A2uiDirection, A2uiTextVariant, MAX_TREE_DEPTH,
    SurfaceDocument,
};

use crate::theme::Theme;

use super::focus::{A2uiFocusItem, A2uiSurfaceUiState};
use super::helpers::{
    badge_span, button_span, compute_column_widths, pad_cell, prefixed_line, try_render_inline_row,
};

/// Render an A2UI `SurfaceDocument` into a `ratatui::Frame` area using `&Theme`.
pub fn render_surface(
    frame: &mut Frame<'_>,
    area: Rect,
    doc: &SurfaceDocument,
    ui: &A2uiSurfaceUiState,
    theme: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let lines = surface_to_lines(doc, ui, theme, usize::from(area.width));
    let para = Paragraph::new(lines)
        .style(Style::new().fg(theme.text.primary))
        .wrap(Wrap { trim: false });
    frame.render_widget(para, area);
}

/// Convert an A2UI `SurfaceDocument` into themed `ratatui::text::Line`s.
pub fn surface_to_lines<'a>(
    doc: &SurfaceDocument,
    ui: &A2uiSurfaceUiState,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'a>> {
    let width = width.max(20);
    let focus = ui.current_focus(doc);
    let mut lines = Vec::new();
    render_node(doc, &doc.root_id, 1, 0, width, ui, focus.as_ref(), theme, &mut lines);
    lines
}

#[allow(clippy::too_many_arguments)]
fn render_node(
    doc: &SurfaceDocument,
    component_id: &str,
    depth: usize,
    indent: usize,
    width: usize,
    ui: &A2uiSurfaceUiState,
    focus: Option<&A2uiFocusItem>,
    theme: &Theme,
    out: &mut Vec<Line<'static>>,
) {
    if depth > MAX_TREE_DEPTH {
        out.push(prefixed_line(
            indent,
            vec![Span::styled(
                "[depth limit exceeded]",
                Style::new().fg(theme.semantic.warning),
            )],
        ));
        return;
    }
    let Some(comp) = doc.component(component_id) else {
        if doc.revision == 0 {
            out.push(prefixed_line(
                indent,
                vec![Span::styled("…", Style::new().fg(theme.text.muted))],
            ));
            return;
        }
        out.push(prefixed_line(
            indent,
            vec![Span::styled(
                format!("[missing component: {component_id}]"),
                Style::new().fg(theme.accent.error),
            )],
        ));
        return;
    };
    render_component(doc, comp, depth, indent, width, ui, focus, theme, out);
}

#[allow(clippy::too_many_arguments)]
fn render_component(
    doc: &SurfaceDocument,
    comp: &A2uiComponent,
    depth: usize,
    indent: usize,
    width: usize,
    ui: &A2uiSurfaceUiState,
    focus: Option<&A2uiFocusItem>,
    theme: &Theme,
    out: &mut Vec<Line<'static>>,
) {
    let is_focused = focus.is_some_and(|f| f.component_id == comp.id && f.option_index.is_none());

    match &comp.kind {
        A2uiComponentKind::Column { children, gap, .. } => {
            let spacer = usize::from(gap.unwrap_or(0) >= 12);
            for (idx, child_id) in children.iter().enumerate() {
                if idx > 0 && spacer > 0 {
                    out.push(Line::default());
                }
                render_node(doc, child_id, depth + 1, indent, width, ui, focus, theme, out);
            }
        }
        A2uiComponentKind::Row { children, .. } => {
            if let Some(inline) = try_render_inline_row(doc, children, focus, theme) {
                out.push(prefixed_line(indent, inline));
            } else {
                for child_id in children {
                    render_node(doc, child_id, depth + 1, indent, width, ui, focus, theme, out);
                }
            }
        }
        A2uiComponentKind::Card {
            title,
            subtitle,
            child,
        } => {
            let inner_w = width.saturating_sub(indent + 4).max(16);
            let border = Style::new().fg(theme.chrome.border);
            let title_text = title
                .as_ref()
                .map(|t| doc.resolve_string(t))
                .unwrap_or_default();
            let top_rule = if title_text.is_empty() {
                format!("┌{}┐", "─".repeat(inner_w + 2))
            } else {
                let title_w = title_text.width();
                let dash_count = inner_w.saturating_sub(title_w + 1);
                format!("┌ {title_text} {}┐", "─".repeat(dash_count))
            };
            out.push(prefixed_line(indent, vec![Span::styled(top_rule, border)]));
            if let Some(sub) = subtitle {
                let sub_text = doc.resolve_string(sub);
                out.push(prefixed_line(
                    indent,
                    vec![
                        Span::styled("│ ", border),
                        Span::styled(sub_text, Style::new().fg(theme.text.dim)),
                    ],
                ));
            }
            let start = out.len();
            render_node(doc, child, depth + 1, indent + 2, width, ui, focus, theme, out);
            for line in out.iter_mut().skip(start) {
                if !line.spans.is_empty() {
                    // Replace the leading indent spaces with card left border
                    line.spans[0] = Span::styled(format!("{}│ ", " ".repeat(indent)), border);
                } else {
                    line.spans.push(Span::styled(format!("{}│", " ".repeat(indent)), border));
                }
            }
            out.push(prefixed_line(
                indent,
                vec![Span::styled(format!("└{}┘", "─".repeat(inner_w + 2)), border)],
            ));
        }
        A2uiComponentKind::List {
            children,
            direction,
            ..
        } => {
            if *direction == A2uiDirection::Horizontal
                && let Some(inline) = try_render_inline_row(doc, children, focus, theme)
            {
                out.push(prefixed_line(indent, inline));
                return;
            }
            for child_id in children {
                let start = out.len();
                render_node(
                    doc,
                    child_id,
                    depth + 1,
                    indent + 2,
                    width,
                    ui,
                    focus,
                    theme,
                    out,
                );
                if let Some(first) = out.get_mut(start) {
                    first.spans.insert(
                        1,
                        Span::styled("• ", Style::new().fg(theme.text.dim)),
                    );
                }
            }
        }
        A2uiComponentKind::Tabs { tabs, .. } => {
            if tabs.is_empty() {
                return;
            }
            let active_idx = ui.tab_index(doc, &comp.id).min(tabs.len() - 1);
            let mut spans = Vec::new();
            if is_focused {
                spans.push(Span::styled("▶ ", Style::new().fg(theme.accent.tool)));
            }
            for (idx, tab) in tabs.iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::styled(" │ ", Style::new().fg(theme.chrome.border)));
                }
                let label = doc.resolve_string(&tab.label);
                let style = if idx == active_idx {
                    Style::new()
                        .fg(theme.text.bright)
                        .bg(theme.chrome.selection)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(theme.text.dim)
                };
                spans.push(Span::styled(format!(" {label} "), style));
            }
            out.push(prefixed_line(indent, spans));
            render_node(
                doc,
                &tabs[active_idx].child,
                depth + 1,
                indent,
                width,
                ui,
                focus,
                theme,
                out,
            );
        }
        A2uiComponentKind::Divider { orientation } => {
            let line = match orientation {
                A2uiDirection::Horizontal => {
                    let rule_w = width.saturating_sub(indent + 2).clamp(8, 60);
                    "─".repeat(rule_w)
                }
                A2uiDirection::Vertical => "│".to_owned(),
            };
            out.push(prefixed_line(
                indent,
                vec![Span::styled(line, Style::new().fg(theme.markdown.rule))],
            ));
        }
        A2uiComponentKind::Text { text, variant } => {
            let resolved = doc.resolve_string(text);
            let style = match variant {
                A2uiTextVariant::Plain => Style::new().fg(theme.text.primary),
                A2uiTextVariant::Heading => {
                    Style::new().fg(theme.markdown.h2).add_modifier(Modifier::BOLD)
                }
                A2uiTextVariant::Caption => Style::new().fg(theme.text.dim),
                A2uiTextVariant::Code => Style::new()
                    .fg(theme.markdown.code)
                    .bg(theme.markdown.code_bg),
            };
            for part in resolved.lines() {
                out.push(prefixed_line(indent, vec![Span::styled(part.to_owned(), style)]));
            }
            if resolved.is_empty() {
                out.push(prefixed_line(indent, vec![Span::styled("", style)]));
            }
        }
        A2uiComponentKind::Badge { text, tone } => {
            let span = badge_span(&doc.resolve_string(text), *tone, theme);
            out.push(prefixed_line(indent, vec![span]));
        }
        A2uiComponentKind::Progress {
            value,
            max,
            label,
            indeterminate,
        } => {
            let max_val = max.map(|n| n.get()).unwrap_or(100.0).max(0.0001);
            let pct = ((doc.resolve_number(value) / max_val) * 100.0).clamp(0.0, 100.0);
            let bar_w = 16usize;
            let bar = if *indeterminate {
                "◐◐◐◐◐◐◐◐◐◐◐◐◐◐◐◐".to_owned()
            } else {
                let filled = ((pct / 100.0) * bar_w as f64).round() as usize;
                let filled = filled.min(bar_w);
                format!("{}{}", "█".repeat(filled), "░".repeat(bar_w - filled))
            };
            let mut spans = vec![
                Span::styled(format!("[{bar}]"), Style::new().fg(theme.accent.running)),
                Span::styled(
                    format!(" {pct:.0}%"),
                    Style::new().fg(theme.text.secondary),
                ),
            ];
            if let Some(bound_label) = label {
                spans.push(Span::styled(
                    format!(" {}", doc.resolve_string(bound_label)),
                    Style::new().fg(theme.text.dim),
                ));
            }
            out.push(prefixed_line(indent, spans));
        }
        A2uiComponentKind::Table {
            columns,
            rows_path,
            static_rows,
        } => {
            if columns.is_empty() {
                return;
            }
            let rows = doc.resolve_table_rows(rows_path.as_deref(), static_rows);
            let col_widths = compute_column_widths(columns, &rows, width.saturating_sub(indent + 2));
            let header_cells: Vec<String> = columns
                .iter()
                .zip(&col_widths)
                .map(|(col, &w)| pad_cell(&col.header, w))
                .collect();
            out.push(prefixed_line(
                indent,
                vec![Span::styled(
                    header_cells.join(" │ "),
                    Style::new()
                        .fg(theme.markdown.table_head)
                        .add_modifier(Modifier::BOLD),
                )],
            ));
            let sep_cells: Vec<String> = col_widths.iter().map(|&w| "─".repeat(w)).collect();
            out.push(prefixed_line(
                indent,
                vec![Span::styled(
                    sep_cells.join("─┼─"),
                    Style::new().fg(theme.chrome.border),
                )],
            ));
            for row in rows {
                let row_cells: Vec<String> = columns
                    .iter()
                    .zip(&col_widths)
                    .map(|(col, &w)| {
                        let txt = row
                            .get(&col.key)
                            .map(|v| v.to_display_string())
                            .unwrap_or_default();
                        pad_cell(&txt, w)
                    })
                    .collect();
                out.push(prefixed_line(
                    indent,
                    vec![Span::styled(
                        row_cells.join(" │ "),
                        Style::new().fg(theme.text.primary),
                    )],
                ));
            }
        }
        A2uiComponentKind::Button {
            label,
            variant,
            disabled,
            ..
        } => {
            let span = button_span(
                &doc.resolve_string(label),
                *variant,
                doc.resolve_bool(disabled),
                is_focused,
                theme,
            );
            out.push(prefixed_line(indent, vec![span]));
        }
        A2uiComponentKind::TextField {
            value,
            label,
            placeholder,
            disabled,
            ..
        } => {
            let val = doc.resolve_string(value);
            let is_disabled = doc.resolve_bool(disabled);
            let mut spans = Vec::new();
            if is_focused {
                spans.push(Span::styled("▶ ", Style::new().fg(theme.accent.tool)));
            }
            if let Some(bound_label) = label {
                spans.push(Span::styled(
                    format!("{}: ", doc.resolve_string(bound_label)),
                    Style::new().fg(theme.text.dim),
                ));
            }
            let border_color = if is_disabled {
                theme.text.muted
            } else if is_focused {
                theme.chrome.border_active
            } else {
                theme.chrome.border
            };
            let display_val = if val.is_empty() {
                placeholder.clone().unwrap_or_default()
            } else {
                val.clone()
            };
            let val_style = if val.is_empty() || is_disabled {
                Style::new().fg(theme.text.muted)
            } else {
                Style::new().fg(theme.text.primary)
            };
            spans.push(Span::styled("[", Style::new().fg(border_color)));
            spans.push(Span::styled(display_val, val_style));
            if is_focused && !is_disabled {
                spans.push(Span::styled(
                    theme.glyph.cursor,
                    Style::new().fg(theme.accent.tool),
                ));
            }
            spans.push(Span::styled("]", Style::new().fg(border_color)));
            out.push(prefixed_line(indent, spans));
        }
        A2uiComponentKind::CheckBox {
            checked,
            label,
            disabled,
            ..
        } => {
            let is_checked = doc.resolve_bool(checked);
            let is_disabled = doc.resolve_bool(disabled);
            let mark = if is_checked { "✓" } else { " " };
            let mut style = if is_disabled {
                Style::new().fg(theme.text.muted)
            } else if is_checked {
                Style::new().fg(theme.accent.success)
            } else {
                Style::new().fg(theme.text.primary)
            };
            if is_focused {
                style = style.bg(theme.chrome.selection).add_modifier(Modifier::BOLD);
            }
            let prefix = if is_focused { "▶ " } else { "" };
            out.push(prefixed_line(
                indent,
                vec![Span::styled(
                    format!("{prefix}[{mark}] {}", doc.resolve_string(label)),
                    style,
                )],
            ));
        }
        A2uiComponentKind::ChoicePicker {
            options,
            selected,
            multiple,
            label,
            disabled,
            ..
        } => {
            let active = doc.resolve_strings(selected);
            let is_disabled = doc.resolve_bool(disabled);
            if let Some(bound_label) = label {
                out.push(prefixed_line(
                    indent,
                    vec![Span::styled(
                        doc.resolve_string(bound_label),
                        Style::new().fg(theme.text.dim),
                    )],
                ));
            }
            for (idx, opt) in options.iter().enumerate() {
                let opt_focused = focus
                    .is_some_and(|f| f.component_id == comp.id && f.option_index == Some(idx));
                let is_selected = active.iter().any(|v| v == &opt.value);
                let marker = match (*multiple, is_selected) {
                    (true, true) => "[✓]",
                    (true, false) => "[ ]",
                    (false, true) => "(•)",
                    (false, false) => "( )",
                };
                let mut style = if is_disabled {
                    Style::new().fg(theme.text.muted)
                } else if is_selected {
                    Style::new().fg(theme.accent.tool)
                } else {
                    Style::new().fg(theme.text.primary)
                };
                if opt_focused {
                    style = style.bg(theme.chrome.selection).add_modifier(Modifier::BOLD);
                }
                let prefix = if opt_focused { "▶ " } else { "  " };
                out.push(prefixed_line(
                    indent,
                    vec![Span::styled(format!("{prefix}{marker} {}", opt.label), style)],
                ));
            }
        }
    }
}

/// Optional bordered panel wrapper for callers embedding an A2UI surface in a dedicated block.
pub fn render_surface_panel(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    doc: &SurfaceDocument,
    ui: &A2uiSurfaceUiState,
    theme: &Theme,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::new().fg(theme.chrome.border))
        .title(Span::styled(
            format!(" {title} "),
            Style::new().fg(theme.text.bright).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    render_surface(frame, inner, doc, ui, theme);
}
