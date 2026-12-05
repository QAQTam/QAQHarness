//! 会话/标签生命周期与 LRU 焦点管理（自 app/mod.rs 按域拆分，行为不变）。
//!
//! 数据源全部是 RingingV3：列表与排序吃 `SessionSummary`（`session.list` 一次
//! 给全活动状态），生命周期命令走 `SessionRequest::*` + `SessionResponse`。
//! V2 的 `SessionListEntry{meta,status}` / `QueryRequest` / `RingingCommand`
//! 已随 `ADR-0042` 物理退役，本模块不保留任何 V2 词表分支。

use super::*;
use crate::protocol::ModelSelection;

/// 首页「继续上次」块最多显示的会话数（超过的去 Ctrl+L 列表里翻）。
const HOME_RECENT_SESSIONS: usize = 5;

/// 会话列表刷新闸。
///
/// V3 的 `session.list` **一次给全**：活动状态随 `SessionSummary::activity` 下发，
/// 没有 V2 那条独立的 `session.activity` 端点——所以一次刷新只有一次请求，成败
/// 都在 [`SessionListRefresh::list_completed`] 收口（in-flight 闸与退避同处释放，
/// 否则闸一旦置位就再没人放行，列表永远停在旧快照）。
#[derive(Debug, Default)]
pub(super) struct SessionListRefresh {
    in_flight: bool,
    failures: u32,
    retry_at: Option<Instant>,
}

impl SessionListRefresh {
    fn begin(&mut self, now: Instant) -> bool {
        if self.in_flight || self.retry_at.is_some_and(|at| now < at) {
            return false;
        }
        self.in_flight = true;
        true
    }

    /// 一次刷新结束：失败后 3/6/12/24/30s 退避，避免过期判定在每个 tick 上重发。
    pub(super) fn list_completed(&mut self, success: bool, now: Instant) {
        self.in_flight = false;
        if success {
            self.failures = 0;
            self.retry_at = None;
        } else {
            self.failures = self.failures.saturating_add(1);
            let seconds = (3u64 << self.failures.saturating_sub(1).min(4)).min(30);
            self.retry_at = Some(now + Duration::from_secs(seconds));
        }
    }
}

/// 列表行标题：显式标题 → cwd 尾段 → 会话 id。
///
/// 规则与 `qaqh-session` 的 `SessionMeta::display_title` 一致（V3 的
/// `SessionSummary` 只给 `title: Option<String>` 与 `cwd`，不代劳拼接）。
fn display_title(summary: &SessionSummary) -> String {
    if let Some(title) = summary.title.as_deref().filter(|title| !title.is_empty()) {
        return title.to_owned();
    }
    if let Some(cwd) = summary.cwd.as_deref().filter(|cwd| !cwd.is_empty()) {
        let trimmed = cwd.trim_end_matches(['/', '\\']);
        return match trimmed.rsplit_once(['/', '\\']) {
            Some((_, tail)) => tail.to_owned(),
            None => trimmed.to_owned(),
        };
    }
    summary.session_id.as_str().to_owned()
}

/// 左侧会话栏的一行（渲染与点击共用同一份数据事实源）。
#[derive(Debug)]
pub struct SidebarRow {
    pub session_id: String,
    pub title: String,
    /// 领域活动状态（V3 四态）；`None` = 本进程还没收到过该会话的摘要/事件。
    pub activity: Option<ActivityState>,
    /// 「这个会话有活要干」的闸门判据（`activity != Idle`）。
    ///
    /// V2 这里压的是 worker 进程存在性（`status != not_running`）；V3 没有
    /// 「未加载」态，活动四态才是权威——渲染仍优先走 `activity`，`loaded` 只
    /// 供无活动记录时的空心圆兜底。
    pub loaded: bool,
    /// 当前 active tab。
    pub is_active: bool,
}

impl App {
    /// 周期刷新**只更新内容，不重排**。
    ///
    /// daemon 的 `session.list` 按 `updated_at` 降序（`SessionManager::list`），而
    /// `updated_at` **每写一条消息就刷新一次**（`save_one`）。TUI 每 3 秒（首页 /
    /// 历史的会话列表）或 8 秒（侧栏）整表拉一次，于是这段时间里写过东西的会话
    /// 就会往上跳——列表在光标底下换位，点错行是必然的。
    ///
    /// 策略：**老面孔留在原位**（只换内容），**新面孔按 daemon 的顺序插到最前**。
    /// 首次装载（缓存为空）直接采信 daemon 的顺序（"最近更新优先"仍然是初始口径）。
    pub(super) fn stable_session_order(
        &self,
        fresh: Vec<SessionSummary>,
    ) -> Vec<SessionSummary> {
        if self.session_list_cache.is_empty() {
            return fresh;
        }
        let mut slots: Vec<Option<SessionSummary>> = fresh.into_iter().map(Some).collect();
        let mut kept: Vec<SessionSummary> = Vec::with_capacity(slots.len());
        for old in &self.session_list_cache {
            let Some(pos) = slots.iter().position(|slot| {
                slot.as_ref()
                    .is_some_and(|entry| entry.session_id == old.session_id)
            }) else {
                // 已删除 / 已归档：自然从列表里消失。
                continue;
            };
            if let Some(entry) = slots[pos].take() {
                kept.push(entry);
            }
        }
        let mut ordered: Vec<SessionSummary> = slots.into_iter().flatten().collect();
        ordered.extend(kept);
        ordered
    }

