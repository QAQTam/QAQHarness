//! MCP 管理面与插件市场的客户端状态(桥层只直通,回执按域落到这里)。
//!
//! 渲染在 `mcp_ui` / `plugins_ui`;本模块只管:①快照与回执归并 ②请求构造 ③错误留存。
//! 密钥永不过界面:协议视图只带键名,表单提交走 `McpSecretInput` 由服务端转存。

use std::collections::HashSet;

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::component::input::InputState;
use gpui_kit::AppContext as _;
use gpui_kit::{Entity, Window};
use qaqh_config::profile::{ConfigPatch, McpPatch};
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    InstalledPluginView, MarketplaceRequest, MarketplaceResponse, MarketplaceSourceView,
    McpConnState, McpExternalCandidate, McpProbeOutcome, McpRequest, McpResponse,
    McpRuntimeSnapshot, McpServerRuntimeView,
};

/// 「工具 → 插件 / MCP」两个分栏的全部前端状态。
#[derive(Default)]
pub struct McpWorkbench {
    /// 权威运行快照(`mcp.listStatus`)。
    pub snapshot: Option<McpRuntimeSnapshot>,
    /// 快照请求在途。
    pub loading: bool,
    /// 最近一次失败(原样展示,不吞)。
    pub error: Option<String>,
    /// 最近一次探活回执。
    pub probe: Option<McpProbeOutcome>,
    /// 外部宿主扫描候选(扫描按钮的结果)。
    pub external: Vec<McpExternalCandidate>,
    /// 外部扫描实际落过的路径。
    pub scanned_paths: Vec<String>,
    /// 导入结果摘要(导入后展示一次)。
    pub import_line: Option<String>,
    /// 展开手风琴的服务名。
    pub expanded: HashSet<String>,
    /// 已注册市场。
    pub marketplaces: Vec<MarketplaceSourceView>,
    /// 已装插件。
    pub plugins: Vec<InstalledPluginView>,
    /// 插件市场请求在途。
    pub market_loading: bool,
    /// 市场域最近一次失败。
    pub market_error: Option<String>,
    /// 进行中的服务表单(新增/编辑)。
    pub form: Option<crate::mcp_form::McpDraft>,
    /// 待二次确认删除的服务名(Fail-Closed:一次点击只置位,不直接删)。
    pub pending_delete: Option<String>,
    /// 外部候选中已勾选的原始名。
    pub external_selected: HashSet<String>,
    /// 空闲回收时长的行内输入(点「修改」才创建实体)。
    pub idle: Option<Entity<InputState>>,
    /// 进行中的市场注册表单。
    pub market_form: Option<MarketDraft>,
    /// 工具页心跳计数(每 3 拍 = 6s 拉一次)。
    pub poll_tick: u32,
}

/// 市场注册表单(name + location + 是否本地目录)。
pub struct MarketDraft {
    pub name: Entity<InputState>,
    pub location: Entity<InputState>,
    pub is_local: bool,
}

impl McpWorkbench {
    /// 拉取 MCP 全局快照。
    pub fn refresh(&mut self, tx: &UnboundedSender<BridgeRequest>) {
        self.loading = true;
        self.error = None;
        let _ = tx.unbounded_send(BridgeRequest::Mcp(McpRequest::ListStatus));
    }

