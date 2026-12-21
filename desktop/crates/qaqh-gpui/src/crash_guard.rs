//! 桌面端崩溃守卫：捕获未处理 panic，持久化崩溃日志，并在 Windows / Linux 弹出原生错误对话框，
//! 避免图形子系统下直接静默退出导致用户无从排查。

use std::backtrace::Backtrace;
use std::fmt::Write as _;
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(any(target_os = "windows", target_os = "linux", test))]
const DIALOG_TITLE_UTF8: &str = "QAQHarness 发生严重错误";
#[cfg(any(target_os = "linux", test))]
const DIALOG_TITLE_ASCII: &str = "QAQHarness Crash";
#[cfg(any(target_os = "windows", target_os = "linux", test))]
const MAX_DIALOG_REASON_CHARS: usize = 600;
const MAX_CRASH_LOG_BYTES: u64 = 1_048_576;

/// 进程内仅允许弹一次崩溃对话框，避免多线程级联 panic 刷屏或卡死桌面。
static DIALOG_SHOWN: AtomicBool = AtomicBool::new(false);

/// 安装全局 panic hook。
///
/// - `show_dialog = true`：GUI 启动路径，写 stderr + 落盘崩溃日志 + 弹出原生错误对话框；
/// - `show_dialog = false`：验收或无头模式，仅写 stderr + 落盘崩溃日志，不阻塞进程。
pub fn install(show_dialog: bool) {
    let version = env!("QAQH_VERSION");
    std::panic::set_hook(Box::new(move |info| {
        handle_panic(info, version, show_dialog);
    }));
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CrashReport {
    timestamp_secs: u64,
    version: String,
    thread: String,
    location: String,
    reason: String,
    backtrace: String,
}

impl CrashReport {
    fn capture(info: &PanicHookInfo<'_>, version: &str) -> Self {
        let timestamp_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let thread = std::thread::current()
            .name()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| "unnamed".to_owned());
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let reason = extract_payload(info);
        let backtrace = Backtrace::force_capture().to_string();
        Self {
            timestamp_secs,
            version: version.to_owned(),
            thread,
            location,
            reason,
            backtrace,
        }
    }

    fn format_log_entry(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "=== QAQHarness Crash Report ===");
        let _ = writeln!(out, "timestamp_unix: {}", self.timestamp_secs);
        let _ = writeln!(out, "version: {}", self.version);
        let _ = writeln!(out, "thread: {}", self.thread);
        let _ = writeln!(out, "location: {}", self.location);
        let _ = writeln!(out, "reason: {}", self.reason);
        let _ = writeln!(out, "backtrace:\n{}", self.backtrace);
        let _ = writeln!(out);
        out
    }

    #[cfg(any(target_os = "windows", target_os = "linux", test))]
    fn format_dialog_utf8(&self, log_result: &Result<PathBuf, String>) -> String {
        let reason = truncate_chars(&self.reason, MAX_DIALOG_REASON_CHARS);
        let log_note = match log_result {
            Ok(path) => format!("完整崩溃日志已保存至：\n{}", path.display()),
            Err(err) => format!("崩溃日志写入失败：{err}"),
        };
        format!(
            "QAQHarness 遇到未处理的异常，程序即将退出。\n\n\
             版本：{}\n\
             线程：{}\n\
             位置：{}\n\
             原因：{}\n\n\
             {}",
            self.version, self.thread, self.location, reason, log_note
        )
    }

    #[cfg(any(target_os = "linux", test))]
    fn format_dialog_ascii(&self, log_result: &Result<PathBuf, String>) -> String {
        let reason = truncate_chars(&self.reason, MAX_DIALOG_REASON_CHARS);
        let log_note = match log_result {
            Ok(path) => format!("Crash log saved to:\n{}", path.display()),
            Err(err) => format!("Failed to save crash log: {err}"),
        };
        format!(
            "QAQHarness encountered an unhandled panic and will exit.\n\n\
             Version: {}\n\
             Thread: {}\n\
             Location: {}\n\
             Reason: {}\n\n\
             {}",
            self.version, self.thread, self.location, reason, log_note
        )
    }
}

