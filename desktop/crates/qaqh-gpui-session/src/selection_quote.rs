//! 全工作台统一的选区引用与「问 AI」能力：
//! 覆盖 GitHub CI 日志、代码/Diff 预览、对话正文、后台执行终端与底部交互式 Shell。

use gpui_kit::assets::IconName;
use gpui_kit::base::TextSelection;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Entity, FontWeight, Hsla, MouseButton, SharedString,
    WeakEntity, Window, div, px,
};
use qaqh_gpui_kit::kit::{shadow_card, soft};
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;
use crate::terminal_view::TerminalView;

const MAX_QUOTE_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuoteSource {
    GitHubLog,
    Code,
    Shell,
    Message,
}

impl QuoteSource {
    fn label_prefix(self) -> &'static str {
        match self {
            Self::GitHubLog => "GitHub CI 日志",
            Self::Code => "代码片段",
            Self::Shell => "终端输出",
            Self::Message => "对话内容",
        }
    }

    fn ask_prompt_verb(self) -> &'static str {
        match self {
            Self::GitHubLog => "分析原因、定位问题并给出修复建议",
            Self::Code => "解释这段代码的作用、原因或潜在问题",
            Self::Shell => "分析这段终端输出并给出排查或下一步建议",
            Self::Message => "针对这段内容进一步说明或解释原因",
        }
    }

    fn fence_lang(self, context_label: &str) -> &'static str {
        match self {
            Self::GitHubLog => "log",
            Self::Shell => "text",
            Self::Message => "",
            Self::Code => infer_code_fence(context_label),
        }
    }
}

fn infer_code_fence(context: &str) -> &'static str {
    let clean = context
        .split(['·', ':'])
        .next_back()
        .unwrap_or(context)
        .trim();
    let ext = clean
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "rust",
        "ts" | "tsx" => "ts",
        "js" | "jsx" => "js",
        "py" => "python",
        "toml" => "toml",
        "json" => "json",
        "yml" | "yaml" => "yaml",
        "sh" | "bash" => "bash",
        "ps1" => "powershell",
        "md" => "markdown",
        "diff" | "patch" => "diff",
        _ => "",
    }
}

/// 组装引用或直接发问的文本块（UTF-8 安全截断，避免超大选区拖慢输入框）。
pub fn format_quote(
    source: QuoteSource,
    context_label: &str,
    raw_snippet: &str,
    ask_now: bool,
) -> Option<String> {
    let trimmed = raw_snippet.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clipped = if trimmed.len() > MAX_QUOTE_BYTES {
        let mut end = MAX_QUOTE_BYTES;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n…（已截断）", trimmed.get(..end).unwrap_or_default())
    } else {
        trimmed.to_owned()
    };

    let ctx = context_label.trim();
    let heading = if ctx.is_empty() {
        source.label_prefix().to_owned()
    } else {
        format!("{}（{ctx}）", source.label_prefix())
    };

    if source == QuoteSource::Message {
        let quoted_lines = clipped
            .lines()
            .map(|line| format!("> {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        return if ask_now {
            Some(format!(
                "请{}：\n{quoted_lines}",
                source.ask_prompt_verb()
            ))
        } else {
            Some(format!("{quoted_lines}\n\n"))
        };
    }

    let lang = source.fence_lang(ctx);
    if ask_now {
        Some(format!(
            "请结合这段{heading}{}：\n```{lang}\n{clipped}\n```",
            source.ask_prompt_verb()
        ))
    } else {
        Some(format!("> {heading}：\n```{lang}\n{clipped}\n```\n"))
    }
}

impl SessionStore {
    /// 将任意工作台选中的文本引用到对话输入框（`ask_now = true` 时直接发给模型）。
    pub fn quote_selection_to_composer(
        &mut self,
        source: QuoteSource,
        context_label: &str,
        snippet: &str,
        ask_now: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = format_quote(source, context_label, snippet, ask_now) else {
            return;
        };
        let existing = self.composer.read(cx).value().to_string();
        let next = if existing.trim().is_empty() {
            block
        } else {
            format!("{}\n\n{block}", existing.trim_end())
        };
        self.composer.update(cx, |composer, cx| {
            composer.set_value(&next, window, cx);
            composer.focus(window, cx);
        });
        if ask_now {
            let _ = self.composer_send(window, cx);
        }
        cx.notify();
    }
}

/// 选中文本后浮在视口右上角的快捷胶囊条（引用 / 问 AI / 复制）。
pub fn floating_selection_bar(
    id_prefix: impl Into<SharedString>,
    source: QuoteSource,
    context_label: String,
    snippet: String,
    entity: Option<WeakEntity<SessionStore>>,
    t: &Palette,
) -> AnyElement {
    let prefix = id_prefix.into();
    let snippet_copy = snippet.clone();
    let mut bar = div()
        .id(SharedString::from(format!("{prefix}-sel-bar")))
        .absolute()
        .top(px(6.))
        .right(px(14.))
        .flex()
        .items_center()
        .gap_0p5()
        .px_1()
        .py_0p5()
        .rounded_full()
        .bg(t.chrome)
        .border_1()
        .border_color(t.border_subtle)
        .shadow_md()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    if let Some(weak) = entity {
        let snippet_quote = snippet.clone();
        let snippet_ask = snippet;
        let ctx_quote = context_label.clone();
        let ctx_ask = context_label;
        let weak_quote = weak.clone();
        let weak_ask = weak;

        bar = bar
            .child(pill_action(
                SharedString::from(format!("{prefix}-sel-quote")),
                IconName::MessageSquare,
                "引用",
                "引用选中内容到输入框",
                t.text,
                move |_, window, cx| {
                    let _ = weak_quote.update(cx, |store, cx| {
                        store.quote_selection_to_composer(
                            source,
                            &ctx_quote,
                            &snippet_quote,
                            false,
                            window,
                            cx,
                        );
                    });
                },
            ))
            .child(div().w(px(1.)).h(px(12.)).bg(t.border_subtle))
            .child(pill_action(
                SharedString::from(format!("{prefix}-sel-ask")),
                IconName::Sparkles,
                "问 AI",
                "发送选中内容让 AI 解释原因或排查",
                t.accent,
                move |_, window, cx| {
                    let _ = weak_ask.update(cx, |store, cx| {
                        store.quote_selection_to_composer(
                            source,
                            &ctx_ask,
                            &snippet_ask,
                            true,
                            window,
                            cx,
                        );
                    });
                },
            ))
            .child(div().w(px(1.)).h(px(12.)).bg(t.border_subtle));
    }

    bar.child(
        div()
            .id(SharedString::from(format!("{prefix}-sel-copy")))
            .size(px(22.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(t.hover))
            .tooltip(|window, cx| Tooltip::new("复制选中内容").build(window, cx))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(snippet_copy.clone()));
            })
            .child(
                Icon::new(IconName::Copy)
                    .with_size(Size::XSmall)
                    .text_color(t.dim),
            ),
    )
    .into_any_element()
}

