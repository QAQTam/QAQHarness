//! 全屏 GitHub 工作台的 Releases 分栏视图。

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, SharedString, div, px};
use qaqh_gpui_kit::fonts::mono_font_family;
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL};
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

use super::repo_tabs::{chip, icon_action, short_date, state_hint};

const SIDEBAR_WIDTH: f32 = 260.0;

fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes as f64 >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes as f64 >= KIB {
        format!("{:.0} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn render_releases_tab(
    store: &SessionStore,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let host = super::markdown_body::MdHost::capture(store, cx);
    let repo = &store.github.repo;
    let mut list_scroll = div()
        .id("gh-wb-releases-list")
        .flex_1()
        .min_h_0()
        .p_1()
        .flex()
        .flex_col()
        .gap_0p5()
        .overflow_y_scrollbar();

    if let Some(err) = repo.releases_fault.as_deref() {
        list_scroll = list_scroll.child(
            div()
                .p_2()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(format!("加载失败：{err}"))),
        );
    } else if repo.releases_loading && repo.releases.is_empty() {
        list_scroll = list_scroll.child(state_hint("正在加载 Releases…", t));
    } else if repo.releases.is_empty() {
        list_scroll = list_scroll.child(state_hint("暂无 Release", t));
    } else {
        for rel in &repo.releases {
            let id = rel.id;
            let active = repo.selected_release == Some(id);
            let badge_color = if rel.is_draft {
                t.dim
            } else if rel.is_prerelease {
                t.warn
            } else {
                t.ok
            };
            list_scroll = list_scroll.child(
                div()
                    .id(SharedString::from(format!("gh-wb-rel-row-{id}")))
                    .p_2()
                    .rounded(px(RADIUS_CHIP))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(active, |el| el.bg(t.accent_soft))
                    .when(!active, |el| el.hover(|s| s.bg(t.hover)))
                    .on_click(cx.listener(move |store, _, _, cx| {
                        store.select_github_release(id, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Icon::new(IconName::PackageCheck)
                                    .with_size(Size::XSmall)
                                    .text_color(badge_color),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text)
                                    .child(SharedString::from(rel.tag_name.clone())),
                            )
                            .when(rel.is_prerelease, |el| el.child(chip("Pre", t.warn))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(t.faint)
                            .child(SharedString::from(format!("{} 资产", rel.assets.len())))
                            .when_some(rel.published_at.as_deref(), |el, d| {
                                el.child(SharedString::from(short_date(d)))
                            }),
                    ),
            );
        }
    }

    let left = div()
        .w(px(SIDEBAR_WIDTH))
        .flex_shrink_0()
        .min_h_0()
        .border_r_1()
        .border_color(t.border_subtle)
        .flex()
        .flex_col()
        .child(list_scroll);

    let selected = repo
        .selected_release
        .and_then(|id| repo.releases.iter().find(|r| r.id == id))
        .or_else(|| repo.releases.first());
    let right = if let Some(rel) = selected {
        let url = rel.html_url.clone();
        let mut scroll = div()
            .id("gh-wb-release-detail")
            .flex_1()
            .min_h_0()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .overflow_y_scrollbar();
        scroll = scroll.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.text)
                                .child(SharedString::from(
                                    rel.name.clone().unwrap_or_else(|| rel.tag_name.clone()),
                                )),
                        )
                        .child(chip(rel.tag_name.clone(), t.accent))
                        .when(rel.is_prerelease, |el| {
                            el.child(chip("Pre-release", t.warn))
                        })
                        .when(rel.is_draft, |el| el.child(chip("Draft", t.dim))),
                )
                .child(icon_action(
                    "gh-rel-open-browser",
                    IconName::ExternalLink,
                    "在浏览器中打开 Release",
                    t.dim,
                    t,
                    move |_, _, cx| cx.open_url(&url),
                )),
        );
        if !rel.assets.is_empty() {
            let mut assets = div().flex().flex_col().gap_1();
            for a in &rel.assets {
                let dl = a.browser_download_url.clone();
                assets = assets.child(
                    div()
                        .px_2()
                        .py_1p5()
                        .rounded(px(RADIUS_CHIP))
                        .border_1()
                        .border_color(t.border_subtle)
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_font_family())
                                .text_color(t.text)
                                .child(SharedString::from(a.name.clone())),
                        )
                        .child(
                            div()
                                .text_color(t.dim)
                                .child(SharedString::from(format_bytes(a.size_bytes))),
                        )
                        .child(
                            div()
                                .text_color(t.faint)
                                .child(SharedString::from(format!("{} ↓", a.download_count))),
                        )
                        .child(icon_action(
                            SharedString::from(format!("gh-rel-asset-{}", a.id)),
                            IconName::ExternalLink,
                            "打开下载链接",
                            t.accent,
                            t,
                            move |_, _, cx| cx.open_url(&dl),
                        )),
                );
            }
            scroll = scroll.child(assets);
        }
        if !rel.body.trim().is_empty() {
            scroll = scroll.child(
                div()
                    .p_3()
                    .rounded(px(RADIUS_CONTROL))
                    .bg(t.surface_subtle)
                    .child(host.render(format!("gh-md-rel-{}", rel.id), &rel.body, t)),
            );
        }
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(scroll)
    } else {
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(state_hint("选择左侧 Release 查看资产与说明", t))
    };

    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_row()
        .overflow_hidden()
        .child(left)
        .child(right)
        .into_any_element()
}
