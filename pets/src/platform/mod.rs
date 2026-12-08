//! 平台层：自动探测 + 后端选择 + 窗口命令 + 跨线程事件汇。
//!
//! 渲染、状态、协议全部跨平台；本目录只隔离窗口系统差异（wlr-layer-shell / X11 / Win32）。
//!
//! 红线（宪法 #3 Fail-Closed）：既没有 layer-shell 也没有 X11 时**必须**明确报错退出，
//! 绝不允许偷偷建一个普通 xdg_toplevel 假装桌宠。

use std::time::Duration;

use crate::config::PetLayer;

#[cfg(target_os = "linux")]
pub mod linux_wayland;
#[cfg(target_os = "linux")]
pub mod linux_x11;
#[cfg(windows)]
pub mod windows;

/// 选定的窗口后端（跨平台枚举：单个平台只会构造其中一种）。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Wayland `zwlr_layer_shell_v1`（KDE / Hyprland / Sway 等）。
    WaylandLayerShell,
    /// X11（GNOME XWayland 与纯 X11 兜底）。
    X11,
    /// Win32 分层透明窗。
    #[cfg(windows)]
    Windows,
}

impl BackendKind {
    /// 展示名（启动日志与版本信息）。
    pub fn label(self) -> &'static str {
        match self {
            Self::WaylandLayerShell => "wayland/wlr-layer-shell",
            Self::X11 => "x11/argb-shape",
            #[cfg(windows)]
            Self::Windows => "win32/layered",
        }
    }
}

/// 探测到的宿主环境（纯数据，便于无头反证后端选择）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvironmentProbe {
    /// `WAYLAND_DISPLAY` 环境变量。
    pub wayland_display: Option<String>,
    /// 合成器是否通告了 `zwlr_layer_shell_v1`。
    pub has_layer_shell: bool,
    /// `DISPLAY` 环境变量（X11 / XWayland）。
    pub x11_display: Option<String>,
}

/// 后端错误（Fail-Closed：一律带明确原因，不静默降级）。
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    /// 宿主既没有 layer-shell 也没有 X11。
    #[error(
        "找不到可用的桌宠后端：Wayland 未通告 zwlr_layer_shell_v1，且没有 DISPLAY（X11）。\
         请使用支持 wlr-layer-shell 的合成器（KDE Plasma / Hyprland / Sway），或启动 X11 会话。"
    )]
    NoBackend,
    /// 后端初始化失败。
    #[error("{backend} 后端初始化失败：{detail}")]
    Init {
        /// 后端名。
        backend: &'static str,
        /// 详细原因。
        detail: String,
    },
}

impl BackendError {
    /// 构造初始化错误。
    pub fn init(backend: &'static str, detail: impl std::fmt::Display) -> Self {
        Self::Init {
            backend,
            detail: detail.to_string(),
        }
    }
}

/// 后端选择（纯函数：红→绿反证矩阵 #6）。
///
/// 顺序：有 layer-shell 的 Wayland → X11 → Fail-Closed。
pub fn select_backend(probe: &EnvironmentProbe) -> Result<BackendKind, BackendError> {
    #[cfg(windows)]
    {
        // Windows 无需探测显示协议：分层透明窗是唯一实现。
        let _ = probe;
        Ok(BackendKind::Windows)
    }
    #[cfg(not(windows))]
    {
        if probe.wayland_display.is_some() && probe.has_layer_shell {
            return Ok(BackendKind::WaylandLayerShell);
        }
        if probe.x11_display.is_some() {
            return Ok(BackendKind::X11);
        }
        Err(BackendError::NoBackend)
    }
}

/// 窗口级命令（由 UI 逻辑产生，平台层执行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowCommand {
    /// 切换置顶层。
    SetLayer(PetLayer),
    /// 复位到主屏右下角。
    ResetCorner,
    /// 退出桌宠。
    Quit,
}

/// 事件汇：后台 tokio 任务把 PetEvent 投递给 UI 线程的唯一通道。
///
/// Linux 用 calloop 通道（Wayland/X11 事件循环天然能唤醒）；
/// 其他平台用 std mpsc + 平台唤醒消息。
pub struct EventBus {
    /// 生产者（可被任意线程克隆）。
    pub sender: EventSender,
    /// 消费者（交给平台后端）。
    pub receiver: EventReceiver,
}

/// 建立事件汇。
pub fn event_bus() -> EventBus {
    let (sender, receiver) = bus::channel();
    EventBus { sender, receiver }
}

#[cfg(target_os = "linux")]
mod bus {
    use crate::state::PetEvent;

    /// 事件生产者。
    pub type EventSender = calloop::channel::Sender<PetEvent>;
    /// 事件消费者（插入 calloop 事件循环）。
    pub type EventReceiver = calloop::channel::Channel<PetEvent>;

    /// 建通道。
    pub fn channel() -> (EventSender, EventReceiver) {
        calloop::channel::channel()
    }
}

#[cfg(not(target_os = "linux"))]
mod bus {
    use std::sync::mpsc::{Receiver, Sender};

    use crate::state::PetEvent;

    /// 事件生产者：投递后立刻唤醒平台消息循环（否则静止期要等下一次定时器）。
    #[derive(Clone)]
    pub struct EventSender {
        inner: Sender<PetEvent>,
    }

    impl EventSender {
        /// 投递一条事件；UI 线程已退出时返回 Err（调用方自行收尾）。
        pub fn send(&self, event: PetEvent) -> Result<(), ()> {
            let result = self.inner.send(event).map_err(|_| ());
            #[cfg(windows)]
            crate::platform::windows::wake();
            result
        }
    }

    /// 事件消费者：由平台消息循环抽取。
    pub struct EventReceiver {
        inner: Receiver<PetEvent>,
    }

    impl EventReceiver {
        /// 取一条积压事件（无积压返回 None）。
        pub fn try_next(&self) -> Option<PetEvent> {
            self.inner.try_recv().ok()
        }
    }

    /// 建通道。
    pub fn channel() -> (EventSender, EventReceiver) {
        let (inner, receiver) = std::sync::mpsc::channel();
        (EventSender { inner }, EventReceiver { inner: receiver })
    }
}

pub use bus::{EventReceiver, EventSender};

/// 主屏几何（逻辑像素）与整数缩放因子。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputGeometry {
    /// 逻辑宽。
    pub width: u32,
    /// 逻辑高。
    pub height: u32,
    /// 整数缩放因子（1 = 100%）。
    pub scale: i32,
}

impl Default for OutputGeometry {
    fn default() -> Self {
        // 探测不到输出时的保守占位（1024x768@1x），真实输出到达后立即覆盖。
        Self {
            width: 1024,
            height: 768,
            scale: 1,
        }
    }
}

/// 单击 / 双击判定窗口。
pub const CLICK_WINDOW: Duration = Duration::from_millis(320);

#[cfg(test)]
mod tests;
