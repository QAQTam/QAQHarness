//! 可信认证交互卡片（`InteractionKind::Auth` · MD3E 底部停靠授权原语）：
//! 由后端工具强类型下发 URL 与验证码，零 WebView、纯 `Palette` 语义色槽；
//! 支持宽/窄自适应连体胶囊动作（打开授权页 / 复制验证码 / 取消）与可折叠权限范围。

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ClipboardItem, Context, FontWeight, SharedString,
    Window, div, px,
};
use qaqh_gpui_kit::consent::{
    ConsentAction, ConsentBadge, ConsentTone, connected_pill_group, consent_badge_view,
    consent_details_panel, consent_details_toggle, consent_sheet,
};
use qaqh_gpui_kit::kit::{CONSENT_WIDE_BREAKPOINT, RADIUS_CONTROL};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{CommandInteractionResolution, InteractionView};

use crate::store::SessionStore;

pub(crate) fn render(
    interaction: &InteractionView,
    slot_width: f32,
    expanded: bool,
    pager: Option<AnyElement>,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let wide = slot_width >= CONSENT_WIDE_BREAKPOINT;
    let stacked = !wide;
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

    let badge = ConsentBadge::Bridge {
        left_icon: if provider.eq_ignore_ascii_case("github") {
            IconName::Github
        } else {
            IconName::KeyRound
        },
        right_icon: IconName::Link,
        accent: t.accent,
    };

    let spinner = Icon::new(IconName::LoaderCircle)
        .with_size(Size::XSmall)
        .text_color(t.accent)
        .with_animation(
            SharedString::from(format!("auth-spin-{uid}")),
            Animation::new(Duration::from_millis(900)).repeat(),
            |el, delta| el.rotate(gpui_kit::Radians(delta * std::f32::consts::TAU)),
        );

    let toggle_id = interaction_id.clone();
    let toggle = consent_details_toggle(
        SharedString::from(format!("auth-toggle-{uid}")),
        if expanded { "收起范围" } else { "范围" },
        expanded,
        t,
        cx.listener(move |store, _, _, cx| {
            if !store.consent_expanded.remove(&toggle_id) {
                store.consent_expanded.insert(toggle_id.clone());
            }
            cx.notify();
        }),
    );

    let mut detail_rows = vec![div()
        .text_xs()
        .text_color(t.dim)
        .child(SharedString::from(scopes_line))
        .into_any_element()];
    if !verification_uri.is_empty() {
        detail_rows.push(
            div()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .text_color(t.faint)
                .truncate()
                .child(SharedString::from(verification_uri.clone()))
                .into_any_element(),
        );
    }
    let details_panel = consent_details_panel(
        SharedString::from(format!("auth-details-{uid}")),
        expanded,
        detail_rows,
        t,
        window,
        cx,
    );

    let mut actions = Vec::new();
    if !verification_uri.is_empty() {
        let uri_for_open = verification_uri.clone();
        actions.push(ConsentAction {
            id: SharedString::from(format!("auth-open-{uid}")),
            label: "打开授权页".into(),
            icon: Some(IconName::ExternalLink),
            tone: ConsentTone::Primary,
            disabled: false,
            tooltip: Some("在默认浏览器打开授权页".into()),
            on_click: Box::new(move |_, _, cx| {
                cx.open_url(&uri_for_open);
            }),
        });
    }
    if !user_code.is_empty() {
        let code_for_copy = user_code.clone();
        actions.push(ConsentAction {
            id: SharedString::from(format!("auth-copy-{uid}")),
            label: "复制验证码".into(),
            icon: Some(IconName::Copy),
            tone: ConsentTone::Tonal,
            disabled: false,
            tooltip: Some("复制验证码到剪贴板".into()),
            on_click: Box::new(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(code_for_copy.clone()));
            }),
        });
    }
    let cancel_id = interaction_id.clone();
    actions.push(ConsentAction {
        id: SharedString::from(format!("auth-cancel-{uid}")),
        label: "取消".into(),
        icon: Some(IconName::X),
        tone: ConsentTone::Subtle,
        disabled: false,
        tooltip: Some("取消本次登录并返回工具".into()),
        on_click: Box::new(cx.listener(move |store, _, _, cx| {
            store.respond_interaction(&cancel_id, CommandInteractionResolution::Dismiss);
            cx.notify();
        })),
    });

    let header = if wide {
        div()
            .w_full()
            .flex()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(consent_badge_view(badge, true, t))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text)
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(spinner)
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(t.dim)
                                            .child("等待浏览器授权…"),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .children(pager)
                    .child(toggle),
            )
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap_1p5()
            .child(consent_badge_view(badge, false, t))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text)
                    .child(SharedString::from(title)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(spinner)
                    .child(div().text_xs().text_color(t.dim).child("等待浏览器授权…")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .children(pager)
                    .child(toggle),
            )
    };

    consent_sheet(t, Some(t.accent))
        .p_3()
        .gap_2p5()
        .child(header)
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
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child(SharedString::from(user_code)),
                    )
                    .when(!verification_uri.is_empty(), |row| {
                        row.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(t.faint)
                                .child(SharedString::from(verification_uri)),
                        )
                    }),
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
        .children(details_panel)
        .child(connected_pill_group(actions, stacked, t))
        .into_any_element()
}
