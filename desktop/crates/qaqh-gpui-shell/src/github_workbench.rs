//! 全屏 GitHub 工作台（`PrimarySection::GitHub` · `ADR-0095` / `ADR-0104`）：
//! 零工作区/零会话即可进入「我的 GitHub」账号主页（登录、筛选名下仓库、纯远端浏览、
//! 首次选目录记忆、MD3E 克隆授权与自动建会话），并可随时切回当前本地工作区视图。

use std::path::Path;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, Context, FontWeight, PathPromptOptions, SharedString, WeakEntity, Window,
    div, px,
};
use qaqh_gpui_kit::kit::RADIUS_CHIP;
use qaqh_gpui_kit::primitives::nav_pill;
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_session::github::account::{
    CloneRequestParams, PendingCloneChallenge, consume_auto_open_for_clone,
};
use qaqh_gpui_session::github::{
    AccountPageHooks, GitHubStatusIndicator, GitHubWorkbenchView, RepoListItem, render_account_page,
};
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    GitAuthGrantChallenge, GitAuthGrantMode, GitAuthGrantScope, SessionId, SessionRequest,
    WorkspaceCloneState, WorkspaceCloneView, WorkspaceEntry, WorkspaceRequest,
};

use crate::daemon::{DaemonStore, PrimarySection, clean_session_title};
use crate::pages::{popover_card, popover_option_row, popover_trigger};

pub(crate) fn on_enter(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    daemon
        .github_account
        .update(cx, |acc, cx| acc.check_auth(false, cx));
    let _ = daemon
        .requests
        .unbounded_send(BridgeRequest::Workspace(WorkspaceRequest::ListClones));
    ensure_view(daemon, cx);
    sync_active(daemon, cx);
}

pub(crate) fn on_clone_auth_required(
    daemon: &mut DaemonStore,
    challenge: GitAuthGrantChallenge,
    cx: &mut Context<DaemonStore>,
) {
    daemon.github_account.update(cx, |acc, cx| {
        if let Some(params) = acc.clone_draft.as_ref().map(|d| CloneRequestParams {
            url: d.repo.clone_url.clone(),
            target_dir: d.target_dir.clone(),
            branch: d.repo.default_branch.clone(),
            depth: if d.shallow { Some(1) } else { None },
            repo_name: d.repo.slug.repo().to_owned(),
        }) {
            acc.clone_challenge = Some(PendingCloneChallenge { params, challenge });
        } else if let Some(pending) = acc.clone_challenge.as_mut() {
            pending.challenge = challenge;
        } else {
            acc.notice = Some("克隆需要 Git 凭据授权，请重新点击克隆按钮确认。".into());
        }
        cx.notify();
    });
    cx.notify();
}

pub(crate) fn on_clone_started(
    daemon: &mut DaemonStore,
    clone_id: String,
    target_dir: String,
    cx: &mut Context<DaemonStore>,
) {
    daemon.github_account.update(cx, |acc, cx| {
        if let Some(repo_name) = acc.pending_auto_open_repo_name.take() {
            acc.pending_auto_open_clone = Some((clone_id.clone(), repo_name));
        }
        acc.clone_draft = None;
        acc.clone_challenge = None;
        acc.notice = Some(format!("已开始克隆到 {target_dir}…"));
        cx.notify();
    });
    cx.notify();
}

pub(crate) fn on_clones_listed(
    daemon: &mut DaemonStore,
    clones: Vec<WorkspaceCloneView>,
    cx: &mut Context<DaemonStore>,
) {
    daemon.github_account.update(cx, |acc, cx| {
        for view in clones {
            acc.upsert_clone_view(view, cx);
        }
    });
    cx.notify();
}

pub(crate) fn on_clone_cancel_ack(
    daemon: &mut DaemonStore,
    cancelled: bool,
    cx: &mut Context<DaemonStore>,
) {
    daemon.github_account.update(cx, |acc, cx| {
        acc.notice = Some(if cancelled {
            "已发送取消克隆请求".into()
        } else {
            "克隆任务已结束，无需取消".into()
        });
        cx.notify();
    });
    cx.notify();
}

