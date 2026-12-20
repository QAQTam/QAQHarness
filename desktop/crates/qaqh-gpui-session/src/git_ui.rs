//! Overview 抽屉「Git」页签 UI（严格对齐后端真实语义，零假功能）：
//! - 单一平铺改动文件列表（无 Staged / Unstaged 假分组、无复选框、无 Discard）；
//! - 点击已追踪文件 → `GitxRequest::Diff { path: Some(..) }`；
//! - 点击未追踪 `?` 文件 → 切走 `FsRequest::ReadRange` 只读全文预览；
//! - 底栏诚实文案「全部提交」（后端为 `git add --all && git commit -m`），失败保留草稿原文报错；
//! - 顶部点分支名可查看/跳转 Worktrees（无创建/删除按钮）；
//! - 抽屉宽度 ≥ 480px 左右分栏，窄宽度自动退化为顶部水平文件条 + 下方 diff。

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, Context, Div, Entity, FontWeight, SharedString, Window, div, px,
};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL, RADIUS_POPOVER, shadow_popover, soft};
use qaqh_gpui_kit::motion::spring_chevron;
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{GitFileStatus, GitStatus, SessionId};

use crate::code_panel::{parse_diff, render_patch_body};
use crate::git_state::{
    GitDiffContent, branch_display, is_untracked, short_sha, status_badge_letter, untracked_count,
};
use crate::store::{SessionNavEvent, SessionStore};

/// 渲染 Git 页签主体。
pub fn render(
    store: &mut SessionStore,
    card_width: f32,
    wrap: bool,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Div {
    let commit_input = ensure_commit_input(store, window, cx);
    let sync_draft = store.git_state.commit_draft.clone();
    if store.git_state.commit_error.is_none()
        && sync_draft.is_empty()
        && !store.git_state.commit_pending
        && store.git_state.last_commit_sha.is_some()
        && !commit_input.read(cx).value().is_empty()
    {
        commit_input.update(cx, |state, cx| state.set_value("", window, cx));
    }

    let summary_bar = render_summary_bar(store, t, cx);
    let main_body = if card_width >= 480.0 {
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_row()
            .child(render_file_rail(store, t, cx))
            .child(render_detail_pane(store, wrap, t, cx))
    } else {
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(render_file_strip(store, t, cx))
            .child(render_detail_pane(store, wrap, t, cx))
    };

    let commit_bar = render_commit_bar(store, &commit_input, t, cx);

    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .child(summary_bar)
        .child(main_body)
        .child(commit_bar)
}

fn ensure_commit_input(
    store: &mut SessionStore,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Entity<TextareaState> {
    if let Some(existing) = store.overview.commit_input.clone() {
        return existing;
    }
    let draft = store.git_state.commit_draft.clone();
    let entity = cx.new(|cx| {
        let mut state = TextareaState::new(window, cx)
            .auto_grow(1, 4)
            .placeholder("提交说明（将提交全部改动，含未追踪文件）…");
        if !draft.is_empty() {
            state.set_value(draft.as_str(), window, cx);
        }
        state
    });
    store.overview.commit_input = Some(entity.clone());
    entity
}

fn render_summary_bar(
    store: &SessionStore,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let status = store.git_state.status.as_ref();
    let loading = store.git_state.status_loading;
    let err = store.git_state.status_error.clone();
    let branch_label = status
        .map(branch_display)
        .unwrap_or_else(|| if loading { "读取中…".into() } else { "未读取".into() });
    let dirty = status.is_some_and(|s| s.dirty);
    let ahead_behind = status.and_then(|s| match (s.ahead, s.behind) {
        (Some(a), Some(b)) if a > 0 || b > 0 => Some(format!("↑{a} ↓{b}")),
        (Some(a), None) if a > 0 => Some(format!("↑{a}")),
        (None, Some(b)) if b > 0 => Some(format!("↓{b}")),
        _ => None,
    });
    let no_upstream = status.is_some_and(|s| s.upstream.is_none());

    let branch_popover = render_worktree_popover(store, branch_label, dirty, t, cx);

    let mut bar = div()
        .w_full()
        .flex_shrink_0()
        .px_3()
        .py_2()
        .bg(t.surface_subtle)
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .flex_col()
        .gap_1()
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
                        .gap_2()
                        .min_w_0()
                        .child(branch_popover)
                        .when(dirty, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(soft(t.warn, 0.14))
                                    .text_xs()
                                    .text_color(t.warn)
                                    .child("未提交"),
                            )
                        })
                        .when(!dirty && status.is_some(), |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(t.ok)
                                    .child("干净"),
                            )
                        })
                        .children(ahead_behind.map(|ab| {
                            div()
                                .flex_shrink_0()
                                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                .text_xs()
                                .text_color(t.dim)
                                .child(SharedString::from(ab))
                        }))
                        .when(no_upstream && status.is_some(), |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(t.faint)
                                    .child("无上游"),
                            )
                        }),
                )
                .child(
                    div()
                        .id("git-refresh-btn")
                        .size(px(24.))
                        .rounded(px(RADIUS_CHIP))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|el| el.bg(t.hover))
                        .tooltip(|window, cx| Tooltip::new("刷新 Git 状态与差异").build(window, cx))
                        .on_click(cx.listener(|store, _, _, cx| {
                            store.refresh_git_view();
                            cx.notify();
                        }))
                        .child(
                            Icon::new(IconName::RefreshCw)
                                .with_size(Size::XSmall)
                                .text_color(if loading { t.accent } else { t.dim }),
                        ),
                ),
        );

    if let Some(error) = err {
        bar = bar.child(
            div()
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CONTROL))
                .bg(soft(t.bad, 0.10))
                .border_1()
                .border_color(soft(t.bad, 0.28))
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(error)),
        );
    }
    bar
}

