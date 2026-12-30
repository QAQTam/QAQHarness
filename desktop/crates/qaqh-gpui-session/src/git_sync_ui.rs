//! Git 远端同步状态与工具栏控件（`ADR-0101` Stage 2）：
//! 独立子模块避免 `git_ui.rs` 与 `git_state.rs` 净增行；
//! 使用高位请求 ID（`SYNC_REQ_BIT`）与 `GitState` 共用同一条 `BridgeMsg::Gitx` 通道，零冲突。

use std::collections::HashMap;

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::AlertVariant;
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Entity, FontWeight, SharedString, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL, alert_banner, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    GitAuthGrantMode, GitAuthGrantScope, GitFileStatus, GitRemoteView, GitStatus, GitxRequest,
    GitxResponse, SessionId,
};

use crate::git_consent::GitGrantSlot;
use crate::store::SessionStore;

const SYNC_REQ_BIT: u64 = 1 << 62;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingSyncAction {
    Fetch {
        remote: Option<String>,
        prune: bool,
    },
    Pull {
        remote: Option<String>,
        branch: Option<String>,
        rebase: bool,
    },
    Push {
        remote: Option<String>,
        branch: Option<String>,
        set_upstream: bool,
        force_with_lease: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GitSyncOp {
    Remotes,
    AuthGrants,
    SetAuthGrant,
    RevokeAuthGrant(GitAuthGrantScope),
    Stage,
    Unstage,
    CommitStaged,
    Fetch(PendingSyncAction),
    Pull(PendingSyncAction),
    Push(PendingSyncAction),
}

pub fn is_file_staged(file: &GitFileStatus) -> bool {
    let idx = file.index.trim();
    !idx.is_empty() && idx != "." && idx != "?" && idx != "!"
}

pub fn has_unstaged_changes(file: &GitFileStatus) -> bool {
    let idx = file.index.trim();
    let wt = file.worktree.trim();
    idx == "?" || (!wt.is_empty() && wt != ".")
}

pub fn staged_file_count(status: &GitStatus) -> usize {
    status.files.iter().filter(|f| is_file_staged(f)).count()
}

pub struct GitSyncState {
    next_seq: u64,
    inflight: HashMap<u64, GitSyncOp>,
    pub remotes: Vec<GitRemoteView>,
    pub selected_remote: Option<String>,
    pub remotes_loading: bool,
    pub sync_pending: bool,
    pub sync_notice: Option<String>,
    pub sync_error: Option<String>,
    pub pending_retry: Option<PendingSyncAction>,
    pending_refresh: bool,
}

impl Default for GitSyncState {
    fn default() -> Self {
        Self {
            next_seq: 1,
            inflight: HashMap::new(),
            remotes: Vec::new(),
            selected_remote: None,
            remotes_loading: false,
            sync_pending: false,
            sync_notice: None,
            sync_error: None,
            pending_retry: None,
            pending_refresh: false,
        }
    }
}

impl GitSyncState {
    fn alloc_id(&mut self) -> u64 {
        let id = SYNC_REQ_BIT | self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        id
    }

    pub fn clear_pending_retry(&mut self) {
        self.pending_retry = None;
    }

    pub fn has_pending_retry(&self) -> bool {
        self.pending_retry.is_some()
    }

    pub fn take_pending_refresh(&mut self) -> bool {
        std::mem::take(&mut self.pending_refresh)
    }

    /// 优先使用用户选定远端 → 当前上游跟踪远端 → `origin` → 单远端。
    pub fn target_remote(&self, upstream: Option<&str>) -> Option<String> {
        if let Some(sel) = self.selected_remote.as_deref()
            && self.remotes.iter().any(|r| r.name == sel)
        {
            return Some(sel.to_owned());
        }
        if let Some(up) = upstream
            && let Some((remote_name, _)) = up.split_once('/')
            && self.remotes.iter().any(|r| r.name == remote_name)
        {
            return Some(remote_name.to_owned());
        }
        if self.remotes.iter().any(|r| r.name == "origin") {
            return Some("origin".to_owned());
        }
        (self.remotes.len() == 1).then(|| self.remotes[0].name.clone())
    }

    pub fn cycle_remote(&mut self) {
        if self.remotes.len() <= 1 {
            return;
        }
        let next_idx = match self
            .selected_remote
            .as_deref()
            .and_then(|sel| self.remotes.iter().position(|r| r.name == sel))
        {
            Some(i) => (i + 1) % self.remotes.len(),
            None => 0,
        };
        self.selected_remote = Some(self.remotes[next_idx].name.clone());
    }

    pub fn refresh_remotes(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        self.remotes_loading = true;
        let id = self.alloc_id();
        self.inflight.insert(id, GitSyncOp::Remotes);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::Remotes {
                session_id: session_id.clone(),
            },
        });
        id
    }

    pub fn refresh_auth_grants(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let id = self.alloc_id();
        self.inflight.insert(id, GitSyncOp::AuthGrants);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::AuthGrants,
        });
        id
    }

    pub fn set_auth_grant(
        &mut self,
        session_id: &SessionId,
        scope: GitAuthGrantScope,
        provider: String,
        allow: bool,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let id = self.alloc_id();
        self.inflight.insert(id, GitSyncOp::SetAuthGrant);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::SetAuthGrant {
                scope,
                provider,
                allow,
            },
        });
        id
    }

    pub fn revoke_auth_grant(
        &mut self,
        session_id: &SessionId,
        scope: GitAuthGrantScope,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let id = self.alloc_id();
        self.inflight
            .insert(id, GitSyncOp::RevokeAuthGrant(scope.clone()));
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::RevokeAuthGrant { scope },
        });
        id
    }

    pub fn stage_file(
        &mut self,
        session_id: &SessionId,
        path: String,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let id = self.alloc_id();
        self.sync_error = None;
        self.inflight.insert(id, GitSyncOp::Stage);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::Stage {
                session_id: session_id.clone(),
                paths: vec![path],
            },
        });
        id
    }

    pub fn unstage_file(
        &mut self,
        session_id: &SessionId,
        path: String,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let id = self.alloc_id();
        self.sync_error = None;
        self.inflight.insert(id, GitSyncOp::Unstage);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::Unstage {
                session_id: session_id.clone(),
                paths: vec![path],
            },
        });
        id
    }

    pub fn commit_staged(
        &mut self,
        session_id: &SessionId,
        message: String,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        let trimmed = message.trim().to_owned();
        if self.sync_pending || trimmed.is_empty() {
            return None;
        }
        self.sync_pending = true;
        self.sync_error = None;
        self.sync_notice = None;
        let id = self.alloc_id();
        self.inflight.insert(id, GitSyncOp::CommitStaged);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request: GitxRequest::CommitStaged {
                session_id: session_id.clone(),
                message: trimmed,
            },
        });
        Some(id)
    }

    pub fn trigger_action(
        &mut self,
        session_id: &SessionId,
        action: PendingSyncAction,
        grant: GitAuthGrantMode,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        if self.sync_pending {
            return None;
        }
        self.sync_pending = true;
        self.sync_error = None;
        self.sync_notice = None;
        let id = self.alloc_id();
        let (op, request) = match &action {
            PendingSyncAction::Fetch { remote, prune } => (
                GitSyncOp::Fetch(action.clone()),
                GitxRequest::Fetch {
                    session_id: session_id.clone(),
                    remote: remote.clone(),
                    prune: *prune,
                    grant,
                },
            ),
            PendingSyncAction::Pull {
                remote,
                branch,
                rebase,
            } => (
                GitSyncOp::Pull(action.clone()),
                GitxRequest::Pull {
                    session_id: session_id.clone(),
                    remote: remote.clone(),
                    branch: branch.clone(),
                    rebase: *rebase,
                    grant,
                },
            ),
            PendingSyncAction::Push {
                remote,
                branch,
                set_upstream,
                force_with_lease,
            } => (
                GitSyncOp::Push(action.clone()),
                GitxRequest::Push {
                    session_id: session_id.clone(),
                    remote: remote.clone(),
                    branch: branch.clone(),
                    set_upstream: *set_upstream,
                    force_with_lease: *force_with_lease,
                    grant,
                },
            ),
        };
        self.inflight.insert(id, op);
        let _ = tx.unbounded_send(BridgeRequest::Gitx {
            session_id: session_id.clone(),
            request_id: id,
            request,
        });
        Some(id)
    }

    pub fn replay_pending(
        &mut self,
        session_id: &SessionId,
        grant: GitAuthGrantMode,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> bool {
        let Some(action) = self.pending_retry.take() else {
            return false;
        };
        self.trigger_action(session_id, action, grant, tx).is_some()
    }

    /// 消费属于 `GitSyncState` 的回执；未命中时返回 `false` 交给 `GitState`。
    pub fn apply_response(
        &mut self,
        request_id: u64,
        result: &Result<GitxResponse, String>,
        grants: &mut GitGrantSlot,
    ) -> bool {
        if request_id & SYNC_REQ_BIT == 0 {
            return false;
        }
        let Some(op) = self.inflight.remove(&request_id) else {
            return true;
        };
        match op {
            GitSyncOp::Remotes => {
                self.remotes_loading = false;
                if let Ok(GitxResponse::Remotes(list)) = result {
                    self.remotes = list.clone();
                }
            }
            GitSyncOp::AuthGrants => {
                if let Ok(GitxResponse::AuthGrants(list)) = result {
                    grants.sync_from_backend(list);
                } else if let Err(err) = result {
                    grants.persist_error = Some(err.clone());
                }
            }
            GitSyncOp::SetAuthGrant => match result {
                Ok(GitxResponse::AuthGrantUpdated(rec)) => {
                    grants.upsert_from_backend(rec);
                    grants.persist_error = None;
                }
                Err(err) => {
                    grants.persist_error = Some(err.clone());
                }
                _ => {}
            },
            GitSyncOp::RevokeAuthGrant(scope) => {
                if let Ok(GitxResponse::AuthGrantRevoked { .. }) = result {
                    grants.remove_scope(&scope);
                    grants.persist_error = None;
                    grants.last_notice = Some("已撤销持久化 Git 授权".to_owned());
                } else if let Err(err) = result {
                    grants.persist_error = Some(err.clone());
                }
            }
            GitSyncOp::Stage => match result {
                Ok(GitxResponse::Staged { .. }) => {
                    self.pending_refresh = true;
                }
                Ok(other) => {
                    self.sync_error = Some(format!("git stage 回执形状异常：{other:?}"));
                }
                Err(err) => {
                    self.sync_error = Some(err.clone());
                }
            },
            GitSyncOp::Unstage => match result {
                Ok(GitxResponse::Unstaged { .. }) => {
                    self.pending_refresh = true;
                }
                Ok(other) => {
                    self.sync_error = Some(format!("git unstage 回执形状异常：{other:?}"));
                }
                Err(err) => {
                    self.sync_error = Some(err.clone());
                }
            },
            GitSyncOp::CommitStaged => {
                self.sync_pending = false;
                match result {
                    Ok(GitxResponse::Committed { commit }) => {
                        let short: String = commit.chars().take(7).collect();
                        self.sync_notice = Some(format!("已提交暂存 {short}"));
                        self.pending_refresh = true;
                    }
                    Ok(other) => {
                        self.sync_error =
                            Some(format!("git commit-staged 回执形状异常：{other:?}"));
                    }
                    Err(err) => {
                        self.sync_error = Some(err.clone());
                    }
                }
            }
            GitSyncOp::Fetch(action) | GitSyncOp::Pull(action) | GitSyncOp::Push(action) => {
                self.sync_pending = false;
                match result {
                    Ok(GitxResponse::AuthGrantRequired(challenge)) => {
                        self.pending_retry = Some(action);
                        grants.open_challenge(challenge.clone(), true);
                    }
                    Ok(GitxResponse::Fetched {
                        remote,
                        updated_refs,
                    }) => {
                        self.pending_retry = None;
                        self.sync_notice =
                            Some(format!("已抓取 {remote}（{updated_refs} 个引用）"));
                        self.pending_refresh = true;
                    }
                    Ok(GitxResponse::Pulled {
                        remote,
                        branch,
                        fast_forwarded,
                        ..
                    }) => {
                        self.pending_retry = None;
                        let mode = if *fast_forwarded {
                            "快进"
                        } else {
                            "已同步"
                        };
                        self.sync_notice = Some(format!("已拉取 {remote}/{branch}（{mode}）"));
                        self.pending_refresh = true;
                    }
                    Ok(GitxResponse::Pushed {
                        remote,
                        branch,
                        upstream,
                        ..
                    }) => {
                        self.pending_retry = None;
                        let suffix = upstream
                            .as_deref()
                            .map(|u| format!(" → {u}"))
                            .unwrap_or_default();
                        self.sync_notice = Some(format!("已推送 {remote}/{branch}{suffix}"));
                        self.pending_refresh = true;
                    }
                    Ok(other) => {
                        self.sync_error = Some(format!("git sync 回执形状异常：{other:?}"));
                    }
                    Err(err) => {
                        self.sync_error = Some(err.clone());
                    }
                }
            }
        }
        true
    }
}

