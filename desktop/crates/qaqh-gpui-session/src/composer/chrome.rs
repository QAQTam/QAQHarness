//! Composer 视觉零件：遥测底栏、主圆钮、状态图标、图片缩略/文件胶囊。

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable, Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, FontWeight, Hsla, IntoElement, ParentElement, SharedString,
    Styled, Window, div, px, relative,
};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_COMPOSER, RADIUS_CONTROL, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::ImageRefView;

use crate::store::{HandoffSeal, SessionTelemetry};

use super::{Composer, ComposerEvent};

pub(super) fn wrap_outer(composer: &Composer, inner: AnyElement) -> AnyElement {
    let mut outer = div().w_full().flex_shrink_0().flex().flex_col();
    if let Some(max_w) = composer.props.max_width_px {
        outer = outer.max_w(px(max_w)).mx_auto();
    }
    if composer.props.outer_padding {
        outer = outer.px_4().pb_3();
    }
    outer.child(inner).into_any_element()
}

pub(super) fn handoff_sealed_banner(
    seal: &HandoffSeal,
    composer: &Composer,
    cx: &App,
    t: &Palette,
) -> AnyElement {
    let summary = seal.work_summary.trim();
    let subtitle = if summary.is_empty() {
        "上下文已封箱并移交，无法继续在此会话输入".to_owned()
    } else {
        format!("已移交至后继会话 · {summary}")
    };
    wrap_outer(
        composer,
        div()
            .rounded(px(RADIUS_COMPOSER))
            .bg(t.surface_subtle)
            .border_1()
            .border_color(t.border)
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        Icon::new(IconName::PackageCheck)
                            .with_size(Size::Small)
                            .text_color(t.ok),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text)
                                    .child("当前会话已封箱交接"),
                            )
                            .child(div().truncate().text_xs().text_color(t.dim).child(subtitle)),
                    ),
            )
            .child(
                Button::new("composer-handoff-open")
                    .with_size(Size::Small)
                    .rounded(ButtonRounded::Size(px(RADIUS_CHIP)))
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(t.accent)
                            .foreground(t.on_accent)
                            .hover(t.accent_hover)
                            .active(t.accent_hover),
                    )
                    .icon(Icon::new(IconName::ArrowRight).text_color(t.on_accent))
                    .label("打开后继会话")
                    .on_click({
                        let on_event = composer.on_event.clone();
                        move |_, window, cx| {
                            on_event(ComposerEvent::OpenHandoffSuccessor, window, cx);
                        }
                    }),
            )
            .into_any_element(),
    )
}

pub(super) fn hover_shift(color: Hsla, t: &Palette, delta: f32) -> Hsla {
    let step = if t.bg.l > 0.5 { -delta } else { delta };
    Hsla {
        l: (color.l + step).clamp(0., 1.),
        ..color
    }
}

fn format_tokens_compact(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let tenths = (tokens as f64 / 100_000.0).round() as u64;
        if tenths.is_multiple_of(10) {
            format!("{}M", tenths / 10)
        } else {
            format!("{:.1}M", tenths as f64 / 10.0)
        }
    } else if tokens >= 1_000 {
        let tenths = (tokens as f64 / 100.0).round() as u64;
        if tenths.is_multiple_of(10) {
            format!("{}k", tenths / 10)
        } else {
            format!("{:.1}k", tenths as f64 / 10.0)
        }
    } else {
        tokens.to_string()
    }
}

