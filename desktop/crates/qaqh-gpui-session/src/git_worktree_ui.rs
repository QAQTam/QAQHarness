//! 分支切换与 Worktree 管理 Popover（供 `composer_git.rs` 与 `git_ui.rs` 共用）。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, Context, Div, Entity, FontWeight, SharedString, WeakEntity, Window, div, px,
};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL, RADIUS_POPOVER, shadow_popover, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{GitBranchView, SessionId, WorktreeView};

use crate::store::{SessionNavEvent, SessionStore};

pub(crate) fn ensure_worktree_branch_input(
    store: &mut SessionStore,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Entity<InputState> {
    if let Some(existing) = store.overview.worktree_branch_input.clone() {
        if store.git_state.take_worktree_draft_clear() {
            existing.update(cx, |state, cx| state.set_value("", window, cx));
        }
        return existing;
    }
    let entity = cx.new(|cx| InputState::new(window, cx).placeholder("新分支名…"));
    store.overview.worktree_branch_input = Some(entity.clone());
    entity
}

/// 顶部 Git 面板与 Composer 复用的分支 / Worktree 管理 Popover。
pub fn render_worktree_popover(
    popover_id: &'static str,
    trigger_id: &'static str,
    anchor: Anchor,
    branch_label: String,
    trigger_bg: gpui_kit::Hsla,
    trigger_fg: gpui_kit::Hsla,
    icon_color: gpui_kit::Hsla,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let weak = cx.weak_entity();
    let palette = *t;

    let trigger = Button::new(trigger_id)
        .with_size(Size::XSmall)
        .rounded(ButtonRounded::Size(px(RADIUS_CHIP)))
        .compact()
        .dropdown_caret(true)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(trigger_bg)
                .foreground(trigger_fg)
                .hover(palette.hover)
                .active(palette.selected),
        )
        .icon(
            Icon::new(IconName::GitBranch)
                .with_size(Size::XSmall)
                .text_color(icon_color),
        )
        .label(branch_label)
        .tooltip("切换本地分支 / 管理工作树")
        .on_click(cx.listener(|store, _, window, cx| {
            let _ = ensure_worktree_branch_input(store, window, cx);
            store
                .git_state
                .refresh_branches_and_worktrees(&store.session_id, &store.requests);
            cx.notify();
        }));

    Popover::new(popover_id)
        .anchor(anchor)
        .appearance(false)
        .trigger(trigger)
        .content(move |_, window, cx| {
            let snapshot = weak.read_with(cx, |store, _| PopoverSnapshot {
                current_sid: store.session_id.clone(),
                branches: store.git_state.branches.clone(),
                branches_loading: store.git_state.branches_loading,
                branches_error: store.git_state.branches_error.clone(),
                worktrees: store.git_state.worktrees.clone(),
                worktrees_loading: store.git_state.worktrees_loading,
                worktrees_error: store.git_state.worktrees_error.clone(),
                action_pending: store.git_state.worktree_action_pending,
                action_error: store.git_state.worktree_action_error.clone(),
                force_remove_candidate: store.git_state.force_remove_candidate.clone(),
                branch_input: store.overview.worktree_branch_input.clone(),
                pending_draft_clear: store.git_state.peek_worktree_draft_clear(),
            });
            let Ok(snap) = snapshot else {
                return div();
            };
            if snap.pending_draft_clear
                && let Some(input) = snap.branch_input.clone()
            {
                let _ = weak.update(cx, |store, cx| {
                    if store.git_state.take_worktree_draft_clear() {
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                });
            }
            render_popover_body(&weak, snap, window, cx, &palette)
        })
        .into_any_element()
}

struct PopoverSnapshot {
    current_sid: SessionId,
    branches: Option<Vec<GitBranchView>>,
    branches_loading: bool,
    branches_error: Option<String>,
    worktrees: Option<Vec<WorktreeView>>,
    worktrees_loading: bool,
    worktrees_error: Option<String>,
    action_pending: bool,
    action_error: Option<String>,
    force_remove_candidate: Option<String>,
    branch_input: Option<Entity<InputState>>,
    pending_draft_clear: bool,
}

fn path_tail(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

fn render_popover_body(
    weak: &WeakEntity<SessionStore>,
    snap: PopoverSnapshot,
    _window: &mut Window,
    _cx: &mut gpui_kit::App,
    t: &Palette,
) -> Div {
    let weak_refresh = weak.clone();
    let header = div()
        .px_2()
        .pb_1p5()
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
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
                        .child("分支与工作树"),
                ),
        )
        .child(
            div()
                .id("wt-popover-refresh")
                .size(px(22.))
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|el| el.bg(t.hover))
                .tooltip(|window, cx| Tooltip::new("刷新分支与工作树").build(window, cx))
                .on_click(move |_, _, cx| {
                    let _ = weak_refresh.update(cx, |store, cx| {
                        store
                            .git_state
                            .refresh_branches_and_worktrees(&store.session_id, &store.requests);
                        cx.notify();
                    });
                })
                .child(
                    Icon::new(IconName::RefreshCw)
                        .with_size(Size::XSmall)
                        .text_color(if snap.branches_loading || snap.worktrees_loading {
                            t.accent
                        } else {
                            t.dim
                        }),
                ),
        );

    let mut scroll = div()
        .id("wt-popover-scroll")
        .flex_1()
        .min_h_0()
        .max_h(px(340.))
        .flex()
        .flex_col()
        .gap_2()
        .overflow_y_scrollbar();

    // ─── 本地分支 ───
    scroll = scroll.child(render_branches_section(weak, &snap, t));

    // ─── 工作树（托管 + 手工非托管）───
    scroll = scroll.child(render_worktrees_section(weak, &snap, t));

    let mut body = div()
        .w(px(320.))
        .max_h(px(460.))
        .p_2()
        .rounded(px(RADIUS_POPOVER))
        .bg(t.card)
        .border_1()
        .border_color(t.border_subtle)
        .shadow(shadow_popover(t))
        .flex()
        .flex_col()
        .gap_2()
        .child(header);

    if let Some(error) = &snap.action_error {
        let force_id = snap.force_remove_candidate.clone();
        let weak_force = weak.clone();
        body = body.child(
            div()
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CONTROL))
                .bg(soft(t.bad, 0.10))
                .border_1()
                .border_color(soft(t.bad, 0.28))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_xs()
                        .text_color(t.bad)
                        .child(SharedString::from(error.clone())),
                )
                .children(force_id.map(|wt_id| {
                    div()
                        .id("wt-force-remove-btn")
                        .flex_shrink_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(RADIUS_CHIP))
                        .bg(soft(t.bad, 0.16))
                        .text_size(px(10.))
                        .text_color(t.bad)
                        .cursor_pointer()
                        .hover(|s| s.bg(soft(t.bad, 0.26)))
                        .tooltip(|window, cx| {
                            Tooltip::new("强制移除该脏工作树（未提交改动将丢失）").build(window, cx)
                        })
                        .on_click(move |_, _, cx| {
                            let target = wt_id.clone();
                            let _ = weak_force.update(cx, |store, cx| {
                                store.git_state.remove_worktree(
                                    &store.session_id,
                                    target,
                                    true,
                                    &store.requests,
                                );
                                cx.notify();
                            });
                        })
                        .child("强删")
                })),
        );
    }

    body = body.child(scroll);

    if let Some(input) = snap.branch_input {
        let weak_create = weak.clone();
        let input_for_click = input.clone();
        let pending = snap.action_pending;
        body = body.child(
            div()
                .pt_1p5()
                .border_t_1()
                .border_color(t.border_subtle)
                .flex()
                .items_center()
                .gap_1p5()
                .child(div().flex_1().min_w_0().child(Input::new(&input).small()))
                .child(
                    div()
                        .id("wt-create-submit")
                        .size(px(26.))
                        .flex_shrink_0()
                        .rounded(px(RADIUS_CONTROL))
                        .bg(t.accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(!pending, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.accent_hover))
                                .on_click(move |_, _, cx| {
                                    let name = input_for_click.read(cx).value().to_string();
                                    let _ = weak_create.update(cx, |store, cx| {
                                        store.git_state.create_worktree(
                                            &store.session_id,
                                            name,
                                            true,
                                            true,
                                            &store.requests,
                                        );
                                        cx.notify();
                                    });
                                })
                        })
                        .tooltip(|window, cx| {
                            Tooltip::new(
                                "基于当前 HEAD 新建分支并创建托管 worktree，同时绑定此会话",
                            )
                            .build(window, cx)
                        })
                        .child(
                            Icon::new(IconName::Plus)
                                .with_size(Size::XSmall)
                                .text_color(t.on_accent),
                        ),
                ),
        );
    }

    body
}

