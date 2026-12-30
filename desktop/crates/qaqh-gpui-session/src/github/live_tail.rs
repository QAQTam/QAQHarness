//! 当前 Run 的有界实时尾流池：最多 4 个正在跑的 Job 各一条 tokio 任务。
//! 界面只投影选中的那份缓冲；切换不拆连接、不重拉 backscroll。

use std::collections::VecDeque;

use futures::StreamExt;
use gpui_kit::{Context, ScrollHandle, Task, px};
use qaqh_github::live::TailConfig;
use qaqh_github::types::{LiveEvent, RepoSlug, StepSummary};

use crate::store::SessionStore;

use super::pulse::{JobLogState, RunDetail};
use super::pulse_cache::{CachedTailBuffer, PulseCache};
use super::runner::shared_client;
use super::types::ActionRunStatus;

const MAX_LIVE_LOG_LINES: usize = 400;
const MAX_LIVE_TAILS: usize = 4;
const DEDUP_TAIL: usize = 32;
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
    next_generation: u64,
    slots: Vec<TailSlot>,
}

struct TailSlot {
    run_id: u64,
    job_id: Option<u64>,
    steps: Vec<StepSummary>,
    step_label: Option<String>,
    lines: VecDeque<String>,
    alive_connected: bool,
    last_alive_note: Option<String>,
    degraded: Option<String>,
    done: bool,
    generation: u64,
    tokio_abort: Option<tokio::task::AbortHandle>,
    ui_task: Option<Task<()>>,
}

impl Drop for TailSlot {
    fn drop(&mut self) {
        if let Some(abort) = self.tokio_abort.take() {
            abort.abort();
        }
    }
}

impl TailSlot {
    fn stop_tasks(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(abort) = self.tokio_abort.take() {
            abort.abort();
        }
        self.ui_task = None;
    }

    fn snapshot_buffer(&self) -> CachedTailBuffer {
        CachedTailBuffer {
            step_label: self.step_label.clone(),
            steps: self.steps.clone(),
            lines: self.lines.clone(),
        }
    }
}

impl LiveTailState {
    pub fn stop(&mut self) {
        for slot in &mut self.slots {
            slot.stop_tasks();
        }
        self.active = false;
    }

    pub fn save_and_stop(&mut self, cache: &mut PulseCache) {
        for slot in &self.slots {
            if let Some(job_id) = slot.job_id {
                cache.save_tail_buffer(job_id, slot.snapshot_buffer());
            }
        }
        self.stop();
        self.slots.clear();
    }

