//! 后台执行观察窗的状态容器与惰性终端生命周期管理(从 `terminal_panel.rs` 抽离)。

use std::cell::Cell;

use gpui_kit::{App, AppContext as _, Context, Entity};
use qaqh_protocol::ExecSessionId;

use crate::store::SessionStore;
use crate::terminal_view::{ColsMode, TerminalView};

/// 后端 exec 会话当前固定列数(160 列);未来协议透传 `pty_cols` 时由此唯一入口接管。
pub const BACKEND_EXEC_PTY_COLS: usize = 160;
pub const BACKEND_EXEC_PTY_ROWS: usize = 24;
pub(crate) const EXEC_FONT_MIN: f32 = 9.0;
pub(crate) const EXEC_FONT_MAX: f32 = 14.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanelMode {
    Docked,
    Expanded,
}

impl PanelMode {
    pub(crate) fn id_prefix(self) -> &'static str {
        match self {
            Self::Docked => "exec-dock",
            Self::Expanded => "exec-modal",
        }
    }
}

pub struct ActiveTerminal {
    pub id: ExecSessionId,
    /// 已喂入解析器的捕获流字节 offset(next_offset 口径)。
    pub applied: u64,
    pub is_final: bool,
}

pub struct TerminalPanel {
    pub open: bool,
    pub expanded: bool,
    pub(crate) closing: bool,
    pub list_collapsed: bool,
    pub selected: Option<ExecSessionId>,
    /// 单实例屏:同一时刻只解析当前选中会话(抽屉纪律 3)。
    pub active: Option<ActiveTerminal>,
    /// 同步标记:(id, 目标 offset, final) 全等 → 屏面静态,sync 免克隆窗口文本。
    pub(crate) synced: Option<(ExecSessionId, u64, bool)>,
    pub(crate) synced_style: Option<(ColsMode, u32)>,
    /// 由 `DaemonStore` 在渲染期写入:指示 L3 展开浮窗是否正在挂载 `view`(含退场期),严禁双挂载。
    modal_visible: Cell<bool>,
    pub(crate) last_modal_sig: Vec<(ExecSessionId, u8)>,
    /// 只读虚拟终端实体(支持滚轮回滚、横向平移与鼠标拖拽/Ctrl+C 复制)。
    /// `None` = 抽屉从未打开或已被压缩释放:网格(`alacritty_terminal::Term`)按需重建。
    view: Option<Entity<TerminalView>>,
}

impl TerminalPanel {
    pub fn new(_cx: &mut Context<SessionStore>) -> Self {
        Self {
            open: false,
            expanded: false,
            closing: false,
            list_collapsed: false,
            selected: None,
            active: None,
            synced: None,
            synced_style: None,
            modal_visible: Cell::new(false),
            last_modal_sig: Vec::new(),
            view: None,
        }
    }

    /// 惰性构造只读终端实体:只有抽屉/浮窗真正要挂载时才建网格。
    pub fn view(&mut self, cx: &mut App) -> Entity<TerminalView> {
        if self.view.is_none() {
            self.view = Some(cx.new(|cx| {
                let mut view = TerminalView::new_readonly("exec-terminal-view", cx.focus_handle());
                view.set_cols_mode(ColsMode::FixedGrid(
                    BACKEND_EXEC_PTY_COLS,
                    BACKEND_EXEC_PTY_ROWS,
                ));
                view.set_font_size(Some(10.0));
                view
            }));
        }
        self.view.clone().expect("刚构造")
    }

    /// 已构造的终端实体(只读/清屏路径;`None` = 从未打开过抽屉,严禁触发急切建网)。
    pub fn existing_view(&self) -> Option<Entity<TerminalView>> {
        self.view.clone()
    }

    /// 释放终端网格实体与解析态(非活跃压缩/关闭抽屉)。
    pub fn release_view(&mut self) {
        self.view = None;
        self.active = None;
        self.synced = None;
        self.synced_style = None;
    }

    pub fn is_expanded(&self) -> bool {
        self.open && self.expanded
    }

    pub fn modal_visible(&self) -> bool {
        self.modal_visible.get()
    }

    pub fn set_modal_visible(&self, visible: bool) {
        self.modal_visible.set(visible);
    }
}
