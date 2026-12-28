//! Composer 右下角工作区 + Git 分支胶囊（升级原静态 `workspace_tail()` 胶囊）。
//!
//! 交互分工：
//! - 点击目录名 → 打开 Overview 抽屉并切到 `文件` 页签；
//! - 点击分支名 → 弹轻量只读 Worktrees Popover（切换/查看会话绑定）；
//! - 点击脏态圆点 / `↑↓` → 打开 Overview 抽屉并切到 `Git` 页签；
//! - 窄窗口优先截断分支名与隐藏冗余计数，保住 `⎇ branch ●`。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, AnyElement, Context, SharedString, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, soft};
use qaqh_gpui_kit::theme::Palette;

use crate::code_panel::DrawerTab;
use crate::git_state::branch_display;
use crate::store::SessionStore;

pub fn render(
    store: &SessionStore,
    cx: &mut Context<SessionStore>,
    t: &Palette,
) -> Option<AnyElement> {
    let tail = store.workspace_tail();
    let status = store.git_state.status.as_ref();
    if tail.is_none() && status.is_none() {
        return None;
    }

    let palette = *t;
    let folder_chip = tail.map(|name| {
        div()
            .id("composer-ws-files")
            .px_2()
            .py_0p5()
            .rounded(px(RADIUS_CHIP))
            .bg(palette.surface_subtle)
            .flex()
            .items_center()
            .gap_1()
            .text_xs()
            .text_color(palette.dim)
            .cursor_pointer()
            .hover(|el| el.bg(palette.hover).text_color(palette.text))
            .tooltip(|window, cx| Tooltip::new("在概览面板中浏览工作区文件").build(window, cx))
            .on_click(cx.listener(|store, _, _, cx| {
                crate::code_panel::open_tab(store, DrawerTab::Files, cx);
            }))
            .child(
                Icon::new(IconName::Folder)
                    .with_size(Size::XSmall)
                    .text_color(palette.dim),
            )
            .child(
                div()
                    .max_w(px(120.))
                    .truncate()
                    .child(SharedString::from(name)),
            )
    });

    let branch_chip = status.map(|st| {
        let label = branch_display(st);
        let dirty = st.dirty;
        let file_count = st.files.len();
        let ab = match (st.ahead, st.behind) {
            (Some(a), Some(b)) if a > 0 || b > 0 => Some(format!("↑{a} ↓{b}")),
            (Some(a), None) if a > 0 => Some(format!("↑{a}")),
            (None, Some(b)) if b > 0 => Some(format!("↓{b}")),
            _ => None,
        };
        let weak = cx.weak_entity();
        let current_sid = store.session_id.clone();
        let worktrees = store.git_state.worktrees.clone();
        let worktrees_loading = store.git_state.worktrees_loading;
        let worktrees_error = store.git_state.worktrees_error.clone();

        let branch_trigger = Button::new("composer-git-branch")
            .with_size(Size::XSmall)
            .rounded(ButtonRounded::Size(px(RADIUS_CHIP)))
            .compact()
            .dropdown_caret(true)
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(palette.surface_subtle)
                    .foreground(palette.dim)
                    .hover(palette.hover)
                    .active(palette.selected),
            )
            .icon(
                Icon::new(IconName::GitBranch)
                    .with_size(Size::XSmall)
                    .text_color(if dirty { palette.warn } else { palette.dim }),
            )
            .label(label)
            .tooltip("查看/切换托管工作树")
            .on_click(cx.listener(|store, _, _, cx| {
                store
                    .git_state
                    .refresh_worktrees(&store.session_id, &store.requests);
                cx.notify();
            }));

        let popover = Popover::new("composer-worktrees-popover")
            .anchor(Anchor::BottomRight)
            .appearance(false)
            .trigger(branch_trigger)
            .content(move |_, _, _| {
                crate::git_ui::render_worktrees_popover_body(
                    &weak,
                    &current_sid,
                    worktrees.as_deref(),
                    worktrees_loading,
                    worktrees_error.as_deref(),
                    &palette,
                )
            });

        let dirty_or_ab = (dirty || ab.is_some()).then(|| {
            let tip = if dirty && file_count > 0 {
                format!("{file_count} 个未提交改动（点击打开 Git 面板）")
            } else if dirty {
                "工作树有未提交改动（点击打开 Git 面板）".to_owned()
            } else {
                "点击打开 Git 面板".to_owned()
            };
            div()
                .id("composer-git-open-overview")
                .flex()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded(px(RADIUS_CHIP))
                .cursor_pointer()
                .hover(|el| el.bg(soft(palette.accent, 0.14)))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_tab(store, DrawerTab::Git, cx);
                }))
                .when(dirty, |el| {
                    el.child(div().size(px(6.)).rounded_full().bg(palette.warn))
                })
                .children(ab.map(|text| {
                    div()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_size(px(10.))
                        .text_color(palette.dim)
                        .child(SharedString::from(text))
                }))
        });

        div()
            .flex()
            .items_center()
            .rounded(px(RADIUS_CHIP))
            .bg(palette.surface_subtle)
            .child(popover)
            .children(dirty_or_ab)
    });

    Some(
        div()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .children(folder_chip)
            .children(branch_chip)
            .into_any_element(),
    )
}
