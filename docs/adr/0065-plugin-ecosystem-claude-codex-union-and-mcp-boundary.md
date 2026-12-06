# ADR-0065：Claude Code / Codex 插件生态并集消费、MCP 权限分服隔离与「工具」工作台契约

- **状态**：`已采纳（27.0.0-alpha.3 实施中 · 后端四切片已落盘并实测；桌面 UI 首版已落盘，编译/单测/HS-05 全绿，剩余项见执行蓝图 §七.1 · 2026-12-06）`
- **适用版本**：`27.0.0-alpha.3`
- **上游依据**：[AGENTS.md](../../AGENTS.md)《项目宪法 v2》第 1/2/3/5/6/8/10/12 条、[ADR-0022](0022-marketplace-neutral-canonical.md)、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0055](0055-rust-comment-purge-zero-exception.md)、[ADR-0057](0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)
- **执行蓝图**：[V27_0_ALPHA_3_PLUGIN_MCP_SKILLS_PLAN.md](../v27.0/V27_0_ALPHA_3_PLUGIN_MCP_SKILLS_PLAN.md)
- **权威验收 Spec**：[V27_0_ALPHA_3_PLUGIN_MCP_SKILLS.spec.md](../v27.0/specs/V27_0_ALPHA_3_PLUGIN_MCP_SKILLS.spec.md)

## 1. 背景（实测，非估算）

1. `ADR-0022` 把市场清单与插件源收敛为**两端路径交集**：清单只认 `.agents/plugins/marketplace.json`，`source` 只认字符串路径、`url`、`npm` 三种形状。实测后果是 Claude Code 生态（`.claude-plugin/marketplace.json` + `github` / `git-subdir` / `local` 源）与 Codex 生态（`local` 源）**整体不可读**，市场页面对绝大多数真实仓库只能报「清单不可读」。
2. `McpServerConfig.tools` 白名单字段早已存在但**从未被执行**：`ManagerTransport::list_tools` 与 `McpCallTool::run` 都直接透传上游全量工具，等于「安全开关存在即安全」的假象。
3. 单个 MCP Server 没有独立开关，只能靠删配置或全局 `enabled=false` 连坐；`apply_config` 也无法表达「只关一个」。
4. stdio MCP 的 `stderr` 被直接丢弃（`Stdio::null()`）。上游启动失败时，模型与用户只能看到 `connect failed: ...`，诊断信息归零；同时任何诊断捕获都必须先解决 `ADR-0057` 的**严格有界**要求。
5. `mcp_call` 的风险类别是 `Exec`，而 `SessionApprovalStore` 只按类别记账：一次「本会话允许」会同时置位 `allow_exec`，把 `exec_command` 一起放行——**跨工具权限放大**。
6. 工具面在 MCP 全关时仍注册 `mcp_list` / `mcp_call`，占 Token 且诱导模型调用必然失败的入口。

## 2. 决策

### 2.1 生态并集消费，不做双向配置转换器

- 市场清单探测序：`.agents/plugins/marketplace.json` → `.claude-plugin/marketplace.json`；两者都缺时才 Fail-Closed，且错误信息必须列出探测过的路径。
- 插件包清单探测序：`.codex-plugin/plugin.json` → `.claude-plugin/plugin.json`；两者都缺时按标准目录（`skills/`、`commands/`、`.mcp.json`、`hooks/`）自动探测。
- 插件 `source` 认可并集：字符串路径、`{source:"local"}`、`{source:"url"}`、`{source:"git"}`、`{source:"github"}`、`{source:"git-subdir"}`、`{source:"npm"}`；未知 tag 一律拒绝。
- **严禁**写回 `~/.codex/config.toml`、`~/.claude.json`（`ADR-0022` 红线原样保留）。外部宿主配置只读复用。

### 2.2 Plugin 是外壳，Skill / MCP / Hook 三层内核物理隔离

- Plugin 只负责「打包 + 安装 + 一键启停」，启停时原子联动其贡献的 Skills、MCP Servers、Hooks；三层内核各自仍走原有独立通路（Skills 懒加载、MCP 走 `mcp_list`/`mcp_call` 双网关、Hooks 走既有 `HookTrustStore` 门禁）。
- 插件贡献的 MCP Server 必须带**来源标识**：`McpServerOrigin::Plugin { marketplace, plugin }`；外部宿主导入的带 `External { source }`；用户手写的是 `Local`。
- 来源标识参与权限判断：`Plugin` / `External` 托管的 Server **不允许**被 `UpsertServer` / `DeleteServer` 直接改写或删除（必须先停用插件），杜绝 UI 直接抹掉插件资产。

### 2.3 单服粒度开关与来源标识进入配置契约

