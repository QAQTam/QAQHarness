//! 直接渲染 `TextareaState` 的输入表面：绕过 `gpui_component::Textarea`（`Input` 包装层），
//! 避免 `auto_grow` + `soft_wrap` 组合下 measure/prepaint 反复触发全文档无预算重排（ADR-0107）。
//! 编辑、IME、内部滚动与光标仍由 `TextareaState` 原生承担；此处只投影原 `Input` 的非侵入外观与交互配置。

use std::rc::Rc;

use gpui_kit::base::input::{DiagnosticColors, InputAccessibility, InputEditorStyle, Paste, Rope};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{default_context_menu, spelling_context_menu};
use gpui_kit::component::menu::ShowContextMenu;
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::{
    AnyElement, App, Context, Edges, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, Styled, Window, div, px, rems,
};

use super::Composer;

/// 超出该预算时关闭逐行 TextRun 与全文 aria-value，仅保留带 label 的多行输入框节点，
/// 防止 UIA/读屏器激活时全窗口 AccessKit 建树与同步 COM 事件随全文线性放大。
const A11Y_FULL_TEXT_MAX_BYTES: usize = 32 * 1024;
const A11Y_FULL_TEXT_MAX_LINES: usize = 128;

fn should_expose_full_a11y_text(text: &Rope) -> bool {
    text.len() <= A11Y_FULL_TEXT_MAX_BYTES
        && text.chars().filter(|&c| c == '\n').count() < A11Y_FULL_TEXT_MAX_LINES
}

pub(super) fn render_input_surface(composer: &Composer, cx: &mut Context<Composer>) -> AnyElement {
    let input = composer.input().clone();
    let input_for_menu = input.clone();
    input.update(cx, |state, inner_cx| {
        let theme = inner_cx.theme();
        state.set_editor_style(InputEditorStyle {
            foreground: theme.foreground,
            muted_foreground: theme.muted_foreground,
            background: theme
                .highlight_theme
                .style
                .editor_background
                .unwrap_or_else(|| theme.input_background()),
            border: theme.border,
            selection: theme.selection,
            caret: theme.caret,
            diagnostics: DiagnosticColors {
                error: theme.highlight_theme.style.status.error(inner_cx),
                warning: theme.highlight_theme.style.status.warning(inner_cx),
                info: theme.highlight_theme.style.status.info(inner_cx),
                hint: theme.highlight_theme.style.status.hint(inner_cx),
            },
            highlight_styles: theme.highlight_theme.clone(),
            editor_invisible: theme.highlight_theme.style.editor_invisible,
            editor_active_line: theme.highlight_theme.style.editor_active_line,
            editor_gutter_background: theme.highlight_theme.style.editor_gutter_background,
            fold_icon_renderer: None,
        });
        state.set_editor_paddings(Edges {
            top: px(8.),
            right: px(10.),
            bottom: px(8.),
            left: px(10.),
        });
        state.on_context_menu(Rc::new(move |_, capabilities, position, window, cx| {
            let misspelling = input_for_menu.read(cx).context_menu_misspelling(cx);
            let menu = spelling_context_menu(NativeMenu::new(), misspelling.as_ref());
            let menu = default_context_menu(menu, capabilities);
            menu.show(position, window, cx);
        }));
        let placeholder =
            Some(state.presentation().placeholder().clone()).filter(|p| !p.is_empty());
        state.set_accessibility(
            InputAccessibility::new(Some(Role::MultilineTextInput))
                .with_label(Some(SharedString::from("消息输入框")))
                .with_placeholder(placeholder)
                .with_accessibility_id(Some(SharedString::from("composer-input")))
                .with_value_exposed(should_expose_full_a11y_text(state.text())),
        );
    });

    let input_for_paste = input.clone();
    let input_for_key_menu = input.clone();
    let entity_paste = cx.entity().downgrade();

    div()
        .id("composer-input-frame")
        .flex()
        .flex_col()
        .w_full()
        .h_auto()
        .line_height(rems(1.25))
        .text_sm()
        .text_color(cx.theme().foreground)
        .on_action(
            move |_: &ShowContextMenu, window: &mut Window, cx: &mut App| {
                let handled = input_for_key_menu.update(cx, |state, cx| {
                    if state.presentation().focus_handle().is_focused(window) {
                        state.show_context_menu(window, cx)
                    } else {
                        false
                    }
                });
                if !handled {
                    cx.propagate();
                }
            },
        )
        .capture_action(move |_: &Paste, window: &mut Window, cx: &mut App| {
            let state = input_for_paste.read(cx);
            let presentation = state.presentation();
            if !presentation.focus_handle().is_focused(window) || !presentation.is_editable() {
                return;
            }
            if let Some(clipboard) = cx.read_from_clipboard()
                && entity_paste
                    .update(cx, |composer, cx| {
                        composer.handle_paste(&clipboard, window, cx)
                    })
                    .unwrap_or(false)
            {
                cx.stop_propagation();
            }
        })
        .child(input)
        .into_any_element()
}