    /// 侧栏数据源：**正在发生事情**的会话（活动四态里 `Idle` 之外的）加上本地
    /// 打开的 tab（tab 是有意留守的，Idle 也要留着）。归档与子代理永不出现。
    ///
    /// 顺序沿用 `session_list_cache`（daemon 侧已按 updated_at 排序），打开的
    /// tab 不重排——侧栏是"监控位"，不是 tab 栏镜像。
    ///
    /// 首页「继续上次」块的数据源：最近 5 个会话。`session.list` 已按
    /// `updated_at` 降序，这里只过滤：归档、子代理、**已打开的 tab**（它们
    /// 在侧栏里有实时状态，不该重复出现）。已结束/未打开的会话没有别的入口
    /// 提到眼前——这正是这个块存在的理由。
    pub fn home_recent_sessions(&self) -> Vec<&SessionSummary> {
        self.session_list_cache
            .iter()
            .filter(|entry| !entry.archived)
            // 子代理**不是**顶层会话：`session.list` 不区分父子（daemon 侧
            // `list_sessions` 原样列出所有会话），所以过滤只能在前端做。子代理的
            // 存在感收敛到子代理预览条（见 `subagent_strip_line`）与 Ctrl+↑。
            // V3 摘要没有 V2 的 `ephemeral` 标志位：roster 判据
            // （`is_subagent_session`）是唯一的父子关系权威。
            .filter(|entry| !self.is_subagent_session(entry.session_id.as_str()))
            .filter(|entry| {
                !self
                    .tabs
                    .iter()
                    .any(|tab| tab == entry.session_id.as_str())
            })
            .take(HOME_RECENT_SESSIONS)
            .collect()
    }

    pub fn sidebar_rows(&self) -> Vec<SidebarRow> {
        self.session_list_cache
            .iter()
            .filter(|entry| !entry.archived)
            // 子代理**不是**顶层会话（与 `filtered_sessions` 同口径）：V3 摘要
            // 没有 `ephemeral` 标志位，roster 是唯一的父子关系权威。
            .filter(|entry| !self.is_subagent_session(entry.session_id.as_str()))
            .filter(|entry| {
                entry.activity != ActivityState::Idle
                    || self
                        .tabs
                        .iter()
                        .any(|tab| tab == entry.session_id.as_str())
            })
            .map(|entry| {
                let session_id = entry.session_id.as_str().to_owned();
                SidebarRow {
                    is_active: self
                        .tabs
                        .get(self.active)
                        .is_some_and(|active| active == &session_id),
                    title: display_title(entry),
                    activity: self.activity_cache.get(&session_id).copied(),
                    loaded: entry.activity != ActivityState::Idle,
                    session_id,
                }
            })
            .collect()
    }

    /// 侧栏行点击：已打开的 tab 直接聚焦，未打开的走既有 open（attach+bootstrap）。
    /// 全部复用 [`App::open_session_tab`]，不另开语义。
    pub fn sidebar_open(&mut self, index: usize) {
        let Some(session_id) = self
            .sidebar_rows()
            .get(index)
            .map(|row| row.session_id.clone())
        else {
            return;
        };
        self.open_session_tab(&session_id);
    }

    pub fn open_session_tab(&mut self, session_id: &str) {
        if self.tabs.iter().any(|s| s == session_id) {
            let index = self.tabs.iter().position(|s| s == session_id).unwrap_or(0);
            self.select_tab(index);
            self.prune_overlays_for_active_session_id();
            self.fetch_team(session_id.to_owned());
            // 目标 tab 可能一直挂在后台（停流状态）：重新挂流，
            // 停流期间错过的 delta 由 activate 快照重基线补齐。
            self.sync_tracked();
            return;
        }
        self.tabs.push(session_id.to_owned());
        self.sessions.insert(
            session_id.to_owned(),
            SessionState::new(session_id.to_owned()),
        );
        self.select_tab(self.tabs.len() - 1);
        self.prune_overlays_for_active_session_id();
        self.sync_tracked();
        // attach + bootstrap（事件流由 runtime 按跟踪集自动建立）。
        self.attach_and_bootstrap(session_id.to_owned());
    }