pub(crate) fn render_sync_controls(
    store: &SessionStore,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let pending = store.git_sync.sync_pending;
    let upstream = store
        .git_state
        .status
        .as_ref()
        .and_then(|s| s.upstream.as_deref());
    let no_upstream = store
        .git_state
        .status
        .as_ref()
        .is_some_and(|s| s.upstream.is_none());
    let target = store.git_sync.target_remote(upstream);
    let multi_remote = store.git_sync.remotes.len() > 1;
    let remote_label = target.clone().unwrap_or_else(|| "origin".to_owned());
    let icon_color = if pending { t.accent } else { t.dim };

    let mut row = div().flex().items_center().gap_1();

    if multi_remote {
        let chip_label = SharedString::from(remote_label.clone());
        row = row.child(
            div()
                .id("git-remote-cycle-btn")
                .px_1p5()
                .py_0p5()
                .rounded(px(RADIUS_CHIP))
                .bg(t.card)
                .border_1()
                .border_color(t.border_subtle)
                .text_xs()
                .text_color(t.dim)
                .cursor_pointer()
                .hover(|el| el.bg(t.hover))
                .tooltip(|window, cx| {
                    Tooltip::new("切换目标远端（Fetch / Pull / Push）").build(window, cx)
                })
                .on_click(cx.listener(|store, _, _, cx| {
                    store.git_sync.cycle_remote();
                    cx.notify();
                }))
                .child(chip_label),
        );
    }

    let fetch_remote = target.clone();
    let fetch_tip = format!("抓取 {remote_label} 远端引用 (Fetch)");
    let pull_remote = target.clone();
    let pull_tip = format!("拉取 {remote_label} 更新 (Pull --ff-only)");
    let push_remote = target;
    let push_tip = if no_upstream {
        format!("推送并建立跟踪上游 {remote_label} (Push -u)")
    } else {
        format!("推送提交到 {remote_label} (Push)")
    };

    row.child(
        div()
            .id("git-fetch-btn")
            .size(px(24.))
            .rounded(px(RADIUS_CHIP))
            .flex()
            .items_center()
            .justify_center()
            .when(!pending, |el| el.cursor_pointer().hover(|s| s.bg(t.hover)))
            .tooltip(move |w, cx| Tooltip::new(fetch_tip.clone()).build(w, cx))
            .on_click(cx.listener(move |store, _, _, cx| {
                store.git_sync.trigger_action(
                    &store.session_id,
                    PendingSyncAction::Fetch {
                        remote: fetch_remote.clone(),
                        prune: true,
                    },
                    GitAuthGrantMode::UseExisting,
                    &store.requests,
                );
                cx.notify();
            }))
            .child(
                Icon::new(IconName::ArrowDown)
                    .with_size(Size::XSmall)
                    .text_color(icon_color),
            ),
    )
    .child(
        div()
            .id("git-pull-btn")
            .size(px(24.))
            .rounded(px(RADIUS_CHIP))
            .flex()
            .items_center()
            .justify_center()
            .when(!pending, |el| el.cursor_pointer().hover(|s| s.bg(t.hover)))
            .tooltip(move |w, cx| Tooltip::new(pull_tip.clone()).build(w, cx))
            .on_click(cx.listener(move |store, _, _, cx| {
                store.git_sync.trigger_action(
                    &store.session_id,
                    PendingSyncAction::Pull {
                        remote: pull_remote.clone(),
                        branch: None,
                        rebase: false,
                    },
                    GitAuthGrantMode::UseExisting,
                    &store.requests,
                );
                cx.notify();
            }))
            .child(
                Icon::new(IconName::ArrowDownToLine)
                    .with_size(Size::XSmall)
                    .text_color(icon_color),
            ),
    )
    .child(
        div()
            .id("git-push-btn")
            .size(px(24.))
            .rounded(px(RADIUS_CHIP))
            .flex()
            .items_center()
            .justify_center()
            .when(!pending, |el| el.cursor_pointer().hover(|s| s.bg(t.hover)))
            .tooltip(move |w, cx| Tooltip::new(push_tip.clone()).build(w, cx))
            .on_click(cx.listener(move |store, _, _, cx| {
                store.git_sync.trigger_action(
                    &store.session_id,
                    PendingSyncAction::Push {
                        remote: push_remote.clone(),
                        branch: None,
                        set_upstream: no_upstream,
                        force_with_lease: false,
                    },
                    GitAuthGrantMode::UseExisting,
                    &store.requests,
                );
                cx.notify();
            }))
            .child(
                Icon::new(IconName::ArrowUp)
                    .with_size(Size::XSmall)
                    .text_color(icon_color),
            ),
    )
    .into_any_element()
}