- `McpServerConfig.enabled: bool`（TOML 缺省 `true`，无需迁移脚本）、`origin: McpServerOrigin`。
- `McpConfig::effective_enabled()` 语义收紧：显式 `Some(v)` 优先；`None` 时**只有存在至少一个启用中的 Server 才算启用**（旧实现只看 `servers` 非空）。
- `idle_shutdown_secs = 0` 表示「永不回收」，**必须原样落盘**（旧实现把 0 折叠成缺省 300，重启后语义反转）。
- `ConfigPatch.mcp: McpPatch{ auto_mode, enabled, import_external, idle_shutdown_secs }`：
  - `auto_mode=true` 与 `enabled` **互斥**，同时给出即拒绝（歧义必须报错而不是「后写覆盖前写」）；
  - `auto_mode=false` 无定义语义 → 拒绝；
  - `idle_shutdown_secs <= 86400`（0 合法）。

### 2.4 MCP 权限按 Server 隔离，禁止跨工具放大

- `SessionApprovalStore` 新增 `allowed_mcp_servers: HashSet<String>`；`mcp_call` 的会话级批准**只**把该 `server` 加入集合，**绝不**置位 `allow_exec` / `allow_write` / `allow_net`。
- 判定按**精确服务名**匹配，不做前缀/模糊匹配（`docs` 的批准不得覆盖 `docs-evil`）。
- `mcp_call` 的审批摘要固定为 `server: "x" · tool: "y"`（可选附前 120 字符参数摘要），参数中的敏感键（`key`/`token`/`secret`/`password`/`authorization`/`cookie`）递归脱敏为 `[redacted]`；摘要总长受既有 4096 字符预算约束。

### 2.5 白名单与空工具面 Fail-Closed

- `tools = Some(allowlist)`：`mcp_list` 只返回命中项；`mcp_call` 在策略阶段拒绝未命中项（`ToolUnknown` 或 `PolicyDenied`）。
- `tools = Some([])` 表达「一律拒绝」，**严禁**折叠成 `None`（放行全部）。
- `tools = None` 才是「未设限制」。
- 工具面注入条件：`effective_enabled() && any_server_enabled()` 同真才注册 `mcp_list` / `mcp_call` + 暴露 `qaqh-mcp` 技能条目。

### 2.6 stderr 有界环形缓冲（`ADR-0057` 优先）

- stdio 子进程 `stderr` 接后台读取任务，只保留**最近 4096 字节**（`VecDeque` 定长推送，O(1) 摊还）。
- 读取时按该 Server 解析后的 env/args/headers 值整段脱敏（整段而非分块，避免密钥跨块分割漏脱敏）。
- 失败诊断（`last_error`、`ProbeServer` 回执）附脱敏尾部；缓冲区按 Server 名隔离，未启动的 Server 不得读到别人的 stderr。

### 2.7 RingingV3 第 13 域：MCP 管理面

- `ControlRequest::Mcp(McpRequest)` / `ControlResponse::Mcp(McpResponse)`，`protocol_rev 6` 承载（与 `ADR-0064` 同版本位）。
- 契约级校验放在 `qaqh_protocol::mcp::McpServerUpsert::validate()`：服务名 `[A-Za-z0-9._-]{1,64}` 且非 `.`/`..`、传输互斥、`url` 前缀白名单、超时 `1..=3600`、并发 `1..=16`、条目键 `[A-Za-z0-9_-]+` 且不得重复、`tools` 条目非空且不重复。
- **密钥永不上线缆**：`McpServerRuntimeView` 只有 `env_keys` / `header_keys`（键名），没有值字段；`SecretPlaintext` 由服务端转存 `SecretStore`，配置只留 `${secret:...}`；`KeepSecretRef` 必须指向已注册 secret，否则拒绝。
- 写操作要求 `Scope::Owner`（管理面能力），已配对设备（`Scope::Device`）一律拒绝。

### 2.8 插件账本承载启停状态

- `InstalledRecord.enabled: bool`（缺省 `true`）；`SetPluginEnabled` 原子更新账本 + 同步 `[mcp.servers]` 同名 Server 的 `enabled` + `reload_from_disk()` 即时热生效。
- 只能启停**本机已安装**（账本存在且 `target=qaqh`）的插件；未安装直接报错，不猜测。

## 3. 被否方案

| 被否方案 | 为什么不做 |
|---|---|
| 写 Claude/Codex ↔ QAQHarness 配置双向转换器 | 两端字段语义持续漂移，转换器必然成为永久维护债；本仓只消费已约定字段（`ADR-0022` 原判据） |
| 把 Skill / MCP / Hook 收敛成统一 `Component` 抽象 | 三者生命周期与信任模型完全不同（懒加载 / 子进程+网络+审批 / 确定性拦截），统一抽象只会把权限模型搅成泥 |
| 保留 `mcp__<server>__<tool>` 聚合命名 | 与 `mcp_list`/`mcp_call` 双网关冲突，且工具名空间被上游污染；已在 `27.0.0-alpha.3` 前废弃 |
| `mcp_call` 会话批准沿用 `allow_exec` | 跨工具权限放大：一次 MCP 批准会顺手放行任意 shell 命令，属可被利用的越权面 |
| 无界捕获 stderr（`Vec<u8>` 追加） | 违背 `ADR-0057` 有界内存契约；异常服务器可把 stderr 刷成 OOM 武器 |
| `auto_mode=false` 静默忽略 | 「无定义语义 + 静默忽略」= 用户以为改了实际没改；Fail-Closed 要求显式报错 |
| 把插件贡献的 Server 与手写 Server 同权编辑 | 一次误编辑即抹掉插件资产且账本与配置永久不一致；来源必须参与权限判断 |

