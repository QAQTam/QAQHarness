//! 覆盖层、确认动作与会话绑定剪枝（自 `app/mod.rs` 按域拆出，行为不变）。

use super::*;

#[derive(Debug, Clone)]
pub struct Toast {
    pub level: NoticeLevel,
    pub text: String,
    pub at: Instant,
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    DeleteSession(String),
    ArchiveSession(String),
    CloseTab(String),
    UndoTurn {
        session_id: String,
        turn_id: String,
    },
    /// `/export` 指向已存在文件或隐藏路径（审计 F4）：写入前二次确认。
    /// 导出内容取 `session_id` 那个会话——判据说属于谁，执行就落在谁身上。
    ExportOverwrite {
        session_id: String,
        path: std::path::PathBuf,
    },
}

// Settings 变体内嵌完整编辑态，尺寸差较大；Box 化推迟到独立性能任务。
/// 管理台的工作区选择模式（会话行按 `m` / `M` 进入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspacePick {
    pub action: WorkspacePickAction,
    pub selected: usize,
}

/// 选择模式确认后的落点。两条正交轴照后端口径分开：
/// 归属移动（`move_session`/`detach`）不碰运行目录；改运行目录（`workspace.set`）
/// 写 canonical cwd，归属随注册表 canonical 匹配收敛。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacePickAction {
    Move,
    SetCwd,
}

/// 选择确认后的抽象落点（决策与命令发送解耦，便于单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkspacePickTarget {
    /// 目标工作区（协议强类型 id，不再过一遍字符串镜像）。
    Move { workspace_id: WorkspaceId },
    Detach,
    SetCwd { path: String },
}

/// 管理台一行的身份：分组头（注册表组或未分组）或会话行。
///
/// 行序 = 注册表组序（daemon 按 order 排好）+ 组内会话序，「未分组」固定最后。
/// 注册表为空（旧 daemon / 未拉到）时只有 `Session` 行 = 平面列表，与旧版完全一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManagerRow {
    /// `workspace` = `self.workspaces` 的下标；`None` = 未分组组头。
    Group { workspace: Option<usize> },
    /// 会话行；`list_index` 指向 `session_list_cache`。
    Session { list_index: usize },
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum Overlay {
    SessionList {
        selected: usize,
        show_archived: bool,
        /// 工作区选择模式；Some 时键盘焦点在选择列表上，Esc 只退模式不退页。
        pick: Option<WorkspacePick>,
    },
    Settings(settings::SettingsState),
    /// `/remote`：远端 daemon 直连 + 设备配对。**应用级**，不绑定某个会话。
    Remote(remote::RemoteState),
    Help,
    AttachPath {
        input: Vec<char>,
        cursor: usize,
        session_id: String,
    },
    Confirm {
        action: ConfirmAction,
    },
    /// 二级：/new 的工作区路径输入（/ 本身的一级菜单为就地浮层，非 overlay）
    CwdInput {
        input: Vec<char>,
        cursor: usize,
    },
    /// `/history`：按回合浏览当前会话。
    ///
    /// 数据源是 **app 自己的 timeline 模型**，不依赖终端回滚缓冲。
    /// （没有标准序列），而且会被终端 evict。`detail` 为真时进入该回合的只读
    /// 详情视图（`selected` 指向 `timeline.turns` 的下标）。
    History {
        selected: usize,
        detail: bool,
        scroll: usize,
    },
    /// `/subagents`：Team projection roster + inbox。
    Subagents {
        selected: usize,
        filter: String,
    },
    /// 思考回放浮层（§4.5）：当前活动回合的 reasoning body（内存零抓取）。
    /// 只读 + 滚动；Esc 关闭。body 在推入时快照（后续 delta 不刷新——回放语义）。
    Thinking {
        session_id: String,
        scroll: usize,
        body: String,
    },
    /// 账号登录面板（ChatGPT 套餐 / DeepSeek 账号）。
    ///
    /// **全局** overlay：登录是 daemon 级身份，与活动会话无关（spec §0.1：
    /// 登录类方法不要求 seed、不要求 attach）。
    Account(account::AccountState),
}

impl ConfirmAction {
    /// 该确认动作最终作用的会话 session_id。
    pub fn session_id(&self) -> &str {
        match self {
            ConfirmAction::DeleteSession(session_id)
            | ConfirmAction::ArchiveSession(session_id)
            | ConfirmAction::CloseTab(session_id) => session_id,
            ConfirmAction::UndoTurn { session_id, .. } => session_id,
            ConfirmAction::ExportOverwrite { session_id, .. } => session_id,
        }
    }
}

