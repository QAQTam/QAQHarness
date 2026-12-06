use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Default)]
pub(crate) struct Snap {
    pub(crate) rss_anon: u64,
    pub(crate) rss_file: u64,
    pub(crate) vm_swap: u64,
    pub(crate) anon_va: u64,
}

impl Snap {
    pub(crate) fn retained(self) -> u64 {
        self.rss_anon.saturating_add(self.vm_swap)
    }

    pub(crate) fn mib(value: u64) -> String {
        format!("{:.1}", value as f64 / (1024.0 * 1024.0))
    }

    pub(crate) fn line(self, label: &str) -> String {
        format!(
            "{label}: retained={} MiB (RssAnon={} MiB + VmSwap={} MiB) RssFile={} MiB anon_va={} MiB",
            Self::mib(self.retained()),
            Self::mib(self.rss_anon),
            Self::mib(self.vm_swap),
            Self::mib(self.rss_file),
            Self::mib(self.anon_va)
        )
    }
}

fn status_kib(status: &str, name: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse::<u64>().ok())
        .map(|kib| kib.saturating_mul(1024))
}

pub(crate) fn read_status(buffer: &mut String) {
    buffer.clear();
    if let Ok(mut file) = std::fs::File::open("/proc/self/status") {
        use std::io::Read as _;
        let _ = file.read_to_string(buffer);
    }
}

pub(crate) fn snap_status(buffer: &str) -> Snap {
    Snap {
        rss_anon: status_kib(buffer, "RssAnon:").unwrap_or(0),
        rss_file: status_kib(buffer, "RssFile:").unwrap_or(0),
        vm_swap: status_kib(buffer, "VmSwap:").unwrap_or(0),
        anon_va: 0,
    }
}

pub(crate) fn anonymous_va() -> u64 {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let mut total = 0u64;
    for line in maps.lines() {
        let Some((range, rest)) = line.split_once(' ') else {
            continue;
        };
        let Some((start, end)) = range.split_once('-') else {
            continue;
        };
        let path = rest.split_whitespace().nth(4).unwrap_or("");
        if !path.is_empty() && path != "[heap]" {
            continue;
        }
        let (Ok(start), Ok(end)) = (
            u64::from_str_radix(start, 16),
            u64::from_str_radix(end, 16),
        ) else {
            continue;
        };
        total = total.saturating_add(end.saturating_sub(start));
    }
    total
}

pub(crate) fn snap() -> Snap {
    let mut buffer = String::with_capacity(4096);
    read_status(&mut buffer);
    let mut snapshot = snap_status(&buffer);
    snapshot.anon_va = anonymous_va();
    snapshot
}

struct Peaks {
    retained: AtomicU64,
    rss_anon: AtomicU64,
    samples: AtomicU64,
}

pub(crate) struct PeakProbe {
    stop: Arc<AtomicBool>,
    peaks: Arc<Peaks>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

pub(crate) struct PeakReport {
    pub(crate) samples: u64,
    pub(crate) retained: u64,
    pub(crate) rss_anon: u64,
}

impl PeakProbe {
    pub(crate) fn start(period: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let peaks = Arc::new(Peaks {
            retained: AtomicU64::new(0),
            rss_anon: AtomicU64::new(0),
            samples: AtomicU64::new(0),
        });
        let stop_flag = Arc::clone(&stop);
        let peak_ref = Arc::clone(&peaks);
        let handle = tokio::spawn(async move {
                let mut buffer = String::with_capacity(4096);
                while !stop_flag.load(Ordering::Relaxed) {
                    read_status(&mut buffer);
                    let snapshot = snap_status(&buffer);
                    peak_ref
                        .retained
                        .fetch_max(snapshot.retained(), Ordering::Relaxed);
                    peak_ref
                        .rss_anon
                        .fetch_max(snapshot.rss_anon, Ordering::Relaxed);
                    peak_ref.samples.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(period).await;
                }
            });
        Self {
            stop,
            peaks,
            handle: Some(handle),
        }
    }

    pub(crate) async fn stop(mut self) -> PeakReport {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.await;
        }
        PeakReport {
            samples: self.peaks.samples.load(Ordering::Relaxed),
            retained: self.peaks.retained.load(Ordering::Relaxed),
            rss_anon: self.peaks.rss_anon.load(Ordering::Relaxed),
        }
    }
}