pub(crate) fn render_sync_feedback(
    store: &SessionStore,
    cx: &mut Context<SessionStore>,
) -> Option<AnyElement> {
    if let Some(error) = store.git_sync.sync_error.as_deref() {
        return Some(
            alert_banner("git-sync-error", AlertVariant::Error, None, error.to_owned())
                .with_size(Size::XSmall)
                .text_xs()
                .on_close(cx.listener(|store, _, _, cx| {
                    store.git_sync.sync_error = None;
                    cx.notify();
                }))
                .into_any_element(),
        );
    }
    store.git_sync.sync_notice.as_deref().map(|notice| {
        alert_banner("git-sync-notice", AlertVariant::Success, None, notice.to_owned())
            .with_size(Size::XSmall)
            .text_xs()
            .on_close(cx.listener(|store, _, _, cx| {
                store.git_sync.sync_notice = None;
                cx.notify();
            }))
            .into_any_element()
    })
}

pub(crate) fn render_file_stage_button(
    idx: usize,
    file: &GitFileStatus,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let staged = is_file_staged(file);
    let unstaged = has_unstaged_changes(file);
    let mut row = div().flex_shrink_0().flex().items_center().gap_0p5();
    if unstaged {
        let path_stage = file.path.clone();
        row = row.child(
            div()
                .id(SharedString::from(format!("git-stage-btn-{idx}")))
                .size(px(18.))
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(t.hover))
                .tooltip(|w, cx| Tooltip::new("暂存此文件 (Stage)").build(w, cx))
                .on_click(cx.listener(move |store, _, _, cx| {
                    cx.stop_propagation();
                    store.git_sync.stage_file(
                        &store.session_id,
                        path_stage.clone(),
                        &store.requests,
                    );
                    cx.notify();
                }))
                .child(
                    Icon::new(IconName::Plus)
                        .with_size(Size::XSmall)
                        .text_color(t.ok),
                ),
        );
    }
    if staged {
        let path_unstage = file.path.clone();
        row = row.child(
            div()
                .id(SharedString::from(format!("git-unstage-btn-{idx}")))
                .size(px(18.))
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(t.hover))
                .tooltip(|w, cx| Tooltip::new("取消暂存 (Unstage)").build(w, cx))
                .on_click(cx.listener(move |store, _, _, cx| {
                    cx.stop_propagation();
                    store.git_sync.unstage_file(
                        &store.session_id,
                        path_unstage.clone(),
                        &store.requests,
                    );
                    cx.notify();
                }))
                .child(
                    Icon::new(IconName::Minus)
                        .with_size(Size::XSmall)
                        .text_color(t.warn),
                ),
        );
    }
    row.into_any_element()
}