/// 顶部/Composer 复用的只读 Worktrees Popover。
pub fn render_worktree_popover(
    store: &SessionStore,
    branch_label: String,
    dirty: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let weak = cx.weak_entity();
    let palette = *t;
    let worktrees = store.git_state.worktrees.clone();
    let worktrees_loading = store.git_state.worktrees_loading;
    let worktrees_error = store.git_state.worktrees_error.clone();
    let current_sid = store.session_id.clone();

    let trigger = Button::new("git-branch-trigger")
        .with_size(Size::XSmall)
        .rounded(ButtonRounded::Size(px(RADIUS_CHIP)))
        .compact()
        .dropdown_caret(true)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(palette.card)
                .foreground(palette.text)
                .hover(palette.hover)
                .active(palette.selected),
        )
        .icon(
            Icon::new(IconName::GitBranch)
                .with_size(Size::XSmall)
                .text_color(if dirty { palette.warn } else { palette.accent }),
        )
        .label(branch_label)
        .tooltip("查看/切换托管工作树")
        .on_click(cx.listener(|store, _, _, cx| {
            store.git_state.refresh_worktrees(&store.session_id, &store.requests);
            cx.notify();
        }));

    Popover::new("git-worktrees-popover")
        .anchor(Anchor::TopLeft)
        .appearance(false)
        .trigger(trigger)
        .content(move |_, _, _| {
            render_worktrees_popover_body(
                &weak,
                &current_sid,
                worktrees.as_deref(),
                worktrees_loading,
                worktrees_error.as_deref(),
                &palette,
            )
        })
        .into_any_element()
}

