//! 运行中 CI Job 的实时 `backscroll` 与 `alive` 推送流状态管理（独立子模块，有界环形日志缓冲）。

use std::collections::VecDeque;

use futures::StreamExt;
use gpui_kit::{Context, Task};
use qaqh_github::live::TailConfig;
use qaqh_github::types::{LiveEvent, RepoSlug};

use crate::store::SessionStore;

use super::runner::shared_client;
use super::types::ActionRunStatus;

const MAX_LIVE_LOG_LINES: usize = 400;

#[derive(Default)]
pub struct LiveTailState {
    pub run_id: Option<u64>,
    pub step_label: Option<String>,
    pub lines: VecDeque<String>,
    pub degraded: Option<String>,
    pub done: bool,
    pub active: bool,
    generation: u64,
    tokio_abort: Option<tokio::task::AbortHandle>,
    ui_task: Option<Task<()>>,
}

impl LiveTailState {
    pub fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(abort) = self.tokio_abort.take() {
            abort.abort();
        }
        self.ui_task = None;
        self.active = false;
    }

    pub fn reset(&mut self) {
        self.stop();
        self.run_id = None;
        self.step_label = None;
        self.lines.clear();
        self.degraded = None;
        self.done = false;
    }

    fn push_line(&mut self, line: String) {
        while self.lines.len() >= MAX_LIVE_LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    pub fn joined_text(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

impl Drop for LiveTailState {
    fn drop(&mut self) {
        if let Some(abort) = self.tokio_abort.take() {
            abort.abort();
        }
    }
}

impl SessionStore {
    /// Synchronizes the live `backscroll` tailer with the currently selected active check when web session exists.
    pub(crate) fn sync_github_live_tail(&mut self, cx: &mut Context<Self>) {
        if !self.github.drawer_open {
            self.github.live_tail.stop();
            return;
        }
        let has_web = self
            .github
            .auth_status
            .as_ref()
            .is_some_and(super::runner::GhAuthStatus::has_web_session);
        if !has_web {
            self.github.live_tail.reset();
            return;
        }

        let target = self.github.pulse.selected.and_then(|run_id| {
            let snap = self.github.pulse.snapshot.as_ref()?;
            let check = snap.checks.iter().find(|c| c.id == run_id)?;
            if !matches!(
                check.status,
                ActionRunStatus::Queued | ActionRunStatus::InProgress
            ) {
                return None;
            }
            let slug = RepoSlug::parse(&snap.repo.name_with_owner).ok()?;
            Some((slug, run_id))
        });

        let Some((slug, run_id)) = target else {
            if self.github.live_tail.active {
                self.github.live_tail.stop();
            }
            return;
        };

        if self.github.live_tail.active && self.github.live_tail.run_id == Some(run_id) {
            return;
        }

        self.github.live_tail.reset();
        self.github.live_tail.run_id = Some(run_id);
        self.github.live_tail.active = true;
        self.github.live_tail.generation = self.github.live_tail.generation.wrapping_add(1);
        let generation = self.github.live_tail.generation;

        let (ui_tx, mut ui_rx) = futures::channel::mpsc::unbounded::<LiveEvent>();
        let client = shared_client();
        let join = qaqh_gpui_wire::runtime_handle().spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<LiveEvent>(64);
            let fwd = ui_tx.clone();
            let forwarder = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    if fwd.unbounded_send(ev).is_err() {
                        break;
                    }
                }
            });
            if let Err(err) = client
                .tail_job_live(&slug, run_id, None, TailConfig::default(), tx)
                .await
            {
                let _ = ui_tx.unbounded_send(LiveEvent::Degraded(
                    qaqh_github::types::DegradationNotice {
                        source: "live_tail".into(),
                        reason: err.to_string(),
                    },
                ));
            }
            let _ = forwarder.await;
        });
        self.github.live_tail.tokio_abort = Some(join.abort_handle());

        let weak = cx.weak_entity();
        self.github.live_tail.ui_task = Some(cx.spawn(async move |_, cx| {
            while let Some(ev) = ui_rx.next().await {
                let keep = weak
                    .update(cx, |store, cx| {
                        if store.github.live_tail.generation != generation {
                            return false;
                        }
                        match ev {
                            LiveEvent::BackscrollLines {
                                step_number,
                                step_name,
                                lines,
                            } => {
                                store.github.live_tail.step_label =
                                    Some(format!("#{step_number} {step_name}"));
                                for item in lines {
                                    store.github.live_tail.push_line(item.line);
                                }
                            }
                            LiveEvent::Degraded(notice) => {
                                store.github.live_tail.degraded = Some(notice.reason);
                            }
                            LiveEvent::Done => {
                                store.github.live_tail.done = true;
                                store.github.live_tail.active = false;
                                store.refresh_github_pulse(cx);
                            }
                            LiveEvent::StepsUpdated(_) | LiveEvent::AliveMessage { .. } => {}
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }
}