    /// 打开会话的第一跳：先拉 Team 快照（`TeamDelta` 是瞬态、不重放），再拉
    /// 权威 `SessionSnapshot`。
    ///
    /// V3 没有 V2 的 `session.resume` 命令：事件流由
    /// [`Runtime::set_tracked_session_ids`]（见 `App::sync_tracked`）按跟踪集建立，
    /// 快照落地即成为游标基线。
    pub(super) fn attach_and_bootstrap(&mut self, session_id: String) {
        self.spawn_api(move |api, tx| async move {
            // Snapshot first: TeamDelta is ephemeral and is not replayed.
            let team = api.team(&session_id).await;
            let _ = tx.send(AppMsg::Action(ActionResult::Team {
                session_id: session_id.clone(),
                result: team,
            }));
            let result = api.bootstrap(&session_id).await;
            let _ = tx.send(AppMsg::Action(ActionResult::Bootstrap { session_id, result }));
        });
    }

    pub fn new_session(&mut self) {
        self.new_session_with_cwd(None);
    }

    /// 品牌首屏提交：先把输入暂存，等新会话 session_id 落成后带进真实 composer
    /// 并**自动发送**（一次输入即可开始对话）。
    ///
    /// 空输入仍创建一个空会话，行为对齐原来的 Ctrl+N；有输入时不在前端预造
    /// timeline，避免出现“本地临时消息 + 后端回放”双份正文。会话刚开时
    /// 权威 bootstrap 可能尚未落地（此时会话只读，直接发送会被
    /// `reject_if_read_only` 拦下），因此就绪即发、未就绪则把文本留在
    /// composer 等就绪信号重试（见 [`App::maybe_autosend_pending_prompt`]）。
    pub(super) fn start_draft_conversation(&mut self) {
        let text = self.draft_composer.value();
        self.draft_composer.clear();
        if text.trim().is_empty() {
            self.new_session();
            return;
        }
        self.pending_initial_prompt = Some(text);
        self.new_session_with_cwd(None);
    }

    /// `SessionResponse::Created` 已确认后调用：把首条草稿带进真实会话 composer
    /// 并尝试自动发送。
    ///
    /// pending 标记**只在发送真正发生时**消费（[`App::maybe_autosend_pending_prompt`]）：
    /// 就绪检查未通过时草稿留在 composer、标记保留，等 bootstrap 落地重试。
    pub(super) fn transfer_pending_initial_prompt(&mut self) {
        let Some(text) = self.pending_initial_prompt.clone() else {
            return;
        };
        let Some(session_id) = self.active_session_id() else {
            return;
        };
        let Some(session) = self.sessions.get_mut(&session_id) else {
            return;
        };
        // 只在 composer 为空时带入，避免覆盖用户在等待窗口内手动输入的内容。
        if session.composer.is_empty() {
            session.composer.input = text.chars().collect();
            session.composer.cursor = session.composer.input.len();
        }
        self.maybe_autosend_pending_prompt(&session_id);
    }

    /// 首条草稿的就绪自动发送：仅当目标会话是当前活跃 tab 且面可写
    /// （权威 bootstrap 已落地）时才真正发送；否则保留 pending 标记与
    /// composer 文本，等 bootstrap 落地后由该处重试。
    pub(super) fn maybe_autosend_pending_prompt(&mut self, session_id: &str) {
        if self.pending_initial_prompt.is_none() {
            return;
        }
        if self.active_session_id().as_deref() != Some(session_id) {
            return;
        }
        if self.active_read_only() {
            return;
        }
        self.pending_initial_prompt = None;
        self.send_message();
    }

    /// 创建命令没有进入 daemon，或等待 `SessionResponse::Created` 超时：撤销
    /// creating 状态，并把开屏首条草稿放回可编辑输入框，避免用户输入丢失或
    /// 状态栏永久卡住。
    pub(super) fn abort_pending_create(&mut self, message: impl Into<String>) {
        let had_pending = !self.pending_creates.is_empty();
        self.pending_creates.clear();
        if let Some(text) = self.pending_initial_prompt.take() {
            if self.tabs.is_empty() {
                self.draft_composer.insert_str(&text);
            } else if let Some(session_id) = self.active_session_id()
                && let Some(session) = self.sessions.get_mut(&session_id)
            {
                session.composer.input = text.chars().collect();
                session.composer.cursor = session.composer.input.len();
            } else {
                self.pending_initial_prompt = Some(text);
            }
        }
        if had_pending {
            self.toast(NoticeLevel::Error, message);
        }
    }

    /// 三档回退：显式 > 环境变量 > 启动目录 > None（让后端迁移）
    pub fn effective_cwd(&self, explicit: Option<String>) -> Option<String> {
        if let Some(p) = explicit {
            let t = p.trim().to_string();
            if !t.is_empty() {
                let expanded = crate::app::slash::expand_tilde(&t);
                return Some(expanded);
            }
        }
        if let Ok(env) = std::env::var("QAQH_DEFAULT_CWD") {
            let env = crate::app::slash::expand_tilde(env.trim());
            if !env.trim().is_empty() && crate::app::slash::is_absolute_path(&env) {
                return Some(env.trim().to_string());
            }
        }
        if let Some(cur) = self.initial_cwd.as_deref().filter(|s| !s.trim().is_empty()) {
            return Some(cur.to_string());
        }
        // 末级回退曾是 `active_session().meta.cwd`——`SessionState` 不再保存
        // 会话元信息（V3 的 cwd 随摘要/快照下发），这一级从未生效，已删除。
        None
    }

