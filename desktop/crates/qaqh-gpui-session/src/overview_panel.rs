//! 右侧统一弹簧抽屉：Overview 四页（`Git | 文件 | 预览 | 后台`），
//! GitHub 复用同一框但单独一页，不进入这些页签。
//! 与右侧 `inspector_dock`（团队任务）通过 `SidePanelOpenChanged` 互斥展开。

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::{HandleEdge, InteractiveElementExt as _, ResizeHandleState, resize_handle};
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Axis, Bounds, Context, Div, Empty, Entity, HighlightStyle, Pixels, Render, Task,
    Window, canvas, div, px,
};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, segmented_tab, sliding_segmented};
use qaqh_gpui_kit::motion::{
    TabSwitch, clamp_overview_ratio, sample_overview_drawer, tab_enter, wrap_split_drawer,
};
use qaqh_gpui_kit::settings::Typography;
use qaqh_gpui_kit::theme::Palette;

use crate::code_panel::DrawerTab;
use crate::store::SessionStore;

/// Overview 分隔条拖拽载荷（GPUI 按类型分发 `on_drag_move` / `on_drop`）。
#[derive(Clone, Copy)]
pub(crate) struct OverviewDrag;

struct OverviewDragGhost;

impl Render for OverviewDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// 单个 Diff 视图的高亮缓存键与各 Patch 高亮结果。
pub type CachedHighlightSpans = Arc<Vec<Vec<(Range<usize>, HighlightStyle)>>>;

pub struct DiffHighlightCache {
    pub diff_gen: u64,
    pub palette_key: u64,
    pub syntax_on: bool,
    pub expanded: bool,
    pub patches: HashMap<usize, (usize, CachedHighlightSpans)>,
}

pub struct UntrackedHighlightCache {
    pub path: String,
    pub byte_len: usize,
    pub palette_key: u64,
    pub syntax_on: bool,
    pub visible_lines: usize,
    pub spans: CachedHighlightSpans,
}

fn git_status_poll_active(store: &SessionStore) -> bool {
    let want = store.github.drawer_open
        || (store.code_panel.is_open() && store.code_panel.tab == DrawerTab::Git);
    want && !store.git_state.poll_paused
}

/// Git 状态轮询间隔（Overview 的 Git 页或 GitHub 单页展开时运行，收起即取消）。
const GIT_STATUS_POLL_INTERVAL: Duration = Duration::from_secs(10);

/// 抽屉当前显示的一页。收起动画期间保留最后一页，避免中途换成另一页。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DrawerFace {
    #[default]
    Overview,
    GitHub,
}

/// Overview 抽屉 UI 专属惰性控件状态（与传输状态机解耦）。
#[derive(Default)]
pub struct OverviewState {
    pub(crate) face: DrawerFace,
    pub commit_input: Option<Entity<TextareaState>>,
    pub worktree_branch_input: Option<Entity<InputState>>,
    pub fs_editor: Option<(String, Entity<TextareaState>)>,
    /// 用户拖定的 Overview 占比（`None` 时走黄金分割默认比例）。
    pub ratio: Option<f32>,
    pub dragging: bool,
    pub stage_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 手动覆盖当前 Diff / 未追踪预览的语法着色开关（`None` 时按 1000 行阈值自动决定）。
    pub diff_syntax_override: Option<bool>,
    /// 是否已展开超过 `DIFF_INITIAL_VISIBLE_ROWS` 的全部行。
    pub diff_expanded: bool,
    pub diff_highlight_cache: Option<DiffHighlightCache>,
    pub untracked_highlight_cache: Option<UntrackedHighlightCache>,
    pub tab_switch: TabSwitch,
    git_poll_task: Option<Task<()>>,
}

pub(crate) fn drawer_index(tab: DrawerTab) -> i32 {
    match tab {
        DrawerTab::Git => 0,
        DrawerTab::Files => 1,
        DrawerTab::Preview => 2,
        DrawerTab::Background => 3,
    }
}

pub(crate) fn note_drawer(store: &mut SessionStore, next: DrawerTab) {
    let from = drawer_index(store.code_panel.tab);
    let to = drawer_index(next);
    if from != to {
        store.overview.tab_switch.note(from, to);
    }
}