    pub fn reset(&mut self) {
        self.stop();
        self.slots.clear();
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

    fn push_line(lines: &mut VecDeque<String>, line: String) -> bool {
        if lines
            .iter()
            .rev()
            .take(DEDUP_TAIL)
            .any(|existing| existing == &line)
        {
            return false;
        }
        while lines.len() >= MAX_LIVE_LOG_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
        true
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

    fn project_slot(&mut self, index: usize, force_scroll: bool) {
        let Some(slot) = self.slots.get(index) else {
            return;
        };
        let switched = self.run_id != Some(slot.run_id) || self.job_id != slot.job_id;
        self.run_id = Some(slot.run_id);
        self.job_id = slot.job_id;
        self.steps = slot.steps.clone();
        self.step_label = slot.step_label.clone();
        self.lines = slot.lines.clone();
        self.alive_connected = slot.alive_connected;
        self.last_alive_note = slot.last_alive_note.clone();
        self.degraded = slot.degraded.clone();
        self.done = slot.done;
        self.active = !slot.done;
        if switched || force_scroll {
            if switched && self.job_id.is_some() {
                self.log_scroll.scroll_to_bottom();
            } else {
                self.auto_scroll_if_following();
            }
        }
    }

    fn detach_static(&mut self, run_id: u64, job_id: u64) {
        let switched = self.job_id != Some(job_id) || self.run_id != Some(run_id);
        self.run_id = Some(run_id);
        self.job_id = Some(job_id);
        if switched {
            self.steps.clear();
            self.step_label = None;
            self.lines.clear();
            self.degraded = None;
            self.done = false;
            self.last_alive_note = None;
        }
        self.active = self.slots.iter().any(|slot| !slot.done);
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

pub(super) fn desired_tail_jobs(active_ids: &[u64], selected: Option<u64>) -> Vec<u64> {
    let mut out = Vec::with_capacity(MAX_LIVE_TAILS);
    if let Some(id) = selected
        && active_ids.contains(&id)
    {
        out.push(id);
    }
    for id in active_ids {
        if out.len() >= MAX_LIVE_TAILS {
            break;
        }
        if !out.contains(id) {
            out.push(*id);
        }
    }
    out
}

enum TailPlan {
    Idle,
    Unresolved {
        slug: RepoSlug,
        run_id: u64,
    },
    Jobs {
        slug: RepoSlug,
        run_id: u64,
        jobs: Vec<u64>,
        project: Option<u64>,
        static_job: Option<u64>,
    },
}

impl SessionStore {
    /// Keeps a bounded pool of live tails for the selected run and projects the visible job.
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

        match self.tail_plan() {
            TailPlan::Idle => {
                self.github
                    .live_tail
                    .save_and_stop(&mut self.github.pulse.cache);
            }
            TailPlan::Unresolved { slug, run_id } => {
                self.retain_slots(run_id, &[None]);
                self.ensure_slot(slug, run_id, None, cx);
                if let Some(index) = self.slot_index(None) {
                    let switched = self.github.live_tail.job_id.is_some();
                    self.github.live_tail.project_slot(index, switched);
                }
            }
            TailPlan::Jobs {
                slug,
                run_id,
                jobs,
                project,
                static_job,
            } => {
                let keep: Vec<Option<u64>> = jobs.iter().copied().map(Some).collect();
                self.retain_slots(run_id, &keep);
                for job_id in &jobs {
                    self.ensure_slot(slug.clone(), run_id, Some(*job_id), cx);
                }
                if let Some(job_id) = project {
                    if let Some(index) = self.slot_index(Some(job_id)) {
                        let showing = self.github.live_tail.job_id == Some(job_id)
                            && self.github.live_tail.run_id == Some(run_id);
                        if !showing {
                            self.github.live_tail.project_slot(index, true);
                        }
                    }
                } else if let Some(job_id) = static_job {
                    self.github.live_tail.detach_static(run_id, job_id);
                    self.preload_static_log(job_id);
                }
                if self
                    .github
                    .live_tail
                    .slots
                    .iter()
                    .any(|slot| slot.alive_connected)
                {
                    self.github.live_tail.alive_connected = true;
                }
            }
        }
    }

    fn tail_plan(&self) -> TailPlan {
        let Some(run_id) = self.github.pulse.selected else {
            return TailPlan::Idle;
        };
        let Some(snap) = self.github.pulse.snapshot.as_ref() else {
            return TailPlan::Idle;
        };
        let Some(check) = snap.checks.iter().find(|check| check.id == run_id) else {
            return TailPlan::Idle;
        };
        let Ok(slug) = RepoSlug::parse(&snap.repo.name_with_owner) else {
            return TailPlan::Idle;
        };
        let run_active = matches!(
            check.status,
            ActionRunStatus::Queued | ActionRunStatus::InProgress
        );
        let Some(detail) = self
            .github
            .pulse
            .detail
            .as_ref()
            .filter(|detail| detail.run_id == run_id)
        else {
            return if run_active {
                TailPlan::Unresolved { slug, run_id }
            } else {
                TailPlan::Idle
            };
        };
        let active_ids = active_job_ids(detail);
        if active_ids.is_empty() && !run_active {
            return TailPlan::Idle;
        }
        let selected = self.github.pulse.selected_job;
        let jobs = desired_tail_jobs(&active_ids, selected);
        let project = selected.filter(|id| jobs.contains(id));
        let project = project.or_else(|| {
            if selected.is_none() {
                jobs.first().copied()
            } else {
                None
            }
        });
        let static_job = selected.filter(|id| !jobs.contains(id));
        if jobs.is_empty() && static_job.is_none() {
            return TailPlan::Idle;
        }
        TailPlan::Jobs {
            slug,
            run_id,
            jobs,
            project,
            static_job,
        }
    }

    fn slot_index(&self, job_id: Option<u64>) -> Option<usize> {
        self.github
            .live_tail
            .slots
            .iter()
            .position(|slot| slot.job_id == job_id)
    }

    fn retain_slots(&mut self, run_id: u64, keep: &[Option<u64>]) {
        let mut index = 0;
        while index < self.github.live_tail.slots.len() {
            let slot = &self.github.live_tail.slots[index];
            if slot.run_id == run_id && keep.contains(&slot.job_id) {
                index += 1;
                continue;
            }
            let mut slot = self.github.live_tail.slots.remove(index);
            if let Some(job_id) = slot.job_id {
                self.github
                    .pulse
                    .cache
                    .save_tail_buffer(job_id, slot.snapshot_buffer());
            }
            slot.stop_tasks();
        }
    }

    fn ensure_slot(
        &mut self,
        slug: RepoSlug,
        run_id: u64,
        job_id: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if let Some(slot) = self
            .github
            .live_tail
            .slots
            .iter()
            .find(|slot| slot.run_id == run_id && slot.job_id == job_id)
        {
            if slot.tokio_abort.is_some() || slot.done {
                return;
            }
        }
        let mut seeded = job_id
            .and_then(|id| self.github.pulse.cache.take_tail_buffer(id))
            .unwrap_or_else(|| CachedTailBuffer {
                step_label: None,
                steps: Vec::new(),
                lines: VecDeque::new(),
            });
        self.github.live_tail.next_generation =
            self.github.live_tail.next_generation.wrapping_add(1);
        let generation = self.github.live_tail.next_generation;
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
        let slot = TailSlot {
            run_id,
            job_id,
            steps: std::mem::take(&mut seeded.steps),
            step_label: seeded.step_label.take(),
            lines: std::mem::take(&mut seeded.lines),
            alive_connected: false,
            last_alive_note: None,
            degraded: None,
            done: false,
            generation,
            tokio_abort: Some(join.abort_handle()),
            ui_task: None,
        };
        if let Some(index) = self.slot_index(job_id) {
            self.github.live_tail.slots[index].stop_tasks();
            self.github.live_tail.slots[index] = slot;
        } else {
            self.github.live_tail.slots.push(slot);
        }
        let weak = cx.weak_entity();
        let task = cx.spawn(async move |_, cx| {
            while let Some(ev) = ui_rx.next().await {
                let keep = weak
                    .update(cx, |store, cx| {
                        store.apply_tail_event(job_id, generation, ev, cx)
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        });
        if let Some(slot) = self
            .github
            .live_tail
            .slots
            .iter_mut()
            .find(|slot| slot.job_id == job_id && slot.generation == generation)
        {
            slot.ui_task = Some(task);
        }
    }

    fn apply_tail_event(
        &mut self,
        job_id: Option<u64>,
        generation: u64,
        ev: LiveEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self
            .github
            .live_tail
            .slots
            .iter()
            .position(|slot| slot.job_id == job_id && slot.generation == generation)
        else {
            return false;
        };
        let project = self.github.live_tail.job_id == job_id;
        match ev {
            LiveEvent::StepsUpdated(steps) => {
                let label = steps
                    .iter()
                    .find(|step| step.status.is_active())
                    .map(|active| format!("#{} {}", active.number, active.name));
                let slot = &mut self.github.live_tail.slots[index];
                slot.degraded = None;
                if let Some(label) = label.clone() {
                    slot.step_label = Some(label);
                }
                slot.steps = steps;
                let mirrored_steps = slot.steps.clone();
                let mirrored_label = slot.step_label.clone();
                if project {
                    self.github.live_tail.steps = mirrored_steps;
                    self.github.live_tail.step_label = mirrored_label;
                    self.github.live_tail.degraded = None;
                }
            }
            LiveEvent::BackscrollLines {
                step_number,
                step_name,
                lines,
            } => {
                let label = format!("#{step_number} {step_name}");
                {
                    let slot = &mut self.github.live_tail.slots[index];
                    slot.degraded = None;
                    slot.step_label = Some(label.clone());
                    for item in &lines {
                        LiveTailState::push_line(&mut slot.lines, item.line.clone());
                    }
                }
                if project {
                    self.github.live_tail.degraded = None;
                    self.github.live_tail.step_label = Some(label);
                    let mut view_appended = false;
                    for item in lines {
                        if LiveTailState::push_line(&mut self.github.live_tail.lines, item.line) {
                            view_appended = true;
                        }
                    }
                    if view_appended {
                        self.github.live_tail.auto_scroll_if_following();
                    }
                }
            }
            LiveEvent::AliveMessage {
                channel, reason, ..
            } => {
                let note = reason.unwrap_or(channel);
                {
                    let slot = &mut self.github.live_tail.slots[index];
                    slot.alive_connected = true;
                    slot.last_alive_note = Some(note.clone());
                }
                if project {
                    self.github.live_tail.alive_connected = true;
                    self.github.live_tail.last_alive_note = Some(note);
                }
                self.trigger_github_alive_refresh(cx);
            }
            LiveEvent::Degraded(notice) => {
                let fatal = notice.source == FATAL_DEGRADED_SOURCE;
                {
                    let slot = &mut self.github.live_tail.slots[index];
                    if fatal {
                        slot.done = true;
                    }
                    slot.degraded = Some(notice.reason.clone());
                }
                if project {
                    if fatal {
                        self.github.live_tail.active = false;
                        self.github.live_tail.done = true;
                    }
                    self.github.live_tail.degraded = Some(notice.reason);
                }
            }
            LiveEvent::Done => {
                {
                    let slot = &mut self.github.live_tail.slots[index];
                    slot.done = true;
                    if let Some(abort) = slot.tokio_abort.take() {
                        abort.abort();
                    }
                }
                if project {
                    self.github.live_tail.done = true;
                    self.github.live_tail.active = false;
                    self.github.live_tail.degraded = None;
                }
                self.refresh_github_pulse(cx);
            }
        }
        cx.notify();
        true
    }

    fn preload_static_log(&mut self, job_id: u64) {
        if self.github.pulse.cache.get_job_log(job_id).is_some() {
            return;
        }
        if self
            .github
            .pulse
            .job_log
            .as_ref()
            .is_some_and(|log| log.job_id == job_id && log.text.is_some())
        {
            return;
        }
        let Some(text) = self.github.pulse.cache.tail_text(job_id) else {
            return;
        };
        self.github.pulse.job_log = Some(JobLogState {
            job_id,
            text: Some(text),
            truncated: true,
            loading: false,
            fault: None,
        });
    }
}

fn active_job_ids(detail: &RunDetail) -> Vec<u64> {
    detail
        .jobs
        .iter()
        .filter(|job| job.is_active())
        .map(|job| job.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::desired_tail_jobs;

    #[test]
    fn pool_prefers_selected_job_and_caps_at_four() {
        let active = [1, 2, 3, 4, 5, 6];
        assert_eq!(desired_tail_jobs(&active, Some(6)), vec![6, 1, 2, 3]);
        assert_eq!(desired_tail_jobs(&active, Some(2)), vec![2, 1, 3, 4]);
        assert_eq!(desired_tail_jobs(&active, None), vec![1, 2, 3, 4]);
        assert_eq!(desired_tail_jobs(&active, Some(9)), vec![1, 2, 3, 4]);
    }
}
