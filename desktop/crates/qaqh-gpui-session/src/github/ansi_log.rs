//! GitHub Actions 日志 ANSI SGR 彩色解析器：复用壳内终端同源 `TerminalPalette.ansi16` 色表，
//! 输出纯文本（供复制）+ GPUI 原生 `StyledText` 高亮区间（支持亮暗主题自动适配与时间戳淡化）。

use std::ops::Range;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, SelectableText, TextSelection};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    ClipboardItem, Context, Div, FontStyle, FontWeight, HighlightStyle, Hsla, ScrollHandle,
    SharedString, UnderlineStyle, Window, div, px, rgba,
};
use qaqh_gpui_kit::kit::RADIUS_CONTROL;
use qaqh_gpui_kit::settings::TerminalScheme;
use qaqh_gpui_kit::theme::{Palette, terminal_palette};

use crate::selection_quote::{QuoteSource, floating_selection_bar, populate_selection_menu};
use crate::store::SessionStore;

use super::card::spin_icon;

const LOG_SELECTION_SCOPE: &str = "gh-log-selection";

pub(super) struct ParsedAnsiLog {
    pub plain: String,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct AnsiState {
    fg: Option<Hsla>,
    bg: Option<Hsla>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
}

impl AnsiState {
    fn is_default(&self) -> bool {
        self.fg.is_none()
            && self.bg.is_none()
            && !self.bold
            && !self.dim
            && !self.italic
            && !self.underline
    }

    fn to_highlight(self, default_fg: Hsla) -> HighlightStyle {
        let color = if self.dim {
            let mut base = self.fg.unwrap_or(default_fg);
            base.a *= 0.65;
            Some(base)
        } else {
            self.fg
        };
        HighlightStyle {
            color,
            background_color: self.bg,
            font_weight: self.bold.then_some(FontWeight::SEMIBOLD),
            font_style: self.italic.then_some(FontStyle::Italic),
            underline: self.underline.then_some(UnderlineStyle {
                thickness: px(1.),
                color,
                wavy: false,
            }),
            ..Default::default()
        }
    }
}

pub(super) fn parse_ansi_log(raw: &str, t: &Palette) -> ParsedAnsiLog {
    let term = terminal_palette(TerminalScheme::Auto, t);
    let ansi16: [Hsla; 16] = std::array::from_fn(|i| Hsla::from(rgba(term.ansi16[i])));

    let mut plain = String::with_capacity(raw.len());
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut state = AnsiState::default();

    for (line_idx, raw_line) in raw.lines().enumerate() {
        if line_idx > 0 {
            plain.push('\n');
        }
        let line_content = if let Some((ts, rest)) = split_gh_timestamp(raw_line) {
            let start = plain.len();
            plain.push_str(ts);
            let end = plain.len();
            highlights.push((
                start..end,
                HighlightStyle {
                    color: Some(t.faint),
                    ..Default::default()
                },
            ));
            plain.push(' ');
            rest
        } else {
            raw_line
        };

        parse_line_ansi(
            line_content,
            &ansi16,
            t.text,
            &mut state,
            &mut plain,
            &mut highlights,
        );
    }

    ParsedAnsiLog { plain, highlights }
}

/// 渲染 GitHub Actions 日志块（ANSI SGR 彩色 `SelectableText`、选中浮出「引用 / 问 AI / 复制」、右键菜单与可选 `ScrollHandle` 智能贴底）。
#[allow(clippy::too_many_arguments)]
pub(super) fn append_log_block(
    pane: Div,
    id: &'static str,
    title: &str,
    quote_context: String,
    log: String,
    spinning: bool,
    wrap: bool,
    scroll_handle: Option<&ScrollHandle>,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Div {
    let parsed = parse_ansi_log(&log, t);
    let copy_all = parsed.plain.clone();
    let plain_for_match = parsed.plain.clone();

    let raw_selected = TextSelection::selected_text(window, cx);
    let active_selection = {
        let trimmed = raw_selected.trim();
        (!trimmed.is_empty() && plain_for_match.contains(trimmed)).then(|| trimmed.to_owned())
    };

    let selectable = if parsed.plain.is_empty() {
        div()
            .text_xs()
            .text_color(t.dim)
            .child("暂无日志输出")
            .into_any_element()
    } else {
        let mut sel = SelectableText::new(
            SharedString::from(format!("{id}-sel")),
            parsed.plain,
        )
        .selection_color(t.selection_wash);
        if !parsed.highlights.is_empty() {
            sel = sel.highlights(parsed.highlights);
        }
        sel.into_any_element()
    };

    let copy_for_btn = copy_all.clone();
    let copy_btn = div()
        .id(SharedString::from(format!("{id}-copy")))
        .size(px(22.))
        .flex_shrink_0()
        .rounded(px(RADIUS_CONTROL))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .tooltip(|window, cx| Tooltip::new("复制全部日志").build(window, cx))
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_for_btn.clone()));
        })
        .child(
            Icon::new(IconName::Copy)
                .with_size(Size::XSmall)
                .text_color(t.dim),
        );

    let header = div()
        .h(px(24.))
        .px_2()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap_1p5()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .when(spinning, |row| {
                    row.child(spin_icon(
                        SharedString::from(format!("{id}-spin")),
                        t.ok,
                        true,
                    ))
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(title.to_owned())),
                ),
        )
        .child(copy_btn);

    let weak = cx.weak_entity();
    let floating_bar = active_selection.map(|snippet| {
        floating_selection_bar(
            id,
            QuoteSource::GitHubLog,
            quote_context.clone(),
            snippet,
            Some(weak.clone()),
            t,
        )
    });

    let scroll_region = if let Some(handle) = scroll_handle {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .vertical_scrollbar(handle)
            .child(
                div()
                    .id(id)
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(handle)
                    .px_2()
                    .pb_2()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .text_color(t.text)
                    .when(!wrap, |block| block.whitespace_nowrap())
                    .child(selectable)
                    .contain_text_selection(LOG_SELECTION_SCOPE),
            )
            .into_any_element()
    } else {
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .px_2()
            .pb_2()
            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
            .text_xs()
            .text_color(t.text)
            .when(!wrap, |block| block.whitespace_nowrap())
            .child(selectable)
            .overflow_y_scrollbar()
            .id(SharedString::from(format!("{id}-scroll")))
            .contain_text_selection(LOG_SELECTION_SCOPE)
            .into_any_element()
    };

    let ctx_menu_label = quote_context;
    let body = div()
        .relative()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(scroll_region)
        .children(floating_bar)
        .context_menu(move |menu, window, cx| {
            let selected = TextSelection::selected_text(window, cx);
            populate_selection_menu(
                menu,
                QuoteSource::GitHubLog,
                ctx_menu_label.clone(),
                selected,
                Some(("复制全部日志", copy_all.clone())),
                Some(weak.clone()),
            )
        });

    pane.child(header).child(body)
}