fn render_section_title(title: &'static str, t: &Palette) -> Div {
    div()
        .px_2()
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.faint)
        .child(title)
}

fn render_branches_section(
    weak: &WeakEntity<SessionStore>,
    snap: &PopoverSnapshot,
    t: &Palette,
) -> Div {
    let mut section = div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(render_section_title("本地分支", t));

    if let Some(err) = &snap.branches_error {
        return section.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(err.clone())),
        );
    }
    if snap.branches_loading && snap.branches.is_none() {
        return section.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.dim)
                .child("正在读取本地分支…"),
        );
    }
    let Some(branches) = snap.branches.as_deref().filter(|b| !b.is_empty()) else {
        return section.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.faint)
                .child("暂无本地分支"),
        );
    };

    for (idx, branch) in branches.iter().enumerate() {
        let name_tip = branch.name.clone();
        let name = branch.name.clone();
        let name_wt = branch.name.clone();
        let in_other_wt = branch.worktree_path.is_some();
        let can_switch = !branch.current && !in_other_wt && !snap.action_pending;
        let can_new_wt = !branch.current && !in_other_wt && !snap.action_pending;
        let weak_switch = weak.clone();
        let weak_wt = weak.clone();

        let meta = if let Some(path) = &branch.worktree_path {
            Some(format!("已在 {}", path_tail(path)))
        } else {
            branch.head_sha.clone()
        };

        let left = div()
            .id(SharedString::from(format!("git-branch-switch-{idx}")))
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .gap_1p5()
            .when(can_switch, |el| {
                el.cursor_pointer()
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("切换到分支 {name_tip}")).build(window, cx)
                    })
                    .on_click(move |_, _, cx| {
                        let target = name.clone();
                        let _ = weak_switch.update(cx, |store, cx| {
                            store.git_state.checkout_branch(
                                &store.session_id,
                                target,
                                &store.requests,
                            );
                            cx.notify();
                        });
                    })
            })
            .child(
                Icon::new(if branch.current {
                    IconName::Check
                } else {
                    IconName::GitBranch
                })
                .with_size(Size::XSmall)
                .text_color(if branch.current {
                    t.ok
                } else if in_other_wt {
                    t.faint
                } else {
                    t.dim
                }),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .font_weight(if branch.current {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if branch.current {
                        t.text
                    } else if in_other_wt {
                        t.faint
                    } else {
                        t.dim
                    })
                    .child(SharedString::from(branch.name.clone())),
            )
            .children(meta.map(|m| {
                div()
                    .flex_shrink_0()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_size(px(10.))
                    .text_color(t.faint)
                    .child(SharedString::from(m))
            }));

        section = section.child(
            div()
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_between()
                .gap_1p5()
                .when(branch.current, |el| el.bg(t.accent_soft))
                .when(can_switch, |el| el.hover(|s| s.bg(t.hover)))
                .child(left)
                .when(can_new_wt, |el| {
                    el.child(
                        div()
                            .id(SharedString::from(format!("git-branch-wt-{idx}")))
                            .size(px(20.))
                            .flex_shrink_0()
                            .rounded(px(RADIUS_CHIP))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(soft(t.accent, 0.14)))
                            .tooltip(|window, cx| {
                                Tooltip::new("在新建托管 worktree 中检出此分支并绑定会话")
                                    .build(window, cx)
                            })
                            .on_click(move |_, _, cx| {
                                let target = name_wt.clone();
                                let _ = weak_wt.update(cx, |store, cx| {
                                    store.git_state.create_worktree(
                                        &store.session_id,
                                        target,
                                        false,
                                        true,
                                        &store.requests,
                                    );
                                    cx.notify();
                                });
                            })
                            .child(
                                Icon::new(IconName::GitFork)
                                    .with_size(Size::XSmall)
                                    .text_color(t.accent),
                            ),
                    )
                }),
        );
    }

    section
}