fn handle_panic(info: &PanicHookInfo<'_>, version: &str, show_dialog: bool) {
    let report = CrashReport::capture(info, version);
    let log_entry = report.format_log_entry();
    let _ = writeln!(std::io::stderr(), "{log_entry}");

    let log_result = persist_crash_log(&crash_log_path(), &log_entry);
    if let Err(err) = &log_result {
        let _ = writeln!(std::io::stderr(), "qaqh-gpui: failed to write crash log: {err}");
    }

    if !show_dialog || dialog_disabled_by_env() {
        return;
    }
    if DIALOG_SHOWN.swap(true, Ordering::SeqCst) {
        return;
    }

    show_native_dialog(&report, &log_result);
}

fn extract_payload(info: &PanicHookInfo<'_>) -> String {
    if let Some(text) = info.payload().downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = info.payload().downcast_ref::<String>() {
        text.clone()
    } else {
        "<non-string panic payload>".to_owned()
    }
}

/// 按 Unicode 字符数安全截断，避免字节切片触发 UTF-8 边界 panic 或违反 `clippy::string_slice`。
#[cfg(any(target_os = "windows", target_os = "linux", test))]
fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn dialog_disabled_by_env() -> bool {
    std::env::var("QAQH_NO_CRASH_DIALOG")
        .map(|val| {
            let trimmed = val.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

fn crash_log_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("APPDATA").filter(|v| !v.is_empty()))
            .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        {
            return PathBuf::from(base).join("qaqh-gpui").join("crash.log");
        }
        std::env::temp_dir().join("qaqh-gpui-crash.log")
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(state_home) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(state_home).join("qaqh-gpui").join("crash.log");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("qaqh-gpui")
                .join("crash.log");
        }
        std::env::temp_dir().join("qaqh-gpui-crash.log")
    }
}