## 4. 后果

1. **正面**：Claude Code / Codex 主流仓库可被直接消费；MCP 授权最小化到「单服 + 单工具」；诊断能力从「无」变为「有界 + 脱敏」；工具面不再为空配置占 Token。
2. **代价 A（已实测）**：`qaqh-config/src/config.rs` 由 945 行涨到 1051 行，**首次跨过宪法 #8 的 1000 行阈值**，从下一个提交起进入「净行数只减不增」管制，后续新增必须在子模块落刀。
3. **代价 B**：协议新增第 13 域 + 5 个市场变体，`protocol_rev 6` 指纹变化，任何旧客户端必须同步升级（无 `serde(alias)` 逃生口）。
4. **代价 C（契约破坏性变更）**：`MarketplaceRequest::Installed` 的回执由 `Items(MarketplaceItem)` 改为 `InstalledPlugins(Vec<InstalledPluginView>)`；`MarketplaceItem` 不再承载「已安装」语义的唯一真源。
5. **前端现状（`2026-12-06` 补记）**：`E2-3` 首版已落盘——`mcp_state.rs`（`McpWorkbench` 状态归并）、`mcp_ui.rs`（全局双开关 + 服务列表 + 单服启停/探活/断开/删除/工具展开）、`plugins_ui.rs`（市场注册表 + 已装插件 + 启停/卸载）、`pages.rs` 四分栏、`settings_ui.rs` 双开关，wire 侧 `BridgeRequest/BridgeMsg::{Mcp,Marketplace}` 直通；`HS-05` 4/4 绿（`bridge.rs=586`，13 域含 `Mcp`，53 例单测，真跨进程握手 + 零残留停机）。第二轮已补：`mcp_form.rs`（新增/编辑 + Secret 表单 + 编辑锁定原名）、删除二次确认、`mcp_panel.rs`（设置同源开关 / 空闲回收行内输入 / 外部候选勾选导入）、`MarketDraft` 注册市场表单、`poll_mcp` 6s 低频轮询。**仍未做**：市场条目浏览与「一键安装」（`Search`/`Install` 已透传但无列表 UI）、GPUI 实窗人工验收（本机无显示环境）。

## 5. 验证记录（2026-12-06）

| 闸门 | 命令 | 结果 |
| :--- | :--- | :--- |
| 静态反腐 | `bash scripts/hard-standard-static.sh --base main` | `HS-01 ALL GREEN`（10/10 门，含 gate-7 注释零例外、gate-10 新文件 < 600 行） |
| 协议契约 | `cargo test -p qaqh-protocol` | 44 lib + 6 `mcp_contract` 绿 |
| 配置契约 | `cargo test -p qaqh-config` | 64 lib + 5 `mcp_boundary` 等全绿 |
| MCP 引擎 | `cargo test -p qaqh-mcp` | 全绿（`node` 缺失导致的 6 个真 stdio 夹具用例显式环境性跳过，见 Spec §3 注） |
| 工具层回归 | `cargo test -p qaqh-tools --lib -- --skip resource_guard_tests ...` | 472 passed / 0 failed（9 filtered = 环境耦合项） |
| 零告警编译 | `RUSTFLAGS="-D warnings" cargo check --locked --workspace --lib --bins` | 420 单元编译完成，0 error / 0 warning |
| 前端 wire 层 | `cd desktop && cargo check --locked -p qaqh-gpui-wire` | 通过。此步**真实抓到一个缺陷**：`default_enabled_true` 曾落在 `#[cfg(feature = "runtime")]` 的 `config` 模块里，在 desktop 关该 feature 时 `qaqh-config` 直接编译失败；已把该函数移到无条件编译的 `persistent.rs` 并复验两套 workspace |
| 前端 shell 层 | — | **未跑**（依赖 GPUI 重量级依赖）。静态审计：desktop 侧无 `ConfigPatch`/`McpDto` 结构体字面量（全部 `..Default::default()`），无 `ControlRequest`/`ControlResponse` 穷尽匹配（均为 `Ok(other)` 兜底），故新增字段/变体不构成源码破坏 |
| 权限隔离 | `cargo test -p qaqh-engine --lib mcp_approval` | 4 绿 |
| 市场/插件 | `cargo test -p qaqharness-core --lib` | 142 passed / 1 failed（`p3_5e_gap_projections_...`，同样已用 `git stash` 在 base 复现） |
| 存量回归 | `cargo test -p qaqh-engine --lib` | 186 passed / 2 failed（**已用 `git stash` 在 base 复现，同样 2 红 → 确证存量**）：`loop_runs_a_stop_turn_end_to_end_through_owner`（多出 `ContextUsageObserved` 事件）与 `settlement_failure_tests::execute_preserves_v2_failure_card_from_tool_execute`（快照缺 tool_call），两者均不触碰本 ADR 改动面，**归因为存量红灯，未在本次修复** |