fn format_tokens_exact(tokens: u64) -> String {
    let digits: Vec<char> = tokens.to_string().chars().collect();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.iter().enumerate() {
        if idx > 0 && (digits.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(*ch);
    }
    out
}

pub(super) fn telemetry_footer(tel: &SessionTelemetry, t: &Palette) -> AnyElement {
    let ctx_color = if tel.used_pct.is_some_and(|pct| pct >= 90) {
        t.bad
    } else if tel.used_pct.is_some_and(|pct| pct >= 75) {
        t.warn
    } else {
        t.dim
    };
    let bar_fill = if tel.used_pct.is_some_and(|pct| pct >= 90) {
        t.bad
    } else if tel.used_pct.is_some_and(|pct| pct >= 75) {
        t.warn
    } else {
        t.text
    };

    let used_compact = format_tokens_compact(tel.used_tokens);
    let ctx_label = match (tel.context_window, tel.used_pct) {
        (Some(window), Some(pct)) => format!(
            "{pct}% · {used_compact} / {}",
            format_tokens_compact(u64::from(window))
        ),
        _ => format!("{used_compact} ctx"),
    };
    let used_exact = format_tokens_exact(tel.used_tokens);
    let mut ctx_tip = match (tel.context_window, tel.used_pct) {
        (Some(window), Some(pct)) => format!(
            "当前上下文占用: {used_exact} / {} tokens ({pct}%)",
            format_tokens_exact(u64::from(window))
        ),
        _ => format!("当前上下文占用: {used_exact} tokens (模型窗口未知)"),
    };
    ctx_tip.push_str(&format!(
        "\n最近请求: 输入 {} · 输出 {}",
        format_tokens_exact(tel.input_tokens),
        format_tokens_exact(tel.output_tokens),
    ));
    if tel.reasoning_tokens > 0 {
        ctx_tip.push_str(&format!(
            " · 思考 {}",
            format_tokens_exact(tel.reasoning_tokens)
        ));
    }
    let ctx_tip: SharedString = ctx_tip.into();

    let (cache_color, cache_label, mut cache_tip) = match &tel.latest_cache {
        Some(stats) => {
            let color = if stats.hit_pct >= 60 {
                t.ok
            } else if stats.hit_pct > 0 {
                t.dim
            } else {
                t.warn
            };
            let label = format!(
                "缓存 {}% · {}",
                stats.hit_pct,
                format_tokens_compact(stats.hit_tokens)
            );
            let tip = format!(
                "最近请求缓存命中: {}% (命中 {} / {} tokens)",
                stats.hit_pct,
                format_tokens_exact(stats.hit_tokens),
                format_tokens_exact(stats.total_tokens),
            );
            (color, label, tip)
        }
        None => (
            t.faint,
            "缓存 —".to_owned(),
            "最近请求缓存命中: 服务商未上报缓存统计".to_owned(),
        ),
    };
    if tel.usage_requests > 1
        && let Some(cum) = &tel.cumulative_cache
    {
        cache_tip.push_str(&format!(
            "\n本会话累计命中: {}% (命中 {} / {} · 共 {} 次请求)",
            cum.hit_pct,
            format_tokens_exact(cum.hit_tokens),
            format_tokens_exact(cum.total_tokens),
            tel.usage_requests,
        ));
    }
    let cache_tip: SharedString = cache_tip.into();

    let ctx_meter = div()
        .id("composer-ctx-meter")
        .flex()
        .items_center()
        .gap_1p5()
        .min_w_0()
        .tooltip(move |window, cx| Tooltip::new(ctx_tip.clone()).build(window, cx))
        .child(
            Icon::new(IconName::Gauge)
                .with_size(Size::XSmall)
                .text_color(ctx_color),
        )
        .children(tel.used_pct.map(|pct| {
            let ratio = (f32::from(pct) / 100.0).clamp(0.0, 1.0);
            div()
                .w(px(44.))
                .h(px(4.))
                .rounded_full()
                .bg(soft(t.border, 0.7))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(ratio))
                        .rounded_full()
                        .bg(bar_fill),
                )
        }))
        .child(
            div()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_size(px(10.))
                .text_color(ctx_color)
                .truncate()
                .child(SharedString::from(ctx_label)),
        );

    let cache_meter = div()
        .id("composer-cache-meter")
        .flex()
        .items_center()
        .gap_1p5()
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(cache_tip.clone()).build(window, cx))
        .child(
            Icon::new(IconName::DatabaseZap)
                .with_size(Size::XSmall)
                .text_color(cache_color),
        )
        .child(
            div()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_size(px(10.))
                .text_color(cache_color)
                .child(SharedString::from(cache_label)),
        );

    div()
        .id("composer-telemetry-footer")
        .h(px(26.))
        .px_3()
        .bg(t.surface_subtle)
        .border_t_1()
        .border_color(t.border_subtle)
        .rounded_b(px(RADIUS_COMPOSER - 1.0))
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(ctx_meter)
        .child(cache_meter)
        .into_any_element()
}

