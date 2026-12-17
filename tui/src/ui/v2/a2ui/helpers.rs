use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use qaqh_protocol::a2ui::{
    A2uiButtonVariant, A2uiComponentKind, A2uiTextVariant, A2uiTone, SurfaceDocument,
};

use crate::theme::Theme;
use crate::ui::v2::button::ButtonVisual;

use super::focus::A2uiFocusItem;

pub(super) fn try_render_inline_row(
    doc: &SurfaceDocument,
    children: &[String],
    focus: Option<&A2uiFocusItem>,
    theme: &Theme,
) -> Option<Vec<Span<'static>>> {
    let mut spans = Vec::new();
    for (idx, cid) in children.iter().enumerate() {
        let comp = doc.component(cid)?;
        let focused = focus.is_some_and(|f| f.component_id == comp.id && f.option_index.is_none());
        if idx > 0 {
            spans.push(Span::raw("  "));
        }
        match &comp.kind {
            A2uiComponentKind::Text { text, variant } => {
                let style = match variant {
                    A2uiTextVariant::Heading => {
                        Style::new().fg(theme.markdown.h2).add_modifier(Modifier::BOLD)
                    }
                    A2uiTextVariant::Caption => Style::new().fg(theme.text.dim),
                    A2uiTextVariant::Code => Style::new()
                        .fg(theme.markdown.code)
                        .bg(theme.markdown.code_bg),
                    A2uiTextVariant::Plain => Style::new().fg(theme.text.primary),
                };
                spans.push(Span::styled(doc.resolve_string(text), style));
            }
            A2uiComponentKind::Badge { text, tone } => {
                spans.push(badge_span(&doc.resolve_string(text), *tone, theme));
            }
            A2uiComponentKind::Button {
                label,
                variant,
                disabled,
                ..
            } => {
                spans.push(button_span(
                    &doc.resolve_string(label),
                    *variant,
                    doc.resolve_bool(disabled),
                    focused,
                    theme,
                ));
            }
            _ => return None,
        }
    }
    Some(spans)
}

pub(super) fn badge_span(label: &str, tone: A2uiTone, theme: &Theme) -> Span<'static> {
    let fg = match tone {
        A2uiTone::Neutral => theme.text.dim,
        A2uiTone::Accent => theme.accent.tool,
        A2uiTone::Ok => theme.accent.success,
        A2uiTone::Warn => theme.semantic.warning,
        A2uiTone::Bad => theme.accent.error,
    };
    Span::styled(
        format!("[{label}]"),
        Style::new().fg(fg).add_modifier(Modifier::BOLD),
    )
}

pub(super) fn button_span(
    label: &str,
    variant: A2uiButtonVariant,
    disabled: bool,
    focused: bool,
    theme: &Theme,
) -> Span<'static> {
    let vis = ButtonVisual::derive(!disabled, focused, false, false);
    let mut style = vis.surface_style(theme, theme.chrome.selection);
    let fg = if disabled {
        theme.text.muted
    } else {
        match variant {
            A2uiButtonVariant::Primary => theme.accent.tool,
            A2uiButtonVariant::Secondary => theme.text.primary,
            A2uiButtonVariant::Ghost => theme.text.dim,
            A2uiButtonVariant::Danger => theme.accent.error,
        }
    };
    style = style.fg(fg).add_modifier(Modifier::BOLD);
    let prefix = if focused { "▶ " } else { "" };
    Span::styled(format!("{prefix}[ {label} ]"), style)
}

pub(super) fn prefixed_line(indent: usize, mut spans: Vec<Span<'static>>) -> Line<'static> {
    let mut out = Vec::with_capacity(spans.len() + 1);
    out.push(Span::raw(" ".repeat(indent)));
    out.append(&mut spans);
    Line::from(out)
}

pub(super) fn compute_column_widths(
    columns: &[qaqh_protocol::a2ui::A2uiTableColumn],
    rows: &[std::collections::BTreeMap<String, qaqh_protocol::a2ui::A2uiValue>],
    max_width: usize,
) -> Vec<usize> {
    let mut widths: Vec<usize> = columns
        .iter()
        .map(|col| {
            let mut w = col.header.width().max(4);
            for row in rows {
                if let Some(val) = row.get(&col.key) {
                    w = w.max(val.to_display_string().width());
                }
            }
            w.min(28)
        })
        .collect();
    let total: usize = widths.iter().sum::<usize>() + widths.len().saturating_sub(1) * 3;
    if total > max_width && !widths.is_empty() {
        let per = (max_width.saturating_sub(widths.len() * 3) / widths.len()).max(4);
        for w in &mut widths {
            *w = (*w).min(per);
        }
    }
    widths
}

pub(super) fn pad_cell(text: &str, width: usize) -> String {
    let current = text.width();
    if current == width {
        return text.to_owned();
    }
    if current < width {
        return format!("{text}{}", " ".repeat(width - current));
    }
    let mut out = String::new();
    let mut acc = 0usize;
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if acc + cw + 1 > width {
            out.push('…');
            break;
        }
        out.push(ch);
        acc += cw;
    }
    let pad = width.saturating_sub(out.width());
    if pad > 0 {
        out.push_str(&" ".repeat(pad));
    }
    out
}
