use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Instant;

use qaqh_protocol::{
    ResourceGauge, ResourceSample, ResourceSampleSource, ResourceSnapshotView,
};

use super::{lock, now_ms};

pub(crate) const DEFAULT_RESOURCE_RING_CAPACITY: usize = 120;

struct RingState {
    next_seq: u64,
    samples: VecDeque<ResourceSample>,
}

/// 按需采样器：零后台轮询线程，仅在收到 `SystemRequest::ResourceSnapshot` 时采样。
pub(crate) struct ResourceProbe {
    capacity: usize,
    cpu_cores: u16,
    started_at: Instant,
    ring: Mutex<RingState>,
}

impl ResourceProbe {
    pub(crate) fn new(capacity: usize) -> Self {
        let cpu_cores = std::thread::available_parallelism()
            .map(|n| u16::try_from(n.get()).unwrap_or(u16::MAX))
            .unwrap_or(1);
        Self {
            capacity: capacity.max(1),
            cpu_cores,
            started_at: Instant::now(),
            ring: Mutex::new(RingState {
                next_seq: 0,
                samples: VecDeque::new(),
            }),
        }
    }

    pub(crate) fn snapshot(
        &self,
        since_seq: Option<u64>,
        gauges: Vec<ResourceGauge>,
    ) -> ResourceSnapshotView {
        let (source, elapsed_ms, user_cpu_ms, sys_cpu_ms, rss_bytes, peak_rss_bytes, commit_bytes, peak_commit_bytes, page_faults) =
            capture_process_metrics(&self.started_at);
        let (tokio_workers, tokio_alive_tasks, tokio_queue_depth) = capture_tokio_metrics();

        let mut ring = lock(&self.ring);
        ring.next_seq = ring.next_seq.saturating_add(1);
        let current = ResourceSample {
            seq: ring.next_seq,
            ts_ms: now_ms(),
            source,
            elapsed_ms,
            user_cpu_ms,
            sys_cpu_ms,
            rss_bytes,
            peak_rss_bytes,
            commit_bytes,
            peak_commit_bytes,
            page_faults,
            tokio_workers,
            tokio_alive_tasks,
            tokio_queue_depth,
        };
        if ring.samples.len() >= self.capacity {
            ring.samples.pop_front();
        }
        ring.samples.push_back(current);

        let oldest_seq = ring.samples.front().map(|sample| sample.seq);
        let (gap, history) = match since_seq {
            None => (false, ring.samples.iter().copied().collect()),
            Some(cursor) => {
                let fell_behind =
                    oldest_seq.is_some_and(|oldest| cursor.saturating_add(1) < oldest);
                if fell_behind {
                    (true, ring.samples.iter().copied().collect())
                } else {
                    (
                        false,
                        ring.samples
                            .iter()
                            .filter(|sample| sample.seq > cursor)
                            .copied()
                            .collect(),
                    )
                }
            }
        };

        ResourceSnapshotView {
            cpu_cores: self.cpu_cores,
            latest_seq: current.seq,
            oldest_seq,
            gap,
            ring_capacity: u16::try_from(self.capacity).unwrap_or(u16::MAX),
            current,
            history,
            gauges,
        }
    }
}

#[cfg(feature = "desktop")]
#[allow(unsafe_code)]
fn capture_process_metrics(
    _started_at: &Instant,
) -> (
    ResourceSampleSource,
    u64,
    u64,
    u64,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
) {
    let mut elapsed_msecs: usize = 0;
    let mut user_msecs: usize = 0;
    let mut system_msecs: usize = 0;
    let mut current_rss: usize = 0;
    let mut peak_rss: usize = 0;
    let mut current_commit: usize = 0;
    let mut peak_commit: usize = 0;
    let mut page_faults: usize = 0;
    // SAFETY: all out-pointers reference valid, initialized local `usize` values for the duration of the call.
    unsafe {
        libmimalloc_sys::mi_process_info(
            &mut elapsed_msecs,
            &mut user_msecs,
            &mut system_msecs,
            &mut current_rss,
            &mut peak_rss,
            &mut current_commit,
            &mut peak_commit,
            &mut page_faults,
        );
    }
    (
        ResourceSampleSource::Mimalloc,
        elapsed_msecs as u64,
        user_msecs as u64,
        system_msecs as u64,
        Some(current_rss as u64),
        Some(peak_rss as u64),
        Some(current_commit as u64),
        Some(peak_commit as u64),
        Some(page_faults as u64),
    )
}

#[cfg(not(feature = "desktop"))]
fn capture_process_metrics(
    started_at: &Instant,
) -> (
    ResourceSampleSource,
    u64,
    u64,
    u64,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
) {
    (
        ResourceSampleSource::Unavailable,
        started_at.elapsed().as_millis() as u64,
        0,
        0,
        None,
        None,
        None,
        None,
        None,
    )
}

fn capture_tokio_metrics() -> (Option<u32>, Option<u64>, Option<u64>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return (None, None, None);
    };
    let metrics = handle.metrics();
    (
        Some(u32::try_from(metrics.num_workers()).unwrap_or(u32::MAX)),
        Some(metrics.num_alive_tasks() as u64),
        Some(metrics.global_queue_depth() as u64),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::ResourceGaugeKind;

    #[test]
    fn ring_buffer_tracks_incremental_cursor_and_reports_gap() {
        let probe = ResourceProbe::new(3);
        let s1 = probe.snapshot(
            None,
            vec![ResourceGauge {
                kind: ResourceGaugeKind::Peers,
                value: 2,
            }],
        );
        assert_eq!(s1.latest_seq, 1);
        assert_eq!(s1.oldest_seq, Some(1));
        assert!(!s1.gap);
        assert_eq!(s1.history.len(), 1);
        assert_eq!(s1.ring_capacity, 3);
        assert!(s1.cpu_cores >= 1);
        assert_eq!(s1.gauges[0].value, 2);

        let s2 = probe.snapshot(Some(1), vec![]);
        assert_eq!(s2.latest_seq, 2);
        assert!(!s2.gap);
        assert_eq!(
            s2.history.iter().map(|s| s.seq).collect::<Vec<_>>(),
            vec![2]
        );

        let _ = probe.snapshot(Some(2), vec![]);
        let _ = probe.snapshot(Some(3), vec![]);
        let s5 = probe.snapshot(Some(1), vec![]);
        assert_eq!(s5.latest_seq, 5);
        assert_eq!(s5.oldest_seq, Some(3));
        assert!(s5.gap);
        assert_eq!(
            s5.history.iter().map(|s| s.seq).collect::<Vec<_>>(),
            vec![3, 4, 5]
        );

        let empty_delta = probe.snapshot(Some(5), vec![]);
        assert_eq!(empty_delta.latest_seq, 6);
        assert!(!empty_delta.gap);
        assert_eq!(
            empty_delta.history.iter().map(|s| s.seq).collect::<Vec<_>>(),
            vec![6]
        );
    }

    #[cfg(feature = "desktop")]
    #[tokio::test]
    async fn desktop_probe_reports_mimalloc_and_tokio_metrics() {
        let probe = ResourceProbe::new(8);
        let snap = probe.snapshot(None, vec![]);
        assert_eq!(snap.current.source, ResourceSampleSource::Mimalloc);
        assert!(snap.current.rss_bytes.is_some());
        assert!(snap.current.peak_rss_bytes.is_some());
        assert!(snap.current.tokio_workers.is_some_and(|w| w >= 1));
        assert!(snap.current.tokio_alive_tasks.is_some());
        assert!(snap.current.tokio_queue_depth.is_some());
    }
}
