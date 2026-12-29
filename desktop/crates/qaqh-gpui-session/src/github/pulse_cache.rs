//! GitHub 脉搏四态自适应状态机与三级有界内存缓存（Run 详情 SWR、已完成 Job 日志 LRU、实时流局部缓冲）。

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use qaqh_github::types::StepSummary;

use super::pulse::{CheckPulse, PulseSnapshot, RunDetail};
use super::types::{ActionConclusion, ActionRunStatus};

pub const BURST_WINDOW: Duration = Duration::from_secs(45);
pub const TTL_BURST: Duration = Duration::from_secs(4);
pub const TTL_DETAIL_ACTIVE: Duration = Duration::from_secs(4);
pub const TTL_ACTIVE_ALIVE: Duration = Duration::from_secs(12);
pub const TTL_ACTIVE_REST: Duration = Duration::from_secs(5);
pub const TTL_ACTIVE_BG: Duration = Duration::from_secs(15);
pub const TTL_OPEN_PR: Duration = Duration::from_secs(45);
pub const TTL_QUIET: Duration = Duration::from_secs(180);
pub const TTL_DORMANT: Duration = Duration::from_secs(120);
pub const TTL_FAULT: Duration = Duration::from_secs(15);

const MAX_DETAIL_ENTRIES: usize = 16;
const MAX_JOB_LOG_ENTRIES: usize = 16;
const MAX_JOB_LOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_TAIL_BUFFERS: usize = 6;

/// 自适应轮询状态机阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PulseMode {
    /// 抽屉未展开且无活跃 CI，后台静默低频保活。
    Dormant,
    /// 检测到 HEAD SHA 变化 / 重跑 / 首次展开，高频抓起跑（ETag 304 零配额）。
    Burst,
    /// 存在 Queued / InProgress 的 Action。
    Active,
    /// 所有已知 Run 均已终态。
    Settled,
}

/// 顶栏 GitHub 图标的轻量状态汇总（零堆分配、纯只读投影）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitHubStatusIndicator {
    Running,
    Failed,
    Passed,
}

pub fn summarize_indicator(snapshot: &PulseSnapshot) -> Option<GitHubStatusIndicator> {
    if snapshot.checks.is_empty() {
        return None;
    }
    if snapshot.checks.iter().any(is_active_check) {
        return Some(GitHubStatusIndicator::Running);
    }
    if snapshot.checks.iter().any(is_failed_check) {
        return Some(GitHubStatusIndicator::Failed);
    }
    if snapshot
        .checks
        .iter()
        .any(|c| c.conclusion == Some(ActionConclusion::Success))
    {
        return Some(GitHubStatusIndicator::Passed);
    }
    None
}

pub fn is_active_check(check: &CheckPulse) -> bool {
    matches!(
        check.status,
        ActionRunStatus::Queued | ActionRunStatus::InProgress
    )
}

fn is_failed_check(check: &CheckPulse) -> bool {
    matches!(
        check.conclusion,
        Some(
            ActionConclusion::Failure
                | ActionConclusion::TimedOut
                | ActionConclusion::ActionRequired
        )
    )
}

pub fn compute_mode(
    drawer_open: bool,
    snapshot: Option<&PulseSnapshot>,
    burst_until: Option<Instant>,
    now: Instant,
) -> PulseMode {
    if snapshot.is_some_and(|s| s.checks.iter().any(is_active_check)) {
        return PulseMode::Active;
    }
    if burst_until.is_some_and(|until| now < until) {
        return PulseMode::Burst;
    }
    if !drawer_open {
        return PulseMode::Dormant;
    }
    if snapshot.is_some() {
        PulseMode::Settled
    } else {
        PulseMode::Burst
    }
}

pub fn compute_ttl(
    mode: PulseMode,
    drawer_open: bool,
    alive_connected: bool,
    has_fault: bool,
    snapshot: Option<&PulseSnapshot>,
) -> Duration {
    if has_fault {
        return TTL_FAULT;
    }
    match mode {
        PulseMode::Burst => TTL_BURST,
        PulseMode::Active => {
            if !drawer_open {
                TTL_ACTIVE_BG
            } else if alive_connected {
                TTL_ACTIVE_ALIVE
            } else {
                TTL_ACTIVE_REST
            }
        }
        PulseMode::Dormant => TTL_DORMANT,
        PulseMode::Settled => {
            if drawer_open && snapshot.is_some_and(|s| s.pull.is_some()) {
                TTL_OPEN_PR
            } else {
                TTL_QUIET
            }
        }
    }
}