fn persist_crash_log(path: &Path, entry: &str) -> Result<PathBuf, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if path
        .metadata()
        .map(|meta| meta.len() > MAX_CRASH_LOG_BYTES)
        .unwrap_or(false)
    {
        let _ = std::fs::rename(path, path.with_extension("previous.log"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| e.to_string())?;
    file.write_all(entry.as_bytes()).map_err(|e| e.to_string())?;
    let _ = file.flush();
    Ok(path.to_path_buf())
}

#[cfg(target_os = "windows")]
fn show_native_dialog(report: &CrashReport, log_result: &Result<PathBuf, String>) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_SETFOREGROUND: u32 = 0x0001_0000;
    const MB_TOPMOST: u32 = 0x0004_0000;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            utype: u32,
        ) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(&s.replace('\0', " "))
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let title_w = to_wide(DIALOG_TITLE_UTF8);
    let body_w = to_wide(&report.format_dialog_utf8(log_result));
    unsafe {
        MessageBoxW(
            core::ptr::null_mut(),
            body_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

#[cfg(target_os = "linux")]
fn show_native_dialog(report: &CrashReport, log_result: &Result<PathBuf, String>) {
    if !has_linux_display() {
        return;
    }
    let utf8_body = report.format_dialog_utf8(log_result);
    let ascii_body = report.format_dialog_ascii(log_result);
    for (program, args) in linux_dialog_candidates(&utf8_body, &ascii_body) {
        if try_run_linux_dialog(program, &args) {
            return;
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn show_native_dialog(_report: &CrashReport, _log_result: &Result<PathBuf, String>) {}

#[cfg(target_os = "linux")]
fn has_linux_display() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

#[cfg(any(target_os = "linux", test))]
fn linux_dialog_candidates(utf8_body: &str, ascii_body: &str) -> Vec<(&'static str, Vec<String>)> {
    vec![
        (
            "zenity",
            vec![
                "--error".into(),
                "--no-markup".into(),
                "--title".into(),
                DIALOG_TITLE_UTF8.into(),
                "--text".into(),
                utf8_body.into(),
                "--width=540".into(),
            ],
        ),
        (
            "kdialog",
            vec![
                "--title".into(),
                DIALOG_TITLE_UTF8.into(),
                "--error".into(),
                utf8_body.into(),
            ],
        ),
        (
            "yad",
            vec![
                "--error".into(),
                "--title".into(),
                DIALOG_TITLE_UTF8.into(),
                "--text".into(),
                utf8_body.into(),
                "--button=OK:0".into(),
                "--width=540".into(),
            ],
        ),
        (
            "gxmessage",
            vec![
                "-center".into(),
                "-title".into(),
                DIALOG_TITLE_UTF8.into(),
                "-buttons".into(),
                "OK:0".into(),
                utf8_body.into(),
            ],
        ),
        (
            "xmessage",
            vec![
                "-center".into(),
                "-title".into(),
                DIALOG_TITLE_ASCII.into(),
                "-buttons".into(),
                "OK:0".into(),
                "-default".into(),
                "OK".into(),
                ascii_body.into(),
            ],
        ),
        (
            "notify-send",
            vec![
                "--urgency=critical".into(),
                "--app-name=QAQHarness".into(),
                DIALOG_TITLE_UTF8.into(),
                utf8_body.into(),
            ],
        ),
    ]
}

#[cfg(target_os = "linux")]
fn try_run_linux_dialog(program: &str, args: &[String]) -> bool {
    let output = match std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(output) => output,
        Err(_) => return false,
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    dialog_invocation_succeeded(output.status.success(), &stderr)
}

/// 区分「弹窗已展示且用户点 X 关闭（非 0 退出码但无启动错误）」与
/// 「图形后端无法连接显示服务器/参数不被支持（应继续回退下一个弹窗后端）」。
#[cfg(any(target_os = "linux", test))]
fn dialog_invocation_succeeded(exit_success: bool, stderr: &str) -> bool {
    if exit_success {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    let launch_failed = lower.contains("cannot open display")
        || lower.contains("can't open display")
        || lower.contains("could not connect to display")
        || lower.contains("failed to connect")
        || lower.contains("unknown option")
        || lower.contains("invalid option")
        || lower.contains("not found");
    !launch_failed
}

#[cfg(test)]
mod tests {
    use super::{
        CrashReport, dialog_invocation_succeeded, linux_dialog_candidates, persist_crash_log,
        truncate_chars,
    };

    #[test]
    fn truncate_chars_handles_multibyte_utf8_safely() {
        assert_eq!(truncate_chars("你好世界", 10), "你好世界");
        assert_eq!(truncate_chars("你好世界", 2), "你好…");
        assert_eq!(truncate_chars("abc", 3), "abc");
    }

    #[test]
    fn linux_dialog_fallback_distinguishes_user_dismiss_from_launch_error() {
        assert!(dialog_invocation_succeeded(true, ""));
        // 用户点右上角关闭窗口（zenity / kdialog 返回 1，stderr 无连接错误）：不应重复弹第二个窗。
        assert!(dialog_invocation_succeeded(false, ""));
        // 无 X11/XWayland 显示服务器时 xmessage 报错：必须回退到 notify-send 等下一后端。
        assert!(!dialog_invocation_succeeded(
            false,
            "Error: Can't open display: :0"
        ));
        assert!(!dialog_invocation_succeeded(
            false,
            "Gtk-WARNING **: cannot open display: "
        ));
    }

    #[test]
    fn linux_dialog_candidates_keep_zenity_no_markup_and_xmessage_ascii() {
        let report = CrashReport {
            timestamp_secs: 1_796_188_055,
            version: "27.0.0-alpha.0".into(),
            thread: "main".into(),
            location: "entity_map.rs:184:32".into(),
            reason: "cannot read Entity<SessionStore> while updating".into(),
            backtrace: "frame 0".into(),
        };
        let log_res = Ok(std::path::PathBuf::from("/tmp/crash.log"));
        let utf8 = report.format_dialog_utf8(&log_res);
        let ascii = report.format_dialog_ascii(&log_res);
        let candidates = linux_dialog_candidates(&utf8, &ascii);

        let (first_prog, first_args) = &candidates[0];
        assert_eq!(*first_prog, "zenity");
        assert!(
            first_args.iter().any(|arg| arg == "--no-markup"),
            "zenity 必须带 --no-markup 防止泛型尖括号触发 Pango 报错"
        );

        let xmsg = candidates
            .iter()
            .find(|(prog, _)| *prog == "xmessage")
            .expect("xmessage fallback present");
        assert!(
            xmsg.1.last().expect("xmessage body").is_ascii(),
            "xmessage 保底文案应为纯 ASCII 防旧点阵字体乱码"
        );
    }

    #[test]
    fn persist_crash_log_writes_report_to_disk() {
        let dir = std::env::temp_dir().join(format!("qaqh-crash-test-{}", std::process::id()));
        let path = dir.join("crash.log");
        let _ = std::fs::remove_dir_all(&dir);

        let saved = persist_crash_log(&path, "panic line 1\n").expect("write crash log");
        assert_eq!(saved, path);
        let content = std::fs::read_to_string(&path).expect("read crash log");
        assert!(content.contains("panic line 1"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
