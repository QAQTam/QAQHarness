//! 可信认证交互卡片（`InteractionKind::Auth`）：由后端工具强类型下发 URL 与验证码，
//! 零 WebView、严格遵守 `DESIGN-LAW.md` 语义色槽；支持一键复制验证码、打开授权页与取消登录。

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ClipboardItem, Context, FontWeight, SharedString,
    div, px,
};
use qaqh_gpui_kit::kit::{RADIUS_CARD, RADIUS_CHIP, RADIUS_CONTROL, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{CommandInteractionResolution, InteractionView};

use crate::store::SessionStore;

pub(crate) fn render(
    interaction: &InteractionView,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let interaction_id = interaction.interaction_id.clone();
    let uid = interaction.interaction_id.as_str().to_owned();
    let title = interaction.title.clone();
    let body = interaction.body.clone();

    let (provider, user_code, verification_uri, scopes_line) = match &interaction.auth {
        Some(auth) => {
            let scopes = if auth.scopes.is_empty() {
                "默认权限".to_owned()
            } else {
                auth.scopes.join(" · ")
            };
            (
                auth.provider.clone(),
                auth.user_code.clone(),
                auth.verification_uri.clone(),
                format!("权限范围：{scopes} · 凭据加密存 ~/.qaqh"),
            )
        }
        None => (
            "auth".to_owned(),
            String::new(),
            String::new(),
            "凭据将加密保存至 ~/.qaqh".to_owned(),
        ),
    };

    let code_for_copy = user_code.clone();
    let uri_for_open = verification_uri.clone();
    let cancel_id = interaction_id.clone();

    let header_icon = if provider.eq_ignore_ascii_case("github") {
        IconName::Github
    } else {
        IconName::KeyRound
    };

    let spinner = Icon::new(IconName::LoaderCircle)
        .with_size(Size::XSmall)
        .text_color(t.accent)
        .with_animation(
            SharedString::from(format!("auth-spin-{uid}")),
            Animation::new(Duration::from_millis(900)).repeat(),
            |el, delta| el.rotate(gpui_kit::Radians(delta * std::f32::consts::TAU)),
        );

    div()
        .id(SharedString::from(format!("auth-card-{uid}")))
        .w_full()
        .p_3()
        .rounded(px(RADIUS_CARD))
        .bg(t.card)
        .border_1()
        .border_color(soft(t.accent, 0.30))
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            Icon::new(header_icon)
                                .with_size(Size::Small)
                                .text_color(t.text),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child(SharedString::from(title)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(spinner)
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .child("等待浏览器授权…"),
                        ),
                ),
        )
        .when(!user_code.is_empty(), |card| {
            card.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(RADIUS_CONTROL))
                    .bg(t.surface_subtle)
                    .border_1()
                    .border_color(t.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .min_w_0()
                            .child(
                                div()
                                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text)
                                    .child(SharedString::from(user_code)),
                            )
                            .when(!verification_uri.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(t.dim)
                                        .truncate()
                                        .child(SharedString::from(verification_uri)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id(SharedString::from(format!("auth-copy-{uid}")))
                                    .h(px(28.))
                                    .px_2()
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(t.card)
                                    .border_1()
                                    .border_color(t.border)
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.hover))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("复制验证码到剪贴板").build(window, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            code_for_copy.clone(),
                                        ));
                                    })
                                    .child(
                                        Icon::new(IconName::Copy)
                                            .with_size(Size::XSmall)
                                            .text_color(t.text),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(t.text)
                                            .child("复制验证码"),
                                    ),
                            )
                            .when(!uri_for_open.is_empty(), |row| {
                                row.child(
                                    div()
                                        .id(SharedString::from(format!("auth-open-{uid}")))
                                        .h(px(28.))
                                        .px_2p5()
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(t.accent)
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("在默认浏览器打开授权页")
                                                .build(window, cx)
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.open_url(&uri_for_open);
                                        })
                                        .child(
                                            Icon::new(IconName::ExternalLink)
                                                .with_size(Size::XSmall)
                                                .text_color(t.on_accent),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.on_accent)
                                                .child("打开授权页"),
                                        ),
                                )
                            }),
                    ),
            )
        })
        .when(interaction.auth.is_none() && !body.is_empty(), |card| {
            card.child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .child(SharedString::from(body)),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(t.faint)
                        .child(SharedString::from(scopes_line)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("auth-cancel-{uid}")))
                        .h(px(24.))
                        .px_2()
                        .rounded(px(RADIUS_CHIP))
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.hover))
                        .tooltip(|window, cx| {
                            Tooltip::new("取消本次登录并返回工具").build(window, cx)
                        })
                        .on_click(cx.listener(move |store, _, _, cx| {
                            store.respond_interaction(
                                &cancel_id,
                                CommandInteractionResolution::Dismiss,
                            );
                            cx.notify();
                        }))
                        .child(
                            Icon::new(IconName::X)
                                .with_size(Size::XSmall)
                                .text_color(t.dim),
                        )
                        .child(div().text_xs().text_color(t.dim).child("取消")),
                ),
        )
        .into_any_element()
}