pub(super) fn solid_round_button(
    cx: &App,
    id: &'static str,
    icon: IconName,
    bg: Hsla,
    fg: Hsla,
    hover: Hsla,
    tooltip: &'static str,
    accessibility_label: &'static str,
    disabled: bool,
    listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let button = Button::new(id)
        .with_size(Size::Medium)
        .rounded(ButtonRounded::Size(px(999.)))
        .custom(
            ButtonCustomVariant::new(cx)
                .color(bg)
                .foreground(fg)
                .hover(hover)
                .active(hover),
        )
        .icon(Icon::new(icon).text_color(fg))
        .accessibility_id(id)
        .accessibility_label(accessibility_label)
        .tooltip(tooltip)
        .on_click(listener);
    let button = if disabled {
        button.disabled(true)
    } else {
        button
    };
    button.into_any_element()
}

pub(super) fn status_icon(icon: IconName, color: Hsla) -> AnyElement {
    div()
        .flex()
        .items_center()
        .px_1()
        .child(Icon::new(icon).with_size(Size::Small).text_color(color))
        .into_any_element()
}

pub(super) fn image_chip(
    id_prefix: &'static str,
    index: usize,
    image: &ImageRefView,
    bytes: Option<Arc<[u8]>>,
    on_open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    t: &Palette,
) -> AnyElement {
    div()
        .relative()
        .child(
            div()
                .id(SharedString::from(format!("{id_prefix}-open-{index}")))
                .role(gpui_kit::Role::Button)
                .aria_label(SharedString::from(format!("打开附件 {}", index + 1)))
                .cursor_pointer()
                .on_click(on_open)
                .child(qaqh_gpui_render::media::thumb(image, bytes)),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id_prefix}-remove-{index}")))
                .role(gpui_kit::Role::Button)
                .aria_label(SharedString::from(format!("移除附件 {}", index + 1)))
                .absolute()
                .top(px(-4.))
                .right(px(-4.))
                .size(px(16.))
                .rounded_full()
                .bg(t.bad)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(hover_shift(t.bad, t, 0.06)))
                .on_click(on_remove)
                .child(
                    Icon::new(IconName::X)
                        .with_size(Size::XSmall)
                        .text_color(t.stage),
                ),
        )
        .into_any_element()
}

pub(super) fn file_chip(
    id_prefix: &'static str,
    index: usize,
    label: String,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    t: &Palette,
) -> AnyElement {
    let remove_name = SharedString::from(format!("移除文件 {label}"));
    div()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded(px(RADIUS_CONTROL))
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border_subtle)
        .child(
            Icon::new(IconName::FileText)
                .with_size(Size::XSmall)
                .text_color(t.dim),
        )
        .child(
            div()
                .text_xs()
                .text_color(t.dim)
                .overflow_hidden()
                .whitespace_nowrap()
                .max_w(px(180.))
                .child(SharedString::from(label)),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id_prefix}-remove-{index}")))
                .role(gpui_kit::Role::Button)
                .aria_label(remove_name)
                .cursor_pointer()
                .hover(|style| style.text_color(t.bad))
                .on_click(on_remove)
                .child(
                    Icon::new(IconName::X)
                        .with_size(Size::XSmall)
                        .text_color(t.dim),
                ),
        )
        .into_any_element()
}