/// 决定当前选中 Run 的 Jobs 详情是否需要静默刷新：
/// - 未加载或切换 Run：立即拉取；
/// - Run 状态/结论跳变：立即拉取；
/// - 运行中 Run 且抽屉展开：按 `TTL_DETAIL_ACTIVE`（4s）或 `alive` 触发静默增量刷新（带 ETag 304）；
/// - 抽屉关闭已预热过，或 Run 已终态且状态一致：跳过网络请求。
pub fn should_refresh_detail(
    drawer_open: bool,
    check: &CheckPulse,
    detail: Option<&RunDetail>,
    detail_fetched_at: Option<Instant>,
    now: Instant,
) -> bool {
    let Some(detail) = detail else {
        return true;
    };
    if detail.run_id != check.id
        || detail.status != check.status
        || detail.conclusion != check.conclusion
    {
        return true;
    }
    if is_active_check(check) {
        if !drawer_open {
            return false;
        }
        return detail_fetched_at
            .is_none_or(|at| now.saturating_duration_since(at) >= TTL_DETAIL_ACTIVE);
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedJobLog {
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub struct CachedTailBuffer {
    pub step_label: Option<String>,
    pub steps: Vec<StepSummary>,
    pub lines: VecDeque<String>,
}

/// 跨 Run / Job 切换的有界 LRU 缓存集合（总内存受严格上限约束）。
#[derive(Default)]
pub struct PulseCache {
    details: HashMap<u64, RunDetail>,
    detail_order: VecDeque<u64>,
    job_logs: HashMap<u64, CachedJobLog>,
    job_log_order: VecDeque<u64>,
    job_log_bytes: usize,
    tail_buffers: HashMap<u64, CachedTailBuffer>,
    tail_order: VecDeque<u64>,
}

impl PulseCache {
    pub fn clear(&mut self) {
        self.details.clear();
        self.detail_order.clear();
        self.job_logs.clear();
        self.job_log_order.clear();
        self.job_log_bytes = 0;
        self.tail_buffers.clear();
        self.tail_order.clear();
    }

    pub fn get_detail(&self, run_id: u64) -> Option<&RunDetail> {
        self.details.get(&run_id)
    }

    pub fn insert_detail(&mut self, detail: RunDetail) {
        let id = detail.run_id;
        touch_lru(&mut self.detail_order, id);
        self.details.insert(id, detail);
        while self.detail_order.len() > MAX_DETAIL_ENTRIES {
            if let Some(evict) = self.detail_order.pop_front() {
                self.details.remove(&evict);
            }
        }
    }

    pub fn invalidate_detail(&mut self, run_id: u64) {
        if self.details.remove(&run_id).is_some() {
            self.detail_order.retain(|&id| id != run_id);
        }
    }

    pub fn get_job_log(&self, job_id: u64) -> Option<&CachedJobLog> {
        self.job_logs.get(&job_id)
    }

    pub fn insert_job_log(&mut self, job_id: u64, log: CachedJobLog) {
        let byte_len = log.text.len();
        if byte_len > MAX_JOB_LOG_BYTES {
            return;
        }
        if let Some(prev) = self.job_logs.remove(&job_id) {
            self.job_log_bytes = self.job_log_bytes.saturating_sub(prev.text.len());
            self.job_log_order.retain(|&id| id != job_id);
        }
        while self.job_log_order.len() >= MAX_JOB_LOG_ENTRIES
            || self.job_log_bytes.saturating_add(byte_len) > MAX_JOB_LOG_BYTES
        {
            let Some(evict) = self.job_log_order.pop_front() else {
                break;
            };
            if let Some(removed) = self.job_logs.remove(&evict) {
                self.job_log_bytes = self.job_log_bytes.saturating_sub(removed.text.len());
            }
        }
        self.job_log_bytes = self.job_log_bytes.saturating_add(byte_len);
        self.job_log_order.push_back(job_id);
        self.job_logs.insert(job_id, log);
    }

    pub fn save_tail_buffer(&mut self, job_id: u64, buf: CachedTailBuffer) {
        if buf.lines.is_empty() && buf.steps.is_empty() {
            return;
        }
        touch_lru(&mut self.tail_order, job_id);
        self.tail_buffers.insert(job_id, buf);
        while self.tail_order.len() > MAX_TAIL_BUFFERS {
            if let Some(evict) = self.tail_order.pop_front() {
                self.tail_buffers.remove(&evict);
            }
        }
    }

    pub fn take_tail_buffer(&mut self, job_id: u64) -> Option<CachedTailBuffer> {
        self.tail_order.retain(|&id| id != job_id);
        self.tail_buffers.remove(&job_id)
    }

    pub fn tail_text(&self, job_id: u64) -> Option<String> {
        let lines = &self.tail_buffers.get(&job_id)?.lines;
        if lines.is_empty() {
            None
        } else {
            Some(lines.iter().cloned().collect::<Vec<_>>().join("\n"))
        }
    }
}

fn touch_lru(order: &mut VecDeque<u64>, key: u64) {
    order.retain(|&k| k != key);
    order.push_back(key);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::pulse::RepoPulse;

    fn sample_snapshot(statuses: &[(ActionRunStatus, Option<ActionConclusion>)]) -> PulseSnapshot {
        PulseSnapshot {
            repo: RepoPulse {
                name_with_owner: "QAQTam/QAQHarness".into(),
                url: "https://github.com/QAQTam/QAQHarness".into(),
            },
            detached: false,
            branch: Some("main".into()),
            head_sha: Some("abcdef12".into()),
            pull: None,
            checks: statuses
                .iter()
                .enumerate()
                .map(|(idx, &(status, conclusion))| CheckPulse {
                    id: idx as u64 + 1,
                    name: format!("wf-{idx}"),
                    status,
                    conclusion,
                    url: "https://github.com/QAQTam/QAQHarness/actions/runs/1".into(),
                    duration_secs: None,
                })
                .collect(),
        }
    }

    #[test]
    fn adaptive_mode_prioritizes_active_then_burst_then_dormant_and_settled() {
        let now = Instant::now();
        let active_snap = sample_snapshot(&[(ActionRunStatus::InProgress, None)]);
        let done_snap =
            sample_snapshot(&[(ActionRunStatus::Completed, Some(ActionConclusion::Success))]);
        let burst = Some(now + Duration::from_secs(30));

        assert_eq!(
            compute_mode(false, Some(&active_snap), None, now),
            PulseMode::Active
        );
        assert_eq!(
            compute_mode(false, Some(&done_snap), burst, now),
            PulseMode::Burst
        );
        assert_eq!(
            compute_mode(false, Some(&done_snap), None, now),
            PulseMode::Dormant
        );
        assert_eq!(
            compute_mode(true, Some(&done_snap), None, now),
            PulseMode::Settled
        );

        assert_eq!(
            compute_ttl(PulseMode::Active, true, true, false, Some(&active_snap)),
            TTL_ACTIVE_ALIVE
        );
        assert_eq!(
            compute_ttl(PulseMode::Active, true, false, false, Some(&active_snap)),
            TTL_ACTIVE_REST
        );
        assert_eq!(
            compute_ttl(PulseMode::Burst, false, false, false, Some(&done_snap)),
            TTL_BURST
        );
    }

    #[test]
    fn status_indicator_ranks_running_over_failed_over_passed() {
        let running = sample_snapshot(&[
            (ActionRunStatus::Completed, Some(ActionConclusion::Failure)),
            (ActionRunStatus::InProgress, None),
        ]);
        assert_eq!(
            summarize_indicator(&running),
            Some(GitHubStatusIndicator::Running)
        );

        let failed = sample_snapshot(&[
            (ActionRunStatus::Completed, Some(ActionConclusion::Success)),
            (ActionRunStatus::Completed, Some(ActionConclusion::Failure)),
        ]);
        assert_eq!(
            summarize_indicator(&failed),
            Some(GitHubStatusIndicator::Failed)
        );

        let passed =
            sample_snapshot(&[(ActionRunStatus::Completed, Some(ActionConclusion::Success))]);
        assert_eq!(
            summarize_indicator(&passed),
            Some(GitHubStatusIndicator::Passed)
        );
    }

    #[test]
    fn job_log_cache_enforces_byte_cap_and_lru_eviction() {
        let mut cache = PulseCache::default();
        let big = "x".repeat(2 * 1024 * 1024);
        cache.insert_job_log(
            1,
            CachedJobLog {
                text: big.clone(),
                truncated: false,
            },
        );
        cache.insert_job_log(
            2,
            CachedJobLog {
                text: big.clone(),
                truncated: false,
            },
        );
        assert!(cache.get_job_log(1).is_some());
        assert!(cache.get_job_log(2).is_some());

        // Inserting a 3rd 2 MiB log exceeds 4 MiB cap and evicts job 1.
        cache.insert_job_log(
            3,
            CachedJobLog {
                text: big,
                truncated: true,
            },
        );
        assert!(cache.get_job_log(1).is_none());
        assert!(cache.get_job_log(2).is_some());
        assert!(cache.get_job_log(3).is_some());
        assert!(cache.job_log_bytes <= MAX_JOB_LOG_BYTES);
    }

    #[test]
    fn active_run_detail_refreshes_on_4s_cadence_and_completed_stays_cached() {
        let now = Instant::now();
        let active = CheckPulse {
            id: 42,
            name: "CI".into(),
            status: ActionRunStatus::InProgress,
            conclusion: None,
            url: "https://github.com/QAQTam/QAQHarness/actions/runs/42".into(),
            duration_secs: None,
        };
        let detail = RunDetail {
            run_id: 42,
            status: ActionRunStatus::InProgress,
            conclusion: None,
            jobs: Vec::new(),
            failed_step: None,
        };

        assert!(!should_refresh_detail(
            true,
            &active,
            Some(&detail),
            Some(now - Duration::from_secs(2)),
            now,
        ));
        assert!(should_refresh_detail(
            true,
            &active,
            Some(&detail),
            Some(now - Duration::from_secs(5)),
            now,
        ));
        assert!(!should_refresh_detail(
            false,
            &active,
            Some(&detail),
            Some(now - Duration::from_secs(30)),
            now,
        ));

        let completed = CheckPulse {
            status: ActionRunStatus::Completed,
            conclusion: Some(ActionConclusion::Success),
            ..active
        };
        assert!(should_refresh_detail(
            true,
            &completed,
            Some(&detail),
            Some(now),
            now,
        ));
        let done_detail = RunDetail {
            status: ActionRunStatus::Completed,
            conclusion: Some(ActionConclusion::Success),
            ..detail
        };
        assert!(!should_refresh_detail(
            true,
            &completed,
            Some(&done_detail),
            None,
            now,
        ));
    }

    #[test]
    fn reentry_keeps_background_ttl_inside_foreground_window() {
        let now = Instant::now();
        let active = sample_snapshot(&[(ActionRunStatus::InProgress, None)]);
        let settled =
            sample_snapshot(&[(ActionRunStatus::Completed, Some(ActionConclusion::Success))]);
        let away = Duration::from_secs(10);
        let bg_active = compute_ttl(
            compute_mode(false, Some(&active), None, now),
            false,
            false,
            false,
            Some(&active),
        );
        let fg_active = compute_ttl(
            compute_mode(true, Some(&active), None, now),
            true,
            false,
            false,
            Some(&active),
        );
        assert_eq!(bg_active, TTL_ACTIVE_BG);
        assert_eq!(fg_active, TTL_ACTIVE_REST);
        assert!(
            away < bg_active,
            "10s-old active run is fresh in the background"
        );
        assert!(
            away >= fg_active,
            "the same age is stale on the foreground cadence"
        );

        let bg_settled = compute_ttl(
            compute_mode(false, Some(&settled), None, now),
            false,
            false,
            false,
            Some(&settled),
        );
        assert_eq!(bg_settled, TTL_DORMANT);
        assert!(away < bg_settled);
    }
}
