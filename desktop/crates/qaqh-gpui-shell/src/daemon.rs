//! DaemonStore:RingingV3 契约字段,多会话 store 常驻,输入框在窗口上下文内构造。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::AppContext as _;
use gpui_kit::Context;
use gpui_kit::Entity;
use gpui_kit::Subscription;
use gpui_kit::Window;
use qaqh_protocol::{ActivityState, SessionId, ToolMode, WorkspaceId};

pub use crate::pages::ToolsTab;
use qaqh_config_schema::profile::ProfilesDocument;
use qaqh_protocol::{
    AccountRequest, AccountResponse, ConfigRequest, ConfigResponse, DsAccountStatusView,
    DsBalanceView, DsBonusView, ProviderPresetView, SessionEvent, SessionRequest, SessionResponse,
    SessionSummary, ShellRequest, ShellView, SiwcConnectionState, SiwcStatusView,
    SkillsCatalogView, TeamOverview, TranscriptPage,
};

use gpui_kit::component::input::{InputEvent, InputState};
use qaqh_gpui_session::nav_projection::SessionProjection;
use qaqh_gpui_session::store::{
    AccountService, AccountSignIn, SessionRow, SessionStore, SettingsEditor, StreamState, TodoRow,
    model_options_from, rows_from, selection_from_profile, todos_from,
};
use qaqh_gpui_wire::bridge::BridgeMsg;
use qaqh_gpui_wire::bridge::BridgeRequest;

use crate::shell_panel::ShellTabState;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

/// 主导航分区(对齐 Overcoder v5.0: 主页 / 工具 / 团队 / 接入)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrimarySection {
    #[default]
    Home,
    Tools,
    Team,
    Access,
    GitHub,
}

/// 全局策略页行内输入框实体集合:改完回车或点应用即写 daemon,告别整页切表单。
pub struct GlobalConfigInputs {
    pub tool_allowlist: Entity<InputState>,
    pub auto_compact: Entity<InputState>,
    pub soft_handoff: Entity<InputState>,
    pub idle_unload: Entity<InputState>,
    pub pwsh_path: Entity<InputState>,
    pub bash_path: Entity<InputState>,
    pub goal_budget: Entity<InputState>,
    pub seeded: bool,
}

/// 侧栏右键菜单目标:会话行或工作区标题行。
pub enum SidebarCtxTarget {
    Session {
        session_id: SessionId,
        archived: bool,
    },
    Workspace {
        workspace_id: WorkspaceId,
        title: String,
        archived_view: bool,
        session_ids: Vec<SessionId>,
    },
}

/// 侧栏右键菜单状态:目标对象 + 打开位置;删除统一走二段确认。
pub struct SidebarCtxMenu {
    pub target: SidebarCtxTarget,
    pub position: gpui_kit::Point<gpui_kit::Pixels>,
    pub confirm_delete: bool,
}

/// 侧栏行内重命名目标:同一时刻最多激活一个重命名输入框。
#[derive(Clone, PartialEq, Eq)]
pub enum RenameTarget {
    Session(SessionId),
    Workspace(WorkspaceId),
}

/// 窗口级跨区飞箱状态:A 卡头盒槽 → 侧栏后继会话行。
pub struct FlyBoxState {
    pub from: gpui_kit::Point<gpui_kit::Pixels>,
    pub target_session_id: SessionId,
    pub started_at: std::time::Instant,
}

pub struct DaemonStore {
    pub last_operation: Option<String>,
    pub connection: qaqh_gpui_wire::bridge::ConnectionState,
    pub workbench: qaqh_gpui_session::persist::Workbench,
    pub session_search: Entity<InputState>,
    pub show_archived: bool,
    pub lines: Vec<String>,
    /// 名册投影(侧栏分组排序用)。
    pub sessions: Vec<SessionRow>,
    /// 名册权威视图(会话设置/活动态的直读来源)。
    pub summaries: Vec<SessionSummary>,
    pub workspaces: Vec<qaqh_protocol::WorkspaceEntry>,
    /// 侧栏分组折叠状态(组标题)。
    pub collapsed: HashSet<String>,
    /// 侧栏工作区分组展开全部会话的组键(未在集合中时默认展示前 5 条)。
    pub expanded_more: HashSet<String>,
    /// 侧栏右键菜单(会话行/工作区行右键打开;None = 关闭)。
    pub ctx_menu: Option<SidebarCtxMenu>,
    /// 侧栏行内重命名草稿(目标, 输入框实体)。
    pub rename_draft: Option<(RenameTarget, Entity<InputState>)>,
    /// 设置页打开状态(占用主区,侧栏常驻)。
    pub settings_open: bool,
    /// 设置页 daemon 侧数据:config.load 快照 + provider.list + 官方预设表。
    pub config: Option<qaqh_config_schema::profile::ConfigDto>,
    /// 本地同帧乐观投影尚未被权威 FullDocument 覆盖（失败时据此回滚一次）。
    pub(crate) config_optimistic: bool,
    pub providers: Option<Arc<ProfilesDocument>>,
    pub provider_presets: Vec<ProviderPresetView>,
    /// ADR-0069: 探测到的 ACP Agent 与启动栏选中的执行引擎。
    pub acp_agents: Vec<qaqh_protocol::AcpAgentView>,
    pub selected_backend: qaqh_protocol::MemberBackend,
    /// 设置页「外部 ACP」内联表单/探测状态。
    pub acp_settings: crate::acp_state::AcpSettingsState,
    pub new_model: Option<qaqh_protocol::ModelSelection>,
    /// 主导航当前分区与页内状态(Overcoder v5.0: 主页/工具/团队/接入)。
    pub section: PrimarySection,
    pub page_epoch: u64,
    pub tools_tab: ToolsTab,
    pub desk_motion: crate::tab_motion::DeskMotion,
    pub skills_scanning: bool,
    pub skills_report: Option<SkillsCatalogView>,
    pub expanded_skills: HashSet<String>,
    pub skill_diags_expanded: bool,
    pub dismissed_skill_diags: HashSet<(String, String, String)>,
    pub team_page_seed: Option<SessionId>,
    pub team_page_snapshot: Option<(SessionId, TeamOverview)>,
    pub team_page_loading: bool,
    pub github_workbench_view: Option<Entity<qaqh_gpui_session::github::GitHubWorkbenchView>>,
    pub github_account: Entity<qaqh_gpui_session::github::GitHubAccountStore>,
    pub github_account_mode: bool,
    /// 主页与工作态共享的唯一独立 Composer 实体及其灯箱状态。
    pub startup_composer: Entity<qaqh_gpui_session::composer::Composer>,
    pub startup_lightbox: Option<(qaqh_protocol::ImageRefView, Option<String>)>,
    pub startup_tool_mode: Option<ToolMode>,
    /// 新建会话/内联启动页激活状态 + 选择(workspace 下标)。
    pub new_session_open: bool,
    /// 启动首份会话名册是否已完成冷/热启动路由判定。
    pub startup_routed: bool,
    /// 本进程内已知上一回合失败或中断的会话 id（切走后仍保留红感叹号提示）。
    pub failed_sessions: HashSet<SessionId>,
    pub creating_session: bool,
    pub new_workspace: usize,
    /// 新建会话后要投递的首条消息(启动页输入/交接文档)。
    pub pending_first_message: Option<qaqh_gpui_session::store::PendingFirstMessage>,
    /// 设置页字体输入框(Enter 应用,由订阅驱动)。
    pub font_field: Entity<InputState>,
    pub settings_editor: SettingsEditor,
    pub settings_form: Option<crate::settings_ui::Form>,
    pub model_probe: Option<crate::model_probe_ui::ModelProbeState>,
    /// 账号域状态(siwc=ChatGPT 套餐 / dsaccount=DeepSeek 账号)。
    pub siwc: Option<SiwcStatusView>,
    pub dsaccount: Option<DsAccountStatusView>,
    pub ds_balance: Option<DsBalanceView>,
    pub ds_bonuses: Vec<DsBonusView>,
    /// DeepSeek 账号模型同步状态与首登/启动自检标记。
    pub ds_models_syncing: bool,
    ds_auto_synced: bool,
    /// 进行中的浏览器登录流程(Some = 轮询中)。
    pub sign_in: Option<AccountSignIn>,
    /// 账号页操作结果行(错误/提示)。
    pub account_line: Option<String>,
    /// 所有访问过的会话 store(事件按 seed 路由,后台不丢)。
    pub stores: Vec<Entity<SessionStore>>,
    pub current: Option<Entity<SessionStore>>,
    /// 全局单份 blob 缓存(所有会话共享同一份 `Arc<[u8]>`,到货只写一次)。
    pub blobs: qaqh_gpui_session::blob_cache::SharedBlobCache,
    /// 当前会话推来的极小投影:侧栏/标题栏只读这里,渲染期不再碰 `SessionStore`。
    pub projection: SessionProjection,
    /// 当前会话的 todo 快照(seed, items)。
    pub todos: Option<(SessionId, Vec<TodoRow>)>,
    /// 当前会话的 team 快照(ADR-0014):无推送,选中/轮询刷新。
    pub team: Option<(SessionId, TeamOverview)>,
    /// 用户 shell 终端坞(ADR-0028):标签/进程生命周期归 store,不归 DOM;
    /// 隐藏坞/切会话不断流,只有显式关标签才 shell.close(§D5 断联不 kill)。
    pub shell_dock_open: bool,
    pub shells: Vec<ShellView>,
    pub shell_active: Option<String>,
    pub shell_tabs: HashMap<String, ShellTabState>,
    /// 上次用的档位(「+」直开沿用;Windows Terminal 同律)。
    pub shell_last_kind: &'static str,
    pub shell_opening: Option<&'static str>,
    pub shell_error: Option<String>,
    /// 工作台面板收折态(弹簧动画驱动)。
    pub sidebar_open: bool,
    /// 因右侧二分抽屉（代码面板或后台执行观察窗）展开而自动收起侧栏;关闭或切走时按原样恢复。
    pub sidebar_restore_on_side_panel_close: bool,
    pub inspector_open: bool,
    /// 工作区页行内路径输入框。
    pub workspace_path_input: Entity<InputState>,
    /// 全局策略页行内输入框。
    pub global_inputs: GlobalConfigInputs,
    /// 跨组件交接飞箱坐标锚点表。
    pub handoff_anchors: qaqh_gpui_session::handoff::HandoffAnchors,
    /// 正在播放的跨区飞箱浮层状态。
    pub fly_box: Option<FlyBoxState>,
    /// 飞箱代际令牌(防手切打断后回调误切会话)。
    pub fly_box_epoch: u64,
    /// 缓存会话的导航事件订阅(随 LRU 淘汰一起清理)。
    pub session_subs: Vec<(SessionId, Subscription)>,
    /// MCP 管理面 + 插件市场的客户端状态(渲染在 mcp_ui / plugins_ui)。
    pub mcp: crate::mcp_state::McpWorkbench,
    /// Hooks 配置、三来源审计与信任审批状态(渲染在 hooks_ui)。
    pub hooks: crate::hooks_state::HooksWorkbench,
    /// 沙箱环境分步自检状态(渲染在 sandbox_ui)。
    pub sandbox: crate::sandbox_ui::SandboxPreflightState,
    /// 运行资源监控面板状态(渲染在 resource_monitor_ui，仅前台打开时 1Hz 拉取)。
    pub monitor: crate::resource_monitor_ui::ResourceMonitorState,
    /// 桌面宠物（qaqh-pet）本地子进程启停状态(渲染在 pet_panel)。
    pub pet: crate::pet_panel::PetController,
    /// 窗口内开屏覆层状态(渲染在 splash_ui,就绪退场后卸载)。
    pub splash: crate::splash_ui::SplashState,
    /// 全局命令面板状态（Ctrl+K，渲染在 command_palette）。
    pub palette: crate::command_palette::CommandPaletteState,
    pub requests: UnboundedSender<BridgeRequest>,
}