    /// 拉取市场列表 + 已装插件。
    pub fn refresh_market(&mut self, tx: &UnboundedSender<BridgeRequest>) {
        self.market_loading = true;
        self.market_error = None;
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(
            MarketplaceRequest::ListMarketplaces,
        ));
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(MarketplaceRequest::Installed));
    }

    /// 单服启停(目标状态取反由调用方给出)。
    pub fn set_server_enabled(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        name: &str,
        enabled: bool,
    ) {
        let _ = tx.unbounded_send(BridgeRequest::Mcp(McpRequest::SetServerEnabled {
            name: name.to_owned(),
            enabled,
        }));
    }

    /// 探活(握手 + 刷新工具缓存)。
    pub fn probe(&mut self, tx: &UnboundedSender<BridgeRequest>, name: &str) {
        self.probe = None;
        let _ = tx.unbounded_send(BridgeRequest::Mcp(McpRequest::ProbeServer {
            name: name.to_owned(),
        }));
    }

    /// 断开连接(保留配置)。
    pub fn disconnect(&mut self, tx: &UnboundedSender<BridgeRequest>, name: &str) {
        let _ = tx.unbounded_send(BridgeRequest::Mcp(McpRequest::DisconnectServer {
            name: name.to_owned(),
        }));
    }

    /// 删除服务(插件托管的服务由后端拒绝,前端不做白名单)。
    pub fn delete(&mut self, tx: &UnboundedSender<BridgeRequest>, name: &str) {
        let _ = tx.unbounded_send(BridgeRequest::Mcp(McpRequest::DeleteServer {
            name: name.to_owned(),
        }));
    }

    /// 扫描外部宿主(Claude / Codex / OpenCode)。
    pub fn scan_external(&mut self, tx: &UnboundedSender<BridgeRequest>) {
        let _ = tx.unbounded_send(BridgeRequest::Mcp(McpRequest::ScanExternal));
    }

    /// 导入选中的外部候选。
    pub fn import_external(&mut self, tx: &UnboundedSender<BridgeRequest>, names: Vec<String>) {
        let _ = tx.unbounded_send(BridgeRequest::Mcp(McpRequest::ImportExternal { names }));
    }

    /// 插件原子启停(联动其 Skills / MCP / Hooks)。
    pub fn set_plugin_enabled(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        marketplace: &str,
        plugin: &str,
        enabled: bool,
    ) {
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(
            MarketplaceRequest::SetPluginEnabled {
                marketplace: marketplace.to_owned(),
                plugin: plugin.to_owned(),
                enabled,
            },
        ));
    }

    /// 安装插件。
    pub fn install_plugin(&mut self, tx: &UnboundedSender<BridgeRequest>, id: &str) {
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(MarketplaceRequest::Install {
            id: id.to_owned(),
            version: None,
        }));
    }

    /// 卸载插件。
    pub fn uninstall_plugin(&mut self, tx: &UnboundedSender<BridgeRequest>, id: &str) {
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(MarketplaceRequest::Uninstall {
            id: id.to_owned(),
        }));
    }

    /// 注册市场(Git URL 或本地目录)。
    pub fn add_marketplace(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        name: String,
        location: String,
        is_local: bool,
    ) {
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(
            MarketplaceRequest::AddMarketplace {
                name,
                location,
                is_local,
            },
        ));
    }

    /// 重扫市场清单。
    pub fn update_marketplace(&mut self, tx: &UnboundedSender<BridgeRequest>, name: &str) {
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(
            MarketplaceRequest::UpdateMarketplace {
                name: name.to_owned(),
            },
        ));
    }

    /// 移除市场(不删已装插件目录)。
    pub fn remove_marketplace(&mut self, tx: &UnboundedSender<BridgeRequest>, name: &str) {
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(
            MarketplaceRequest::RemoveMarketplace {
                name: name.to_owned(),
            },
        ));
    }

    /// 归并 MCP 域回执;返回是否产生界面可见变化。
    pub fn apply_mcp(&mut self, result: Result<McpResponse, String>) -> bool {
        self.loading = false;
        match result {
            Ok(McpResponse::Status(snapshot)) => {
                self.error = None;
                self.snapshot = Some(snapshot);
            }
            Ok(McpResponse::Server(view)) => {
                self.upsert_server(view);
            }
            Ok(McpResponse::Deleted { name }) => {
                self.remove_server(&name);
            }
            Ok(McpResponse::Enabled { name, enabled }) => {
                if let Some(server) = self.server_mut(&name) {
                    server.enabled = enabled;
                    if !enabled {
                        server.state = McpConnState::Disabled;
                        server.inflight = 0;
                        server.idle_secs_left = None;
                    }
                }
            }
            Ok(McpResponse::Probe(outcome)) => {
                let name = outcome.server.clone();
                let ok = outcome.ok;
                self.probe = Some(outcome);
                if let Some(server) = self.server_mut(&name) {
                    server.state = if ok {
                        McpConnState::Ready
                    } else {
                        McpConnState::Error
                    };
                }
            }
            Ok(McpResponse::Disconnected { name }) => {
                if let Some(server) = self.server_mut(&name) {
                    server.state = McpConnState::Idle;
                    server.inflight = 0;
                    server.idle_secs_left = None;
                }
            }
            Ok(McpResponse::External(scan)) => {
                self.scanned_paths = scan.scanned_paths;
                self.external = scan.candidates;
            }
            Ok(McpResponse::Imported(outcome)) => {
                self.import_line = Some(format!(
                    "已导入 {} 个 · 跳过 {} 个同名 · 拒绝 {} 个非法",
                    outcome.imported.len(),
                    outcome.skipped.len(),
                    outcome.rejected.len()
                ));
            }
            Err(error) => {
                self.error = Some(error);
            }
        }
        true
    }

    /// 归并市场域回执;返回是否产生界面可见变化。
    pub fn apply_marketplace(&mut self, result: Result<MarketplaceResponse, String>) -> bool {
        match result {
            Ok(MarketplaceResponse::Sources(sources)) => {
                self.market_loading = false;
                self.market_error = None;
                self.marketplaces = sources;
            }
            Ok(MarketplaceResponse::InstalledPlugins(plugins)) => {
                self.market_loading = false;
                self.market_error = None;
                self.plugins = plugins;
            }
            Ok(MarketplaceResponse::PluginToggled { plugin, enabled }) => {
                if let Some(entry) = self.plugins.iter_mut().find(|item| item.plugin == plugin) {
                    entry.enabled = enabled;
                }
            }
            Ok(MarketplaceResponse::Items(_)) | Ok(MarketplaceResponse::Ack) => {
                self.market_loading = false;
            }
            Err(error) => {
                self.market_loading = false;
                self.market_error = Some(error);
            }
        }
        true
    }

    /// 单服视图归并(新增 / 更新)。
    fn upsert_server(&mut self, view: McpServerRuntimeView) {
        if let Some(snapshot) = self.snapshot.as_mut()
            && let Some(slot) = snapshot
                .servers
                .iter_mut()
                .find(|server| server.name == view.name)
        {
            *slot = view;
            return;
        }
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.servers.push(view);
        }
    }

    fn remove_server(&mut self, name: &str) {
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.servers.retain(|server| server.name != name);
        }
        self.expanded.remove(name);
    }

    fn server_mut(&mut self, name: &str) -> Option<&mut McpServerRuntimeView> {
        self.snapshot
            .as_mut()?
            .servers
            .iter_mut()
            .find(|server| server.name == name)
    }
}
impl crate::daemon::DaemonStore {
    /// 归并 MCP 域回执并重绘。
    pub fn on_mcp(
        &mut self,
        result: Result<McpResponse, String>,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        self.mcp.apply_mcp(result);
        cx.notify();
    }