    /// 新建会话的模型绑定：目录里的**显式默认** → 目录里第一个启用模型。
    ///
    /// 两者都是 `provider_catalog` 的权威内容，不是本仓编的默认值：
    /// - 目录为空（没配任何 provider/模型）→ `Err`，由调用方转成可读 toast，
    ///   并把首条草稿还回输入框（见 [`App::abort_pending_create`]）；
    /// - 不预填 `None` 让 daemon 兜底：创建那一刻说清楚「还没配模型」，比让用户
    ///   敲完第一条消息才在回合里爆出来好。
    fn create_model_selection(&self) -> Result<ModelSelection, String> {
        let Some((provider_id, model_id)) = self
            .provider_catalog
            .default_selection()
            .or_else(|| self.provider_catalog.first_enabled_selection())
        else {
            return Err(
                "尚未配置任何服务商/模型：请先在设置页「模型目录」添加 provider 与模型再新建会话"
                    .to_string(),
            );
        };
        Ok(ModelSelection {
            provider_id,
            model_id,
            options: Default::default(),
        })
    }

    pub fn new_session_with_cwd(&mut self, cwd: Option<String>) {
        let cwd = self.effective_cwd(cwd);
        // 在途标记：V3 的 create 是**一问一答**（`SessionRequest::Create` →
        // `SessionResponse::Created`），没有 V2 的 command_id/causation 关联，
        // 这个键只表示「本进程有一个 create 在飞」（状态栏 creating… 与 15s 超时）。
        self.pending_creates
            .insert(uuid::Uuid::new_v4().to_string(), Instant::now());
        // 立刻作废列表缓存：新会话的落地结果由**列表**兜底发现（见
        // `App::handle_action` 的 `ActionResult::SessionList`）。
        self.session_list_at = None;
        let model_selection = match self.create_model_selection() {
            Ok(selection) => selection,
            Err(error) => {
                self.abort_pending_create(format!("新建会话: {error}"));
                return;
            }
        };
        self.spawn_api(move |api, tx| async move {
            let result = async {
                match api
                    .session_response(SessionRequest::Create {
                        title: None,
                        cwd,
                        tool_mode: None,
                        model_selection: Some(model_selection),
                        custom_tools: None,
                        // ADR-0015 切片F：handoff fork 的来源会话 id；TUI 新建
                        // 的都是普通会话（无工作链血缘），缺席即无血缘。
                        handoff_from: None,
                    })
                    .await?
                {
                    SessionResponse::Created(summary) => Ok(summary),
                    other => Err(format!("新建会话回执形状不符：{other:?}")),
                }
            }
            .await;
            let _ = tx.send(AppMsg::Action(ActionResult::SessionCreated(result)));
        });
    }

    pub(super) fn close_tab_by_session_id(&mut self, session_id: &str) {
        // 子代理回收**不依赖** session_id 是否在本地 `tabs`：daemon 主动关父会话、
        // 或父本身就是子代理时，父 session_id 从来不在 tabs 里——旧实现把整段回收罩在
        // `tabs` 命中内，这些子代理的 timeline 流与本地快照就永远留在跟踪集里。
        self.reclaim_subagents(session_id);
        if let Some(pos) = self.tabs.iter().position(|s| s == session_id) {
            self.tabs.remove(pos);
            self.sessions.remove(session_id);
            self.teams.remove(session_id);
            self.tracked_session_ids.remove(session_id);
            if self.active >= self.tabs.len() && self.active > 0 {
                self.select_tab(self.tabs.len() - 1);
            }
            // 活动标签可能已经换成别的 session_id：旧 session_id 的确认/附件 overlay 作废。
            self.prune_overlays_for_active_session_id();
            self.sync_tracked();
            return;
        }
        // 不在 tabs：没有标签栈可调。会话确实已消失 → 停止 live timeline；
        // roster 条目与本地快照保留，终态仍可查看。
        self.untrack_subagent(session_id);
        self.tracked_session_ids.remove(session_id);
        self.sync_tracked();
    }

    /// 按父子关系回收 `session_id` 名下的全部子代理（含多层嵌套）：停止 timeline
    /// 跟踪并移除本地快照（子代理视图无宿主；daemon 侧 ephemeral 会话自会回收）。
    ///
    /// 先收集整个后代集合再统一删除——边删边找会把孙代一起弄丢（父条目随
    /// 快照删除后，父子关系就无从查起）。
    pub(super) fn reclaim_subagents(&mut self, session_id: &str) {
        let mut descendants: Vec<String> = Vec::new();
        let mut frontier = vec![session_id.to_owned()];
        while let Some(parent) = frontier.pop() {
            let children: Vec<String> = self.child_agent_ids(&parent);
            for child in children {
                if child == parent || descendants.contains(&child) {
                    continue;
                }
                descendants.push(child.clone());
                frontier.push(child);
            }
        }
        for sub in descendants {
            self.untrack_subagent(&sub);
            self.sessions.remove(&sub);
            if self.inspect.as_deref() == Some(sub.as_str()) {
                self.inspect = None;
            }
        }
    }

