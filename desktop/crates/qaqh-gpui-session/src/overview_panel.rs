//! 右侧统一弹簧 Overview 抽屉（`Git | 文件 | 预览`）：
//! 复用 `CodePanel` 的抽屉尺寸/动效与 `sample_split_drawer`，不造第四栏，
//! 与右侧 `inspector_dock`（团队任务）通过 `SidePanelOpenChanged` 互斥展开。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Entity, Window, div, px};
use qaqh_gpui_kit::kit::{
    RADIUS_CHIP, RADIUS_STAGE, segmented_item, segmented_strip, shadow_stage,
};
use qaqh_gpui_kit::motion::{sample_split_drawer, wrap_split_drawer};
use qaqh_gpui_kit::settings::Typography;
use qaqh_gpui_kit::theme::Palette;

use crate::code_panel::DrawerTab;
use crate::store::SessionStore;

/// Overview 抽屉 UI 专属惰性控件状态（与传输状态机解耦）。
#[derive(Default)]
pub struct OverviewState {
    pub commit_input: Option<Entity<TextareaState>>,
    pub fs_editor: Option<(String, Entity<TextareaState>)>,
}

impl SessionStore {
    /// 刷新 Git 状态与当前选中 Diff（跳过未追踪文件）。
    pub fn refresh_git_view(&mut self) {
        self.git_state.refresh_status(&self.session_id, &self.requests);
        if !self.git_state.selected_is_untracked {
            let path = self.git_state.selected_path.clone();
            self.git_state
                .load_diff(&self.session_id, path, &self.requests);
        }
    }

    /// 选中 Git 改动列表中的一行：未追踪 `?` 文件切走 `FsRequest::ReadRange` 全文预览。
    pub fn select_git_file(&mut self, path: String, untracked: bool) {
        if untracked {
            self.git_state.select_untracked(path.clone());
            self.overview.fs_editor = None;
            self.workspace_fs
                .open_file(&self.session_id, &path, true, &self.requests);
        } else {
            self.git_state
                .load_diff(&self.session_id, Some(path), &self.requests);
        }
    }
}

pub fn render(
    store: &mut SessionStore,
    t: &Palette,
    ty: &Typography,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Option<Div> {
    let sibling_open = store.terminal_panel.open && !store.terminal_panel.modal_visible();
    let Some(sample) = sample_split_drawer(
        "code-panel-width",
        store.code_panel.is_open(),
        sibling_open,
        window,
        cx,
    ) else {
        store.code_panel.clear_view_when_closed();
        return None;
    };

    let tab = store.code_panel.tab;
    let wrap = store.code_panel.wrap();

    let tabs = segmented_strip(
        vec![
            segmented_item(
                "ov-tab-git",
                "Git",
                tab == DrawerTab::Git,
                t,
                cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_tab(store, DrawerTab::Git, cx);
                }),
            ),
            segmented_item(
                "ov-tab-files",
                "文件",
                tab == DrawerTab::Files,
                t,
                cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_tab(store, DrawerTab::Files, cx);
                }),
            ),
            segmented_item(
                "ov-tab-preview",
                "预览",
                tab == DrawerTab::Preview,
                t,
                cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_tab(store, DrawerTab::Preview, cx);
                }),
            ),
            segmented_item(
                "ov-tab-background",
                "后台",
                tab == DrawerTab::Background,
                t,
                cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_background(store, None, cx);
                }),
            ),
        ],
        t,
    );

    let header = div()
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
        .child(tabs)
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .child(
                    div()
                        .id("toggle-code-wrap")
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
                        })),
                )
                .child(
                    div()
                        .id("close-code-panel")
                        .size(px(24.))
                        .rounded(px(RADIUS_CHIP))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|style| style.bg(t.hover))
                        .tooltip(|window, cx| Tooltip::new("关闭概览面板").build(window, cx))
                        .child(
                            Icon::new(IconName::X)
                                .with_size(Size::XSmall)
                                .text_color(t.dim),
                        )
                        .on_click(cx.listener(|store, _, _, cx| {
                            crate::code_panel::close(store, cx);
                        })),
                ),
        );

    let body = match tab {
        DrawerTab::Git => crate::git_ui::render(store, sample.card_width, wrap, t, window, cx),
        DrawerTab::Files => {
            crate::workspace_fs_ui::render(store, sample.card_width, wrap, t, window, cx)
        }
        DrawerTab::Preview => crate::code_panel::render_preview_pane(store, t, ty, window, cx),
        DrawerTab::Background => {
            crate::terminal_panel::render_embedded(store, cx.entity(), t, cx)
        }
    };

    let card = div()
        .w(px(sample.card_width))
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
        .child(body);

    Some(wrap_split_drawer(sample, card.into_any_element(), cx))
}