impl DaemonStore {
    /// 是否还有常驻呼吸动效需要低频脉冲驱动(连接中/名册里有活体会话/当前会话在跑)。
    ///
    /// `qaqh-gpui` 的脉冲 ticker 每 125ms 问一次:true 才 `cx.notify()`,
    /// 静止态零重绘(`DESIGN-LAW` §0.4);false 时连 ticker 也不产生帧。
    pub fn wants_pulse(&self, cx: &gpui_kit::App) -> bool {
        matches!(
            self.connection,
            qaqh_gpui_wire::bridge::ConnectionState::Connecting
        ) || self
            .sessions
            .iter()
            .any(|row| !matches!(row.activity, ActivityState::Idle))
            || self.shell_opening.is_some()
            || self
                .current
                .as_ref()
                .is_some_and(|store| store.read(cx).wants_pulse())
    }

    pub fn new(
        requests: UnboundedSender<BridgeRequest>,
        workbench: qaqh_gpui_session::persist::Workbench,
        load_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let session_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索会话…"));
        // 侧栏过滤随输入实时刷新(事件类型标注同上,InputState 发多种事件)。
        cx.subscribe(&session_search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        let font_field = cx.new(|cx| InputState::new(window, cx).placeholder("系统默认…"));
        // Enter 应用字体设置。
        cx.subscribe(&font_field, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                let text = this.font_field.read(cx).value().trim().to_string();
                qaqh_gpui_kit::settings::update(cx, |content| {
                    content.typography.ui_font_family = text
                });
            }
        })
        .detach();
        let workspace_path_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入或浏览 daemon 所在机器的工作区目录…")
        });
        let global_inputs = GlobalConfigInputs {
            tool_allowlist: cx.new(|cx| InputState::new(window, cx).placeholder("逗号分隔工具名…")),
            auto_compact: cx.new(|cx| InputState::new(window, cx).placeholder("0.75")),
            soft_handoff: cx.new(|cx| InputState::new(window, cx).placeholder("0（关闭）")),
            idle_unload: cx.new(|cx| InputState::new(window, cx).placeholder("秒，0 为关闭")),
            pwsh_path: cx.new(|cx| InputState::new(window, cx).placeholder("自动探测")),
            bash_path: cx.new(|cx| InputState::new(window, cx).placeholder("自动探测")),
            goal_budget: cx.new(|cx| InputState::new(window, cx).placeholder("留空 = 不限")),
            seeded: false,
        };
        let blobs = qaqh_gpui_session::blob_cache::SharedBlobCache::default();
        let startup_composer = crate::startup_composer::new_composer(&blobs, window, cx);
        Self {
            last_operation: None,
            connection: qaqh_gpui_wire::bridge::ConnectionState::Connecting,
            collapsed: workbench.collapsed.iter().cloned().collect(),
            expanded_more: HashSet::new(),
            workbench,
            session_search,
            show_archived: false,
            ctx_menu: None,
            rename_draft: None,
            lines: vec![load_error.unwrap_or_else(|| "qaqh-gpui 启动…".into())],
            sessions: Vec::new(),
            summaries: Vec::new(),
            workspaces: Vec::new(),
            settings_open: false,
            config: None,
            config_optimistic: false,
            providers: None,
            provider_presets: Vec::new(),
            acp_agents: Vec::new(),
            selected_backend: qaqh_protocol::MemberBackend::NativeSession,
            acp_settings: crate::acp_state::AcpSettingsState::default(),
            new_model: None,
            section: PrimarySection::Home,
            page_epoch: 0,
            tools_tab: ToolsTab::Skills,
            desk_motion: crate::tab_motion::DeskMotion::default(),
            skills_scanning: false,
            skills_report: None,
            expanded_skills: HashSet::new(),
            skill_diags_expanded: false,
            dismissed_skill_diags: HashSet::new(),
            team_page_seed: None,
            team_page_snapshot: None,
            team_page_loading: false,
            github_workbench_view: None,
            github_account: {
                let acc = cx.new(|_| qaqh_gpui_session::github::GitHubAccountStore::default());
                cx.observe(&acc, |_, _, cx| cx.notify()).detach();
                acc
            },
            github_account_mode: true,
            startup_composer,
            startup_lightbox: None,
            startup_tool_mode: None,
            new_session_open: true,
            startup_routed: false,
            failed_sessions: HashSet::new(),
            creating_session: false,
            new_workspace: 0,
            pending_first_message: None,
            font_field,
            settings_editor: SettingsEditor::default(),
            settings_form: None,
            model_probe: None,
            siwc: None,
            dsaccount: None,
            ds_balance: None,
            ds_bonuses: Vec::new(),
            ds_models_syncing: false,
            ds_auto_synced: false,
            sign_in: None,
            account_line: None,
            stores: Vec::new(),
            current: None,
            blobs,
            projection: SessionProjection::default(),
            todos: None,
            team: None,
            shell_dock_open: false,
            shells: Vec::new(),
            shell_active: None,
            shell_tabs: HashMap::new(),
            shell_last_kind: "pwsh",
            shell_opening: None,
            shell_error: None,
            sidebar_open: true,
            sidebar_restore_on_side_panel_close: false,
            inspector_open: false,
            workspace_path_input,
            global_inputs,
            handoff_anchors: Default::default(),
            fly_box: None,
            fly_box_epoch: 0,
            session_subs: Vec::new(),
            mcp: crate::mcp_state::McpWorkbench::default(),
            hooks: crate::hooks_state::HooksWorkbench::default(),
            sandbox: crate::sandbox_ui::SandboxPreflightState::default(),
            monitor: crate::resource_monitor_ui::ResourceMonitorState::default(),
            pet: crate::pet_panel::PetController::default(),
            splash: crate::splash_ui::SplashState::default(),
            palette: crate::command_palette::CommandPaletteState::new(window, cx),
            requests,
        }
    }

    /// 把 daemon 全局配置快照同步进设置页行内输入框。
    pub(crate) fn sync_global_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = &self.config else {
            return;
        };
        let allowlist = config.tool_allowlist.join(", ");
        let compact = config.auto_compact_threshold.to_string();
        let soft_handoff = config.soft_handoff_tokens.to_string();
        let unload = config.session_idle_unload_secs.to_string();
        let pwsh_path = config
            .exec
            .shell_paths
            .get("pwsh")
            .cloned()
            .unwrap_or_default();
        let bash_path = config
            .exec
            .shell_paths
            .get("bash")
            .cloned()
            .unwrap_or_default();
        let budget = config
            .goals
            .max_token_budget
            .map(|b| b.to_string())
            .unwrap_or_default();
        self.global_inputs
            .tool_allowlist
            .update(cx, |f, cx| f.set_value(&allowlist, window, cx));
        self.global_inputs
            .auto_compact
            .update(cx, |f, cx| f.set_value(&compact, window, cx));
        self.global_inputs
            .soft_handoff
            .update(cx, |f, cx| f.set_value(&soft_handoff, window, cx));
        self.global_inputs
            .idle_unload
            .update(cx, |f, cx| f.set_value(&unload, window, cx));
        self.global_inputs
            .pwsh_path
            .update(cx, |f, cx| f.set_value(&pwsh_path, window, cx));
        self.global_inputs
            .bash_path
            .update(cx, |f, cx| f.set_value(&bash_path, window, cx));
        self.global_inputs
            .goal_budget
            .update(cx, |f, cx| f.set_value(&budget, window, cx));
        self.global_inputs.seeded = true;
    }

    pub(crate) fn active_side_panel_open(&self, cx: &gpui_kit::App) -> bool {
        self.section == PrimarySection::Home
            && !self.new_session_open
            && self.current.as_ref().is_some_and(|store| {
                let s = store.read(cx);
                s.code_panel.is_open() || s.github.drawer_open || s.terminal_panel.open
            })
    }

    /// 联动左侧工作区列表与右侧二分面板(代码/文档面板或后台执行观察窗):
    /// 右侧面板展开时自动收回侧栏形成左右二分;收回或切离时恢复侧栏原样。
    pub(crate) fn sync_sidebar_for_side_panel(&mut self, cx: &mut Context<Self>) {
        if self.active_side_panel_open(cx) {
            if self.sidebar_open {
                self.sidebar_open = false;
                self.sidebar_restore_on_side_panel_close = true;
                cx.notify();
            }
        } else if self.sidebar_restore_on_side_panel_close {
            self.sidebar_open = true;
            self.sidebar_restore_on_side_panel_close = false;
            cx.notify();
        }
        crate::github_workbench::sync_active(self, cx);
    }

    pub(crate) fn toggle_sidebar_manual(&mut self, open: Option<bool>, cx: &mut Context<Self>) {
        self.sidebar_restore_on_side_panel_close = false;
        self.sidebar_open = open.unwrap_or(!self.sidebar_open);
        cx.notify();
    }

    /// 切换主导航分区(主页 / 工具 / 团队 / 接入)并自动触发对应数据加载。
    pub fn navigate(
        &mut self,
        section: PrimarySection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.section != section || self.settings_open {
            self.page_epoch = self.page_epoch.wrapping_add(1);
        }
        self.section = section;
        self.settings_open = false;
        self.settings_form = None;
        self.new_session_open = section == PrimarySection::Home;
        match section {
            PrimarySection::Home => {
                self.refresh_providers();
                self.startup_composer
                    .update(cx, |composer, cx| composer.focus(window, cx));
            }
            PrimarySection::Tools => { self.refresh_config(); self.refresh_skills(); }
            PrimarySection::Team => {
                if self.team_page_seed.is_none() {
                    self.team_page_seed = self.current.as_ref().map(|c| c.read(cx).session_id.clone())
                        .or_else(|| self.sessions.iter().find(|s| !s.archived).map(|s| s.id.clone()));
                }
                self.refresh_team_page();
            }
            PrimarySection::Access => {
                self.refresh_accounts(); self.refresh_account_balances();
                self.refresh_providers(); self.refresh_config();
            }
            PrimarySection::GitHub => crate::github_workbench::on_enter(self, cx),
        }
        self.sync_sidebar_for_side_panel(cx);
        cx.notify();
    }

    /// 打开内联 StartupView 准备新建对话,并聚焦其双层 Composer。
    pub fn open_startup(
        &mut self,
        workspace_idx: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(idx) = workspace_idx {
            self.new_workspace = idx;
        }
        if !self.new_session_open || self.section != PrimarySection::Home || self.settings_open {
            self.page_epoch = self.page_epoch.wrapping_add(1);
        }
        self.section = PrimarySection::Home;
        self.new_session_open = true;
        self.settings_open = false;
        self.settings_form = None;
        self.refresh_providers();
        self.startup_composer
            .update(cx, |composer, cx| composer.focus(window, cx));
        self.sync_sidebar_for_side_panel(cx);
        cx.notify();
    }

    /// 单请求投递；桥已断时丢弃(连接状态由 `ConnectionState` 反映,不静默续命)。
    fn send(&self, request: BridgeRequest) {
        let _ = self.requests.unbounded_send(request);
    }

    /// 拉服务商目录(`config.list_providers`,`raw` 是 providers.toml JSON)。
    pub fn refresh_providers(&self) {
        self.send(BridgeRequest::Config(ConfigRequest::ListProviders));
        self.send(BridgeRequest::Config(ConfigRequest::ListAcpAgents));
    }

    /// 拉全量配置快照(`config.load`)。
    pub fn refresh_config(&self) {
        self.send(BridgeRequest::Config(ConfigRequest::LoadFull));
    }

    pub fn refresh_presets(&self) {
        self.send(BridgeRequest::Config(ConfigRequest::ListProviderPresets));
    }

    /// 扫描当前工作区目录下的 Skills。
    pub fn refresh_skills(&mut self) {
        self.skills_scanning = true;
        let cwd = self
            .workspaces
            .get(self.new_workspace)
            .map(|workspace| workspace.path.clone())
            .or_else(|| {
                self.current
                    .as_ref()
                    .map(|_| ())
                    .and(self.sessions.iter().find(|s| !s.archived))
                    .and_then(|row| row.cwd.clone())
            });
        self.send(BridgeRequest::Session(SessionRequest::GetSkillsCatalog {
            cwd,
        }));
    }

    /// 刷新当前选中会话的后端工具目录（`ToolCatalogRequest::Get`）。
    pub fn refresh_tool_catalog(&self, cx: &gpui_kit::App) {
        if let Some(current) = &self.current {
            let session_id = current.read(cx).session_id.clone();
            self.send(BridgeRequest::ToolCatalog(
                qaqh_protocol::ToolCatalogRequest::Get { session_id },
            ));
        }
    }

    /// 刷新「团队」页当前选定会话的 team 快照。
    pub fn refresh_team_page(&mut self) {
        if let Some(seed) = self.team_page_seed.clone() {
            self.team_page_loading = true;
            self.send(BridgeRequest::Session(SessionRequest::GetTeam {
                session_id: seed,
            }));
        }
    }

    /// 打开设置页(种字体输入框与全局策略行内输入框 + 拉配置/服务商目录)。
    pub(crate) fn open_settings(
        &mut self,
        editor: SettingsEditor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.settings_open || self.settings_editor != editor {
            self.settings_open = true;
            self.new_session_open = false;
            self.settings_editor = editor;
            self.settings_form = None;
            let family = qaqh_gpui_kit::settings::get(cx)
                .typography
                .ui_font_family
                .clone();
            self.font_field
                .update(cx, |field, cx| field.set_value(&family, window, cx));
            self.sync_global_inputs(window, cx);
            self.refresh_config();
            self.refresh_providers();
            if self.provider_presets.is_empty() {
                self.refresh_presets();
            }
            if matches!(editor, SettingsEditor::Accounts | SettingsEditor::Catalog) {
                self.refresh_accounts();
                self.refresh_account_balances();
            }
            if editor == SettingsEditor::Config {
                let tx = self.requests.clone();
                self.sandbox.open(&tx);
            }
            if editor == SettingsEditor::Monitor {
                let tx = self.requests.clone();
                self.monitor.set_gpui_specs(window.gpu_specs());
                self.monitor.open(&tx);
                self.capture_frontend_sample();
            }
        }
        cx.notify();
    }

    pub(crate) fn sandbox_preflight_visible(&self) -> bool {
        self.settings_open && self.settings_editor == SettingsEditor::Config
    }
    pub(crate) fn resource_monitor_visible(&self) -> bool {
        self.settings_open && self.settings_editor == SettingsEditor::Monitor
    }

    pub(crate) fn capture_frontend_sample(&mut self) {
        let seq = self.monitor.next_frontend_seq();
        let (s, g) = crate::frontend_probe::capture(seq, self, self.monitor.gpui_specs());
        self.monitor.push_frontend(s, g);
    }

    pub fn handle(&mut self, message: BridgeMsg, window: &mut Window, cx: &mut Context<Self>) {
        match message {
            BridgeMsg::FromConnection(generation, message) => {
                if generation == qaqh_gpui_wire::bridge::connection_generation() {
                    self.handle(*message, window, cx);
                }
            }
            BridgeMsg::Daemon(event) => self.on_daemon_event(event, cx),
            BridgeMsg::Connection(state) => {
                let ready = matches!(
                    &state,
                    qaqh_gpui_wire::bridge::ConnectionState::Ready { .. }
                );
                self.connection = state;
                self.splash.on_connection(&self.connection);
                if ready {
                    self.shell_error = None;
                    self.refresh_accounts();
                    if self.shell_dock_open {
                        let _ = self.requests.unbounded_send(BridgeRequest::Shell(
                            ShellRequest::List { session_id: None },
                        ));
                    }
                }
                for store in &self.stores {
                    store.update(cx, |store, cx| {
                        if !ready {
                            store.snapshot_pending = true;
                            store.buffered_frames.clear();
                            store.stream = StreamState::Connecting;
                        }
                        cx.notify();
                    });
                }
                cx.notify();
            }
            BridgeMsg::Line(text) => {
                self.lines.push(text);
                if self.lines.len() > 200 {
                    self.lines.drain(..100);
                }
                cx.notify();
            }
            BridgeMsg::Command {
                session_id,
                command_id,
                result,
            } => {
                if let Ok(qaqh_protocol::CommandResponse::AcpOptionsUpdated(options)) = &result
                    && let Some(store) = session_id.as_ref().and_then(|seed| {
                        self.stores
                            .iter()
                            .find(|store| &store.read(cx).session_id == seed)
                    })
                {
                    let options = options.clone();
                    store.update(cx, |store, cx| {
                        store.acp_options = Some(options);
                        cx.notify();
                    });
                }
                let failure = result.as_ref().err().cloned();
                let store = session_id
                    .as_ref()
                    .and_then(|seed| {
                        self.stores
                            .iter()
                            .find(|store| &store.read(cx).session_id == seed)
                    })
                    .cloned()
                    .or_else(|| {
                        self.stores
                            .iter()
                            .find(|store| {
                                store
                                    .read(cx)
                                    .outbox
                                    .as_ref()
                                    .is_some_and(|outbox| outbox.command_id == command_id)
                            })
                            .cloned()
                    });
                if let Some(store) = store {
                    store.update(cx, |store, cx| {
                        let was_pending = store.outbox.as_ref().is_some_and(|outbox| {
                            outbox.command_id == command_id
                                && matches!(
                                    outbox.state,
                                    qaqh_gpui_wire::delivery::DeliveryState::Sending
                                        | qaqh_gpui_wire::delivery::DeliveryState::Uncertain
                                        | qaqh_gpui_wire::delivery::DeliveryState::Succeeded
                                )
                        }) && store.pending_send.is_some();
                        let delivered = crate::daemon_sync::delivered_state(&result);
                        if let Some(outbox) = &mut store.outbox
                            && outbox.command_id == command_id
                        {
                            // 若事件流先于回执抵达并已将 outbox 确认为 Succeeded，绝不能回退为 Accepted。
                            if !(outbox.state == qaqh_gpui_wire::delivery::DeliveryState::Succeeded
                                && delivered == qaqh_gpui_wire::delivery::DeliveryState::Accepted)
                            {
                                outbox.state = delivered;
                            }
                            if let Err(detail) = &result {
                                outbox.detail = detail.clone();
                            }
                        }
                        // 输入框已在发送同帧清空;受理后只结清已被事件流确认的 pending_send。
                        if was_pending
                            && delivered == qaqh_gpui_wire::delivery::DeliveryState::Accepted
                            && store.outbox.as_ref().is_some_and(|outbox| {
                                outbox.state == qaqh_gpui_wire::delivery::DeliveryState::Succeeded
                            })
                        {
                            store.pending_send = None;
                        }
                        // 被拒:原消息回填草稿区并清空 outbox,不丢用户输入。
                        if was_pending
                            && delivered == qaqh_gpui_wire::delivery::DeliveryState::Rejected
                        {
                            store.restore_outbox(window, cx);
                            store.operation_error = failure
                                .clone()
                                .map(|detail| format!("{detail}（已恢复为草稿）"));
                        }
                        if let Err(error) = store.persist_draft(cx) {
                            store.operation_error = Some(error);
                        }
                        cx.notify();
                    });
                }
                if let Some(error) = &failure {
                    self.last_operation = Some(format!("命令失败：{error}"));
                }
                cx.notify();
            }
            BridgeMsg::Session(result) => {
                self.handle_session_response(result, window, cx);
            }
            BridgeMsg::Mcp(result) => self.on_mcp(result, cx),
            BridgeMsg::Marketplace(result) => self.on_marketplace(result, cx),
            BridgeMsg::Config(result) => {
                self.handle_config_response(result, window, cx);
            }
            BridgeMsg::System(result) => {
                let tx = self.requests.clone();
                if self.monitor.handle_response(result, tx, cx) {
                    self.capture_frontend_sample();
                    cx.notify();
                }
            }
            BridgeMsg::Account(result) => {
                self.handle_account_response(result, cx);
            }
            BridgeMsg::Workspace(result) => match result {
                Ok(qaqh_protocol::WorkspaceResponse::List(entries)) => {
                    self.apply_workspaces(entries, cx);
                }
                Ok(qaqh_protocol::WorkspaceResponse::Created(entry)) => {
                    self.upsert_workspace(entry, cx);
                }
                Ok(qaqh_protocol::WorkspaceResponse::Ack) => {
                    cx.notify();
                }
                Ok(qaqh_protocol::WorkspaceResponse::AuthGrantRequired(challenge)) => {
                    crate::github_workbench::on_clone_auth_required(self, challenge, cx);
                }
                Ok(qaqh_protocol::WorkspaceResponse::CloneStarted {
                    clone_id,
                    target_dir,
                }) => {
                    crate::github_workbench::on_clone_started(self, clone_id, target_dir, cx);
                }
                Ok(qaqh_protocol::WorkspaceResponse::Clones(clones)) => {
                    crate::github_workbench::on_clones_listed(self, clones, cx);
                }
                Ok(qaqh_protocol::WorkspaceResponse::CloneCancelAck { cancelled }) => {
                    crate::github_workbench::on_clone_cancel_ack(self, cancelled, cx);
                }
                Err(error) => {
                    self.last_operation = Some(format!("工作区操作失败：{error}"));
                    cx.notify();
                }
            },
            BridgeMsg::Fs {
                session_id,
                request_id,
                result,
            } => {
                if let Some(store) = self
                    .stores
                    .iter()
                    .find(|s| s.read(cx).session_id == session_id)
                {
                    store.update(cx, |s, cx| {
                        if s.workspace_fs.apply_response(request_id, result) {
                            cx.notify();
                        }
                    });
                }
            }
            BridgeMsg::Gitx {
                session_id,
                request_id,
                result,
            } => {
                if let Some(store) = self
                    .stores
                    .iter()
                    .find(|s| s.read(cx).session_id == session_id)
                {
                    store.update(cx, |s, cx| {
                        if s.git_sync
                            .apply_response(request_id, &result, &mut s.git_grants)
                        {
                            if s.git_sync.take_pending_refresh() {
                                s.refresh_git_view();
                            }
                            cx.notify();
                            return;
                        }
                        let (c, blob) = s.git_state.apply_response(request_id, result);
                        if let Some(hash) = blob {
                            s.wanted_blobs.insert(hash);
                            let _ = s.requests.unbounded_send(BridgeRequest::FetchBlob(hash));
                        }
                        if s.git_state.take_post_commit_refresh() {
                            s.refresh_git_view();
                        }
                        if s.git_state.take_post_git_refresh() {
                            s.refresh_git_view();
                            s.git_state
                                .refresh_branches_and_worktrees(&s.session_id, &s.requests);
                        }
                        if c {
                            cx.notify();
                        }
                    });
                }
            }
            BridgeMsg::ToolCatalog { session_id, result } => {
                match result {
                    Ok(qaqh_protocol::ToolCatalogResponse::Catalog(catalog)) => {
                        let catalog = Arc::new(*catalog);
                        if let Some(store) = self
                            .stores
                            .iter()
                            .find(|store| store.read(cx).session_id == session_id)
                        {
                            store.update(cx, |store, cx| {
                                store.tool_catalog = Some(catalog);
                                cx.notify();
                            });
                        }
                    }
                    Err(error) => {
                        self.last_operation = Some(format!("工具目录读取失败：{error}"));
                    }
                }
                cx.notify();
            }
            BridgeMsg::Attachment { session_id, result } => {
                crate::startup_composer::on_attachment(self, session_id, result, window, cx);
            }
            BridgeMsg::Blob { hash, bytes } => {
                for store in &self.stores {
                    store.update(cx, |store, cx| {
                        let git_hit = store.git_state.apply_blob(hash, &bytes);
                        if store.wanted_blobs.remove(&hash) || git_hit {
                            cx.notify();
                        }
                    });
                }
                self.blobs.put(hash, bytes);
            }
            BridgeMsg::Sessions(value) => {
                let rows = rows_from(&value);
                crate::desktop::roster_notifications(&self.sessions, &rows, cx);
                self.sessions = rows;
                self.summaries = value;
                self.splash.mark_sessions_ready();
                for store in &self.stores {
                    let id = store.read(cx).session_id.clone();
                    if let Some(row) = self.sessions.iter().find(|row| row.id == id) {
                        let cwd = row.cwd.as_deref().map(Into::into);
                        store.update(cx, |store, _| {
                            let changed = store.code_panel.cwd != cwd;
                            store.code_panel.cwd = cwd;
                            if (changed || store.git_state.status.is_none())
                                && !store.git_state.status_loading
                                && (store.code_panel.cwd.is_some()
                                    || store.code_panel.local_root().is_some())
                            {
                                store
                                    .git_state
                                    .refresh_status(&store.session_id, &store.requests);
                            }
                        });
                    }
                    if let Some(summary) = self
                        .summaries
                        .iter()
                        .find(|summary| summary.session_id == id)
                    {
                        let summary = summary.clone();
                        store.update(cx, |store, cx| {
                            store.settings = Some(summary);
                            cx.notify();
                        });
                    }
                    self.sync_store_lineage(store, cx);
                }
                if !self.startup_routed && self.current.is_none() {
                    self.startup_routed = true;
                    if let Some(id) = crate::daemon_sync::pick_startup_session(
                        &self.sessions,
                        self.workbench.recent_session.as_deref(),
                    ) {
                        self.select(id, window, cx);
                        return;
                    }
                    self.section = PrimarySection::Home;
                    self.new_session_open = true;
                    self.refresh_providers();
                }
                cx.notify();
            }
            BridgeMsg::Workspaces(entries) => {
                self.apply_workspaces(entries, cx);
            }
            BridgeMsg::Transcript(page) => self.on_transcript(*page, cx),
            BridgeMsg::Event(seed, frame) => {
                let notification = match &frame.event {
                    SessionEvent::InteractionRequested { .. } => Some("会话等待你的响应"),
                    SessionEvent::TurnFinished { terminal, .. } => Some(match terminal {
                        qaqh_protocol::TurnTerminal::Completed => "本轮工作已结束",
                        _ => "本轮工作失败，请查看会话",
                    }),
                    _ => None,
                };
                let is_foreground = self
                    .current
                    .as_ref()
                    .is_some_and(|store| store.read(cx).session_id == seed);
                let review_turn = match &frame.event {
                    SessionEvent::TurnFinished { turn_id, .. } if is_foreground => {
                        Some(turn_id.clone())
                    }
                    _ => None,
                };
                let live_patch_event = if is_foreground {
                    match &frame.event {
                        SessionEvent::ToolArgumentsDelta {
                            tool_call_id,
                            tool_name,
                            ..
                        } if tool_name == "apply_patch" => {
                            Some(qaqh_gpui_session::code_panel::LivePatchEvent::Delta(
                                tool_call_id.clone(),
                            ))
                        }
                        SessionEvent::ToolCallUpdated { call, .. }
                            if is_terminal_tool_status(call.status) =>
                        {
                            Some(qaqh_gpui_session::code_panel::LivePatchEvent::Finished {
                                call_id: call.tool_call_id.clone(),
                                success: call.status == qaqh_protocol::ToolCallStatus::Succeeded,
                            })
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                // 任务板/留言板工具开工即刷新 team 快照(无 delta 推送；todo 走 TodosUpdated 事件)。
                let refresh_team = matches!(&frame.event, SessionEvent::ToolCallUpdated { call, .. }
                    if call.tool_name.starts_with("task_") || call.tool_name.starts_with("board_"));
                let store = self
                    .stores
                    .iter()
                    .find(|store| store.read(cx).session_id == seed)
                    .cloned();
                let Some(store) = store else {
                    return;
                };
                store.update(cx, |store, cx| {
                    if store.snapshot_pending {
                        store.buffered_frames.push(frame);
                        if store.buffered_frames.len() >= 256 {
                            store.buffered_frames.clear();
                            let _ = store
                                .requests
                                .unbounded_send(BridgeRequest::Refill(store.session_id.clone()));
                        }
                        return;
                    }
                    let previous_seq = store.seq;
                    let prev_outbox_state = store.outbox.as_ref().map(|o| o.state);
                    let mut should_notify =
                        qaqh_gpui_session::reducer::apply_frame(store, frame, cx);
                    if store.outbox.as_ref().map(|o| o.state) != prev_outbox_state {
                        let _ = store.persist_draft(cx);
                        should_notify = true;
                    }
                    if store.seq > previous_seq
                        && let Some(event) = live_patch_event
                    {
                        qaqh_gpui_session::code_panel::on_live_patch_event(store, event, cx);
                        should_notify = true;
                    }
                    if store.seq > previous_seq
                        && let Some(title) = notification
                    {
                        crate::desktop::notify(cx, store.session_id.as_str(), title);
                    }
                    if store.seq > previous_seq
                        && let Some(turn) = review_turn
                    {
                        qaqh_gpui_session::code_panel::auto_review(store, turn, cx);
                        should_notify = true;
                    }
                    if should_notify {
                        cx.notify();
                    }
                });
                // ADR-0016 自动接续:封箱线正开着且模型未声明「不拽我」→ 先播飞箱再切后继。
                if let Some(current) = self.current.as_ref()
                    && current.read(cx).session_id == seed
                {
                    let jump = current
                        .read(cx)
                        .handoff_auto_jump
                        .as_ref()
                        .and_then(|raw| SessionId::new(raw.clone()).ok());
                    if let Some(successor) = jump {
                        current.update(cx, |store, _| store.handoff_auto_jump = None);
                        self.jump_with_fly(successor, Some(seed.clone()), window, cx);
                    }
                }
                if refresh_team {
                    let _ = self.requests.unbounded_send(BridgeRequest::Session(
                        SessionRequest::GetTeam { session_id: seed },
                    ));
                }
            }
            BridgeMsg::Stream(seed, progress) => {
                let store = self
                    .stores
                    .iter()
                    .find(|store| store.read(cx).session_id == seed)
                    .cloned();
                if let Some(store) = store {
                    store.update(cx, |store, cx| {
                        store.stream = if progress.ended {
                            StreamState::Closed {
                                reason: "事件流已断开，正在重连".into(),
                            }
                        } else {
                            StreamState::Open
                        };
                        crate::store_cache::flush_pending_first_message(store, window, cx);
                        cx.notify();
                    });
                }
            }
            BridgeMsg::Snapshot(snapshot) => {
                let seed = snapshot.session_id.clone();
                let store = self
                    .stores
                    .iter()
                    .find(|store| store.read(cx).session_id == seed)
                    .cloned();
                let Some(store) = store else {
                    return;
                };
                store.update(cx, |store, cx| {
                    let prev_outbox_state = store.outbox.as_ref().map(|o| o.state);
                    qaqh_gpui_session::reducer::apply_snapshot(store, *snapshot);
                    qaqh_gpui_wire::diagnostics::record(
                        "snapshot",
                        Some(store.session_id.as_str()),
                        None,
                        Some(store.seq),
                    );
                    store.snapshot_pending = false;
                    for frame in std::mem::take(&mut store.buffered_frames) {
                        qaqh_gpui_session::reducer::apply_frame(store, frame, cx);
                    }
                    if store.outbox.as_ref().map(|o| o.state) != prev_outbox_state {
                        let _ = store.persist_draft(cx);
                    }
                    qaqh_gpui_session::reducer::sync_handoff_after_snapshot(store, cx);
                    crate::store_cache::flush_pending_first_message(store, window, cx);
                    cx.notify();
                });
                self.sync_projection_for_store(&store, cx);
            }
            BridgeMsg::ReviewContent {
                session_id,
                turn,
                request,
                texts,
            } => {
                if let Some(store) = self
                    .stores
                    .iter()
                    .find(|store| store.read(cx).session_id == session_id)
                {
                    store.update(cx, |store, cx| {
                        qaqh_gpui_session::code_panel::finish_review(store, turn, request, texts);
                        cx.notify();
                    });
                }
            }
            BridgeMsg::Watchdog(label) => {
                let Ok(seed) = SessionId::new(label) else {
                    return;
                };
                // 取消看门狗到点:仍在运行则本地收口暂态并重灌快照。
                let store = self
                    .stores
                    .iter()
                    .find(|store| store.read(cx).session_id == seed)
                    .cloned();
                if let Some(store) = store
                    && store.read(cx).activity == ActivityState::Running
                {
                    store.update(cx, |store, cx| {
                        qaqh_gpui_session::reducer::clear_transient(store);
                        cx.notify();
                    });
                    let _ = self.requests.unbounded_send(BridgeRequest::Refill(seed));
                    self.lines.push("取消超时:已本地收口并重灌快照".into());
                }
            }
            BridgeMsg::Shells(shells) => crate::shell_panel::sync_shells(self, shells, cx),
            BridgeMsg::ShellOpened(info) => crate::shell_panel::opened(self, info, window, cx),
            BridgeMsg::ShellRemoved(shell_id) => crate::shell_panel::removed(self, &shell_id, cx),
            BridgeMsg::ShellBytes { shell_id, bytes } => {
                crate::shell_panel::on_bytes(self, &shell_id, &bytes, cx);
            }
            BridgeMsg::ShellStatus { shell_id, status } => {
                crate::shell_panel::on_status(self, &shell_id, status, cx);
            }
            BridgeMsg::ShellError(error) => {
                crate::shell_panel::on_error(self, error, window, cx);
            }
            BridgeMsg::Shell(result) => {
                if let Err(error) = result {
                    crate::shell_panel::on_error(self, error, window, cx);
                }
            }
        }
    }

    fn on_transcript(&mut self, page: TranscriptPage, cx: &mut Context<Self>) {
        let seed = self.current.as_ref().map(|c| c.read(cx).session_id.clone());
        let Some(seed) = seed else { return };
        if let Some(store) = self
            .stores
            .iter()
            .find(|store| store.read(cx).session_id == seed)
        {
            store.update(cx, |store, cx| {
                qaqh_gpui_session::reducer::apply_transcript(store, page);
                cx.notify();
            });
        }
    }

    /// 会话域回执路由。
    fn handle_session_response(
        &mut self,
        result: Result<SessionResponse, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Err(error) => {
                self.creating_session = false;
                self.last_operation = Some(format!("会话操作失败：{error}"));
                // 乐观更新回滚：任何会话写失败都重取权威名册，绝不留下假状态。
                let _ = self.requests.unbounded_send(BridgeRequest::RefreshRoster);
                // 翻页失败(StaleCursor/代际失配):一律重取快照,禁止拼接。
                let reason = error;
                if let Some(store) = self.current.clone() {
                    store.update(cx, |store, cx| {
                        store.transcript_loading = false;
                        if reason.contains("Stale")
                            || reason.contains("cursor")
                            || reason.contains("epoch")
                        {
                            store.snapshot_pending = true;
                            store.operation_error = Some("时间线已变更，正在重新同步".into());
                            let _ = store
                                .requests
                                .unbounded_send(BridgeRequest::Refill(store.session_id.clone()));
                        }
                        cx.notify();
                    });
                }
            }
            Ok(SessionResponse::Created(summary)) => {
                self.creating_session = false;
                self.section = PrimarySection::Home;
                self.new_session_open = false;
                self.startup_lightbox = None;
                self.startup_composer
                    .update(cx, |composer, cx| composer.clear_draft(window, cx));
                self.lines
                    .push(format!("会话已创建:{}", summary.session_id.as_str()));
                self.upsert_session_summary(summary.clone(), cx);
                let pending = self.pending_first_message.take();
                self.select(summary.session_id.clone(), window, cx);
                if let Some(store) = self.current.clone() {
                    let blobs = self.blobs.clone();
                    store.update(cx, |store, cx| {
                        store.pending_first_message = pending;
                        store.code_panel.cwd = summary.cwd.clone().map(Into::into);
                        crate::startup_composer::dispatch_staged_first_uploads(
                            store, &blobs, window, cx,
                        );
                        cx.notify();
                    });
                }
            }
            Ok(SessionResponse::Sessions(list)) => {
                let rows = rows_from(&list);
                self.sessions = rows;
                self.summaries = list;
                cx.notify();
            }
            Ok(SessionResponse::Snapshot(snapshot)) => {
                self.handle(BridgeMsg::Snapshot(snapshot), window, cx);
            }
            Ok(SessionResponse::Page(page)) => {
                qaqh_gpui_wire::diagnostics::record("transcript", None, None, None);
                self.handle(BridgeMsg::Transcript(Box::new(*page)), window, cx);
            }
            Ok(SessionResponse::Todos(todos)) => {
                let rows = todos_from(&todos);
                let seed = self.current.as_ref().map(|c| c.read(cx).session_id.clone());
                if let Some(seed) = seed {
                    for store in &self.stores {
                        if store.read(cx).session_id == seed {
                            let rows = rows.clone();
                            store.update(cx, |s, cx| {
                                s.todos = rows;
                                cx.notify();
                            });
                        }
                    }
                    self.todos = Some((seed, rows));
                }
                cx.notify();
            }
            Ok(SessionResponse::Team(overview)) => {
                let seed = overview.session_id.clone();
                let matches_page = self.team_page_seed.as_ref() == Some(&seed);
                let is_current = self
                    .current
                    .as_ref()
                    .is_some_and(|c| c.read(cx).session_id == seed);
                if is_current {
                    if matches_page {
                        self.team_page_snapshot = Some((seed.clone(), (*overview).clone()));
                        self.team_page_loading = false;
                    }
                    self.team = Some((seed, *overview));
                } else if matches_page {
                    self.team_page_snapshot = Some((seed, *overview));
                    self.team_page_loading = false;
                }
                cx.notify();
            }
            Ok(SessionResponse::Skills(skills)) => {
                self.skills_scanning = false;
                self.skills_report = Some(skills);
                self.skill_diags_expanded = false;
                self.dismissed_skill_diags.clear();
                cx.notify();
            }
            Ok(SessionResponse::Summary(summary)) => {
                self.last_operation = None;
                self.upsert_session_summary(summary, cx);
            }
            Ok(SessionResponse::Ack) => {
                self.last_operation = None;
                cx.notify();
            }
        }
    }

    /// 配置域回执路由。
    fn handle_config_response(
        &mut self,
        result: Result<ConfigResponse, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(ConfigResponse::Providers { raw, .. }) => {
                match serde_json::from_str::<ProfilesDocument>(raw.as_str()) {
                    Ok(document) => {
                        let catalog = Arc::new(document);
                        for store in &self.stores {
                            store.update(cx, |store, cx| {
                                store.catalog = Some(catalog.clone());
                                cx.notify();
                            });
                        }
                        if !self.new_model.as_ref().is_some_and(|model| {
                            qaqh_config_schema::profile::resolve_model_selection(
                                &catalog,
                                &qaqh_gpui_session::store::profile_selection(model),
                            )
                            .is_ok()
                        }) {
                            self.new_model = catalog
                                .default_model_selection
                                .as_ref()
                                .map(selection_from_profile)
                                .filter(|model| {
                                    qaqh_config_schema::profile::resolve_model_selection(
                                        &catalog,
                                        &qaqh_gpui_session::store::profile_selection(model),
                                    )
                                    .is_ok()
                                })
                                .or_else(|| model_options_from(&catalog).into_iter().next());
                        }
                        self.providers = Some(catalog);
                        self.maybe_auto_sync_dsaccount();
                    }
                    Err(error) => {
                        self.last_operation = Some(format!("服务商目录解析失败：{error}"));
                    }
                }
                cx.notify();
            }
            Ok(ConfigResponse::AcpAgents(agents)) => {
                // 选中的 agent 不可用时回退到原生会话（前端不做假回退）。
                if let qaqh_protocol::MemberBackend::Acp { agent_id } = &self.selected_backend {
                    if !crate::backend_picker::acp_available(&agents, agent_id) {
                        self.selected_backend = qaqh_protocol::MemberBackend::NativeSession;
                    }
                }
                self.acp_agents = agents;
                cx.notify();
            }
            Ok(ConfigResponse::AcpProbe(probe)) => {
                let agent_id = probe.agent_id.clone();
                self.acp_settings.apply_probe(agent_id.as_str(), &Ok(probe));
                cx.notify();
            }
            Ok(ConfigResponse::ProviderPresets(presets)) => {
                self.provider_presets = presets;
                cx.notify();
            }
            Ok(ConfigResponse::ProbedProviderModels {
                provider_id,
                models,
            }) => {
                if let Some(state) = self.model_probe.as_mut() {
                    state.apply_response(provider_id, models);
                }
                cx.notify();
            }
            Ok(ConfigResponse::FullDocument { raw }) => {
                self.config_optimistic = false;
                match serde_json::from_str::<qaqh_config_schema::profile::ConfigDto>(raw.as_str()) {
                    Ok(config) => {
                        self.config = Some(config);
                        self.sync_global_inputs(window, cx);
                    }
                    Err(error) => {
                        self.last_operation = Some(format!("配置解析失败：{error}"));
                    }
                }
                cx.notify();
            }
            Ok(ConfigResponse::HooksOverview(overview)) => {
                self.hooks.apply_overview(overview);
                self.hooks.saving = false;
                cx.notify();
            }
            Ok(ConfigResponse::SandboxPreflight(report)) => {
                let tx = self.requests.clone();
                self.sandbox.apply_report(report, tx, cx);
                cx.notify();
            }
            Ok(ConfigResponse::Stored | ConfigResponse::Reloaded) => {
                self.refresh_config();
                if self.hooks.saving || self.tools_tab == ToolsTab::Hooks {
                    let tx = self.requests.clone();
                    let ws = self.hooks.selected_workspace.clone().or_else(|| {
                        self.workspaces
                            .iter()
                            .find(|w| !w.missing_dir)
                            .map(|w| w.path.clone())
                    });
                    self.hooks.refresh(&tx, ws);
                }
                cx.notify();
            }
            Ok(ConfigResponse::HooksConfig(value)) => {
                self.hooks.apply_config_json(value.as_str());
                cx.notify();
            }
            Ok(ConfigResponse::Ack) => {
                cx.notify();
            }
            Err(error) => {
                if std::mem::take(&mut self.config_optimistic) {
                    self.refresh_config();
                }
                if self.hooks.loading || self.hooks.saving {
                    self.hooks.loading = false;
                    self.hooks.saving = false;
                    self.hooks.error = Some(error.clone());
                }
                self.sandbox.apply_error(error.clone());
                if let Some(state) = self.model_probe.as_mut()
                    && state.loading
                {
                    state.apply_error(error.clone());
                }
                self.last_operation = Some(format!("配置操作失败：{error}"));
                cx.notify();
            }
        }
    }

    /// 账号域回执路由。
    fn handle_account_response(
        &mut self,
        result: Result<AccountResponse, String>,
        cx: &mut Context<Self>,
    ) {
        let Ok(response) = result else {
            self.account_line = result.err();
            return;
        };
        match response {
            AccountResponse::SiwcStatus(status) => {
                self.siwc = Some(status);
                self.sync_account_readiness(cx);
            }
            AccountResponse::DsStatus(status) => {
                let signed_in = status.signed_in;
                self.dsaccount = Some(status);
                if signed_in {
                    self.maybe_auto_sync_dsaccount();
                } else {
                    self.ds_balance = None;
                    self.ds_bonuses.clear();
                    self.ds_auto_synced = false;
                    self.ds_models_syncing = false;
                }
                self.sync_account_readiness(cx);
            }
            AccountResponse::DsBalance(balance) => self.ds_balance = Some(balance),
            AccountResponse::DsBonuses(bonuses) => self.ds_bonuses = bonuses,
            AccountResponse::DsVerify(verify) if verify.valid => {
                self.account_line = Some("DeepSeek 账号凭据验证通过".into());
            }
            AccountResponse::DsVerify(verify) if verify.cleared => {
                self.ds_balance = None;
                self.ds_bonuses.clear();
                self.refresh_accounts();
                self.account_line = Some(match verify.reason {
                    Some(reason) => format!("DeepSeek 凭据已失效并清除：{reason}"),
                    None => "DeepSeek 凭据已失效并清除，请重新登录".into(),
                });
            }
            AccountResponse::DsVerify(verify) => {
                self.account_line = Some(match verify.reason {
                    Some(reason) => format!("DeepSeek 凭据暂未验证通过：{reason}"),
                    None => "DeepSeek 凭据暂未验证通过".into(),
                });
            }
            AccountResponse::DsModels(models) => {
                self.ds_models_syncing = false;
                self.refresh_providers();
                self.account_line = Some(format!("已同步 {} 个 DeepSeek 账号模型", models.len()));
            }
            AccountResponse::SiwcSignInStart(start) => {
                let authorize_url = start.authorize_url.clone();
                self.sign_in = Some(AccountSignIn {
                    service: AccountService::Siwc,
                    flow_id: start.flow_id,
                    expires_at_ms: start.expires_at_ms,
                });
                cx.open_url(&authorize_url);
                self.account_line = Some("已在系统浏览器打开授权页，请在浏览器完成登录".into());
            }
            AccountResponse::SiwcSignInPoll(status) => match status.state {
                qaqh_protocol::SiwcFlowState::Completed => {
                    self.sign_in = None;
                    self.refresh_accounts();
                    self.refresh_providers();
                    self.account_line = Some("ChatGPT 套餐已登录".into());
                }
                qaqh_protocol::SiwcFlowState::Failed => {
                    self.sign_in = None;
                    self.account_line = Some(match status.error {
                        Some(error) => format!("登录失败:{}", error.message),
                        None => "登录失败".into(),
                    });
                }
                qaqh_protocol::SiwcFlowState::Pending => {}
            },
            AccountResponse::SiwcSignOut(out) => {
                self.account_line = Some(if out.revoked {
                    "已登出并撤销远端授权".into()
                } else {
                    "已登出；远端撤销未成功，可稍后在 ChatGPT 设置中断开".into()
                });
                self.refresh_accounts();
            }
            AccountResponse::DsSignInStart(start) => {
                let authorize_url = start.authorize_url.clone();
                self.sign_in = Some(AccountSignIn {
                    service: AccountService::Dsaccount,
                    flow_id: start.attempt_id,
                    expires_at_ms: now_ms() + start.expires_in.saturating_mul(1000),
                });
                cx.open_url(&authorize_url);
                self.account_line = Some("已在系统浏览器打开授权页，请在浏览器完成登录".into());
            }
            AccountResponse::DsSignInPoll(status) => {
                if let Some(current) = &self.sign_in
                    && current.service == AccountService::Dsaccount
                    && let Some(attempt_id) = status.attempt_id.as_deref()
                    && attempt_id != current.flow_id
                {
                    self.sign_in = None;
                    return;
                }
                match status.state {
                    qaqh_protocol::DsFlowState::SignedIn => {
                        self.sign_in = None;
                        self.ds_balance = None;
                        self.ds_auto_synced = true;
                        self.refresh_accounts();
                        self.refresh_providers();
                        self.account_line = Some("DeepSeek 账号已登录".into());
                    }
                    qaqh_protocol::DsFlowState::Failed | qaqh_protocol::DsFlowState::Cancelled => {
                        self.sign_in = None;
                        self.account_line = Some(match status.error {
                            Some(error) => format!("登录未完成:{error}"),
                            None => "登录未完成".into(),
                        });
                    }
                    _ => {}
                }
            }
            AccountResponse::Ack => {
                // `DsSignOut` 等写操作只返 `Ack`：同步重拉本地账号状态（零公网请求）。
                self.refresh_accounts();
            }
            other => {
                // 通用账号/模型列表等:UI 未消费,保留现状。
                let _ = other;
            }
        }
        cx.notify();
    }

    /// 打开账号页:拉两路账号状态。
    pub fn refresh_accounts(&self) {
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(AccountRequest::SiwcStatus));
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(AccountRequest::DsStatus));
    }

    /// 公网余额/奖励按需拉取：只在打开接入/账号页时触发，建连与轮询绝不发公网请求。
    pub fn refresh_account_balances(&self) {
        if !self.dsaccount_signed_in() {
            return;
        }
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(AccountRequest::DsBalance));
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(AccountRequest::DsBonuses));
    }

    pub fn siwc_ready(&self) -> bool {
        self.siwc
            .as_ref()
            .is_some_and(|s| s.status == SiwcConnectionState::Connected && s.sharing)
    }

    pub fn dsaccount_signed_in(&self) -> bool {
        self.dsaccount.as_ref().is_some_and(|s| s.signed_in)
    }

    fn sync_account_readiness(&self, cx: &mut Context<Self>) {
        let siwc_ready = self.siwc_ready();
        let ds_ready = self.dsaccount_signed_in();
        for store in &self.stores {
            store.update(cx, |store, cx| {
                if store.siwc_ready != siwc_ready || store.dsaccount_signed_in != ds_ready {
                    store.siwc_ready = siwc_ready;
                    store.dsaccount_signed_in = ds_ready;
                    cx.notify();
                }
            });
        }
    }

    fn has_dsaccount_models(&self) -> bool {
        self.providers.as_deref().is_some_and(|catalog| {
            catalog.providers.values().any(|provider| {
                qaqh_gpui_wire::profile_vocab::credential_kind(provider)
                    == qaqh_protocol::CredentialSource::DeepseekAccount
                    && !provider.models.is_empty()
            })
        })
    }

    fn maybe_auto_sync_dsaccount(&mut self) {
        if self.dsaccount_signed_in()
            && self.providers.is_some()
            && !self.ds_auto_synced
            && !self.ds_models_syncing
            && !self.has_dsaccount_models()
        {
            self.ds_auto_synced = true;
            self.sync_dsaccount_models();
        }
    }

    /// 浏览器登录入口:起流程并打开授权页;轮询由 2s 定时器驱动。
    pub fn sign_in_start(&mut self, service: AccountService) {
        if self
            .sign_in
            .as_ref()
            .is_some_and(|flow| flow.service != service)
        {
            self.sign_in_cancel();
        }
        let request = match service {
            AccountService::Siwc => AccountRequest::SiwcSignInStart,
            AccountService::Dsaccount => AccountRequest::DsSignInStart {
                locale: "zh".into(),
            },
        };
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(request));
    }

    pub fn sign_in_cancel(&mut self) {
        let Some(flow) = self.sign_in.take() else {
            return;
        };
        let request = match flow.service {
            AccountService::Siwc => AccountRequest::SiwcSignInCancel {
                flow_id: flow.flow_id,
            },
            AccountService::Dsaccount => AccountRequest::DsSignInCancel {
                attempt_id: flow.flow_id,
            },
        };
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(request));
    }

    pub fn sign_out(&mut self, service: AccountService) {
        let request = match service {
            AccountService::Siwc => AccountRequest::SiwcSignOut { profile_id: None },
            AccountService::Dsaccount => AccountRequest::DsSignOut,
        };
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(request));
    }

    pub fn verify_dsaccount(&mut self) {
        self.account_line = Some("正在校验 DeepSeek 账号凭据…".into());
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(AccountRequest::DsVerify));
    }

    pub fn ack_dsaccount_bonus(&mut self, order_id: String) {
        self.ds_bonuses.retain(|bonus| bonus.order_id != order_id);
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(AccountRequest::DsAckBonus {
                order_id,
            }));
    }

    pub fn sync_dsaccount_models(&mut self) {
        self.last_operation = None;
        self.ds_models_syncing = true;
        let _ = self
            .requests
            .unbounded_send(BridgeRequest::Account(AccountRequest::DsModels));
    }

    /// 2s 定时器:登录流程轮询 + 过期收口(同时向后端发送 cancel 关闭回环监听)。
    pub fn poll_sign_in(&mut self) {
        let Some(flow) = &self.sign_in else { return };
        if now_ms() > flow.expires_at_ms {
            self.sign_in_cancel();
            self.account_line = Some("登录流程已过期，请重试".into());
            return;
        }
        let request = flow.poll_request();
        let _ = self.requests.unbounded_send(request);
    }

    /// 新建会话:cwd 取所选工作区路径;创建成功经 `SessionResponse::Created` 自动选中。
    /// 模型未选 = None(继承全局默认)。
    pub fn create_session(&mut self) {
        self.create_session_with_prompt(None);
    }

    pub fn create_session_with_prompt(&mut self, first_message: Option<String>) {
        self.create_session_with_first_message(
            first_message.map(qaqh_gpui_session::store::PendingFirstMessage::user_prompt),
        );
    }

    pub(crate) fn create_session_with_first_message(
        &mut self,
        first_message: Option<qaqh_gpui_session::store::PendingFirstMessage>,
    ) {
        if self.creating_session {
            return;
        }
        let cwd = self
            .workspaces
            .get(self.new_workspace)
            .map(|workspace| workspace.path.clone());
        self.pending_first_message = first_message;
        self.creating_session = self
            .requests
            .unbounded_send(BridgeRequest::Session(SessionRequest::Create {
                title: None,
                cwd,
                tool_mode: self.startup_tool_mode,
                model_selection: self.new_model.clone(),
                custom_tools: None,
                handoff_from: None,
                backend: Some(self.selected_backend.clone()),
            }))
            .is_ok();
        if !self.creating_session {
            self.pending_first_message = None;
        }
    }

    pub fn submit_startup(&mut self, cx: &mut Context<Self>) {
        let (text, local_uploads) = {
            let composer = self.startup_composer.read(cx);
            (composer.text(cx), composer.local_uploads().to_vec())
        };
        crate::startup_composer::submit_draft(self, text, local_uploads, cx);
    }

    /// 交接分叉:建会话 → 快照落定后把交接文档以权威 `handoff-doc:` 指纹直发（不经输入框）。
    pub fn fork_handoff(&mut self, from_session_id: SessionId, title: Option<String>, doc: String) {
        if self.creating_session {
            return;
        }
        let cwd = self
            .sessions
            .iter()
            .find(|row| row.id == from_session_id)
            .and_then(|row| row.cwd.clone())
            .or_else(|| {
                self.workspaces
                    .get(self.new_workspace)
                    .map(|w| w.path.clone())
            });
        self.pending_first_message =
            Some(qaqh_gpui_session::store::PendingFirstMessage::HandoffDoc {
                from_session_id: from_session_id.clone(),
                doc,
            });
        self.creating_session = self
            .requests
            .unbounded_send(BridgeRequest::Session(SessionRequest::Create {
                title,
                cwd,
                tool_mode: None,
                model_selection: self.new_model.clone(),
                custom_tools: None,
                handoff_from: Some(from_session_id),
                backend: Some(self.selected_backend.clone()),
            }))
            .is_ok();
        if !self.creating_session {
            self.pending_first_message = None;
        }
    }

    pub(crate) fn sync_store_lineage(&self, store: &Entity<SessionStore>, cx: &mut Context<Self>) {
        let store_id = store.read(cx).session_id.clone();
        let meta_info = self
            .sessions
            .iter()
            .find(|row| row.id == store_id)
            .map(|row| (row.handoff_from.clone(), row.created_at_ms));
        let child_seal = self
            .sessions
            .iter()
            .find(|row| row.handoff_from.as_ref() == Some(&store_id))
            .map(|child| qaqh_gpui_session::store::HandoffSeal {
                sealed_session_id: store_id.as_str().to_owned(),
                successor_session_id: child.id.as_str().to_owned(),
                work_summary: clean_session_title(child, &self.workspaces).to_string(),
                at_ms: child.created_at_ms,
            });
        store.update(cx, |store, cx| {
            let mut changed = false;
            if let Some((parent_id, created_at_ms)) = meta_info {
                if store.handoff_from_session_id != parent_id {
                    store.handoff_from_session_id = parent_id;
                    changed = true;
                }
                if store.session_created_at_ms != created_at_ms && created_at_ms > 0 {
                    store.session_created_at_ms = created_at_ms;
                    changed = true;
                }
            }
            if store.handoff_seal.is_none()
                && let Some(seal) = child_seal
            {
                store.handoff_seal = Some(seal);
                changed = true;
            }
            if changed {
                cx.notify();
            }
        });
    }

    /// 交接跨区跳转:Full 动效下先从 A 侧盒槽飞箱 680ms 落位至侧栏目标行，再切到后继会话。
    pub fn jump_with_fly(
        &mut self,
        target_session_id: SessionId,
        fly_from_session: Option<SessionId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.requests.unbounded_send(BridgeRequest::RefreshRoster);
        let full_motion = qaqh_gpui_kit::motion::effective_motion(cx)
            == qaqh_gpui_kit::settings::MotionLevel::Full;
        if full_motion
            && let Some(from_id) = fly_from_session
            && let Some(from_bounds) = self.handoff_anchors.seal_icon(from_id.as_str())
        {
            self.fly_box_epoch = self.fly_box_epoch.wrapping_add(1);
            let epoch = self.fly_box_epoch;
            self.fly_box = Some(FlyBoxState {
                from: from_bounds.center(),
                target_session_id: target_session_id.clone(),
                started_at: std::time::Instant::now(),
            });
            cx.notify();
            let dur = std::time::Duration::from_secs_f32(qaqh_gpui_session::handoff::FLY_BOX_SECS);
            cx.spawn_in(window, async move |daemon, cx| {
                cx.background_executor().timer(dur).await;
                let _ = daemon.update_in(cx, |daemon, window, cx| {
                    if daemon.fly_box_epoch == epoch {
                        daemon.fly_box = None;
                        daemon.select(target_session_id, window, cx);
                    }
                });
            })
            .detach();
            return;
        }
        self.select(target_session_id, window, cx);
    }

    pub fn persist(&mut self, cx: &gpui_kit::App) {
        for store in &self.stores {
            let store = store.read(cx);
            self.workbench
                .drafts
                .insert(store.session_id.as_str().to_owned(), store.draft(cx));
        }
        self.workbench.collapsed = self.collapsed.iter().cloned().collect();
        if let Err(error) = qaqh_gpui_session::persist::save(&self.workbench) {
            if self.lines.last() != Some(&error) {
                self.lines.push(error);
            }
        }
    }
}