    pub fn active_session_id(&self) -> Option<String> {
        self.tabs.get(self.active).cloned()
    }

    pub fn active_session(&self) -> Option<&SessionState> {
        self.tabs
            .get(self.active)
            .and_then(|s| self.sessions.get(s))
    }

    pub(crate) fn active_session_mut(&mut self) -> Option<&mut SessionState> {
        let session_id = self.tabs.get(self.active)?.clone();
        self.sessions.get_mut(&session_id)
    }

    // ───────────────────────── 命令发送 ─────────────────────────

    /// `workspace.list` → 注册表条目的本地投影。
    ///
    /// V3 的条目是强类型（`WorkspaceId` / `SessionId`），而 `App::workspaces`
    /// 与 `ActionResult::Workspaces` 目前仍是 `session::WorkspaceEntry`
    /// （`String` 镜像）：投影只在**这一个函数**里做，别在调用点散开成第二处。
    async fn workspace_entries(api: &ApiCtx) -> Result<Vec<session::WorkspaceEntry>, String> {
        match api.workspace(WorkspaceRequest::List).await? {
            WorkspaceResponse::List(entries) => Ok(entries
                .into_iter()
                .map(|entry| session::WorkspaceEntry {
                    id: entry.id.as_str().to_owned(),
                    path: entry.path,
                    title: entry.title,
                    order: i64::from(entry.order),
                    session_ids: entry
                        .session_ids
                        .iter()
                        .map(|session_id| session_id.as_str().to_owned())
                        .collect(),
                    missing_dir: entry.missing_dir,
                })
                .collect()),
            other => Err(format!("workspace.list 回执形状不符：{other:?}")),
        }
    }

    /// 工作区注册表快照（`workspace.list`）。
    pub(crate) fn fetch_workspaces(&mut self) {
        if self.workspaces_fetching {
            return;
        }
        self.workspaces_fetching = true;
        self.spawn_api(move |api, tx| async move {
            let result = Self::workspace_entries(&api).await;
            let _ = tx.send(AppMsg::Action(ActionResult::Workspaces { result }));
        });
    }

    /// 工作区命令统一出口（`WorkspaceRequest::*`，会话归属在请求体内）。
    /// ack 走专用 [`ActionResult::WorkspaceAck`]——Ok 后要刷新注册表与会话列表，
    /// 与普通 `Ack` 的「只报结果」不同。
    pub(super) fn send_workspace_command(
        &mut self,
        request: WorkspaceRequest,
        label: &'static str,
    ) {
        self.spawn_api(move |api, tx| async move {
            let result = async {
                match api.workspace(request).await? {
                    // `Created` 也带「已落地」语义：注册表条目随 `WorkspaceAck`
                    // 的 Ok 分支重拉，不必在这里二次解析。
                    WorkspaceResponse::Ack | WorkspaceResponse::Created(_) => Ok(()),
                    WorkspaceResponse::List(_) => {
                        Err("工作区命令收到了列表回执（形状不符）".to_string())
                    }
                }
            }
            .await;
            let _ = tx.send(AppMsg::Action(ActionResult::WorkspaceAck { label, result }));
        });
    }

    pub fn fetch_session_list(&mut self) {
        if !self.session_list_refresh.begin(Instant::now()) {
            return;
        }
        // 注册表在**同一任务内**按序拉取（session.list → workspace.list）：
        // 分组依赖 workspace_id ↔ 注册表 id 的同帧一致性，且消息序确定
        // （Workspaces 帧后到）。活动状态不再单独请求——它随
        // `SessionSummary::activity` 一起下发。
        self.workspaces_fetching = true;
        self.spawn_api(move |api, tx| async move {
            // include_archived = true：归档显隐是**前端**开关
            // （`home_show_archived` / 会话历史列表），列表必须拿全。
            let list = api.session_list(true).await;
            let _ = tx.send(AppMsg::Action(ActionResult::SessionList(list)));
            let workspaces = Self::workspace_entries(&api).await;
            let _ = tx.send(AppMsg::Action(ActionResult::Workspaces {
                result: workspaces,
            }));
        });
    }