pub(crate) fn on_clone_updated(
    daemon: &mut DaemonStore,
    view: WorkspaceCloneView,
    cx: &mut Context<DaemonStore>,
) {
    let auto_open = daemon.github_account.update(cx, |acc, cx| {
        acc.upsert_clone_view(view.clone(), cx);
        match &view.state {
            WorkspaceCloneState::Failed { message, .. } => {
                if acc
                    .pending_auto_open_clone
                    .as_ref()
                    .is_some_and(|(id, _)| id == &view.clone_id)
                {
                    acc.pending_auto_open_clone = None;
                }
                acc.notice = Some(format!("克隆失败：{message}"));
                cx.notify();
            }
            WorkspaceCloneState::Cancelled => {
                if acc
                    .pending_auto_open_clone
                    .as_ref()
                    .is_some_and(|(id, _)| id == &view.clone_id)
                {
                    acc.pending_auto_open_clone = None;
                }
                acc.notice = Some("克隆已取消".into());
                cx.notify();
            }
            WorkspaceCloneState::Succeeded { .. } => {}
            _ => {}
        }
        consume_auto_open_for_clone(&mut acc.pending_auto_open_clone, &view)
    });

    if let Some((repo_name, workspace)) = auto_open {
        let stay_on_github = daemon.section == PrimarySection::GitHub;
        daemon.upsert_workspace(workspace.clone(), cx);
        daemon.github_account.update(cx, |acc, cx| {
            acc.notice = Some(if stay_on_github {
                format!("克隆完成：{repo_name}，正在自动创建工作区会话…")
            } else {
                format!("后台克隆完成：{repo_name}，已创建工作区与会话")
            });
            cx.notify();
        });
        if stay_on_github {
            daemon.github_account_mode = false;
        }
        create_session_for_workspace(daemon, repo_name, workspace.path);
    }
    cx.notify();
}

fn create_session_for_workspace(daemon: &mut DaemonStore, title: String, path: String) {
    if daemon.creating_session {
        return;
    }
    daemon.creating_session = daemon
        .requests
        .unbounded_send(BridgeRequest::Session(SessionRequest::Create {
            title: Some(title),
            cwd: Some(path),
            tool_mode: None,
            model_selection: daemon.new_model.clone(),
            custom_tools: None,
            handoff_from: None,
            backend: Some(daemon.selected_backend.clone()),
        }))
        .is_ok();
}

pub(crate) fn start_session_with_prompt(
    daemon: &mut DaemonStore,
    from_session_id: SessionId,
    title: Option<String>,
    prompt: String,
) {
    if daemon.creating_session {
        return;
    }
    let cwd = daemon
        .sessions
        .iter()
        .find(|row| row.id == from_session_id)
        .and_then(|row| row.cwd.clone())
        .or_else(|| {
            daemon
                .workspaces
                .get(daemon.new_workspace)
                .map(|w| w.path.clone())
        });
    daemon.pending_first_message =
        Some(qaqh_gpui_session::store::PendingFirstMessage::user_prompt(prompt));
    daemon.creating_session = daemon
        .requests
        .unbounded_send(BridgeRequest::Session(SessionRequest::Create {
            title,
            cwd,
            tool_mode: None,
            model_selection: daemon.new_model.clone(),
            custom_tools: None,
            handoff_from: None,
            backend: Some(daemon.selected_backend.clone()),
        }))
        .is_ok();
    if !daemon.creating_session {
        daemon.pending_first_message = None;
    }
}

pub(crate) fn sync_active(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    let active = daemon.section == PrimarySection::GitHub && !daemon.github_account_mode;
    let current = daemon.current.clone();
    let stores = daemon.stores.clone();
    for store in stores {
        let want = active && current.as_ref().is_some_and(|cur| cur == &store);
        store.update(cx, |s, cx| s.set_github_workbench_open(want, cx));
    }
}

fn ensure_view(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    let Some(session) = daemon.current.clone() else {
        daemon.github_workbench_view = None;
        return;
    };
    let matches = daemon
        .github_workbench_view
        .as_ref()
        .is_some_and(|view| view.read(cx).matches(&session));
    if !matches {
        daemon.github_workbench_view = Some(cx.new(|cx| GitHubWorkbenchView::new(&session, cx)));
    }
}