fn render_worktrees_section(
    weak: &WeakEntity<SessionStore>,
    snap: &PopoverSnapshot,
    t: &Palette,
) -> Div {
    let mut section = div()
        .pt_1p5()
        .border_t_1()
        .border_color(t.border_subtle)
        .flex()
        .flex_col()
        .gap_0p5()
        .child(render_section_title("工作树", t));

    if let Some(err) = &snap.worktrees_error {
        return section.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(err.clone())),
        );
    }
    if snap.worktrees_loading && snap.worktrees.is_none() {
        return section.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.dim)
                .child("正在读取工作树…"),
        );
    }
    let Some(list) = snap.worktrees.as_deref().filter(|w| !w.is_empty()) else {
        return section.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.faint)
                .child("暂无额外 worktree"),
        );
    };

    for (idx, wt) in list.iter().enumerate() {
        let is_current = wt.session_id.as_ref() == Some(&snap.current_sid);
        let bound_other = wt.session_id.is_some() && !is_current;
        let tail = path_tail(&wt.path);
        let full_path = wt.path.clone();

        let status_label = if !wt.managed {
            ("手工", t.faint)
        } else if wt.missing_dir {
            ("缺失", t.bad)
        } else if is_current {
            ("当前", t.ok)
        } else if bound_other {
            ("其他会话", t.accent)
        } else {
            ("空闲", t.faint)
        };

        let weak_jump = weak.clone();
        let target_sid = wt.session_id.clone();
        let info = div()
            .id(SharedString::from(format!("wt-row-info-{idx}")))
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .tooltip(move |window, cx| Tooltip::new(full_path.clone()).build(window, cx))
            .when(bound_other, |el| {
                el.cursor_pointer().on_click(move |_, _, cx| {
                    if let Some(session_id) = target_sid.clone() {
                        let _ = weak_jump.update(cx, |_, cx| {
                            cx.emit(SessionNavEvent::OpenSession {
                                session_id,
                                fly_from_session: None,
                            });
                        });
                    }
                })
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text)
                            .child(SharedString::from(wt.branch.clone())),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .text_color(status_label.1)
                            .child(status_label.0),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(10.))
                    .text_color(t.faint)
                    .child(SharedString::from(tail)),
            );

        let mut actions = div().flex_shrink_0().flex().items_center().gap_1();
        if wt.managed {
            if let Some(wt_id) = wt.id.clone() {
                if is_current {
                    let weak_unbind = weak.clone();
                    actions = actions.child(
                        div()
                            .id(SharedString::from(format!("wt-unbind-{idx}")))
                            .size(px(20.))
                            .rounded(px(RADIUS_CHIP))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!snap.action_pending, |el| {
                                el.cursor_pointer().hover(|s| s.bg(t.hover)).on_click(
                                    move |_, _, cx| {
                                        let _ = weak_unbind.update(cx, |store, cx| {
                                            store.git_state.unbind_worktree(
                                                &store.session_id,
                                                &store.requests,
                                            );
                                            cx.notify();
                                        });
                                    },
                                )
                            })
                            .tooltip(|window, cx| {
                                Tooltip::new("解绑当前会话（回到主工作区）").build(window, cx)
                            })
                            .child(
                                Icon::new(IconName::Unlink)
                                    .with_size(Size::XSmall)
                                    .text_color(t.dim),
                            ),
                    );
                } else if !bound_other && !wt.missing_dir {
                    let weak_bind = weak.clone();
                    let bind_id = wt_id.clone();
                    actions = actions.child(
                        div()
                            .id(SharedString::from(format!("wt-bind-{idx}")))
                            .size(px(20.))
                            .rounded(px(RADIUS_CHIP))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!snap.action_pending, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(soft(t.accent, 0.14)))
                                    .on_click(move |_, _, cx| {
                                        let target = bind_id.clone();
                                        let _ = weak_bind.update(cx, |store, cx| {
                                            store.git_state.bind_worktree(
                                                &store.session_id,
                                                target,
                                                &store.requests,
                                            );
                                            cx.notify();
                                        });
                                    })
                            })
                            .tooltip(|window, cx| Tooltip::new("绑定到当前会话").build(window, cx))
                            .child(
                                Icon::new(IconName::Link)
                                    .with_size(Size::XSmall)
                                    .text_color(t.accent),
                            ),
                    );
                }

                if !bound_other {
                    let weak_rm = weak.clone();
                    actions = actions.child(
                        div()
                            .id(SharedString::from(format!("wt-remove-{idx}")))
                            .size(px(20.))
                            .rounded(px(RADIUS_CHIP))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!snap.action_pending, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(soft(t.bad, 0.14)))
                                    .on_click(move |_, _, cx| {
                                        let target = wt_id.clone();
                                        let _ = weak_rm.update(cx, |store, cx| {
                                            store.git_state.remove_worktree(
                                                &store.session_id,
                                                target,
                                                false,
                                                &store.requests,
                                            );
                                            cx.notify();
                                        });
                                    })
                            })
                            .tooltip(|window, cx| {
                                Tooltip::new("移除托管 worktree").build(window, cx)
                            })
                            .child(
                                Icon::new(IconName::Trash)
                                    .with_size(Size::XSmall)
                                    .text_color(t.bad),
                            ),
                    );
                }
            }
        }

        section = section.child(
            div()
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .when(is_current, |el| el.bg(t.accent_soft))
                .when(!is_current && bound_other, |el| el.hover(|s| s.bg(t.hover)))
                .child(info)
                .child(actions),
        );
    }

    section
}
