//! MD3E（Android 16）底部停靠授权卡片原语层：
//! 零全屏压暗遮罩、纯语义 `Palette` 色槽、宽/窄自适应连体胶囊动作组、可折叠详情与队列翻页。
//! 同时服务 Agent 权限审批、OAuth Device Flow 登录与 Git ↔ Forge 凭据连接授权。

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, ClickEvent, Div, FontWeight, Hsla, SharedString, Window, div, px};
use gpui_kit::{Role, TestSupportExt as _};

use crate::kit::{
    RADIUS_BADGE, RADIUS_CHIP, RADIUS_CONTROL, RADIUS_PILL_INNER, RADIUS_PILL_OUTER, RADIUS_SHEET,
    shadow_popover, soft,
};
use crate::motion::{accordion_reveal, spring_chevron};
use crate::theme::Palette;

/// 精炼的四档授权语义色（倒逼后端提供同样清晰的授权动作分类）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentTone {
    /// 推荐主操作（如「仅这次允许」「打开授权页」）。
    Primary,
    /// 次主 tonal 操作（如「始终允许此仓库」「复制验证码」）。
    Tonal,
    /// 弱化中性操作（如「取消」「暂不连接」）。
    Subtle,
    /// 拒绝或危险操作（如「拒绝」）。
    Danger,
}

/// 单个连体胶囊按钮描述。
pub struct ConsentAction {
    pub id: SharedString,
    pub label: SharedString,
    pub icon: Option<IconName>,
    pub tone: ConsentTone,
    pub disabled: bool,
    pub tooltip: Option<SharedString>,
    pub on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
}

/// 授权主体徽章：单主体图标，或跨系统连接关系（如 `GitHub ⇄ Git`）。
pub enum ConsentBadge {
    Single {
        icon: IconName,
        accent: Hsla,
    },
    Bridge {
        left_icon: IconName,
        right_icon: IconName,
        accent: Hsla,
    },
}

/// 底部停靠 MD3E 授权卡片外框（L2/L3 柔和浮起，无全屏遮罩）。
pub fn consent_sheet(t: &Palette, edge_accent: Option<Hsla>) -> Div {
    let border = edge_accent.map(|c| soft(c, 0.28)).unwrap_or(t.consent_edge);
    div()
        .w_full()
        .rounded(px(RADIUS_SHEET))
        .bg(t.card)
        .border_1()
        .border_color(border)
        .shadow(shadow_popover(t))
        .flex()
        .flex_col()
        .overflow_hidden()
}

/// 渲染单主体或 `A ⇄ B` 连接徽章。
pub fn consent_badge_view(badge: ConsentBadge, compact: bool, t: &Palette) -> AnyElement {
    let box_size = if compact { 32.0 } else { 38.0 };
    let icon_size = if compact { Size::Small } else { Size::Medium };
    match badge {
        ConsentBadge::Single { icon, accent } => div()
            .size(px(box_size))
            .flex_shrink_0()
            .rounded(px(RADIUS_BADGE))
            .bg(soft(accent, 0.14))
            .border_1()
            .border_color(soft(accent, 0.22))
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(icon).with_size(icon_size).text_color(accent))
            .into_any_element(),
        ConsentBadge::Bridge {
            left_icon,
            right_icon,
            accent,
        } => {
            let cell = if compact { 28.0 } else { 34.0 };
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .size(px(cell))
                        .rounded(px(RADIUS_BADGE))
                        .bg(t.tonal)
                        .border_1()
                        .border_color(t.border_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(left_icon)
                                .with_size(Size::Small)
                                .text_color(t.tonal_fg),
                        ),
                )
                .child(
                    Icon::new(IconName::MoveHorizontal)
                        .with_size(Size::XSmall)
                        .text_color(accent),
                )
                .child(
                    div()
                        .size(px(cell))
                        .rounded(px(RADIUS_BADGE))
                        .bg(soft(accent, 0.14))
                        .border_1()
                        .border_color(soft(accent, 0.24))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(right_icon)
                                .with_size(Size::Small)
                                .text_color(accent),
                        ),
                )
                .into_any_element()
        }
    }
}