    /// 会话域命令统一出口：`SessionRequest` → `SessionResponse`，受理语义折成
    /// [`ActionResult::Ack`]（V3 只有「已处理/失败」，没有 V2 的 receipt 轮询）。
    ///
    /// `build` 在后台拿**已校验**的 `SessionId` 构造请求：id 结构非法（空串、
    /// 路径分隔符…）与请求体里的 `TurnId` 解析失败都必须走 `Err` 回到 toast，
    /// 不能在前端静默跳过。
    pub(super) fn send_session_request<F>(
        &mut self,
        session_id: String,
        label: &'static str,
        build: F,
    ) where
        F: FnOnce(SessionId) -> Result<SessionRequest, String> + Send + 'static,
    {
        // ack 的归属 id 用**原始串**：解析失败也要把错误落到这条会话上，
        // 否则 `session_id: None` 会被 `handle_action` 当成新建会话的失败
        // （`abort_pending_create`），把无关的在途 create 一起撤掉。
        let ack_session_id = session_id.clone();
        self.spawn_api(move |api, tx| async move {
            let result = async {
                let session_id = SessionId::new(&session_id).map_err(|error| error.to_string())?;
                match api.session_response(build(session_id)?).await? {
                    // `Ack` = 已受理；`Summary` = 附带回读摘要的受理。其余形状一律
                    // 当错误——绝不把「回了个别的东西」当成成功。
                    SessionResponse::Ack | SessionResponse::Summary(_) => Ok(()),
                    other => Err(format!("{label}回执形状不符：{other:?}")),
                }
            }
            .await;
            let _ = tx.send(AppMsg::Action(ActionResult::Ack {
                session_id: Some(ack_session_id),
                label,
                result,
            }));
        });
    }

    pub fn archive_session(&mut self, session_id: String) {
        self.send_session_request(session_id, "归档", |session_id| {
            Ok(SessionRequest::Archive { session_id })
        });
    }

    pub fn unarchive_session(&mut self, session_id: String) {
        self.send_session_request(session_id, "取消归档", |session_id| {
            Ok(SessionRequest::Unarchive { session_id })
        });
    }

    pub fn delete_session(&mut self, session_id: String) {
        self.send_session_request(session_id, "删除", |session_id| {
            Ok(SessionRequest::Delete { session_id })
        });
    }

