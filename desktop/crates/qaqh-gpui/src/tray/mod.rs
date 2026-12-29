//! 桌面端系统托盘与原生系统退出提示框（禁止内联页面弹窗）。
//!
//! - Linux：D-Bus `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` 托盘，
//!   退出弹窗优先按当前桌面环境调用原生系统对话框（`kdialog` / `zenity` / `yad`）。
//! - Windows：Win32 `Shell_NotifyIconW` + `TrackPopupMenuEx` 托盘，
//!   退出弹窗使用系统原生 `TaskDialogIndirect`（无 ComCtl32 v6 时回退自定义按钮文本的 `MessageBoxW`）。

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

use futures::channel::mpsc::UnboundedSender;

pub(crate) const APP_NAME: &str = "QAQHarness";
pub(crate) const MENU_SHOW_LABEL: &str = "显示主窗口";
pub(crate) const MENU_QUIT_LABEL: &str = "退出";

pub(crate) const DIALOG_TITLE: &str = "退出 QAQHarness";
pub(crate) const DIALOG_HEADER: &str = "请选择退出方式";
pub(crate) const DIALOG_BODY: &str = "保留后端：仅关闭桌面界面，后台服务继续运行。\n完全关闭 Harness：停止后台服务并完全退出。";

pub(crate) const BTN_KEEP_BACKEND: &str = "保留后端";
pub(crate) const BTN_STOP_ALL: &str = "完全关闭 Harness";
pub(crate) const BTN_CANCEL: &str = "取消";

/// 托盘发往 GPUI 主线程的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    QuitPrompt,
}

/// 右键托盘「退出」系统弹窗的用户选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitDecision {
    /// 保留后端（仅退出桌面前端，保持 `qaqh serve` 核心运行）。
    KeepBackend,
    /// 完全关闭 Harness（先停掉 `qaqh serve` 核心，再退出桌面前端）。
    StopAll,
    /// 取消退出。
    Cancel,
    /// 本机没有任何可用的原生对话框组件（`kdialog` / `zenity` / `yad` 全缺）。
    ///
    /// 与 [`Self::Cancel`] 区分：用户没做选择，必须让主窗给出可操作提示，
    /// 否则托盘「退出」会表现成"点了没反应"。
    #[cfg(target_os = "linux")]
    DialogUnavailable,
}

/// 缺对话框组件时给用户的提示（与 `scripts/arch_package.py` 的 optdepends 对齐）。
#[cfg(target_os = "linux")]
pub(crate) const DIALOG_UNAVAILABLE_HINT: &str =
    "缺少原生对话框组件：请安装 kdialog（KDE）或 zenity / yad，再重试退出";

/// 托盘生命周期句柄；Drop 时自动注销并清理托盘图标。
pub struct TrayHandle {
    #[cfg(target_os = "linux")]
    _inner: linux::LinuxTrayHandle,
    #[cfg(target_os = "windows")]
    _inner: windows::WindowsTrayHandle,
}

/// 启动系统托盘；若当前平台/桌面无托盘宿主，记录日志并返回 `None`（不阻断桌面主窗启动）。
pub fn start(sender: UnboundedSender<TrayCommand>) -> Option<TrayHandle> {
    #[cfg(target_os = "linux")]
    {
        linux::start(sender).map(|inner| TrayHandle { _inner: inner })
    }
    #[cfg(target_os = "windows")]
    {
        windows::start(sender).map(|inner| TrayHandle { _inner: inner })
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = sender;
        None
    }
}

/// 弹出操作系统原生退出提示框，让用户选择「保留后端」「完全关闭 Harness」或「取消」。
///
/// 必须在后台线程调用，避免阻塞 GPUI 主渲染/事件泵。
pub fn prompt_exit_choice() -> ExitDecision {
    #[cfg(target_os = "linux")]
    {
        linux::prompt_exit_choice()
    }
    #[cfg(target_os = "windows")]
    {
        windows::prompt_exit_choice()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        ExitDecision::Cancel
    }
}