fn parse_line_ansi(
    line: &str,
    ansi16: &[Hsla; 16],
    default_fg: Hsla,
    state: &mut AnsiState,
    plain: &mut String,
    highlights: &mut Vec<(Range<usize>, HighlightStyle)>,
) {
    let mut chars = line.chars().peekable();
    let mut run_start = plain.len();

    let flush = |run_start: &mut usize,
                 plain: &String,
                 state: &AnsiState,
                 highlights: &mut Vec<(Range<usize>, HighlightStyle)>| {
        let end = plain.len();
        if end > *run_start && !state.is_default() {
            highlights.push((*run_start..end, state.to_highlight(default_fg)));
        }
        *run_start = end;
    };

    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    let _ = chars.next();
                    let mut params = String::new();
                    let mut final_byte = None;
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            final_byte = Some(c);
                            break;
                        }
                        params.push(c);
                    }
                    if final_byte == Some('m') {
                        flush(&mut run_start, plain, state, highlights);
                        apply_sgr(&params, ansi16, state);
                    }
                }
                Some(']') => {
                    let _ = chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if ch == '\r' {
            continue;
        }
        plain.push(ch);
    }

    flush(&mut run_start, plain, state, highlights);
}

fn apply_sgr(params: &str, ansi16: &[Hsla; 16], state: &mut AnsiState) {
    if params.is_empty() {
        *state = AnsiState::default();
        return;
    }
    let codes: Vec<u16> = params
        .split(';')
        .map(|part| part.parse::<u16>().unwrap_or(0))
        .collect();
    let mut i = 0usize;
    while i < codes.len() {
        match codes[i] {
            0 => *state = AnsiState::default(),
            1 => state.bold = true,
            2 => state.dim = true,
            3 => state.italic = true,
            4 => state.underline = true,
            22 => {
                state.bold = false;
                state.dim = false;
            }
            23 => state.italic = false,
            24 => state.underline = false,
            30..=37 => state.fg = Some(ansi16[(codes[i] - 30) as usize]),
            39 => state.fg = None,
            40..=47 => state.bg = Some(ansi16[(codes[i] - 40) as usize]),
            49 => state.bg = None,
            90..=97 => state.fg = Some(ansi16[(codes[i] - 90 + 8) as usize]),
            100..=107 => state.bg = Some(ansi16[(codes[i] - 100 + 8) as usize]),
            38 | 48 => {
                let is_fg = codes[i] == 38;
                if let Some(&mode) = codes.get(i + 1) {
                    if mode == 5
                        && let Some(&idx) = codes.get(i + 2)
                    {
                        let color = xterm256_color(idx.min(255) as u8, ansi16);
                        if is_fg {
                            state.fg = Some(color);
                        } else {
                            state.bg = Some(color);
                        }
                        i += 2;
                    } else if mode == 2
                        && let (Some(&r), Some(&g), Some(&b)) =
                            (codes.get(i + 2), codes.get(i + 3), codes.get(i + 4))
                    {
                        let color = rgb_to_hsla(
                            r.min(255) as u8,
                            g.min(255) as u8,
                            b.min(255) as u8,
                        );
                        if is_fg {
                            state.fg = Some(color);
                        } else {
                            state.bg = Some(color);
                        }
                        i += 4;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
}

fn xterm256_color(idx: u8, ansi16: &[Hsla; 16]) -> Hsla {
    if idx < 16 {
        return ansi16[idx as usize];
    }
    if idx < 232 {
        const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
        let n = (idx - 16) as usize;
        return rgb_to_hsla(CUBE[n / 36], CUBE[(n / 6) % 6], CUBE[n % 6]);
    }
    let level = 8u8.saturating_add((idx - 232).saturating_mul(10));
    rgb_to_hsla(level, level, level)
}

fn rgb_to_hsla(r: u8, g: u8, b: u8) -> Hsla {
    let packed = (u32::from(r) << 24) | (u32::from(g) << 16) | (u32::from(b) << 8) | 0xFF;
    Hsla::from(rgba(packed))
}

fn split_gh_timestamp(line: &str) -> Option<(&str, &str)> {
    let (head, rest) = line.split_once(' ')?;
    let bytes = head.as_bytes();
    if bytes.len() < 20 || bytes.len() > 35 {
        return None;
    }
    if bytes.get(4) == Some(&b'-')
        && bytes.get(7) == Some(&b'-')
        && bytes.get(10) == Some(&b'T')
        && bytes.last() == Some(&b'Z')
    {
        Some((head, rest))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_gpui_kit::theme::{Appearance, ThemePreset};

    #[test]
    fn parses_cargo_ansi_sgr_and_dims_timestamp_without_raw_escape_codes() {
        let palette = Palette::for_appearance(Appearance::Light, ThemePreset::WarmPaper);
        let raw = "2026-12-29T05:34:22.6440909Z \x1b[1m\x1b[92m Downloaded\x1b[0m itertools v0.14.0\n\x1b[38;5;208m警告\x1b[0m \x1b[38;2;255;0;0mERR\x1b[0m";
        let parsed = parse_ansi_log(raw, &palette);

        assert!(!parsed.plain.contains('\x1b'));
        assert!(!parsed.plain.contains("[92m"));
        assert!(
            parsed
                .plain
                .starts_with("2026-12-29T05:34:22.6440909Z  Downloaded itertools v0.14.0")
        );
        assert!(parsed.plain.contains("警告 ERR"));

        // Timestamp + bold bright green " Downloaded" + 256-color "警告" + truecolor "ERR".
        assert_eq!(parsed.highlights.len(), 4);
        assert_eq!(parsed.highlights[0].1.color, Some(palette.faint));
        assert_eq!(parsed.highlights[1].1.font_weight, Some(FontWeight::SEMIBOLD));
        assert!(parsed.highlights[1].1.color.is_some());
        for (range, _) in &parsed.highlights {
            assert!(parsed.plain.is_char_boundary(range.start));
            assert!(parsed.plain.is_char_boundary(range.end));
            assert!(range.start < range.end);
        }
    }
}