/// 为任意右键菜单注入统一的「引用选中 / 问 AI 为什么 / 复制选中 / 复制全部」条目。
pub fn populate_selection_menu(
    mut menu: PopupMenu,
    source: QuoteSource,
    context_label: String,
    selected: String,
    full_copy: Option<(&'static str, String)>,
    entity: Option<WeakEntity<SessionStore>>,
) -> PopupMenu {
    let selected_trimmed = selected.trim().to_string();
    let has_selection = !selected_trimmed.is_empty();

    if let Some(weak) = entity {
        let sel_quote = selected_trimmed.clone();
        let sel_ask = selected_trimmed.clone();
        let ctx_quote = context_label.clone();
        let ctx_ask = context_label;
        let weak_quote = weak.clone();
        let weak_ask = weak;

        menu = menu
            .item(
                PopupMenuItem::new("引用选中内容")
                    .icon(IconName::MessageSquare)
                    .disabled(!has_selection)
                    .on_click(move |_, window, cx| {
                        let _ = weak_quote.update(cx, |store, cx| {
                            store.quote_selection_to_composer(
                                source,
                                &ctx_quote,
                                &sel_quote,
                                false,
                                window,
                                cx,
                            );
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("问 AI 为什么")
                    .icon(IconName::Sparkles)
                    .disabled(!has_selection)
                    .on_click(move |_, window, cx| {
                        let _ = weak_ask.update(cx, |store, cx| {
                            store.quote_selection_to_composer(
                                source,
                                &ctx_ask,
                                &sel_ask,
                                true,
                                window,
                                cx,
                            );
                        });
                    }),
            )
            .separator();
    }

    let sel_copy = selected_trimmed;
    menu = menu.item(
        PopupMenuItem::new("复制选中内容")
            .icon(IconName::Copy)
            .disabled(!has_selection)
            .on_click(move |_, _, cx| {
                if !sel_copy.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(sel_copy.clone()));
                }
            }),
    );

    if let Some((copy_label, copy_all)) = full_copy {
        menu = menu.item(
            PopupMenuItem::new(copy_label)
                .icon(IconName::Copy)
                .disabled(copy_all.is_empty())
                .on_click(move |_, _, cx| {
                    if !copy_all.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_all.clone()));
                    }
                }),
        );
    }

    menu
}