impl SessionStore {
    /// 记录对话区 + Overview 行的真实布局矩形，供分隔条拖拽与比例计算使用。
    pub(crate) fn overview_stage_probe(&self) -> AnyElement {
        let slot = Rc::clone(&self.overview.stage_bounds);
        div()
            .absolute()
            .inset_0()
            .child(
                canvas(
                    move |bounds, _, _| {
                        slot.set(Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            )
            .into_any_element()
    }

    pub(crate) fn update_overview_drag(&mut self, pointer_x: Pixels, cx: &mut Context<Self>) {
        let Some(bounds) = self.overview.stage_bounds.get() else {
            return;
        };
        let available =
            (f32::from(bounds.size.width) - 8.0).max(qaqh_gpui_kit::motion::MIN_OVERVIEW_WIDTH);
        let right = f32::from(bounds.origin.x + bounds.size.width);
        let desired_width = right - f32::from(pointer_x);
        let ratio = clamp_overview_ratio(desired_width, available);
        if self.overview.dragging
            && self
                .overview
                .ratio
                .is_some_and(|prev| (prev - ratio).abs() < 0.0005)
        {
            return;
        }
        self.overview.dragging = true;
        self.overview.ratio = Some(ratio);
        cx.notify();
    }

    pub(crate) fn finish_overview_drag(&mut self, cx: &mut Context<Self>) {
        if !self.overview.dragging {
            return;
        }
        self.overview.dragging = false;
        let ratio = self.overview.ratio;
        cx.emit(crate::store::SessionNavEvent::OverviewRatioChanged { ratio });
        cx.notify();
    }

    pub(crate) fn reset_overview_ratio(&mut self, cx: &mut Context<Self>) {
        self.overview.dragging = false;
        if self.overview.ratio.is_none() {
            return;
        }
        self.overview.ratio = None;
        cx.emit(crate::store::SessionNavEvent::OverviewRatioChanged { ratio: None });
        cx.notify();
    }
}

impl SessionStore {
    /// 重置当前 Diff / 未追踪预览的展开与高亮缓存（切换文件或显式加载新 Diff 时调用）。
    pub fn reset_git_view_caches(&mut self) {
        self.overview.diff_syntax_override = None;
        self.overview.diff_expanded = false;
        self.overview.diff_highlight_cache = None;
        self.overview.untracked_highlight_cache = None;
    }

    /// 刷新 Git 状态；仅当用户已显式选中文件或「全部改动」时才重拉 Diff。
    pub fn refresh_git_view(&mut self) {
        self.git_state
            .refresh_status(&self.session_id, &self.requests);
        self.git_sync
            .refresh_remotes(&self.session_id, &self.requests);
        self.git_sync
            .refresh_auth_grants(&self.session_id, &self.requests);
        if self.git_state.has_tracked_selection() {
            let path = self.git_state.selected_path.clone();
            self.reset_git_view_caches();
            self.git_state
                .load_diff(&self.session_id, path, &self.requests);
        }
    }

    /// 选中 Git 改动列表中的一行：未追踪 `?` 文件切走 `FsRequest::ReadRange` 全文预览。
    pub fn select_git_file(&mut self, path: String, untracked: bool) {
        self.reset_git_view_caches();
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

    /// 维护 Git 页签 10s Status 轮询任务（收起或切走页签立即 drop 取消，零后台空转）。
    fn sync_git_poll_task(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active {
            self.overview.git_poll_task = None;
            return;
        }
        if self.overview.git_poll_task.is_some() {
            return;
        }
        let weak = cx.weak_entity();
        self.overview.git_poll_task = Some(cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(GIT_STATUS_POLL_INTERVAL)
                    .await;
                let keep_going = weak
                    .update(cx, |store, _| {
                        let still_active = git_status_poll_active(store);
                        if !still_active {
                            store.overview.git_poll_task = None;
                            return false;
                        }
                        if !store.git_state.status_loading
                            && (store.code_panel.cwd.is_some()
                                || store.code_panel.local_root().is_some())
                        {
                            store
                                .git_state
                                .refresh_status(&store.session_id, &store.requests);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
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
    if store.overview.dragging && !cx.has_active_drag() {
        store.finish_overview_drag(cx);
    }
    let github_open = store.github.drawer_open;
    let overview_open = store.code_panel.is_open();
    if github_open {
        store.overview.face = DrawerFace::GitHub;
    } else if overview_open {
        store.overview.face = DrawerFace::Overview;
    }
    let face = store.overview.face;
    store.sync_git_poll_task(git_status_poll_active(store), cx);
    store.sync_github_pulse(github_open, cx);

    let container_width = store.overview.stage_bounds.get().map(|bounds| {
        (f32::from(bounds.size.width) - 8.0).max(qaqh_gpui_kit::motion::MIN_OVERVIEW_WIDTH)
    });
    let Some(sample) = sample_overview_drawer(
        "code-panel-width",
        overview_open || github_open,
        sibling_open,
        store.overview.ratio,
        store.overview.dragging,
        container_width,
        window,
        cx,
    ) else {
        store.code_panel.clear_view_when_closed();
        return None;
    };

    let wrap = store.code_panel.wrap();
    let card_width = sample.card_width;
    let (header, body) = match face {
        DrawerFace::GitHub => github_pane(store, card_width, wrap, t, window, cx),
        DrawerFace::Overview => overview_pane(store, card_width, wrap, t, ty, window, cx),
    };
    let card = crate::drawer_frame::card(card_width, header, body, t);
    let wrapper = wrap_split_drawer(sample, card.into_any_element(), cx).relative();
    if !(overview_open || github_open) || sibling_open {
        return Some(wrapper);
    }

    let hover_pill = t.dim;
    let active_pill = t.accent;
    let handle = resize_handle("overview-resize-handle", Axis::Horizontal)
        .inside(HandleEdge::Leading)
        .with_appearance(Rc::new(move |ctx, _, _| {
            let pill = match ctx.state() {
                ResizeHandleState::Idle => None,
                ResizeHandleState::Hovered => Some((px(36.), hover_pill, 0.45)),
                ResizeHandleState::Pressed => Some((px(48.), active_pill, 0.75)),
                ResizeHandleState::Dragging => Some((px(64.), active_pill, 0.95)),
            };
            Some(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(pill.map(|(height, color, opacity)| {
                        div()
                            .w(px(3.))
                            .h(height)
                            .rounded_full()
                            .bg(color)
                            .opacity(opacity)
                    }))
                    .into_any_element(),
            )
        }))
        .on_double_click(cx.listener(|store, _, _, cx| {
            store.reset_overview_ratio(cx);
        }))
        .on_drag(OverviewDrag, |_, _, _, cx| cx.new(|_| OverviewDragGhost));

    Some(wrapper.child(handle))
}

fn github_pane(
    store: &mut SessionStore,
    card_width: f32,
    wrap: bool,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> (AnyElement, AnyElement) {
    let expand = div()
        .id("expand-github-workbench")
        .size(px(24.))
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .tooltip(|window, cx| Tooltip::new("在 GitHub 工作台展开").build(window, cx))
        .child(
            Icon::new(IconName::Maximize2)
                .with_size(Size::XSmall)
                .text_color(t.dim),
        )
        .on_click(cx.listener(|store, _, _, cx| {
            crate::github::drawer::close(store, cx);
            cx.emit(crate::store::SessionNavEvent::OpenGitHubWorkbench);
        }));
    let tools = div()
        .flex()
        .items_center()
        .gap_1p5()
        .flex_shrink_0()
        .child(expand)
        .child(crate::drawer_frame::tools(
            wrap,
            "close-github-drawer",
            "关闭 GitHub",
            t,
            cx,
            crate::github::drawer::close,
        ))
        .into_any_element();
    let header = crate::drawer_frame::header(github_mark(t).into_any_element(), tools, t);
    let body =
        crate::github::page::render(store, card_width, wrap, t, window, cx).into_any_element();
    (header.into_any_element(), body)
}

fn github_mark(t: &Palette) -> Div {
    div().h(px(24.)).flex().items_center().child(
        Icon::new(IconName::Github)
            .with_size(Size::XSmall)
            .text_color(t.text),
    )
}

fn overview_pane(
    store: &mut SessionStore,
    card_width: f32,
    wrap: bool,
    t: &Palette,
    ty: &Typography,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> (AnyElement, AnyElement) {
    let tab = store.code_panel.tab;
    let slots = store.overview.tab_switch.slots.clone();
    let active = drawer_index(tab) as usize;
    let raised = slots.local(active).is_none();
    let tabs = sliding_segmented(
        "overview-tabs",
        &slots,
        active,
        vec![
            segmented_tab(
                "ov-tab-git",
                "Git",
                tab == DrawerTab::Git,
                raised,
                &slots,
                0,
                t,
                cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_tab(store, DrawerTab::Git, cx);
                }),
            ),
            segmented_tab(
                "ov-tab-files",
                "文件",
                tab == DrawerTab::Files,
                raised,
                &slots,
                1,
                t,
                cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_tab(store, DrawerTab::Files, cx);
                }),
            ),
            segmented_tab(
                "ov-tab-preview",
                "预览",
                tab == DrawerTab::Preview,
                raised,
                &slots,
                2,
                t,
                cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_tab(store, DrawerTab::Preview, cx);
                }),
            ),
            segmented_tab(
                "ov-tab-background",
                "后台",
                tab == DrawerTab::Background,
                raised,
                &slots,
                3,
                t,
                cx.listener(|store, _, _, cx| {
                    crate::code_panel::open_background(store, None, cx);
                }),
            ),
        ],
        t,
        window,
        cx,
    );
    let tools = crate::drawer_frame::tools(
        wrap,
        "close-code-panel",
        "关闭概览面板",
        t,
        cx,
        crate::code_panel::close,
    )
    .into_any_element();
    let header = crate::drawer_frame::header(tabs.into_any_element(), tools, t);
    let raw = match tab {
        DrawerTab::Git => crate::git_ui::render(store, card_width, wrap, t, window, cx),
        DrawerTab::Files => {
            crate::workspace_fs_ui::render(store, card_width, wrap, t, ty, window, cx)
        }
        DrawerTab::Preview => crate::code_panel::render_preview_pane(store, t, ty, window, cx),
        DrawerTab::Background => crate::terminal_panel::render_embedded(store, cx.entity(), t, cx),
    };
    let epoch = store.overview.tab_switch.epoch;
    let dir = store.overview.tab_switch.dir;
    let body = if tab == DrawerTab::Background {
        raw.into_any_element()
    } else {
        tab_enter(
            format!("overview-body-{epoch}"),
            dir,
            true,
            raw.into_any_element(),
            window,
            cx,
        )
    };
    (header.into_any_element(), body)
}