    /// 归并市场域回执并重绘。
    pub fn on_marketplace(
        &mut self,
        result: Result<MarketplaceResponse, String>,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        self.mcp.apply_marketplace(result);
        cx.notify();
    }
}

impl McpWorkbench {
    /// 删除二次确认:首次置位返回 `false`,再次调用返回 `true` 并清位。
    pub fn confirm_delete(&mut self, name: &str) -> bool {
        if self.pending_delete.as_deref() == Some(name) {
            self.pending_delete = None;
            return true;
        }
        self.pending_delete = Some(name.to_owned());
        false
    }

    /// 勾选/取消一个外部候选。
    pub fn toggle_external(&mut self, name: &str) {
        if !self.external_selected.remove(name) {
            self.external_selected.insert(name.to_owned());
        }
    }

    /// 导入已勾选的外部候选(空选集直接拒绝,不发空请求)。
    pub fn import_selected(&mut self, tx: &UnboundedSender<BridgeRequest>) -> Result<(), String> {
        if self.external_selected.is_empty() {
            return Err("请先勾选要导入的外部服务".to_owned());
        }
        let mut names = self.external_selected.iter().cloned().collect::<Vec<_>>();
        names.sort();
        self.external_selected.clear();
        let _ = tx.unbounded_send(BridgeRequest::Mcp(McpRequest::ImportExternal { names }));
        Ok(())
    }