/// 供 `composer_git.rs` 与 `git_ui.rs` 共用的 Worktrees Popover 列表体。
pub(crate) fn render_worktrees_popover_body(
    weak: &gpui_kit::WeakEntity<SessionStore>,
    current_sid: &SessionId,
    worktrees: Option<&[qaqh_protocol::WorktreeView]>,
    loading: bool,
    error: Option<&str>,
    t: &Palette,
) -> Div {
    let mut body = div()
        .w(px(290.))
        .max_h(px(280.))
        .p_2()
        .rounded(px(RADIUS_POPOVER))
        .bg(t.card)
        .border_1()
        .border_color(t.border_subtle)
        .shadow(shadow_popover(t))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .px_2()
                .pb_1()
                .border_b_1()
                .border_color(t.border_subtle)
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    Icon::new(IconName::GitFork)
                        .with_size(Size::XSmall)
                        .text_color(t.accent),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child("工作树（只读）"),
                ),
        );

    if let Some(err) = error {
        return body.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(err.to_owned())),
        );
    }
    if loading && worktrees.is_none() {
        return body.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.dim)
                .child("正在读取工作树…"),
        );
    }
    let Some(list) = worktrees.filter(|w| !w.is_empty()) else {
        return body.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.faint)
                .child("暂无托管 worktree"),
        );
    };

    for (idx, wt) in list.iter().enumerate() {
        let is_current = wt.session_id.as_ref() == Some(current_sid);
        let target_sid = wt.session_id.clone();
        let weak_click = weak.clone();
        let tail = wt
            .path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&wt.path)
            .to_owned();
        let badge = match &wt.session_id {
            Some(sid) if sid == current_sid => ("当前会话", t.ok),
            Some(_) => ("跳转会话", t.accent),
            None => ("空闲", t.faint),
        };
        let clickable = target_sid.is_some() && !is_current;
        body = body.child(
            div()
                .id(SharedString::from(format!("wt-row-{idx}")))
                .px_2()
                .py_1p5()
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .when(is_current, |el| el.bg(t.accent_soft))
                .when(clickable, |el| {
                    el.cursor_pointer().hover(|s| s.bg(t.hover)).on_click(
                        move |_, _, cx| {
                            if let Some(session_id) = target_sid.clone() {
                                let _ = weak_click.update(cx, |_, cx| {
                                    cx.emit(SessionNavEvent::OpenSession {
                                        session_id,
                                        fly_from_session: None,
                                    });
                                });
                            }
                        },
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text)
                                .child(SharedString::from(wt.branch.clone())),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(10.))
                                .text_color(t.faint)
                                .child(SharedString::from(tail)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(10.))
                        .text_color(badge.1)
                        .child(badge.0),
                ),
        );
    }
    body
}

fn badge_color(letter: &'static str, t: &Palette) -> gpui_kit::Hsla {
    match letter {
        "A" | "?" => t.ok,
        "D" | "U" => t.bad,
        "R" | "C" => t.accent,
        _ => t.warn,
    }
}