/// 侧栏/全局共用标题清洗:绝不允许空串、"(无标题)"或 "ses_*" ULID 上屏。
pub(crate) fn clean_session_title(
    row: &SessionRow,
    workspaces: &[qaqh_protocol::WorkspaceEntry],
) -> gpui_kit::SharedString {
    let raw = row.title.trim();
    if !raw.is_empty() && raw != "(无标题)" && !raw.starts_with("ses_") {
        return gpui_kit::SharedString::from(raw.to_owned());
    }
    row.workspace_id
        .as_ref()
        .and_then(|wid| {
            workspaces
                .iter()
                .find(|entry| &entry.id == wid)
                .map(|entry| gpui_kit::SharedString::from(entry.title.clone()))
        })
        .or_else(|| {
            row.cwd.as_ref().and_then(|cwd| {
                let trimmed = cwd.trim_end_matches(['/', '\\']);
                let tail = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
                (!tail.is_empty() && !tail.starts_with("ses_"))
                    .then(|| gpui_kit::SharedString::from(tail.to_owned()))
            })
        })
        .unwrap_or_else(|| gpui_kit::SharedString::from("未命名会话"))
}

/// 工具调用是否已终结（V3 契约不提供 `is_terminal`，此处按变体判定）。
pub(crate) fn is_terminal_tool_status(status: qaqh_protocol::ToolCallStatus) -> bool {
    matches!(
        status,
        qaqh_protocol::ToolCallStatus::Succeeded
            | qaqh_protocol::ToolCallStatus::Failed
            | qaqh_protocol::ToolCallStatus::Cancelled
            | qaqh_protocol::ToolCallStatus::Indeterminate
    )
}

/// `ConfigPatch` → V3 `config.patchFull`（载荷是原始 JSON 文本 `JsonText`）。
pub(crate) fn config_patch_request(
    patch: &qaqh_config_schema::profile::ConfigPatch,
) -> BridgeRequest {
    BridgeRequest::Config(ConfigRequest::PatchFull {
        patch: qaqh_protocol::JsonText::new(
            serde_json::to_string(patch).expect("ConfigPatch 全是标量/可选标量，序列化不可能失败"),
        ),
    })
}