    /// 打开空闲回收行内输入。
    pub fn open_idle(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<crate::daemon::DaemonStore>) {
        let current = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.idle_shutdown_secs)
            .unwrap_or(0);
        let state = cx.new(|cx| {
            InputState::new(window, cx).placeholder("秒(0 = 永不回收,上限 86400)")
        });
        let seed = current.to_string();
        state.update(cx, |state, cx| state.set_value(seed.as_str(), window, cx));
        self.idle = Some(state);
    }

    /// 打开市场注册表单。
    pub fn open_market(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<crate::daemon::DaemonStore>) {
        self.market_form = Some(MarketDraft {
            name: cx.new(|cx| InputState::new(window, cx).placeholder("市场名(唯一)")),
            location: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Git URL 或本地目录绝对路径")
            }),
            is_local: false,
        });
    }

    /// 提交市场注册(name/location 任一为空即拒绝)。
    pub fn submit_market(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        cx: &gpui_kit::App,
    ) -> Result<(), String> {
        let form = self
            .market_form
            .as_ref()
            .ok_or_else(|| "没有进行中的市场表单".to_owned())?;
        let name = form.name.read(cx).value().trim().to_owned();
        let location = form.location.read(cx).value().trim().to_owned();
        if name.is_empty() || location.is_empty() {
            return Err("市场名与地址都必须填写".to_owned());
        }
        let is_local = form.is_local;
        let _ = tx.unbounded_send(BridgeRequest::Marketplace(
            MarketplaceRequest::AddMarketplace {
                name,
                location,
                is_local,
            },
        ));
        self.market_form = None;
        Ok(())
    }
}

/// 应用空闲回收时长(解析失败即报错,不猜默认值)。
pub fn apply_idle(
    daemon: &mut crate::daemon::DaemonStore,
    cx: &gpui_kit::App,
) -> Result<(), String> {
    let field = daemon
        .mcp
        .idle
        .clone()
        .ok_or_else(|| "没有进行中的空闲回收输入".to_owned())?;
    let secs: u64 = field
        .read(cx)
        .value()
        .trim()
        .parse()
        .map_err(|_| "空闲回收必须是整数秒".to_owned())?;
    let result = crate::settings_ui::save(
        daemon,
        ConfigPatch {
            mcp: Some(McpPatch {
                idle_shutdown_secs: Some(secs),
                ..McpPatch::default()
            }),
            ..ConfigPatch::default()
        },
    );
    if result.is_ok() {
        daemon.mcp.idle = None;
    }
    result
}

impl crate::daemon::DaemonStore {
    /// 工具页低频轮询(心跳 2s × 3):MCP 分栏刷快照、插件分栏刷市场;
    /// 其它分栏与页面不产生任何请求(静止零流量)。
    pub fn poll_mcp(&mut self) {
        if self.section != crate::daemon::PrimarySection::Tools {
            return;
        }
        self.mcp.poll_tick = self.mcp.poll_tick.wrapping_add(1);
        if !self.mcp.poll_tick.is_multiple_of(3) {
            return;
        }
        let tx = self.requests.clone();
        match self.tools_tab {
            crate::pages::ToolsTab::Mcp => self.mcp.refresh(&tx),
            crate::pages::ToolsTab::Plugins => self.mcp.refresh_market(&tx),
            _ => {}
        }
    }
}
