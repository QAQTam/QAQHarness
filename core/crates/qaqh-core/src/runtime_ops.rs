use std::io::Write as _;

#[cfg(feature = "desktop")]
pub(crate) struct MimallocProcessInfo {
    pub(crate) elapsed_ms: u64,
    pub(crate) user_cpu_ms: u64,
    pub(crate) sys_cpu_ms: u64,
    pub(crate) rss_bytes: u64,
    pub(crate) peak_rss_bytes: u64,
    pub(crate) commit_bytes: u64,
    pub(crate) peak_commit_bytes: u64,
    pub(crate) page_faults: u64,
}

#[cfg(feature = "desktop")]
#[allow(unsafe_code)]
mod mimalloc_ffi {
    use super::MimallocProcessInfo;

    pub(super) fn reclaim_idle_heap() {
        unsafe {
            libmimalloc_sys::mi_collect(true);
        }
    }

    pub(super) fn process_info() -> MimallocProcessInfo {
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
        MimallocProcessInfo {
            elapsed_ms: elapsed_msecs as u64,
            user_cpu_ms: user_msecs as u64,
            sys_cpu_ms: system_msecs as u64,
            rss_bytes: current_rss as u64,
            peak_rss_bytes: peak_rss as u64,
            commit_bytes: current_commit as u64,
            peak_commit_bytes: peak_commit as u64,
            page_faults: page_faults as u64,
        }
    }
}

#[cfg(feature = "desktop")]
pub(crate) fn reclaim_idle_heap() {
    mimalloc_ffi::reclaim_idle_heap();
}

#[cfg(not(feature = "desktop"))]
pub(crate) fn reclaim_idle_heap() {}

#[cfg(feature = "desktop")]
pub(crate) fn process_info() -> MimallocProcessInfo {
    mimalloc_ffi::process_info()
}

pub(crate) fn init_file_logging() {
    type LogWriter = std::io::BufWriter<std::fs::File>;
    struct SplitFileLogger {
        daemon: std::sync::Mutex<LogWriter>,
        llm: Option<std::sync::Mutex<LogWriter>>,
    }
    impl log::Log for SplitFileLogger {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Info
        }
        fn log(&self, record: &log::Record) {
            if !self.enabled(record.metadata()) {
                return;
            }
            let routed = self
                .llm
                .as_ref()
                .filter(|_| record.target().starts_with("qaqh_llm"))
                .unwrap_or(&self.daemon);
            let Ok(mut writer) = routed.lock() else {
                return;
            };
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(
                writer,
                "[{secs}] {:<5} {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
            if record.level() <= log::Level::Warn {
                let _ = writer.flush();
            }
        }
        fn flush(&self) {
            if let Ok(mut w) = self.daemon.lock() {
                let _ = w.flush();
            }
            if let Some(llm) = &self.llm
                && let Ok(mut w) = llm.lock()
            {
                let _ = w.flush();
            }
        }
    }

    let data_dir = match qaqh_config_schema::platform::ensure_data_root() {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("qaqh: failed to prepare data directory for logging: {error}");
            return;
        }
    };
    let open = |name: &str| {
        let path = data_dir.join(name);
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            Ok(file) => Some(std::io::BufWriter::with_capacity(16 * 1024, file)),
            Err(error) => {
                eprintln!(
                    "qaqh: failed to open log file {}: {error}",
                    path.display()
                );
                None
            }
        }
    };
    let Some(daemon) = open("qaqh-core.log") else {
        return;
    };
    let llm = open("qaqh-llm.log");
    let _ = log::set_boxed_logger(Box::new(SplitFileLogger {
        daemon: std::sync::Mutex::new(daemon),
        llm: llm.map(std::sync::Mutex::new),
    }));
    log::set_max_level(log::LevelFilter::Info);
}
