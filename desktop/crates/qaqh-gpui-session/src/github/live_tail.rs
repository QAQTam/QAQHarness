//! 运行中 CI Job 的实时 `backscroll` 与 `alive` 推送流状态管理（独立子模块，有界环形日志缓冲）。

use std::collections::VecDeque;

use futures::StreamExt;
use gpui_kit::{Context, ScrollHandle, Task, px};
use qaqh_github::live::TailConfig;
use qaqh_github::types::{LiveEvent, RepoSlug, StepSummary};

use crate::store::SessionStore;

use super::pulse_cache::{CachedTailBuffer, PulseCache};
use super::runner::shared_client;
use super::types::ActionRunStatus;

const MAX_LIVE_LOG_LINES: usize = 400;
const FATAL_DEGRADED_SOURCE: &str = "live_tail_fatal";

#[derive(Default)]
pub struct LiveTailState {
    pub run_id: Option<u64>,
    pub job_id: Option<u64>,
    pub steps: Vec<StepSummary>,
    pub step_label: Option<String>,
    pub lines: VecDeque<String>,
    pub log_scroll: ScrollHandle,
    pub alive_connected: bool,
    pub last_alive_note: Option<String>,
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

    pub fn save_and_stop(&mut self, cache: &mut PulseCache) {
        if let Some(jid) = self.job_id {
            cache.save_tail_buffer(
                jid,
                CachedTailBuffer {
                    step_label: self.step_label.clone(),
                    steps: self.steps.clone(),
                    lines: self.lines.clone(),
                },
            );
        }
        self.stop();
    }

    pub fn reset(&mut self) {
        self.stop();
        self.run_id = None;
        self.job_id = None;
        self.steps.clear();
        self.step_label = None;
        self.lines.clear();
        self.alive_connected = false;
        self.last_alive_note = None;
        self.degraded = None;
        self.done = false;
    }

    fn push_line(&mut self, line: String) {
        while self.lines.len() >= MAX_LIVE_LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    fn auto_scroll_if_following(&self) {
        let max_y = self.log_scroll.max_offset().y;
        let off_y = self.log_scroll.offset().y;
        if max_y <= px(0.0) || off_y <= -max_y + px(28.0) {
            self.log_scroll.scroll_to_bottom();
        }
    }

    pub fn joined_text(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

pub(super) fn live_log_label(matches_job: bool, tail: &LiveTailState) -> String {
    if !matches_job {
        return "实时日志 · 切换任务中…".into();
    }
    match &tail.step_label {
        Some(step) => format!("实时日志 · {step} ({} 行)", tail.lines.len()),
        None if !tail.lines.is_empty() => format!("实时日志 ({} 行)", tail.lines.len()),
        None => "实时日志 · 正在连接实时流…".into(),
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
    /// Synchronizes the live `backscroll` + `alive` tailer with the currently selected active job.
    pub(crate) fn sync_github_live_tail(&mut self, cx: &mut Context<Self>) {
        if !self.github.is_surface_open() {
            self.github
                .live_tail
                .save_and_stop(&mut self.github.pulse.cache);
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
            let slug = RepoSlug::parse(&snap.repo.name_with_owner).ok()?;

            if let Some(detail) = self
                .github
                .pulse
                .detail
                .as_ref()
                .filter(|d| d.run_id == run_id)
            {
                let selected_job = self
                    .github
                    .pulse
                    .selected_job
                    .and_then(|jid| detail.jobs.iter().find(|j| j.id == jid));
                match selected_job {
                    Some(job) if job.is_active() => return Some((slug, run_id, Some(job.id))),
                    Some(_) => return None,
                    None => {
                        return detail
                            .jobs
                            .iter()
                            .find(|j| j.is_active())
                            .map(|j| (slug, run_id, Some(j.id)));
                    }
                }
            }

            if matches!(
                check.status,
                ActionRunStatus::Queued | ActionRunStatus::InProgress
            ) {
                Some((slug, run_id, None))
            } else {
                None
            }
        });

        let Some((slug, run_id, job_id)) = target else {
            if self.github.live_tail.active {
                self.github
                    .live_tail
                    .save_and_stop(&mut self.github.pulse.cache);
            }
            return;
        };

        if self.github.live_tail.active
            && self.github.live_tail.run_id == Some(run_id)
            && self.github.live_tail.job_id == job_id
        {
            return;
        }

        // 切走前保存旧运行中 Job 的缓冲；切回时秒级恢复已有日志行，不白屏。
        let same_job = self.github.live_tail.job_id == job_id;
        self.github
            .live_tail
            .save_and_stop(&mut self.github.pulse.cache);
        self.github.live_tail.reset();
        if let Some(jid) = job_id
            && let Some(buf) = self.github.pulse.cache.take_tail_buffer(jid)
        {
            self.github.live_tail.step_label = buf.step_label;
            self.github.live_tail.steps = buf.steps;
            self.github.live_tail.lines = buf.lines;
            if same_job {
                self.github.live_tail.auto_scroll_if_following();
            } else {
                self.github.live_tail.log_scroll.scroll_to_bottom();
            }
        } else if !same_job {
            self.github.live_tail.log_scroll.scroll_to_bottom();
        }
        self.github.live_tail.run_id = Some(run_id);
        self.github.live_tail.job_id = job_id;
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
            let cfg = TailConfig {
                keep_ansi: true,
                ..TailConfig::default()
            };
            if let Err(err) = client.tail_job_live(&slug, run_id, job_id, cfg, tx).await {
                let _ = ui_tx.unbounded_send(LiveEvent::Degraded(
                    qaqh_github::types::DegradationNotice {
                        source: FATAL_DEGRADED_SOURCE.into(),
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
                            LiveEvent::StepsUpdated(steps) => {
                                store.github.live_tail.degraded = None;
                                if let Some(active) = steps.iter().find(|s| s.status.is_active()) {
                                    store.github.live_tail.step_label =
                                        Some(format!("#{} {}", active.number, active.name));
                                }
                                store.github.live_tail.steps = steps;
                            }
                            LiveEvent::BackscrollLines {
                                step_number,
                                step_name,
                                lines,
                            } => {
                                store.github.live_tail.degraded = None;
                                store.github.live_tail.step_label =
                                    Some(format!("#{step_number} {step_name}"));
                                let mut appended = false;
                                for item in lines {
                                    // 切回恢复缓存后，避免把同一批尾巴行重复叠在末尾。
                                    if store
                                        .github
                                        .live_tail
                                        .lines
                                        .iter()
                                        .rev()
                                        .take(32)
                                        .any(|existing| existing == &item.line)
                                    {
                                        continue;
                                    }
                                    store.github.live_tail.push_line(item.line);
                                    appended = true;
                                }
                                if appended {
                                    store.github.live_tail.auto_scroll_if_following();
                                }
                            }
                            LiveEvent::AliveMessage {
                                channel, reason, ..
                            } => {
                                store.github.live_tail.alive_connected = true;
                                store.github.live_tail.last_alive_note =
                                    Some(reason.unwrap_or(channel));
                                store.trigger_github_alive_refresh(cx);
                            }
                            LiveEvent::Degraded(notice) => {
                                if notice.source == FATAL_DEGRADED_SOURCE {
                                    store.github.live_tail.active = false;
                                }
                                store.github.live_tail.degraded = Some(notice.reason);
                            }
                            LiveEvent::Done => {
                                store.github.live_tail.done = true;
                                store.github.live_tail.active = false;
                                store.github.live_tail.degraded = None;
                                store.refresh_github_pulse(cx);
                            }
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