/// 给任意包含 `SelectableText` 的视口挂上统一的「选中浮出引用/问 AI 胶囊 + 右键菜单」。
#[allow(clippy::too_many_arguments)]
pub fn wrap_selectable_viewport(
    id_prefix: impl Into<SharedString>,
    content: AnyElement,
    source: QuoteSource,
    context_label: String,
    full_copy_label: &'static str,
    full_copy_text: String,
    entity: WeakEntity<SessionStore>,
    t: &Palette,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let prefix = id_prefix.into();
    let active_sel = {
        let raw = TextSelection::selected_text(window, cx);
        let trimmed = raw.trim();
        (!trimmed.is_empty() && full_copy_text.contains(trimmed)).then(|| trimmed.to_owned())
    };
    let floating = active_sel.map(|snippet| {
        floating_selection_bar(
            prefix,
            source,
            context_label.clone(),
            snippet,
            Some(entity.clone()),
            t,
        )
    });
    div()
        .relative()
        .min_h_0()
        .flex_1()
        .flex()
        .flex_col()
        .child(content)
        .children(floating)
        .context_menu(move |menu, window, cx| {
            populate_selection_menu(
                menu,
                source,
                context_label.clone(),
                TextSelection::selected_text(window, cx),
                Some((full_copy_label, full_copy_text.clone())),
                Some(entity.clone()),
            )
        })
        .into_any_element()
}

/// 给 `TerminalView` 容器挂上统一选区浮窗（左键抬起即刷新显示）、右键菜单与可选回底按钮。
pub fn wrap_terminal_selection(
    id_prefix: impl Into<SharedString>,
    container: gpui_kit::Stateful<gpui_kit::Div>,
    view: Entity<TerminalView>,
    context_label: String,
    entity: Option<WeakEntity<SessionStore>>,
    t: &Palette,
    cx: &gpui_kit::App,
) -> AnyElement {
    let prefix = id_prefix.into();
    let scrolled_up = view.read(cx).display_offset() > 0;
    let selected_now = view
        .read(cx)
        .selection_text()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let floating = selected_now.map(|snippet| {
        floating_selection_bar(
            prefix.clone(),
            QuoteSource::Shell,
            context_label.clone(),
            snippet,
            entity.clone(),
            t,
        )
    });

    let view_for_scroll = view.clone();
    let card_shadow = shadow_card(t);
    let hover_bg = t.hover;
    let scroll_btn = scrolled_up.then(|| {
        div()
            .id(SharedString::from(format!("{prefix}-scroll-bottom")))
            .absolute()
            .right_3()
            .bottom_3()
            .size(px(28.))
            .rounded_full()
            .bg(t.card)
            .border_1()
            .border_color(t.border)
            .shadow(card_shadow)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(t.dim)
            .hover(move |style| style.bg(hover_bg).text_color(t.text))
            .tooltip(|window, cx| Tooltip::new("回到底部跟随实时输出").build(window, cx))
            .on_click(move |_, window, cx| {
                view_for_scroll.update(cx, |v, cx| v.scroll_to_bottom(cx));
                window.refresh();
            })
            .child(Icon::new(IconName::ArrowDownToLine).with_size(Size::XSmall))
    });

    let view_for_menu = view;
    let entity_for_menu = entity;
    let ctx_for_menu = context_label;

    container
        .on_mouse_up(MouseButton::Left, |_, window, _| {
            window.refresh();
        })
        .children(floating)
        .children(scroll_btn)
        .context_menu(move |menu, _, cx| {
            let selected = view_for_menu
                .read(cx)
                .selection_text()
                .unwrap_or_default();
            populate_selection_menu(
                menu,
                QuoteSource::Shell,
                ctx_for_menu.clone(),
                selected,
                None,
                entity_for_menu.clone(),
            )
        })
        .into_any_element()
}

fn pill_action(
    id: SharedString,
    icon: IconName,
    label: &'static str,
    tip: &'static str,
    color: Hsla,
    listener: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(22.))
        .px_2()
        .rounded_full()
        .flex()
        .items_center()
        .gap_1()
        .cursor_pointer()
        .hover(|s| s.bg(soft(color, 0.12)))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(listener)
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(label),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_quotes_and_ask_prompts_for_all_sources() {
        assert!(format_quote(QuoteSource::Code, "src/lib.rs", "  \n ", false).is_none());

        let code = format_quote(QuoteSource::Code, "src/lib.rs", "let x = 1;", false).expect("code");
        assert!(code.contains("代码片段（src/lib.rs）"));
        assert!(code.contains("```rust\nlet x = 1;\n```"));

        let shell = format_quote(QuoteSource::Shell, "pwsh", "exit code 101", true).expect("shell");
        assert!(shell.contains("终端输出（pwsh）"));
        assert!(shell.contains("```text\nexit code 101\n```"));

        let msg = format_quote(QuoteSource::Message, "", "line1\nline2", true).expect("msg");
        assert!(msg.contains("> line1\n> line2"));

        let huge = "错".repeat(MAX_QUOTE_BYTES);
        let clipped = format_quote(QuoteSource::GitHubLog, "CI", &huge, false).expect("clipped");
        assert!(clipped.contains("已截断"));
    }
}