fn render_file_rail(
    store: &SessionStore,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let files: Vec<GitFileStatus> = store
        .git_state
        .status
        .as_ref()
        .map(|s| s.files.clone())
        .unwrap_or_default();
    let unpushed = store
        .git_state
        .status
        .as_ref()
        .map(|s| s.unpushed.clone())
        .unwrap_or_default();
    let selected_path = store.git_state.selected_path.as_deref();
    let unpushed_open = store.git_state.unpushed_open;

    let mut list = div()
        .id("git-file-rail-scroll")
        .flex_1()
        .min_h_0()
        .p_1p5()
        .flex()
        .flex_col()
        .gap_0p5()
        .overflow_y_scrollbar();

    // 顶项：全部已追踪改动
    let all_active = selected_path.is_none();
    list = list.child(
        div()
            .id("git-file-all")
            .px_2()
            .py_1()
            .rounded(px(RADIUS_CHIP))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .when(all_active, |el| el.bg(t.accent_soft).text_color(t.accent))
            .when(!all_active, |el| {
                el.text_color(t.text).hover(|s| s.bg(t.hover))
            })
            .on_click(cx.listener(|store, _, _, cx| {
                store.git_state.load_diff(&store.session_id, None, &store.requests);
                cx.notify();
            }))
            .child(div().text_xs().font_weight(FontWeight::MEDIUM).child("全部改动"))
            .child(
                div()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .text_color(if all_active { t.accent } else { t.faint })
                    .child(SharedString::from(files.len().to_string())),
            ),
    );

    for (idx, file) in files.iter().enumerate() {
        let letter = status_badge_letter(file);
        let color = badge_color(letter, t);
        let active = selected_path == Some(file.path.as_str());
        let untracked = is_untracked(file);
        let path_for_click = file.path.clone();
        let full_tip = file.path.clone();
        let short_name = file.path.rsplit('/').next().unwrap_or(&file.path).to_owned();
        list = list.child(
            div()
                .id(SharedString::from(format!("git-file-row-{idx}")))
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CHIP))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_1p5()
                .when(active, |el| el.bg(t.accent_soft))
                .when(!active, |el| el.hover(|s| s.bg(t.hover)))
                .tooltip(move |window, cx| Tooltip::new(full_tip.clone()).build(window, cx))
                .on_click(cx.listener(move |store, _, _, cx| {
                    store.select_git_file(path_for_click.clone(), untracked);
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(12.))
                        .flex_shrink_0()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(letter),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(if active { t.text } else { t.dim })
                        .child(SharedString::from(short_name)),
                ),
        );
    }

    if !unpushed.is_empty() {
        list = list.child(
            div()
                .id("git-unpushed-toggle")
                .mt_2()
                .pt_1p5()
                .border_t_1()
                .border_color(t.border_subtle)
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CHIP))
                .cursor_pointer()
                .hover(|s| s.bg(t.hover))
                .flex()
                .items_center()
                .justify_between()
                .on_click(cx.listener(|store, _, _, cx| {
                    store.git_state.unpushed_open = !store.git_state.unpushed_open;
                    cx.notify();
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(format!("未推送 ({})", unpushed.len()))),
                )
                .child(spring_chevron(
                    "git-unpushed-chev",
                    unpushed_open,
                    t.faint,
                    false,
                )),
        );
        if unpushed_open {
            for (idx, commit) in unpushed.iter().enumerate() {
                let tip = format!("{} {}", commit.hash, commit.subject);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("git-unpushed-{idx}")))
                        .px_2()
                        .py_0p5()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                .text_size(px(10.))
                                .text_color(t.faint)
                                .child(SharedString::from(commit.hash.clone())),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(t.dim)
                                .child(SharedString::from(commit.subject.clone())),
                        ),
                );
            }
        }
    }

    div()
        .w(px(188.))
        .flex_shrink_0()
        .h_full()
        .min_h_0()
        .border_r_1()
        .border_color(t.border_subtle)
        .flex()
        .flex_col()
        .child(list)
}

fn render_file_strip(
    store: &SessionStore,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let files: Vec<GitFileStatus> = store
        .git_state
        .status
        .as_ref()
        .map(|s| s.files.clone())
        .unwrap_or_default();
    let selected_path = store.git_state.selected_path.as_deref();
    let all_active = selected_path.is_none();

    let mut strip = div()
        .id("git-narrow-strip")
        .h(px(36.))
        .w_full()
        .px_2p5()
        .flex()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .id("git-strip-all")
                .flex_shrink_0()
                .px_2()
                .py(px(3.))
                .rounded(px(RADIUS_CHIP))
                .text_xs()
                .cursor_pointer()
                .when(all_active, |el| el.bg(t.accent_soft).text_color(t.accent))
                .when(!all_active, |el| el.bg(t.card).text_color(t.dim))
                .on_click(cx.listener(|store, _, _, cx| {
                    store.git_state.load_diff(&store.session_id, None, &store.requests);
                    cx.notify();
                }))
                .child(SharedString::from(format!("全部 ({})", files.len()))),
        );

    for (idx, file) in files.iter().enumerate() {
        let letter = status_badge_letter(file);
        let color = badge_color(letter, t);
        let active = selected_path == Some(file.path.as_str());
        let untracked = is_untracked(file);
        let path_for_click = file.path.clone();
        let short_name = file.path.rsplit('/').next().unwrap_or(&file.path).to_owned();
        strip = strip.child(
            div()
                .id(SharedString::from(format!("git-strip-file-{idx}")))
                .flex_shrink_0()
                .px_2()
                .py(px(3.))
                .rounded(px(RADIUS_CHIP))
                .text_xs()
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_1()
                .when(active, |el| el.bg(t.accent_soft))
                .when(!active, |el| el.bg(t.card).hover(|s| s.bg(t.hover)))
                .on_click(cx.listener(move |store, _, _, cx| {
                    store.select_git_file(path_for_click.clone(), untracked);
                    cx.notify();
                }))
                .child(div().text_color(color).child(letter))
                .child(
                    div()
                        .text_color(if active { t.text } else { t.dim })
                        .child(SharedString::from(short_name)),
                ),
        );
    }

    div()
        .w_full()
        .flex_shrink_0()
        .bg(t.surface_subtle)
        .border_b_1()
        .border_color(t.border_subtle)
        .child(strip.overflow_x_scrollbar().id("git-narrow-strip-scroll"))
}