pub(crate) fn nav_item(
    daemon: &DaemonStore,
    t: &Palette,
    cx: &mut Context<DaemonStore>,
) -> AnyElement {
    let indicator = daemon
        .current
        .as_ref()
        .and_then(|cur| cur.read(cx).github_status_indicator());
    let dot_color = match indicator {
        Some(GitHubStatusIndicator::Running) => Some(t.warn),
        Some(GitHubStatusIndicator::Failed) => Some(t.bad),
        Some(GitHubStatusIndicator::Passed) => Some(t.ok),
        None => None,
    };
    let pill = nav_pill(
        "sb-nav-github",
        IconName::Github,
        "GitHub",
        None,
        !daemon.settings_open && daemon.section == PrimarySection::GitHub,
        t,
        cx.listener(|daemon, _, window, cx| {
            daemon.navigate(PrimarySection::GitHub, window, cx);
        }),
    );
    div()
        .relative()
        .child(pill)
        .children(dot_color.map(|color| {
            div()
                .absolute()
                .top(px(10.))
                .right(px(10.))
                .size(px(6.))
                .rounded_full()
                .bg(color)
        }))
        .into_any_element()
}

fn build_account_hooks(cx: &mut Context<DaemonStore>) -> AccountPageHooks {
    let weak_req = cx.entity().downgrade();
    let weak_browse = cx.entity().downgrade();
    let weak_confirm = cx.entity().downgrade();
    let weak_cancel_draft = cx.entity().downgrade();
    let weak_resolve = cx.entity().downgrade();
    let weak_cancel_run = cx.entity().downgrade();
    let weak_open = cx.entity().downgrade();

    let pick_dir = move |entity: WeakEntity<DaemonStore>,
                         repo: RepoListItem,
                         window: &mut Window,
                         cx: &mut gpui_kit::App| {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择仓库克隆父目录（将记住上次选择）".into()),
        });
        let win_handle = window.window_handle();
        cx.spawn(async move |cx| {
            if let Ok(Ok(Some(paths))) = picker.await
                && let Some(dir) = paths.into_iter().next()
            {
                let parent_str = dir.to_string_lossy().into_owned();
                let _ = win_handle.update(cx, |_, window, cx| {
                    qaqh_gpui_kit::settings::update(cx, |s| {
                        s.behavior.last_clone_parent_dir = Some(parent_str.clone());
                    });
                    let _ = entity.update(cx, |daemon, cx| {
                        daemon.github_account.update(cx, |acc, cx| {
                            acc.open_clone_draft(repo, &parent_str, window, cx);
                        });
                    });
                });
            }
        })
        .detach();
    };
    let pick_dir_rc = Rc::new(pick_dir);
    let pick_dir_browse = Rc::clone(&pick_dir_rc);

    AccountPageHooks {
        on_request_clone: Rc::new(move |repo, window, cx| {
            let remembered = qaqh_gpui_kit::settings::get(cx)
                .behavior
                .last_clone_parent_dir
                .clone()
                .filter(|s| !s.trim().is_empty());
            if let Some(parent) = remembered {
                let _ = weak_req.update(cx, |daemon, cx| {
                    daemon.github_account.update(cx, |acc, cx| {
                        acc.open_clone_draft(repo, &parent, window, cx);
                    });
                });
            } else {
                pick_dir_rc(weak_req.clone(), repo, window, cx);
            }
        }),
        on_browse_clone_dir: Rc::new(move |repo, window, cx| {
            pick_dir_browse(weak_browse.clone(), repo, window, cx);
        }),
        on_confirm_clone: Rc::new(move |target_dir, depth, _window, cx| {
            if let Some(parent) = Path::new(&target_dir)
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.trim().is_empty())
            {
                let parent_owned = parent.to_owned();
                qaqh_gpui_kit::settings::update(cx, |s| {
                    s.behavior.last_clone_parent_dir = Some(parent_owned);
                });
            }
            let _ = weak_confirm.update(cx, |daemon, cx| {
                let req = daemon.github_account.update(cx, |acc, cx| {
                    let draft = acc.clone_draft.as_mut()?;
                    draft.target_dir = target_dir.clone();
                    let repo_name = draft.repo.slug.repo().to_owned();
                    let params = CloneRequestParams {
                        url: draft.repo.clone_url.clone(),
                        target_dir: target_dir.clone(),
                        branch: draft.repo.default_branch.clone(),
                        depth,
                        repo_name: repo_name.clone(),
                    };
                    acc.pending_auto_open_repo_name = Some(repo_name);
                    acc.notice = Some("正在检查仓库授权并准备克隆…".into());
                    cx.notify();
                    Some(params)
                });
                if let Some(params) = req {
                    let _ = daemon
                        .requests
                        .unbounded_send(BridgeRequest::Workspace(WorkspaceRequest::Clone {
                            url: params.url,
                            target_dir: params.target_dir,
                            branch: params.branch,
                            depth: params.depth,
                            grant: GitAuthGrantMode::UseExisting,
                        }));
                }
            });
        }),
        on_cancel_clone_draft: Rc::new(move |_window, cx| {
            let _ = weak_cancel_draft.update(cx, |daemon, cx| {
                daemon.github_account.update(cx, |acc, cx| {
                    acc.clone_draft = None;
                    acc.clone_challenge = None;
                    cx.notify();
                });
            });
        }),
        on_resolve_challenge: Rc::new(move |grant_opt, remember_deny, _window, cx| {
            let _ = weak_resolve.update(cx, |daemon, cx| {
                let pending = daemon.github_account.update(cx, |acc, cx| {
                    let p = acc.clone_challenge.take();
                    if grant_opt.is_none() {
                        acc.pending_auto_open_repo_name = None;
                    }
                    cx.notify();
                    p
                });
                let Some(pending) = pending else {
                    return;
                };
                if let Some(grant) = grant_opt {
                    daemon.github_account.update(cx, |acc, cx| {
                        acc.pending_auto_open_repo_name = Some(pending.params.repo_name.clone());
                        acc.notice = Some("已确认授权，正在启动克隆…".into());
                        cx.notify();
                    });
                    let _ = daemon
                        .requests
                        .unbounded_send(BridgeRequest::Workspace(WorkspaceRequest::Clone {
                            url: pending.params.url,
                            target_dir: pending.params.target_dir,
                            branch: pending.params.branch,
                            depth: pending.params.depth,
                            grant,
                        }));
                } else if remember_deny {
                    let ch = pending.challenge;
                    let scope = match ch.repo_slug {
                        Some(slug) => GitAuthGrantScope::Repo {
                            host: ch.host,
                            slug,
                        },
                        None => GitAuthGrantScope::Host { host: ch.host },
                    };
                    let routing_sid = daemon
                        .current
                        .as_ref()
                        .map(|cur| cur.read(cx).session_id.clone())
                        .unwrap_or_else(|| SessionId::new("owner-global").expect("valid id"));
                    let _ = daemon.requests.unbounded_send(BridgeRequest::Gitx {
                        session_id: routing_sid,
                        request_id: 0,
                        request: qaqh_protocol::GitxRequest::SetAuthGrant {
                            scope,
                            provider: ch.provider,
                            allow: false,
                        },
                    });
                }
            });
        }),
        on_cancel_running_clone: Rc::new(move |clone_id, _window, cx| {
            let _ = weak_cancel_run.update(cx, |daemon, cx| {
                let _ = daemon
                    .requests
                    .unbounded_send(BridgeRequest::Workspace(WorkspaceRequest::CancelClone {
                        clone_id,
                    }));
                cx.notify();
            });
        }),
        on_open_workspace: Rc::new(move |ws: WorkspaceEntry, window, cx| {
            let _ = weak_open.update(cx, |daemon, cx| {
                if let Some(sid) = daemon
                    .sessions
                    .iter()
                    .find(|s| !s.archived && s.workspace_id.as_ref() == Some(&ws.id))
                    .map(|s| s.id.clone())
                {
                    daemon.github_account_mode = false;
                    daemon.select(sid, window, cx);
                    daemon.navigate(PrimarySection::GitHub, window, cx);
                } else {
                    daemon.github_account_mode = false;
                    create_session_for_workspace(daemon, ws.title, ws.path);
                    cx.notify();
                }
            });
        }),
    }
}

