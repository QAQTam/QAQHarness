use std::io::Write as _;

#[cfg(feature = "desktop")]
#[allow(unsafe_code)]
pub(crate) fn reclaim_idle_heap() {
    unsafe {
        libmimalloc_sys::mi_collect(true);
    }
}

#[cfg(not(feature = "desktop"))]
pub(crate) fn reclaim_idle_heap() {}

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