/// 纯函数计算连体胶囊四角圆角（外端大圆角、内接缝紧圆角）。
pub fn connected_pill_radii(index: usize, total: usize, stacked: bool) -> (f32, f32, f32, f32) {
    if total <= 1 {
        return (
            RADIUS_PILL_OUTER,
            RADIUS_PILL_OUTER,
            RADIUS_PILL_OUTER,
            RADIUS_PILL_OUTER,
        );
    }
    let is_first = index == 0;
    let is_last = index + 1 == total;
    if stacked {
        let top = if is_first {
            RADIUS_PILL_OUTER
        } else {
            RADIUS_PILL_INNER
        };
        let bottom = if is_last {
            RADIUS_PILL_OUTER
        } else {
            RADIUS_PILL_INNER
        };
        (top, top, bottom, bottom)
    } else {
        let left = if is_first {
            RADIUS_PILL_OUTER
        } else {
            RADIUS_PILL_INNER
        };
        let right = if is_last {
            RADIUS_PILL_OUTER
        } else {
            RADIUS_PILL_INNER
        };
        (left, right, right, left)
    }
}

/// 渲染 MD3E 连体胶囊动作组：
/// - `stacked = false`（宽槽 ≥ 480px）：横向紧凑排布，尽量不吞 ChatView 高度；
/// - `stacked = true`（窄槽 < 480px）：Android 16 经典纵向全宽堆叠，防截断与误触。
pub fn connected_pill_group(actions: Vec<ConsentAction>, stacked: bool, t: &Palette) -> AnyElement {
    let total = actions.len();
    let container = div()
        .flex()
        .gap(px(3.))
        .when(stacked, |el| el.w_full().flex_col())
        .when(!stacked, |el| el.w_full().flex_row().items_stretch());

    container
        .children(actions.into_iter().enumerate().map(|(idx, action)| {
            let (tl, tr, br, bl) = connected_pill_radii(idx, total, stacked);
            let (bg, hover_bg, fg, border_color) = match action.tone {
                ConsentTone::Primary => (t.accent, t.accent_hover, t.on_accent, t.accent),
                ConsentTone::Tonal => (t.tonal, t.tonal_hover, t.tonal_fg, t.border_subtle),
                ConsentTone::Subtle => (t.surface_subtle, t.hover, t.dim, t.border_subtle),
                ConsentTone::Danger => (
                    soft(t.bad, 0.11),
                    soft(t.bad, 0.18),
                    t.bad,
                    soft(t.bad, 0.22),
                ),
            };
            let disabled = action.disabled;
            let on_click = action.on_click;
            let tip = action.tooltip;
            let name = action.label.clone();

            div()
                .id(action.id)
                .test_support()
                .role(Role::Button)
                .aria_label(name)
                .when(disabled, |el| el.aria_description("已禁用"))
                .when(stacked, |el| el.w_full().h(px(36.)))
                .when(!stacked, |el| el.flex_1().min_w_0().h(px(34.)))
                .px_3()
                .rounded_tl(px(tl))
                .rounded_tr(px(tr))
                .rounded_br(px(br))
                .rounded_bl(px(bl))
                .bg(if disabled { t.surface_subtle } else { bg })
                .border_1()
                .border_color(if disabled {
                    t.border_subtle
                } else {
                    border_color
                })
                .flex()
                .items_center()
                .justify_center()
                .gap_1p5()
                .text_xs()
                .font_weight(match action.tone {
                    ConsentTone::Primary | ConsentTone::Tonal => FontWeight::SEMIBOLD,
                    ConsentTone::Subtle | ConsentTone::Danger => FontWeight::MEDIUM,
                })
                .text_color(if disabled { t.faint } else { fg })
                .when(!disabled, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(hover_bg))
                        .on_click(move |ev, window, cx| on_click(ev, window, cx))
                })
                .when_some(tip, |el, text| {
                    el.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                })
                .children(action.icon.map(|icon| {
                    Icon::new(icon)
                        .with_size(Size::XSmall)
                        .text_color(if disabled { t.faint } else { fg })
                }))
                .child(div().truncate().child(action.label))
        }))
        .into_any_element()
}

/// 可折叠权限详情开关按钮（配合 `consent_details_panel`）。
pub fn consent_details_toggle(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    expanded: bool,
    t: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    let label = label.into();
    let chev_id = SharedString::from(format!("{id}-chev"));
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_expanded(expanded)
        .h(px(22.))
        .px_1p5()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .gap_1()
        .cursor_pointer()
        .text_xs()
        .text_color(t.dim)
        .hover(|s| s.bg(t.hover).text_color(t.text))
        .on_click(on_click)
        .child(spring_chevron(chev_id, expanded, t.dim, false))
        .child(label)
        .into_any_element()
}