pub(crate) fn page(
    daemon: &mut DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    ensure_view(daemon, cx);
    let show_account = daemon.github_account_mode || daemon.github_workbench_view.is_none();
    let header = render_header(daemon, show_account, cx, t);
    let body = if show_account {
        let hooks = build_account_hooks(cx);
        let account = daemon.github_account.clone();
        let workspaces = daemon.workspaces.clone();
        render_account_page(&account, &workspaces, hooks, t, window, cx)
    } else if let Some(view) = daemon.github_workbench_view.clone() {
        let sidebar_width = if daemon.sidebar_open {
            daemon.workbench.sidebar_width.unwrap_or(264.0) + 8.0
        } else {
            0.0
        };
        view.update(cx, |v, _| v.set_sidebar_width(sidebar_width));
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(view)
            .into_any_element()
    } else {
        div().flex_1().into_any_element()
    };
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(body)
        .into_any_element()
}

fn render_header(
    daemon: &DaemonStore,
    show_account: bool,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let weak = cx.entity().downgrade();
    let t_copy = *t;
    let active_sid = daemon
        .current
        .as_ref()
        .map(|cur| cur.read(cx).session_id.clone());
    let active_label = active_sid
        .as_ref()
        .and_then(|sid| daemon.sessions.iter().find(|s| &s.id == sid))
        .map(|row| {
            row.workspace_id
                .as_ref()
                .and_then(|wid| daemon.workspaces.iter().find(|w| &w.id == wid))
                .map(|w| w.title.clone())
                .unwrap_or_else(|| clean_session_title(row, &daemon.workspaces).to_string())
        })
        .unwrap_or_else(|| "选择工作区".to_owned());
    let active_short: String = active_label.chars().take(24).collect();
    let session_opts: Vec<(SessionId, String, Option<String>)> = daemon
        .sessions
        .iter()
        .filter(|s| !s.archived)
        .map(|row| {
            let title = clean_session_title(row, &daemon.workspaces).to_string();
            let ws = row
                .workspace_id
                .as_ref()
                .and_then(|wid| daemon.workspaces.iter().find(|w| &w.id == wid))
                .map(|w| w.title.clone());
            (row.id.clone(), title, ws)
        })
        .collect();

    let picker = Popover::new("gh-wb-session-popover")
        .anchor(Anchor::BottomLeft)
        .appearance(false)
        .trigger(popover_trigger(
            cx,
            "gh-wb-session-btn",
            IconName::Folder,
            active_short,
            "切换 GitHub 工作台绑定的工作区与会话",
            t,
        ))
        .content(move |_state, _window, cx| {
            let popover: WeakEntity<PopoverState> = cx.entity().downgrade();
            let mut card_box = popover_card(&t_copy, 290.);
            card_box = card_box.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t_copy.faint)
                    .child("选择工作区 / 会话"),
            );
            let mut scroll = div()
                .id("gh-wb-session-list")
                .max_h(px(280.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_0p5();
            if session_opts.is_empty() {
                scroll = scroll.child(
                    div()
                        .px_2()
                        .py_2()
                        .text_xs()
                        .text_color(t_copy.dim)
                        .child("暂无活跃会话"),
                );
            } else {
                for (sid, title, ws) in &session_opts {
                    let is_sel = !show_account && active_sid.as_ref() == Some(sid);
                    let sid_owned = sid.clone();
                    let w = weak.clone();
                    let pop = popover.clone();
                    scroll = scroll.child(popover_option_row(
                        SharedString::from(format!("gh-wb-sess-{sid}")),
                        SharedString::from(title.clone()),
                        ws.clone().map(SharedString::from),
                        is_sel,
                        &t_copy,
                        move |window, cx| {
                            let sid = sid_owned.clone();
                            let _ = w.update(cx, |daemon, cx| {
                                daemon.github_account_mode = false;
                                daemon.select(sid, window, cx);
                                daemon.navigate(PrimarySection::GitHub, window, cx);
                            });
                            let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                        },
                    ));
                }
            }
            card_box.child(scroll)
        });

    let wrap = daemon
        .current
        .as_ref()
        .is_some_and(|cur| cur.read(cx).code_panel.wrap());
    let has_session = daemon.current.is_some();

    let mode_switch = has_session.then(|| {
        div()
            .flex()
            .items_center()
            .gap_0p5()
            .p_0p5()
            .rounded(px(RADIUS_CHIP))
            .bg(t.surface_subtle)
            .child(
                div()
                    .id("gh-mode-account")
                    .px_2()
                    .py_0p5()
                    .rounded(px(RADIUS_CHIP))
                    .text_xs()
                    .cursor_pointer()
                    .when(show_account, |el| el.bg(t.accent_soft).text_color(t.accent))
                    .when(!show_account, |el| el.text_color(t.dim).hover(|s| s.text_color(t.text)))
                    .on_click(cx.listener(|daemon, _, _, cx| {
                        daemon.github_account_mode = true;
                        daemon
                            .github_account
                            .update(cx, |acc, cx| acc.check_auth(false, cx));
                        sync_active(daemon, cx);
                        cx.notify();
                    }))
                    .child("我的 GitHub"),
            )
            .child(
                div()
                    .id("gh-mode-workspace")
                    .px_2()
                    .py_0p5()
                    .rounded(px(RADIUS_CHIP))
                    .text_xs()
                    .cursor_pointer()
                    .when(!show_account, |el| el.bg(t.accent_soft).text_color(t.accent))
                    .when(show_account, |el| el.text_color(t.dim).hover(|s| s.text_color(t.text)))
                    .on_click(cx.listener(|daemon, _, _, cx| {
                        daemon.github_account_mode = false;
                        sync_active(daemon, cx);
                        cx.notify();
                    }))
                    .child("当前工作区"),
            )
    });

    let mut right = div().flex().items_center().gap_1p5().flex_shrink_0();
    if has_session && !show_account {
        right = right.child(
            div()
                .id("gh-wb-wrap")
                .size(px(26.))
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(wrap, |el| el.bg(t.accent_soft))
                .hover(|style| style.bg(t.hover))
                .tooltip(move |window, cx| {
                    Tooltip::new(if wrap {
                        "自动换行：已开启"
                    } else {
                        "自动换行：已关闭"
                    })
                    .build(window, cx)
                })
                .child(
                    Icon::new(IconName::TextWrap)
                        .with_size(Size::XSmall)
                        .text_color(if wrap { t.accent } else { t.dim }),
                )
                .on_click(cx.listener(|daemon, _, _, cx| {
                    if let Some(cur) = daemon.current.clone() {
                        cur.update(cx, |store, cx| {
                            store.code_panel.toggle_wrap();
                            cx.notify();
                        });
                    }
                    cx.notify();
                })),
        );
    }
    if has_session {
        right = right.child(
            div()
                .id("gh-wb-back-session")
                .size(px(26.))
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(t.hover))
                .tooltip(|window, cx| Tooltip::new("返回当前会话").build(window, cx))
                .child(
                    Icon::new(IconName::MessageSquare)
                        .with_size(Size::XSmall)
                        .text_color(t.dim),
                )
                .on_click(cx.listener(|daemon, _, _, cx| {
                    daemon.section = PrimarySection::Home;
                    daemon.new_session_open = false;
                    daemon.settings_open = false;
                    daemon.page_epoch = daemon.page_epoch.wrapping_add(1);
                    daemon.sync_sidebar_for_side_panel(cx);
                    cx.notify();
                })),
        );
    }

    div()
        .h(px(46.))
        .px_4()
        .flex_shrink_0()
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2p5()
                .min_w_0()
                .child(
                    Icon::new(IconName::Github)
                        .with_size(Size::Small)
                        .text_color(t.text),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(t.text)
                        .child("GitHub"),
                )
                .children(mode_switch)
                .when(has_session && !show_account, |el| el.child(picker)),
        )
        .child(right)
        .into_any_element()
}