    /// 会话面板的 `todo` 快照（`SessionRequest::GetTodos`）。
    ///
    /// 取代 V2 的 `session.dashboard`：V3 没有 dashboard 复合端点，任务卡就是
    /// todo 列表本身（`DashboardSnapshot` / `DashboardTask` 已随 V2 退役）。
    pub(super) fn fetch_todos(&mut self, session_id: String) {
        if session_id.is_empty() || self.dashboard_fetching.contains(&session_id) {
            return;
        }
        self.dashboard_fetching.insert(session_id.clone());
        self.spawn_api(move |api, tx| async move {
            let result = api.todos(&session_id).await;
            let _ = tx.send(AppMsg::Action(ActionResult::Todos { session_id, result }));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{
        TeamAgentResidency, TeamAgentSnapshot, TeamAgentStatus, TeamSnapshot, ToolMode, WorkspaceId,
    };

    fn summary(session_id: &str, activity: ActivityState, updated_at_ms: u64) -> SessionSummary {
        SessionSummary {
            session_id: SessionId::new(session_id).expect("session id"),
            title: None,
            workspace_id: None,
            cwd: None,
            archived: false,
            model_selection: None,
            tool_mode: ToolMode::Standard,
            custom_tools: Vec::new(),
            settings_revision: 0,
            handoff_from: None,
            activity,
            created_at_ms: updated_at_ms,
            updated_at_ms,
        }
    }

    #[test]
    fn session_refresh_backs_off_and_releases_guard() {
        let now = Instant::now();
        let mut refresh = SessionListRefresh::default();
        // 1) 闸门：in-flight 期间不得重入。
        assert!(refresh.begin(now));
        assert!(!refresh.begin(now), "in-flight 期间不得再发请求");

        // 2) 成功收口即放闸（否则列表永远停在旧快照）。
        refresh.list_completed(true, now);
        assert!(refresh.begin(now), "成功的刷新必须放行下一次");

        // 3) 失败退避：3/6/12/24/30/30 秒，退避窗口内的 begin 一律拒绝。
        let mut at = now;
        let mut expect = 3u64;
        for round in 1..=6 {
            refresh.list_completed(false, at);
            assert_eq!(
                refresh.retry_at,
                Some(at + Duration::from_secs(expect)),
                "第 {round} 次失败后的退避应为 {expect}s"
            );
            assert!(
                !refresh.begin(at + Duration::from_secs(expect - 1)),
                "退避窗口内不得重发"
            );
            assert!(
                refresh.begin(at + Duration::from_secs(expect)),
                "退避到期后必须放行"
            );
            at += Duration::from_secs(expect);
            expect = (expect * 2).min(30);
        }

        // 4) 一次成功把失败计数与退避一起清掉。
        refresh.list_completed(true, now);
        assert_eq!(refresh.failures, 0);
        assert_eq!(refresh.retry_at, None);
        assert!(refresh.begin(now));
    }

    /// 失败路径必须**同时**释放闸与排退避：只释放其一的话，状态栏与列表要么
    /// 卡在 in-flight、要么每 60ms 重发一次。
    #[tokio::test]
    async fn session_refresh_handler_releases_guard_after_list_error() {
        let (mut app, mut rx) = App::new_for_test();
        app.fetch_session_list();
        app.fetch_session_list();
        assert!(app.session_list_refresh.in_flight);
        // 测试替身没有连接：`session.list` 立刻返回可读错误。
        let first = rx.recv().await.unwrap();
        assert!(matches!(
            &first,
            AppMsg::Action(ActionResult::SessionList(Err(_)))
        ));
        app.handle(first);
        assert!(
            !app.session_list_refresh.in_flight,
            "一次刷新收口后闸必须释放"
        );
        assert!(app.session_list_refresh.retry_at.is_some());
        // 注册表在同一任务内按序拉取：list 之后必有 Workspaces 帧（成败皆发）。
        let second = rx.recv().await.unwrap();
        assert!(matches!(
            &second,
            AppMsg::Action(ActionResult::Workspaces { .. })
        ));
        app.handle(second);
        app.fetch_session_list();
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err(), "退避期不得产生任务");
    }

    /// V3 侧栏集合 = 「正在干活」+「本地打开的 tab」；归档与子代理永不在列。
    #[test]
    fn sidebar_rows_keep_active_work_and_open_tabs() {
        let (mut app, _rx) = App::new_for_test();
        let mut archived = summary("s-archived", ActivityState::Running, 1);
        archived.archived = true;
        app.session_list_cache = vec![
            archived,
            summary("s-running", ActivityState::Running, 2),
            summary("s-idle-tab", ActivityState::Idle, 3),
            summary("s-idle", ActivityState::Idle, 4),
        ];
        app.tabs.push("s-idle-tab".into());

        let rows: Vec<String> = app
            .sidebar_rows()
            .into_iter()
            .map(|row| row.session_id)
            .collect();
        assert_eq!(
            rows,
            ["s-running", "s-idle-tab"],
            "Idle 且没打开的会话不该占监控位，归档永不出现"
        );
    }

    /// 首页「继续上次」：归档、子代理、已打开的 tab 都不进来（与侧栏同口径）。
    #[test]
    fn home_recent_sessions_skip_archived_subagents_and_open_tabs() {
        let (mut app, _rx) = App::new_for_test();
        app.session_list_cache = vec![
            summary("root", ActivityState::Idle, 1),
            summary("child", ActivityState::Idle, 2),
            summary("opened", ActivityState::Idle, 3),
        ];
        app.tabs.push("opened".into());
        app.teams
            .entry("root".into())
            .or_default()
            .replace_from_snapshot(team_snapshot(
                "root",
                vec![agent("root", "/root", None), agent("child", "/root/child", Some("/root"))],
            ));
        assert!(app.is_subagent_session("child"));

        let ids: Vec<&str> = app
            .home_recent_sessions()
            .iter()
            .map(|entry| entry.session_id.as_str())
            .collect();
        assert_eq!(ids, ["root"], "子代理与已打开 tab 都不进「继续上次」");
    }

    /// 排序稳定：老面孔留在原位、新面孔插到最前（按 `SessionId` 精确对齐）。
    #[test]
    fn stable_session_order_keeps_displayed_order() {
        let (mut app, _rx) = App::new_for_test();
        app.session_list_cache = vec![
            summary("old-first", ActivityState::Idle, 1),
            summary("old-second", ActivityState::Idle, 2),
        ];
        let merged = app.stable_session_order(vec![
            summary("brand-new", ActivityState::Idle, 3),
            summary("old-second", ActivityState::Idle, 2),
            summary("old-first", ActivityState::Idle, 1),
        ]);
        let ids: Vec<&str> = merged
            .iter()
            .map(|entry| entry.session_id.as_str())
            .collect();
        assert_eq!(ids, ["brand-new", "old-first", "old-second"]);
    }

    /// 目录为空时 create 必须**明确报错**，而不是瞎填一个默认模型。
    #[test]
    fn create_model_selection_rejects_empty_catalog() {
        let (app, _rx) = App::new_for_test();
        let error = app
            .create_model_selection()
            .expect_err("空目录不得给出 model_selection");
        assert!(
            error.contains("provider"),
            "错误文案要指向「去配 provider」，实测：{error}"
        );
    }

    /// 目录非空时取目录里的显式默认（不是本仓编的默认值）。
    #[test]
    fn create_model_selection_prefers_catalog_default() {
        let (mut app, _rx) = App::new_for_test();
        app.provider_catalog.default_model_selection = Some(ModelSelection {
            provider_id: "openai".into(),
            model_id: "gpt-5".into(),
            options: Default::default(),
        });
        let selection = app.create_model_selection().expect("catalog default");
        assert_eq!(selection.provider_id, "openai");
        assert_eq!(selection.model_id, "gpt-5");
    }

    /// 工作区注册表的投影：强类型 id → 本地 `String` 镜像（唯一一处）。
    #[test]
    fn workspace_entries_project_typed_ids() {
        let entry = crate::protocol::WorkspaceEntry {
            id: WorkspaceId::new("ws-1").expect("workspace id"),
            path: "/tmp/project".into(),
            title: "project".into(),
            order: 7,
            session_ids: vec![SessionId::new("s-1").expect("session id")],
            missing_dir: true,
        };
        let projected = session::WorkspaceEntry {
            id: entry.id.as_str().to_owned(),
            path: entry.path,
            title: entry.title,
            order: i64::from(entry.order),
            session_ids: entry
                .session_ids
                .iter()
                .map(|session_id| session_id.as_str().to_owned())
                .collect(),
            missing_dir: entry.missing_dir,
        };
        assert_eq!(projected.id, "ws-1");
        assert_eq!(projected.order, 7);
        assert_eq!(projected.session_ids, ["s-1"]);
        assert!(projected.missing_dir);
    }

    fn agent(agent_id: &str, agent_path: &str, parent: Option<&str>) -> TeamAgentSnapshot {
        TeamAgentSnapshot {
            agent_id: SessionId::new(agent_id).expect("agent id"),
            agent_path: agent_path.to_owned(),
            nickname: None,
            status: TeamAgentStatus::Running,
            residency: TeamAgentResidency::Loaded,
            parent_agent_path: parent.map(str::to_owned),
        }
    }

    fn team_snapshot(root: &str, agents: Vec<TeamAgentSnapshot>) -> TeamSnapshot {
        TeamSnapshot {
            root_session_id: Some(SessionId::new(root).expect("root session id")),
            agents,
            unread_messages: Vec::new(),
            revision: 1,
            last_fact_seq: 1,
        }
    }

    fn install_team(app: &mut App, root: &str, snapshot: TeamSnapshot) {
        app.teams
            .entry(root.into())
            .or_default()
            .replace_from_snapshot(snapshot);
    }

    fn nested_snapshot() -> TeamSnapshot {
        team_snapshot(
            "root",
            vec![
                agent("root", "/root", None),
                agent("parent", "/root/parent", Some("/root")),
                agent("sub", "/root/parent/sub", Some("/root/parent")),
                agent("grand", "/root/parent/sub/grand", Some("/root/parent/sub")),
            ],
        )
    }

    /// issue #2 缺陷 3：父 session_id **不在**本地 tabs（daemon 主动关父 / 父本身是
    /// 子代理）时，也必须按 Team projection 的 parent_agent_path 回收后代。
    #[test]
    fn close_tab_by_session_id_reclaims_children_of_non_tab_parent() {
        let (mut app, _rx) = App::new_for_test();

        for session_id in ["root", "parent", "sub", "grand"] {
            app.sessions
                .insert(session_id.into(), SessionState::new(session_id.into()));
        }
        install_team(&mut app, "root", nested_snapshot());
        for session_id in ["sub", "grand"] {
            app.subagent_session_ids.insert(session_id.into());
        }
        assert!(
            !app.tabs.contains(&"parent".to_string()),
            "前提：父不是本地标签"
        );

        app.close_tab_by_session_id("parent");

        assert!(
            !app.subagent_session_ids.contains("sub")
                && !app.subagent_session_ids.contains("grand"),
            "父不在 tabs 时子代理/孙代同样必须停止 timeline 跟踪"
        );
        assert!(
            !app.sessions.contains_key("sub") && !app.sessions.contains_key("grand"),
            "子代理/孙代的本地快照随父一起回收"
        );
        assert!(
            app.tracked_session_ids.is_empty(),
            "跟踪集必须只剩真正打开的标签（此处没有标签）"
        );
        assert!(
            app.teams["root"].agent_by_id("grand").is_some(),
            "roster 条目不能被 live 回收删掉"
        );
    }

    /// 回归护栏：父在 tabs 时行为不变（回收子代理 + 关标签）。
    #[test]
    fn close_tab_by_session_id_still_closes_tab_and_children() {
        let (mut app, _rx) = App::new_for_test();
        app.tabs.push("parent".into());
        app.sessions
            .insert("parent".into(), SessionState::new("parent".into()));
        app.sessions
            .insert("sub".into(), SessionState::new("sub".into()));
        install_team(
            &mut app,
            "parent",
            team_snapshot(
                "parent",
                vec![
                    agent("parent", "/root", None),
                    agent("sub", "/root/sub", Some("/root")),
                ],
            ),
        );
        app.subagent_session_ids.insert("sub".into());

        app.close_tab_by_session_id("parent");

        assert!(app.tabs.is_empty());
        assert!(!app.sessions.contains_key("parent"));
        assert!(!app.teams.contains_key("parent"));
        assert!(!app.subagent_session_ids.contains("sub"));
        assert!(!app.sessions.contains_key("sub"));
    }
}