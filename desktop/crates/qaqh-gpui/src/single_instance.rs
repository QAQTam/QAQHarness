//! 桌面前端单实例锁（对齐 `core/crates/qaqh-core/src/runtime/mod.rs` 的 `File::try_lock` 模式）。
//!
//! 只锁定默认 GUI 启动路径（`--probe` / `--version` / `--diagnostics` / `--help` 与验收路径不受影响）；
//! 若已有实例在运行，Windows 侧尽力前置现有窗口并正常退出（`exit(0)`）。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

/// 持有期间独占桌面单实例锁；进程正常退出或崩溃后由操作系统自动释放。
pub(crate) struct InstanceGuard {
    _file: File,
}

impl InstanceGuard {
    /// 尝试获取桌面端单实例锁。
    ///
    /// 返回 `Ok(Some(guard))` 表示当前为首个实例；
    /// 返回 `Ok(None)` 表示已有另一个 `qaqh-gpui` 实例在运行（调用方应直接退出）。
    pub(crate) fn acquire() -> Result<Option<Self>, String> {
        let path = lock_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| format!("open desktop lock {path:?}: {e}"))?;
        if file.try_lock().is_err() {
            focus_existing_window();
            return Ok(None);
        }
        let _ = file.set_len(0);
        let _ = writeln!(file, "{}", std::process::id());
        Ok(Some(Self { _file: file }))
    }
}

fn lock_path() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    if let Some(home) = home {
        return home.join(".qaqh").join("desktop.lock");
    }
    std::env::temp_dir().join("qaqh-gpui.lock")
}

#[cfg(target_os = "windows")]
fn focus_existing_window() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows_core::w;

    for title in [w!("QAQHarness"), w!("qaqh-gpui")] {
        let hwnd: HWND = match unsafe { FindWindowW(None, title) } {
            Ok(h) if !h.0.is_null() => h,
            _ => continue,
        };
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }
}

#[cfg(not(target_os = "windows"))]
fn focus_existing_window() {
    eprintln!("qaqh-gpui is already running.");
}