fn render_detail_pane(
    store: &SessionStore,
    wrap: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let header_text = match (
        store.git_state.selected_path.as_deref(),
        store.git_state.selected_is_untracked,
    ) {
        (Some(path), true) => format!("{path} · 未追踪新文件（全文预览）"),
        (Some(path), false) => format!("{path} · 相对 HEAD"),
        (None, _) => "全部已追踪改动 · 相对 HEAD".to_owned(),
    };

    let body: AnyElement = if store.git_state.selected_is_untracked {
        render_untracked_preview(store, wrap, t)
    } else {
        match &store.git_state.diff {
            None => div()
                .text_xs()
                .text_color(t.faint)
                .child("选择左侧文件或刷新查看差异")
                .into_any_element(),
            Some(GitDiffContent::Loading) => div()
                .text_xs()
                .text_color(t.dim)
                .child("正在读取差异…")
                .into_any_element(),
            Some(GitDiffContent::AwaitingBlob { len, .. }) => div()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(format!("正在拉取大差异对象（{len} B）…")))
                .into_any_element(),
            Some(GitDiffContent::Error(err)) => div()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(err.clone()))
                .into_any_element(),
            Some(GitDiffContent::Ready { text, truncated }) => {
                if text.trim().is_empty() {
                    let hint = if store.git_state.status.as_ref().is_some_and(|s| s.dirty) {
                        "无已追踪文本差异（可能仅含未追踪文件，可在左侧点击 ? 文件预览）"
                    } else {
                        "工作树干净，没有相对 HEAD 的改动"
                    };
                    div()
                        .text_xs()
                        .text_color(t.faint)
                        .child(hint)
                        .into_any_element()
                } else {
                    let patches = parse_diff(text);
                    if patches.is_empty() {
                        SelectableText::new("git-raw-diff", text.clone())
                            .selection_color(t.selection_wash)
                            .into_any_element()
                    } else {
                        let mut container = div().w_full().min_w_0().flex().flex_col().gap_3();
                        if *truncated {
                            container = container.child(
                                div()
                                    .px_2p5()
                                    .py_1()
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(soft(t.warn, 0.12))
                                    .text_xs()
                                    .text_color(t.warn)
                                    .child("差异过大，中间内容已省略"),
                            );
                        }
                        for (idx, patch) in patches.iter().enumerate() {
                            let (patch_el, _) =
                                render_patch_body(900_000, idx, patch, wrap, false, false, t, cx);
                            container = container.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .rounded(px(RADIUS_CHIP))
                                            .bg(t.surface_subtle)
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.text)
                                            .child(SharedString::from(patch.path.clone())),
                                    )
                                    .child(patch_el),
                            );
                        }
                        container.into_any_element()
                    }
                }
            }
        }
    };

    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .px_3()
                .py_1p5()
                .border_b_1()
                .border_color(t.border_subtle)
                .text_xs()
                .text_color(t.dim)
                .truncate()
                .child(SharedString::from(header_text)),
        )
        .child({
            let scroll = div()
                .id("git-diff-scroll")
                .flex_1()
                .min_h_0()
                .p_3()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .child(body);
            if wrap {
                scroll.overflow_y_scrollbar().into_any_element()
            } else {
                scroll.overflow_scrollbar().into_any_element()
            }
        })
}

