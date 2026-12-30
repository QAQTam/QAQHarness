//! 侧栏会话行悬停摘要卡（`gpui-component::hover_card::HoverCard`）：
//! 悬停 650ms 后平滑浮现完整标题、活动状态标签、工作区路径与最近更新时间，
//! 平时零占位不破坏侧栏高密度排布。

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::tag::TagVariant;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, AnyElement, FontWeight, SharedString, div, px};
use qaqh_gpui_kit::kit::{local_time_label, tag_chip};
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_session::store::SessionRow;
use qaqh_protocol::ActivityState;

pub(crate) fn wrap_session_row(
    row: &SessionRow,
    display_title: &str,
    parent_title: Option<SharedString>,
    t: &Palette,
    trigger: AnyElement,
) -> AnyElement {
    let id = SharedString::from(format!("sess-hover-{}", row.id));
    let title = SharedString::from(display_title.to_owned());
    let cwd = row.cwd.clone();
    let backend = crate::backend_picker::backend_badge(&row.backend);
    let updated = local_time_label(row.updated_at_ms);
    let archived = row.archived;
    let activity = row.activity;
    let palette = *t;

    HoverCard::new(id)
        .anchor(Anchor::TopLeft)
        .open_delay(Duration::from_millis(650))
        .close_delay(Duration::from_millis(160))
        .trigger_style({
            let mut style = gpui_kit::StyleRefinement::default();
            style.size.width = Some(gpui_kit::relative(1.0).into());
            style
        })
        .trigger(trigger)
        .content(move |_, _, _| {
            let (status_label, status_variant) = if archived {
                ("已归档", TagVariant::Secondary)
            } else {
                match activity {
                    ActivityState::Running => ("运行中", TagVariant::Primary),
                    ActivityState::WaitingUser => ("待响应", TagVariant::Warning),
                    ActivityState::Cancelling => ("取消中", TagVariant::Warning),
                    ActivityState::Idle => ("空闲", TagVariant::Secondary),
                }
            };
            let mut meta_tags = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(tag_chip(status_label, status_variant));
            if let Some(ref b) = backend {
                meta_tags = meta_tags.child(tag_chip(b.clone(), TagVariant::Info));
            }
            let mut col = div()
                .w(px(276.))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .child(title.clone()),
                )
                .child(meta_tags);
            if let Some(ref path) = cwd {
                col = col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(palette.dim)
                        .child(
                            Icon::new(IconName::Folder)
                                .with_size(Size::XSmall)
                                .text_color(palette.faint),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                .child(SharedString::from(path.clone())),
                        ),
                );
            }
            if let Some(ref parent) = parent_title
                && !parent.is_empty()
            {
                col = col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(palette.dim)
                        .child(
                            Icon::new(IconName::GitFork)
                                .with_size(Size::XSmall)
                                .text_color(palette.faint),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(SharedString::from(
                            format!("交接自：{parent}"),
                        ))),
                );
            }
            if let Some(ref ts) = updated {
                col = col.child(
                    div()
                        .pt_1()
                        .border_t_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .text_color(palette.faint)
                        .child("最近活跃")
                        .child(ts.clone()),
                );
            }
            col.into_any_element()
        })
        .into_any_element()
}