impl Overlay {
    /// 该 overlay 绑定的会话 session_id；`None` = 全局 overlay，与活动标签无关。
    ///
    /// 判据是「它的确认/提交动作会落到哪个 session_id 上」，不是「它看起来像不像弹窗」：
    ///
    /// - **session_id 绑定**：`Confirm`（三个动作都携带 session_id，按 `y` 直接作用于那个
    ///   session_id）与 `AttachPath`（附件上传落在某个会话上）。切标签后它们就是过期
    ///   指令——确认类 overlay 绝不能跨标签生效。
    /// - **全局**：`SessionList`（daemon 全局会话列表）、`Settings`（全局配置）、
    ///   `Help`、`CwdInput`（`/new` 的工作区输入，此时还没有 session_id）。它们与当前标签
    ///   无关，切标签**不该**把它们关掉——一刀切清空会误伤设置页这类全局面板。
    ///
    /// `AttachPath` 的判据与执行必须同源：它的上传目标由
    /// [`Overlay::attach_submit`] 给出，取的就是这里的 `session_id`（不是提交那一刻的
    /// 活动标签）。此前 `bound_session_id()` 说「属于 session_id X」而上传查 `active_session_id()`，
    /// 两条路径结论相反，`AttachPath.session_id` 沦为死字段。
    pub fn bound_session_id(&self) -> Option<&str> {
        match self {
            Overlay::Confirm { action } => Some(action.session_id()),
            Overlay::AttachPath { session_id, .. } => Some(session_id),
            Overlay::Thinking { session_id, .. } => Some(session_id),
            // History 渲染的是**当前活动会话**的 timeline，自己不持有 session_id：
            // 切标签时让它跟着走，不关掉（与 SessionList/Settings 同属全局面）。
            Overlay::SessionList { .. }
            | Overlay::Settings(_)
            | Overlay::Account(_)
            | Overlay::Remote(_)
            | Overlay::Help
            | Overlay::History { .. }
            | Overlay::Subagents { .. }
            | Overlay::CwdInput { .. } => None,
        }
    }

    /// `AttachPath` 按 Enter 的提交动作：目标 session_id + 去空白后的路径。
    ///
    /// 取 `AttachPath` 的**字段**而不是 `&self`：只有 Enter 分支需要它，且只可能是
    /// `AttachPath`——放在 `overlay_key` 的 `match` 之前会让每次按键（包括输入路径
    /// 的每个字符）都白做一次 `String` 分配，也让「只有 AttachPath 有这个动作」
    /// 这件事变成运行期判断。
    ///
    /// - 目标 session_id **恒取 overlay 自己存的那个**——这是附件目标 session_id 的单一事实源，
    ///   与 [`Overlay::bound_session_id`] 的判据一致（判据说属于谁，执行就落在谁身上）；
    /// - 空路径（或纯空白）→ `None`：不提交。
    pub fn attach_submit(input: &[char], session_id: &str) -> Option<AttachSubmit> {
        let path = input.iter().collect::<String>().trim().to_owned();
        (!path.is_empty()).then(|| AttachSubmit {
            target_session_id: session_id.to_owned(),
            path,
        })
    }
}

/// 附件上传的目标：**只能**由 [`Overlay::attach_submit`] 产生（`overlay_key` 的
/// `AttachPath` Enter 分支是唯一调用点）。
///
/// 这样「上传挂到哪个会话」不可能与 overlay 的身份漂移：上传入口拿不到
/// `active_session_id()`，只有一个来源。判据（`bound_session_id()`）、剪枝（切标签即关闭）、
/// 执行（用存量 session_id 上传）三条路径由此自洽。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachSubmit {
    target_session_id: String,
    path: String,
}

impl AttachSubmit {
    /// 拆成 `(目标 session_id, 路径)`——上传入口只通过它取值。
    pub fn into_parts(self) -> (String, String) {
        (self.target_session_id, self.path)
    }
}

/// 清掉「不属于 `session_id`」的 session_id 绑定 overlay（纯函数，便于回归测试）。
///
/// 全局 overlay（`bound_session_id() == None`）原样保留且保持相对顺序；删掉的若是栈顶，
/// 下面那层自然接管——渲染与按键路由都取 `overlays.last()`，两处一致。
pub fn prune_session_id_bound_overlays(overlays: &mut Vec<Overlay>, session_id: Option<&str>) {
    overlays.retain(|o| match (o.bound_session_id(), session_id) {
        (None, _) => true,
        (Some(bound), Some(active)) => bound == active,
        (Some(_), None) => false,
    });
}
