//! 右侧弹簧抽屉的共用框：42px 顶栏、圆角卡片、换行与关闭。
//! Overview 的四页和 GitHub 单页各自填内容，不共用页签。

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_STAGE, shadow_stage};
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

pub(crate) fn header(leading: AnyElement, tools: AnyElement, t: &Palette) -> Div {
    div()
        .h(px(42.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .rounded_t(px(RADIUS_STAGE - 1.0))
        .bg(t.surface_subtle)
        .border_b_1()
        .border_color(t.border_subtle)
        .child(leading)
        .child(tools)
}

pub(crate) fn card(card_width: f32, header: AnyElement, body: AnyElement, t: &Palette) -> Div {
    div()
        .w(px(card_width))
        .h_full()
        .min_h_0()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_STAGE))
        .bg(t.stage)
        .border_1()
        .border_color(t.border_subtle)
        .shadow(shadow_stage(t))
        .overflow_hidden()
        .child(header)
        .child(body)
}

pub(crate) fn tools(
    wrap: bool,
    close_id: &'static str,
    close_tip: &'static str,
    t: &Palette,
    cx: &mut Context<SessionStore>,
    close: fn(&mut SessionStore, &mut Context<SessionStore>),
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .flex_shrink_0()
        .child(wrap_button(wrap, t, cx))
        .child(close_button(close_id, close_tip, t, cx, close))
}

fn wrap_button(wrap: bool, t: &Palette, cx: &mut Context<SessionStore>) -> AnyElement {
    div()
        .id("toggle-code-wrap")
        .role(gpui_kit::Role::Button)
        .aria_label(if wrap {
            "自动换行：已开启"
        } else {
            "自动换行：已关闭"
        })
        .aria_selected(wrap)
        .size(px(24.))
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(wrap, |el| el.bg(t.accent_soft))
        .hover(|style| style.bg(t.hover))
        .tooltip(move |window, cx| {
            Tooltip::new(if wrap {
                "自动换行：已开启（点击切换为横向滚动）"
            } else {
                "自动换行：已关闭（点击开启自动换行）"
            })
            .build(window, cx)
        })
        .child(
            Icon::new(IconName::TextWrap)
                .with_size(Size::XSmall)
                .text_color(if wrap { t.accent } else { t.dim }),
        )
        .on_click(cx.listener(|store, _, _, cx| {
            store.code_panel.toggle_wrap();
            cx.notify();
        }))
        .into_any_element()
}

fn close_button(
    id: &'static str,
    tip: &'static str,
    t: &Palette,
    cx: &mut Context<SessionStore>,
    close: fn(&mut SessionStore, &mut Context<SessionStore>),
) -> AnyElement {
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(tip)
        .size(px(24.))
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(
            Icon::new(IconName::X)
                .with_size(Size::XSmall)
                .text_color(t.dim),
        )
        .on_click(cx.listener(move |store, _, _, cx| close(store, cx)))
        .into_any_element()
}