fn render_untracked_preview(store: &SessionStore, _wrap: bool, t: &Palette) -> AnyElement {
    let Some(file) = store.workspace_fs.open_file.as_ref() else {
        return div()
            .text_xs()
            .text_color(t.faint)
            .child("正在准备未追踪文件预览…")
            .into_any_element();
    };
    if file.loading && file.bytes.is_empty() {
        return div()
            .text_xs()
            .text_color(t.dim)
            .child("正在读取未追踪文件…")
            .into_any_element();
    }
    if let Some(err) = &file.error {
        return div()
            .text_xs()
            .text_color(t.bad)
            .child(SharedString::from(err.clone()))
            .into_any_element();
    }
    if file.is_binary {
        return div()
            .text_xs()
            .text_color(t.warn)
            .child("二进制文件（含 NUL 字节），无法作为文本预览")
            .into_any_element();
    }
    let text = file.text_lossy().into_owned();
    let lang = file.path.rsplit('.').next();
    let lines: Vec<&str> = text.lines().collect();
    let spans = qaqh_gpui_render::highlight::highlight_lines(&lines, lang, t);
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .children(lines.iter().zip(spans).enumerate().map(|(i, (line, s))| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(40.))
                        .flex_shrink_0()
                        .text_color(t.faint)
                        .child((i + 1).to_string()),
                )
                .child(
                    SelectableText::new(
                        SharedString::from(format!("git-untracked-line-{i}")),
                        (*line).to_owned(),
                    )
                    .highlights(s)
                    .selection_color(t.selection_wash),
                )
        }))
        .into_any_element()
}

fn render_commit_bar(
    store: &SessionStore,
    commit_input: &Entity<TextareaState>,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let status: Option<&GitStatus> = store.git_state.status.as_ref();
    let dirty = status.is_some_and(|s| s.dirty);
    let untracked = status.map(untracked_count).unwrap_or(0);
    let pending = store.git_state.commit_pending;
    let draft_text = commit_input.read(cx).value().to_string();
    let can_submit = dirty && !pending && !draft_text.trim().is_empty();
    let input_for_submit = commit_input.clone();

    let mut bar = div()
        .w_full()
        .flex_shrink_0()
        .px_3()
        .py_2()
        .bg(t.surface_subtle)
        .border_t_1()
        .border_color(t.border_subtle)
        .flex()
        .flex_col()
        .gap_1p5();

    if let Some(error) = &store.git_state.commit_error {
        bar = bar.child(
            div()
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CONTROL))
                .bg(soft(t.bad, 0.10))
                .border_1()
                .border_color(soft(t.bad, 0.28))
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(error.clone())),
        );
    }

    bar = bar.child(
        div()
            .w_full()
            .rounded(px(RADIUS_CONTROL))
            .bg(t.card)
            .border_1()
            .border_color(t.border_subtle)
            .px_2()
            .py_1()
            .child(Textarea::new(commit_input).appearance(false).bordered(false)),
    );

    bar.child(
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
                    .when(untracked > 0, |el| {
                        el.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(RADIUS_CHIP))
                                .bg(soft(t.warn, 0.14))
                                .text_size(px(10.))
                                .text_color(t.warn)
                                .child(SharedString::from(format!("含 {untracked} 个未追踪文件"))),
                        )
                    })
                    .children(store.git_state.last_commit_sha.as_deref().map(|sha| {
                        div()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .text_color(t.ok)
                            .child(SharedString::from(format!("已提交 {}", short_sha(sha))))
                    })),
            )
            .child(
                div()
                    .id("git-commit-all-btn")
                    .px_3()
                    .py_1()
                    .rounded(px(RADIUS_CONTROL))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if can_submit { t.accent } else { soft(t.faint, 0.25) })
                    .text_color(if can_submit { t.on_accent } else { t.faint })
                    .when(can_submit, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(t.accent_hover))
                            .on_click(cx.listener(move |store, _, _, cx| {
                                let msg = input_for_submit.read(cx).value().to_string();
                                store.git_state.commit(&store.session_id, msg, &store.requests);
                                cx.notify();
                            }))
                    })
                    .child(if pending { "提交中…" } else { "全部提交" }),
            ),
    )
}