pub(crate) fn render_commit_actions(
    store: &SessionStore,
    commit_input: &Entity<TextareaState>,
    can_submit: bool,
    pending: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let staged = store
        .git_state
        .status
        .as_ref()
        .map(staged_file_count)
        .unwrap_or(0);
    let busy = pending || store.git_sync.sync_pending;
    let can_commit = can_submit && !busy;
    let input_for_all = commit_input.clone();
    let input_for_staged = commit_input.clone();

    let mut row = div().flex().items_center().gap_1p5();
    if staged > 0 {
        row = row.child(
            div()
                .id("git-commit-staged-btn")
                .px_3()
                .py_1()
                .rounded(px(RADIUS_CONTROL))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .bg(if can_commit {
                    t.accent
                } else {
                    soft(t.faint, 0.25)
                })
                .text_color(if can_commit { t.on_accent } else { t.faint })
                .when(can_commit, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(t.accent_hover))
                        .on_click(cx.listener(move |store, _, _, cx| {
                            let msg = input_for_staged.read(cx).value().to_string();
                            store
                                .git_sync
                                .commit_staged(&store.session_id, msg, &store.requests);
                            cx.notify();
                        }))
                })
                .child(if busy {
                    "提交中…".to_owned()
                } else {
                    format!("提交暂存 ({staged})")
                }),
        );
    }

    let primary_all = staged == 0;
    row.child(
        div()
            .id("git-commit-all-btn")
            .px_3()
            .py_1()
            .rounded(px(RADIUS_CONTROL))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .bg(if can_commit {
                if primary_all { t.accent } else { t.tonal }
            } else {
                soft(t.faint, 0.25)
            })
            .text_color(if can_commit {
                if primary_all { t.on_accent } else { t.tonal_fg }
            } else {
                t.faint
            })
            .when(can_commit, |el| {
                el.cursor_pointer()
                    .hover(|s| {
                        s.bg(if primary_all {
                            t.accent_hover
                        } else {
                            t.tonal_hover
                        })
                    })
                    .on_click(cx.listener(move |store, _, _, cx| {
                        let msg = input_for_all.read(cx).value().to_string();
                        store
                            .git_state
                            .commit(&store.session_id, msg, &store.requests);
                        cx.notify();
                    }))
            })
            .child(if busy && primary_all {
                "提交中…"
            } else {
                "全部提交"
            }),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::{GitAuthGrantChallenge, GitRemoteTransport};

    #[test]
    fn target_remote_prefers_selection_then_tracking_then_origin() {
        let mut sync = GitSyncState::default();
        sync.remotes = vec![
            GitRemoteView {
                name: "gitee".into(),
                fetch_url: "https://gitee.com/a/b.git".into(),
                push_url: "https://gitee.com/a/b.git".into(),
                host: Some("gitee.com".into()),
                repo_slug: Some("a/b".into()),
                transport: GitRemoteTransport::Https,
            },
            GitRemoteView {
                name: "origin".into(),
                fetch_url: "https://github.com/a/b.git".into(),
                push_url: "https://github.com/a/b.git".into(),
                host: Some("github.com".into()),
                repo_slug: Some("a/b".into()),
                transport: GitRemoteTransport::Https,
            },
        ];
        assert_eq!(sync.target_remote(None).as_deref(), Some("origin"));
        assert_eq!(
            sync.target_remote(Some("gitee/main")).as_deref(),
            Some("gitee")
        );
        sync.selected_remote = Some("gitee".into());
        assert_eq!(
            sync.target_remote(Some("origin/main")).as_deref(),
            Some("gitee")
        );
    }

    #[test]
    fn stage_detection_handles_mixed_and_untracked_files() {
        let untracked = GitFileStatus {
            path: "new.rs".into(),
            index: "?".into(),
            worktree: "?".into(),
        };
        assert!(!is_file_staged(&untracked));
        assert!(has_unstaged_changes(&untracked));

        let staged_only = GitFileStatus {
            path: "a.rs".into(),
            index: "M".into(),
            worktree: ".".into(),
        };
        assert!(is_file_staged(&staged_only));
        assert!(!has_unstaged_changes(&staged_only));

        let both = GitFileStatus {
            path: "b.rs".into(),
            index: "M".into(),
            worktree: "M".into(),
        };
        assert!(is_file_staged(&both));
        assert!(has_unstaged_changes(&both));
    }

    #[test]
    fn auth_grant_required_opens_challenge_and_keeps_pending_retry() {
        let mut sync = GitSyncState::default();
        let mut grants = GitGrantSlot::default();
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let sid = SessionId::new("SES-01M8CJZ6RV4A70EV0V0ABFXV2V").expect("id");
        let req_id = sync
            .trigger_action(
                &sid,
                PendingSyncAction::Push {
                    remote: Some("origin".into()),
                    branch: Some("main".into()),
                    set_upstream: false,
                    force_with_lease: false,
                },
                GitAuthGrantMode::UseExisting,
                &tx,
            )
            .expect("req_id");
        assert!(sync.sync_pending);

        let challenge = GitAuthGrantChallenge {
            provider: "GitHub".into(),
            host: "github.com".into(),
            repo_slug: Some("a/b".into()),
            login: Some("octocat".into()),
            action_label: "推送提交".into(),
            scopes: vec!["repo".into()],
            is_ssh_remote: false,
            denied_remembered: false,
        };
        assert!(sync.apply_response(
            req_id,
            &Ok(GitxResponse::AuthGrantRequired(challenge)),
            &mut grants
        ));
        assert!(!sync.sync_pending);
        assert!(sync.has_pending_retry());
        assert!(grants.active.is_some());
    }
}