/// 带弹簧高度动画的授权详情面板。
pub fn consent_details_panel(
    motion_id: impl Into<SharedString>,
    expanded: bool,
    rows: Vec<AnyElement>,
    t: &Palette,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let t = *t;
    accordion_reveal(motion_id.into(), expanded, window, cx, move |_| {
        div()
            .w_full()
            .p_2p5()
            .rounded(px(RADIUS_CONTROL))
            .bg(t.surface_subtle)
            .border_1()
            .border_color(t.border_subtle)
            .flex()
            .flex_col()
            .gap_1p5()
            .children(rows)
            .into_any_element()
    })
}

/// 多条待授权队列翻页徽标（`← 1 / N →`），防止多张卡片叠起吞没 ChatView。
pub fn consent_queue_pager(
    id_prefix: &'static str,
    index: usize,
    total: usize,
    t: &Palette,
    on_prev: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_next: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let can_prev = index > 0;
    let can_next = index + 1 < total;
    div()
        .flex_shrink_0()
        .h(px(22.))
        .px_1()
        .rounded_full()
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .gap_1()
        .child(
            div()
                .id(SharedString::from(format!("{id_prefix}-prev")))
                .role(Role::Button)
                .aria_label("上一条待授权")
                .when(!can_prev, |el| el.aria_description("已禁用"))
                .size(px(18.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .when(can_prev, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(t.hover))
                        .on_click(on_prev)
                })
                .child(
                    Icon::new(IconName::ArrowLeft)
                        .with_size(Size::XSmall)
                        .text_color(if can_prev { t.text } else { t.faint }),
                ),
        )
        .child(
            div()
                .font_family(crate::fonts::mono_font_family())
                .text_size(px(10.))
                .text_color(t.dim)
                .child(SharedString::from(format!("{}/{total}", index + 1))),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id_prefix}-next")))
                .role(Role::Button)
                .aria_label("下一条待授权")
                .when(!can_next, |el| el.aria_description("已禁用"))
                .size(px(18.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .when(can_next, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(t.hover))
                        .on_click(on_next)
                })
                .child(
                    Icon::new(IconName::ArrowRight)
                        .with_size(Size::XSmall)
                        .text_color(if can_next { t.text } else { t.faint }),
                ),
        )
        .into_any_element()
}

/// 精简风险/状态胶囊。
pub fn consent_tag(label: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .px_2()
        .py(px(1.))
        .rounded_full()
        .bg(soft(color, 0.13))
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(label.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connected_pill_radii_match_md3e_single_horizontal_and_vertical_shapes() {
        let single = connected_pill_radii(0, 1, false);
        assert_eq!(
            single,
            (
                RADIUS_PILL_OUTER,
                RADIUS_PILL_OUTER,
                RADIUS_PILL_OUTER,
                RADIUS_PILL_OUTER
            )
        );

        let h0 = connected_pill_radii(0, 3, false);
        let h1 = connected_pill_radii(1, 3, false);
        let h2 = connected_pill_radii(2, 3, false);
        assert_eq!(
            h0,
            (
                RADIUS_PILL_OUTER,
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER,
                RADIUS_PILL_OUTER
            )
        );
        assert_eq!(
            h1,
            (
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER
            )
        );
        assert_eq!(
            h2,
            (
                RADIUS_PILL_INNER,
                RADIUS_PILL_OUTER,
                RADIUS_PILL_OUTER,
                RADIUS_PILL_INNER
            )
        );

        let v0 = connected_pill_radii(0, 3, true);
        let v1 = connected_pill_radii(1, 3, true);
        let v2 = connected_pill_radii(2, 3, true);
        assert_eq!(
            v0,
            (
                RADIUS_PILL_OUTER,
                RADIUS_PILL_OUTER,
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER
            )
        );
        assert_eq!(
            v1,
            (
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER
            )
        );
        assert_eq!(
            v2,
            (
                RADIUS_PILL_INNER,
                RADIUS_PILL_INNER,
                RADIUS_PILL_OUTER,
                RADIUS_PILL_OUTER
            )
        );
    }
}
