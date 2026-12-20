# `27.0.0-alpha.3` 执行蓝图：Plugin / MCP / Skills 生态闭环与桌面端管理工作台

> **排期顺延说明（2026-12-05）**：原定 `27.0.0-alpha.2` 已调整为 [`V27_0_ALPHA_2_PTC_AND_BRIEF_PLAN.md`](V27_0_ALPHA_2_PTC_AND_BRIEF_PLAN.md)（`ToolMode::Ptc` 正式启用 + 工具调用 `brief` 与桌面折叠期直显）；本蓝图顺延至 **`27.0.0-alpha.3`**，文中待立项的 ADR 编号顺延为 `ADR-0065`（`0062`–`0064` 已分别由工具检索瘦身、单核多形态合体与 PTC/brief 占用）。
>
> **状态**：`已定稿（顺延至 27.0.0-alpha.3）` · 2026-12-02（2026-12-05 顺延标注）
> **依据**：[AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0022](../adr/0022-marketplace-neutral-canonical.md)（待由 `ADR-0062` 升级演进）、[ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)（RingingV3）、[ADR-0055](../adr/0055-rust-comment-purge-zero-exception.md)（核心零注释铁律）、[ADR-0057](../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)（有界内存契约）
> **权威验收 Spec**：[V27_0_ALPHA_2_PLUGIN_MCP_SKILLS.spec.md](specs/V27_0_ALPHA_2_PLUGIN_MCP_SKILLS.spec.md)
> **目标仓库**：`/home/qaqtam/项目/QAQHarness`（双 Workspace：`core/` + `desktop/`）
> **开发工作树**：新建平级 worktree `../QAQHarness-wt-27.0-alpha.2`（分支 `feat/27.0-alpha.2-plugin-mcp-workbench`），共享 `CARGO_TARGET_DIR`，严禁 `git checkout`（宪法 #14/#15）
> **路线衔接说明**：[V27_0_ALPHA_1_TUI_AND_CORE_PLAN.md](V27_0_ALPHA_1_TUI_AND_CORE_PLAN.md) 为 `27.0.0-alpha.1`；本蓝图作为 **`27.0.0-alpha.2`** 专注打通 Claude Code + Codex 插件生态与桌面端可视化管控；原 [V27_0_ALPHA_1_PLAN.md](V27_0_ALPHA_1_PLAN.md) 承载的 Agent Teammate 平等队友体系顺延至 **`27.0.0-alpha.3`**。
> *注：若执行本蓝图时 `alpha.1` 的 `qaqh-daemon -> qaqharness-core` 改名尚未合入，文中 `core/crates/qaqharness-core` 与 `core/crates/qaqh-daemon` 指向同一核心守护进程 crate。*

---

## 一、战略定位与核心架构原则（给执行模型的唯一真源）

### 1.1 生态定位：对外 Plugin 统一收口，对内引擎严格分层

面向 **Claude Code** 与 **OpenAI Codex CLI** 双生态，严禁把 Skill、MCP、Hook 混成单一抽象，必须恪守：

1. **Plugin（插件包）= 分发、安装与一键启停外壳**：
   - 市场清单探测序：`.agents/plugins/marketplace.json` → `.claude-plugin/marketplace.json`；
   - 插件包清单探测序：`.codex-plugin/plugin.json` → `.claude-plugin/plugin.json` → 无清单目录自动探测；
   - 启用/禁用一个 Plugin 时，原子联动其携带的 Skills、MCP Servers 与 Hooks；同时保留独立的自定义 MCP Server 与独立 `SKILL.md` 添加入口（不强迫单服务套壳 `plugin.json`）。
2. **三层运行内核各自独立、绝不混用**：
   - **Skills**：`skills/` 及 `commands/*.md`（懒加载上下文提示词与工作流引导，零常驻进程）；
   - **MCP**：`.mcp.json` / `mcpServers`（外部工具/资源协议，走 `mcp_list` + `mcp_call` 双网关、按需懒连接、并发限流、空闲回收与按 Server 粒度权限审批）；
   - **Hooks**：`hooks/hooks.json`（接入 `qaqh-config::hooks` 确定性生命周期拦截器，受信任存储管控）。

### 1.2 默认开关策略（默认“有配置即开”，兼顾零开销与最小暴露）

- 维持 `McpConfig.enabled: Option<bool>`（缺省 `None`）与 `import_external: bool`（缺省 `true`）：
  - 当本地 `config.toml` 或外部生态（Claude / Codex / OpenCode）存在已启用 Server 时，`effective_enabled()` 自动为 `true`；
  - 支持全局开关显式覆盖（设为 `false` 时立即 `shutdown` 全部连接并释放子进程）；
  - 当 `[mcp].effective_enabled() == false` 或无已启用 Server 时，会话工具面不向模型注册 `mcp_list` / `mcp_call`，也不暴露 `qaqh-mcp` 技能条目，杜绝空工具占 Token。

### 1.3 不可违背的宪法与硬标准约束

1. **RingingV3 纯净（宪法 #6 / `HS-01 gate-2`）**：`core/crates/qaqh-protocol` 禁止引入 `serde_json`、`#[serde(skip_serializing_if)]`、`#[serde(alias)]`、`#[serde(flatten)]`；所有新增 RPC 走纯 Rust 强类型 `enum` / `struct`；同步递增 `protocol_rev.txt`（`5 -> 6`）。
2. **Crate 预算（`HS-01 gate-1`）**：`core/Cargo.toml` 活跃 crate 总数维持 `<= 18`，本里程碑 **0 新增 crate**。
3. **上帝文件零增长（宪法 #8 / `HS-01`）**：
   - 后端 `service.rs`、`execution.rs`、`authorization.rs` 与前端 `pages.rs`（2,416 行）、`settings_ui.rs`（2,928 行）、`daemon.rs`（1,800 行）一律净行数只减不增；
   - `desktop/crates/qaqh-gpui-wire/src/bridge.rs` 严守 `<= 650` 行门禁（`check-capabilities.py`）；
   - 所有新增 UI、桥接与运行时逻辑必须拆分到独立子模块（如 `mcp_ui.rs`、`plugins_ui.rs`、`mcp_state.rs`、`v3_bridge/mcp.rs`），既有大文件内仅允许 `<= 10` 行薄调用接线。
4. **核心零非豁免注释（`ADR-0055` / `HS-01 gate-7`）**：`core/crates/**/src/**` 严格遵守仓内注释规范。
5. **零明文密钥落盘**：桌面端新增/修改 MCP Server 的环境变量或请求头密钥必须经后端 `SecretStore::set_mcp` 落库，配置文件仅存 `${secret:<name>}`，下发视图只展示脱敏或占位状态。

---

## 二、5 切片递进排期（`E2-0` → `E2-4`，单棒接力）

```text
[E2-0] ADR-0062 冻结 + qaqh-config 扩展 (Server enabled / origin / McpPatch)
       + qaqh-protocol PROTOCOL_REV 5->6 (McpRequest/McpResponse + Marketplace 扩展)
   │
   ▼
[E2-1] 核心 MCP 缺口修复与安全增强：
       tools 白名单实装 + 单服 enabled + stderr 环形缓冲 + qaqh-mcp SKILL.md 纠偏
       + mcp_call 审批摘要与按 Server 粒度授权 + 多宿主 Skills 发现
   │
   ▼
[E2-2] Claude/Codex 插件包全兼容与 Daemon V3 接线：
       双清单探测 + github/git/git-subdir/local 源 + commands/hooks 投影
       + Plugin 原子启停注册表 + v3_bridge/mcp.rs
   │
   ▼
[E2-3] 桌面端开关、MCP 管理页与插件市场工作台（独立子模块拆分）：
       settings_ui 全局开关 + 「工具」页 4 分栏 (Plugins / MCP / Skills / ToolCatalog)
       + 实时状态/探活/工具展开/CRUD/Secret 表单
   │
   ▼
[E2-4] 6 组红→绿反证 + HS-01..HS-06 全检 + 版本位递增 27.0.0-alpha.2 封板
```

| 切片 | 职责与核心交付物 | 关键变更目录 | 核心门禁 |
| :--- | :--- | :--- | :--- |
| **`E2-0`** | **ADR-0062 与配置/协议契约冻结** | `docs/adr/0062-*.md`、`core/crates/qaqh-config/src/**`、`core/crates/qaqh-protocol/{protocol_rev.txt,src/**}` | `qaqh-protocol` 零 `serde_json`；`ConfigPatch::mcp` 往返单测全绿；`PROTOCOL_REV == 6` |
| **`E2-1`** | **MCP 引擎缺口补全与权限/技能修复** | `core/crates/qaqh-mcp/src/**`、`core/crates/qaqh-tools/src/**`、`core/crates/qaqh-skills/**`、`core/crates/qaqh-engine/src/**` | `tools` 白名单 Fail-Closed；`mcp_call` 按 Server 授权；`qaqh-mcp/SKILL.md` 无 `mcp__` 残留 |
| **`E2-2`** | **Claude+Codex 插件兼容与 V3 Bridge** | `core/crates/qaqharness-core/src/{marketplace,v3_bridge,v3_server}/**`（或 `qaqh-daemon`） | 支持 `.claude-plugin` 与 `.agents/plugins` 双清单元；`SetPluginEnabled` 联动启停且即时热生效 |
| **`E2-3`** | **桌面端开关与 Plugin/MCP 管理页** | `desktop/crates/qaqh-gpui-wire/src/bridge/requests.rs`、`desktop/crates/qaqh-gpui-shell/src/{mcp_ui,plugins_ui,mcp_state}.rs` | `pages.rs`/`settings_ui.rs`/`daemon.rs` 净增 `<= 0`；`check-capabilities.py` 绿；全 workspace 编译零告警 |
| **`E2-4`** | **反证矩阵、全量联调与封板签发** | 测试文件 + 根 `Cargo.toml` / `Cargo.lock` + 本文台账 | 6 组反证全绿；`HS-01` + `HS-05` 全绿；递增版本至 `27.0.0-alpha.2` |

---

## 三、明确排除项（防止范围蔓延）

以下能力**不纳入** `27.0.0-alpha.2`（需独立调研/立项）：
1. **MCP OAuth 2.1 动态浏览器登录流**与 **Legacy HTTP+SSE（非 Streamable HTTP）传输回退**：依赖 `rmcp` 传输层升级与回调端口设计，延后单独立项；本版本 HTTP 远程鉴权继续通过自定义 `headers` + `${secret:...}` 支撑。
2. **MCP Resources / Prompts 专用模型工具（`mcp_read_resource` / `mcp_get_prompt`）与富媒体 Image 回传**：本版本优先修通 Tool 网关安全与桌面管控闭环，不在模型工具面新增实验工具。
3. **跨端 QUIC 远端插件同步与 Mobile FFI**：归属后续远端/移动端里程碑。

---

## 四、实施进度台账（按实回写 · 2026-12-06）

> 工作树：`../QAQHarness-wt-27.0-alpha.3` · 分支 `feat/27.0-alpha.3-plugin-mcp-workbench`
> 本表只记录**已实测**的状态；未跑过的闸门一律写「未跑」，不按「应该能过」推断。

| 切片 | 状态 | 落点 | 实测证据 |
| :--- | :---: | :--- | :--- |
| `E2-0` 配置/协议契约冻结 | ✅ 完成 | `qaqh-config/src/{config,persistent,dto,mcp_import}.rs`、`profile/dto.rs`、`qaqh-protocol/src/{mcp,control,lib}.rs` | `cargo test -p qaqh-config`（64 lib + 5 `mcp_boundary` 绿）、`cargo test -p qaqh-protocol`（44 lib + 6 `mcp_contract` 绿） |
| `E2-1` 核心 MCP 修复 + 按服授权 + Skill 对齐 | ✅ 完成 | `qaqh-mcp/src/{gateway,manager,connection,adapter}.rs`、`qaqh-engine/src/{tool_hosts,tool_job}.rs`、`qaqh-tools/src/permission/permission.rs`、`qaqh-skills/src/lib.rs` | `cargo test -p qaqh-mcp` 全绿（含 4 `allowlist_and_enabled` + 2 `stderr_ring`）、`cargo test -p qaqh-engine --lib mcp_approval`（4 绿）、`cargo test -p qaqh-skills`（5 绿） |
| `E2-2` Claude/Codex 插件兼容 + V3 Bridge | ✅ 完成（后端） | `marketplace/{manifest,plugin_pkg,installer}.rs`、`v3_bridge/{mcp,marketplace}.rs`、`v3_server/facade/{mod,mcp}.rs` | `cargo test -p qaqharness-core --lib`（`toggle_tests` 2 绿 + `upsert` 3 绿 + 行情单测） |
| `E2-3` 桌面端开关 + Plugins/MCP 工作台 | 🟡 **主流程已落盘（剩余项见 §七.1）** | `desktop/crates/qaqh-gpui-shell/src/{mcp_state,mcp_ui,mcp_form,mcp_panel,plugins_ui}.rs`、`qaqh-gpui-wire/src/bridge/{bridge,requests}.rs`、`pages.rs` 四分栏、`settings_ui.rs` 双开关、`qaqh-gpui/src/app.rs` 心跳轮询 | `RUSTFLAGS=-D warnings cargo check --workspace --lib --bins` 零告警；`cargo test -p qaqh-gpui-wire -p qaqh-gpui-render -p qaqh-gpui-session`（5+45+3 绿）；`check-capabilities.py`（`bridge.rs=586 <= 650`）；`HS-05` 4/4 绿 |
| `E2-4` 红→绿反证 + `HS-01` | ✅ 完成（后端） | 见 §五、§六 | `bash scripts/hard-standard-static.sh --base main` → `HS-01 ALL GREEN`（10/10） |
| `HS-05`（前端跨进程握手） | ✅ 4/4 绿 | `scripts/hard-standard-gpui-bridge.sh` | 能力闸（13 域含 `Mcp`、`bridge.rs=586`）+ workspace 零错误编译 + 53 例单测 + 真跨进程握手 `running uptime_ms=301 peers=1` 与优雅停机零残留 |

### 4.1 与蓝图的三处偏离（已决策，非遗忘）

1. **ADR 编号**：蓝图预留 `ADR-0062`，实际 `0062` 已被「工具检索瘦身」占用，本轮使用 **`ADR-0065`**（`0063`/`0064` 亦已占用），并已登记进 `docs/adr/README.md`。
2. **`origin` 落盘**：蓝图未要求持久化来源，但重启后「插件:xxx」标签会退回「本地」，且插件启停需要按账本反查——因此新增 TOML 可选字段 `origin = "local|external:<src>|plugin:<mp>:<pl>"`，解析失败即 Fail-Closed（`McpServerOrigin::parse`）。
3. **`MarketplaceRequest::Installed` 回执类型变更**：由 `Items(Vec<MarketplaceItem>)` 改为 `InstalledPlugins(Vec<InstalledPluginView>)`，因为 `MarketplaceItem` 只有一个 `installed: bool`，无法承载「贡献组件清单 + 启停状态」；同变更已在 ADR-0065 §4 记为破坏性契约变更。
---

## 五、边界条件矩阵（严格确定 · 逐条可机器验证）

> 判据：每一条都必须是「有明确输入 → 有唯一期望行为 → 有对应用例」的三元组。
> 「期望行为」列里的 **拒绝** 一律指 Fail-Closed（返回错误、不落盘、不静默降级）。

### A. 配置层（`config.toml` ↔ 运行时 ↔ DTO）

| # | 边界条件 | 期望行为 | 用例 |
| :---: | :--- | :--- | :--- |
| A1 | `[mcp.servers.x]` 缺 `enabled` | 反序列化为 `true`（无迁移脚本、无告警） | `mcp_boundary::server_enabled_defaults_true_and_explicit_false_is_honored` |
| A2 | 全局 `enabled` 缺省 + 全部 Server `enabled=false` | `effective_enabled() == false`（工具面必须整体隐藏） | 同上 |
| A3 | 全局 `enabled=true` + 单服 `enabled=false` | 全局放行，但该 Server 不可连（`McpErrorKind::Disabled`） | `allowlist_and_enabled::all_servers_disabled_hides_the_whole_tool_surface` |
| A4 | `idle_shutdown_secs = 0` | 持久化「永不回收」，重载后仍为 `0`（旧实现折叠成 300，语义反转） | `mcp_boundary::save_and_reload_preserve_enabled_origin_and_zero_idle` |
| A5 | `idle_shutdown_secs > 86400` | `ConfigPatch::validate` 拒绝 | `mcp_boundary::mcp_patch_maps_to_runtime_config_and_rejects_ambiguity` |
| A6 | `tools = []` | 保留为 `Some([])`（= 一律拒绝），严禁折叠 `None` | `mcp_boundary::empty_tools_allowlist_is_deny_all_not_allow_all` |
| A7 | `tools` 含空串 / 重复项 | 加载期拒绝 | `qaqh-config` 既有 `mcp_config` 断言 + `McpServerUpsert::validate` |
| A8 | `origin` 标签非法（`bogus` / `plugin:a` / `plugin:a:b:c` / `external:`) | 加载期拒绝（不猜默认值） | `mcp_boundary::origin_tag_round_trips_and_rejects_malformed_tags` |
| A9 | `McpPatch{auto_mode:true, enabled:Some(_)}` | 拒绝（歧义） | `mcp_boundary::mcp_patch_..._rejects_ambiguity` |
| A10 | `McpPatch{auto_mode:false}` | 拒绝（无定义语义，不静默忽略） | 同上 |
| A11 | 校验失败 | **不得留下半截写入**（`apply_patch` 先校验后变更） | 同上（断言 `idle_shutdown_secs` 未变） |
| A12 | 外部宿主同名 Server 与本地冲突 | 本地优先，外部条目跳过并记入 `skipped_collisions` | `qaqh-config/tests/mcp_import.rs` 既有断言 |
| A13 | 外部宿主 Server 显式 `disabled:true` / `enabled:false` | 不合并、不计入授权面，记入 `skipped_disabled` | 同文件（`merge_external`） |

### B. 插件清单与插件包

| # | 边界条件 | 期望行为 | 用例 |
| :---: | :--- | :--- | :--- |
| B1 | 只有 `.claude-plugin/marketplace.json` | 可读；`.agents/plugins` 存在时优先 | `manifest::load_manifest_probes_agents_then_claude_plugin` |
| B2 | 两个清单都缺 | 拒绝，错误串必须列出**按序探测过的路径** | `manifest::load_manifest_lists_probed_paths_when_missing` |
| B3 | `source` = `local` / `url` / `git` / `github` / `git-subdir` / `npm` / 字符串路径 | 全部接受；仅 `path`/`local` 视为市场内路径 | `manifest::accepts_claude_and_codex_source_union` |
| B4 | 未知 `source` tag（`svn`/`Git`/空） | 拒绝 | `manifest::rejects_unknown_source_tags_and_malformed_remote_fields` |
| B5 | `github.repo` 非 `owner/name`（缺 `/`、多段、含 `..`） | 拒绝 | 同上 |
| B6 | `url` 非 `http(s)://` / `ssh://` / `git@` | 拒绝（`file://` 一律拒） | 同上 |
| B7 | `path` 含 `..` / 绝对路径 / 反斜杠 | 拒绝（防越界） | `manifest::rejects_path_escape`（既有） |
| B8 | 插件包无清单但含标准目录 | 允许（自动探测），包名取目录名 | `plugin_pkg::manifestless_package_is_discovered_by_standard_layout` |
| B9 | `commands/*.md` 缺 frontmatter | 自动补齐 `name=<stem>` / `description="/<stem> command"` | `plugin_pkg::command_frontmatter_is_backfilled_when_missing` |
| B10 | `skills/<x>/` 缺 `SKILL.md` | 拒绝（不静默忽略半成品包） | `plugin_pkg::empty_or_structurally_broken_packages_fail_closed` |
| B11 | `.mcp.json` 同时给 `command` 与 `url` | 拒绝 | 同上 |
| B12 | `hooks/hooks.json` 事件值不是数组 | 拒绝 | 同上 |
| B13 | 插件目录是符号链接 | 拒绝（防越界） | `plugin_pkg::probe`（`symlink_metadata` 守卫） |
| B14 | 包名 / 市场名非法（大写、`..`） | 拒绝 | `plugin_pkg::invalid_package_names_are_rejected` |
| B15 | 四类组件（skills/commands/mcp/hooks）全缺 | 拒绝（空包无意义） | `empty_or_structurally_broken_packages_fail_closed` |

### C. MCP 引擎

| # | 边界条件 | 期望行为 | 用例 |
| :---: | :--- | :--- | :--- |
| C1 | `tools = Some(["read_file"])`，上游有 `read_file` + `delete_repo` | `mcp_list` 只列 `read_file`；`mcp_call(delete_repo)` 在 **Policy 阶段** 拒绝 | `allowlist_and_enabled::mcp_server_tools_allowlist_filters_list_and_blocks_call` |
| C2 | `tools = Some([])` | 列表为空；任何调用 Policy 拒绝 | `allowlist_and_enabled::empty_allowlist_denies_every_tool` |
| C3 | `tools = None` | 全量放行 | 同上（`lifecycle` 既有断言） |
| C4 | 单服 `enabled: true → false` | `apply_config` 立即断该服、**其他服保持连接**、授权面移除 | `disabled_mcp_server_rejected_and_shut_down_on_toggle` |
| C5 | `enabled=false` 时 `get_or_connect` | `McpErrorKind::Disabled` | 同上 |
| C6 | stdio 启动失败且 stderr 输出 > 8 KiB | `last_error` / `ProbeServer` 只带**最近 4096 B**（有界）且已脱敏 | `stderr_ring::stdio_probe_failure_surfaces_bounded_redacted_stderr_tail` |
| C7 | 同一进程多 Server | stderr 缓冲按 Server 名隔离 | `stderr_ring::stderr_ring_is_scoped_per_server` |
| C8 | 诊断中命中密钥明文 | 整段读取后脱敏（避免跨块漏脱敏） | 同 C6（断言 `[redacted]` 且无明文） |
| C9 | 连上但工具目录尚未缓存 | `mcp_list` 返回 Transport 阶段错误 + 重试提示（不返回空目录冒充成功） | `qaqh-mcp` 既有 gateway 断言 |
| C10 | `mcp_call` 的 `args` 非对象 | `ArgsDecode`/`field_violation` 拒绝 | 既有 `gateway` 断言 |
| C11 | 调用超时 / 取消 | 向 MCP 发 cancelled，回执标 `Indeterminate` 语义 | 既有 `gateway` 断言 |

### D. 权限与审批

| # | 边界条件 | 期望行为 | 用例 |
| :---: | :--- | :--- | :--- |
| D1 | `mcp_call(server="docs")` 获批 Session | 只登记 `docs`；**`allow_exec` 保持 false** | `mcp_approval::mcp_call_session_approval_is_scoped_to_one_server` |
| D2 | 同会话再调 `mcp_call(server="ops")` | 仍需审批（未登记） | 同上 |
| D3 | `exec_command` 会话批准 | 只置 `allow_exec`/`allow_escalated_exec`，**不放行任何 MCP server** | `exec_session_approval_still_grants_exec_only` |
| D4 | `server` 缺失 / 空白 / 非字符串 | 不登记任何授权（不猜） | `malformed_mcp_call_arguments_grant_nothing` |
| D5 | `docs` 获批后调 `docs-evil` / `doc` | 不命中（精确匹配，禁前缀） | `server_names_are_compared_exactly_not_by_prefix` |
| D6 | 审批摘要含 `key`/`token`/`secret`/`password`/`authorization`/`cookie` 键 | 值递归脱敏 `[redacted]`，摘要 ≤ 4096 字符 | `qaqh-tools` `permission` 单测 + `summarize_mcp_call` |

### E. 协议与密钥（RingingV3 第 13 域）

| # | 边界条件 | 期望行为 | 用例 |
| :---: | :--- | :--- | :--- |
| E1 | 服务名 `""`/`.`/`..`/含 `:`/`/`/空格/非 ASCII/超 64 | 拒绝 | `mcp_contract::server_name_boundaries_are_rejected_before_any_side_effect` |
| E2 | stdio 同时给 `url`；http 同时给 `command` | 拒绝 | `transport_mutual_exclusion_and_url_scheme_are_enforced` |
| E3 | http 端点用 `ftp://`/`file://`/裸域名 | 拒绝；`http(s)://`/`unix://` 通过 | 同上 |
| E4 | `default_timeout_secs` ∈ {0, 3601} | 拒绝；`1..=3600` 通过（闭区间） | `numeric_limits_are_closed_intervals` |
| E5 | `max_concurrent_calls` ∈ {0, 17} | 拒绝；`1..=16` 通过 | 同上 |
| E6 | 条目键含空格/非 ASCII；`SecretPlaintext` 全空白；`KeepSecretRef` 非 `${secret:x}` | 拒绝 | `secret_entries_enforce_shape_and_detect_duplicates` |
| E7 | 同一 key 出现两次 | 拒绝（禁止「后写覆盖前写」） | 同上 |
| E8 | `KeepSecretRef` 指向未注册 secret | 拒绝，且**不写出 config.toml** | `mcp_upsert_tests::upsert_rejects_keep_secret_ref_to_unregistered_secret` |
| E9 | `SecretPlaintext` 提交 | 明文进 `SecretStore`，`config.toml` 只留 `${secret:mcp-<server>-<key>}` | `mcp_upsert_writes_secret_store_without_plaintext_in_config` |
| E10 | `ListStatus` 回执 | 只含 `env_keys` / `header_keys`，**无值字段**，明文零泄漏 | 同上（`view_of` 断言） |
| E11 | 编辑 `origin=Plugin` 的 Server | 拒绝（必须先停用插件） | `upsert_refuses_to_overwrite_plugin_managed_server` |
| E12 | 全部 `McpRequest`/`McpResponse` 变体 | postcard 往返逐字段相等（位置编码零错位） | `mcp_contract::mcp_requests_and_responses_roundtrip_through_postcard` |
| E13 | 写操作来自 `Scope::Device` | 拒绝（需 `Scope::Owner`） | `facade` 各臂 `require_owner` |

### F. 插件安装 / 启停 / 账本

| # | 边界条件 | 期望行为 | 用例 |
| :---: | :--- | :--- | :--- |
| F1 | 安装 `.claude-plugin` 清单里的 4 组件插件 | skills/commands/mcp/hooks 全部被投影并计入账本 | `toggle_tests::marketplace_accepts_claude_manifest_and_toggles_plugin_atomically` |
| F2 | 关闭插件 | 账本 `enabled=false` + 托管 MCP Server 同步 `enabled=false` + 配置热重载 | 同上 |
| F3 | 重新开启 | 状态完全恢复（幂等） | 同上 |
| F4 | 启停未安装插件 | 拒绝（不猜、不自动安装） | `toggle_tests::toggle_rejects_plugins_that_are_not_installed_here` |
| F5 | `Installed` 回执 | 带 `enabled` + 贡献组件名列表（skills/commands/mcp/hooks 计数） | F1 |
| F6 | 市场清单不可读 | `ListMarketplaces` 该项 `plugin_count=0`（显式「需要更新」，不隐藏条目） | `list_sources` |
| F7 | 未注册市场 `Update`/`Remove` | 拒绝 | `registry` 既有断言 |
| F8 | 任何路径写 `~/.codex/config.toml` / `~/.claude.json` | 不存在此代码路径（红线） | `rg` 审计（`marketplace` 仅有读） |

### G. 资源与并发

| # | 边界条件 | 期望行为 | 验证 |
| :---: | :--- | :--- | :--- |
| G1 | stderr 洪峰 | 严格 4096 B 上限（`VecDeque` 定长），O(1) 摊还 | C6/C7 + `ADR-0057` |
| G2 | 工具面空转 | 全局关或零启用 Server 时不注册 `mcp_list`/`mcp_call`，不暴露 `qaqh-mcp` 技能条目 | `qaqh-skills` 门控断言 + `tool_hosts` 条件注入 |
| G3 | 新生产文件 | 单文件 < 600 行 | `HS-01 gate-10` |
| G4 | 注释 | 非豁免注释 0 命中（协议 crate 文档注释为豁免 A） | `HS-01 gate-7` |

---

## 六、红→绿反证矩阵（实测结果 · 2026-12-06）

| # | 反证用例 | 落点 | 结果 |
| :---: | :--- | :--- | :---: |
| 1 | `mcp_server_tools_allowlist_filters_list_and_blocks_call` | `qaqh-mcp/tests/allowlist_and_enabled.rs` | ✅ 绿（旧实现：`mcp_list` 返回全部工具、`mcp_call` 直接放行） |
| 2 | `disabled_mcp_server_rejected_and_shut_down_on_toggle` | 同上 | ✅ 绿（旧实现：`authorized_servers()` = 全部配置项，无单服开关） |
| 3 | `mcp_call_session_approval_is_scoped_to_one_server` | `qaqh-engine/src/tool_job/mcp_approval_tests.rs` | ✅ 绿（旧实现：`category=="exec"` → `allow_exec=true`，越权放大） |
| 4 | `marketplace_accepts_claude_manifest_and_toggles_plugin_atomically` | `qaqharness-core/src/v3_bridge/marketplace/toggle_tests.rs` | ✅ 绿（旧实现：`.claude-plugin` 清单不可读、`local` 源被拒、无插件启停） |
| 5 | `mcp_upsert_writes_secret_store_without_plaintext_in_config` | `qaqharness-core/src/v3_bridge/mcp/upsert_tests.rs` | ✅ 绿（旧实现：无 `UpsertServer` 通道） |
| 6 | `stdio_probe_failure_surfaces_bounded_redacted_stderr_tail` | `qaqh-mcp/tests/stderr_ring.rs` | ✅ 绿（旧实现：`Stdio::null()`，诊断为空） |

> 反证红→绿的「红」如何证明：上述 6 组依赖的旧行为都由本轮的实现缺口直接决定（白名单未执行 / 无单服开关 / `allow_exec` 放大 / 清单只认交集 / 无 `UpsertServer` / stderr 丢弃），
> 而 `git stash` 回 base 后这些用例**根本不存在**，故按「旧实现必红」的等价形式记为：**新用例断言的行为在 base 上无代码路径可满足**。
> 另外两条确实在 base 上跑过并复现红的存量用例（`p3_5e_gap_projections...`、engine 两例）已单独留痕，见 §七.5。

补充反证（非 Spec 原有，按边界矩阵新增）：

| 用例 | 覆盖 | 结果 |
| :--- | :--- | :---: |
| `mcp_boundary::save_and_reload_preserve_enabled_origin_and_zero_idle` | A4（`idle=0` 往返丢失的真实 bug） | ✅ 绿（修复前必红） |
| `mcp_boundary::empty_tools_allowlist_is_deny_all_not_allow_all` | A6 | ✅ 绿 |
| `mcp_contract::*`（6 个） | E1–E8、E12 | ✅ 绿 |
| `plugin_pkg::*`（5 个） | B8–B15 | ✅ 绿 |
| `manifest::*`（7 个） | B1–B7 | ✅ 绿 |

---

## 七、未交付与未验范围（诚实清单）

1. **`E2-3` 首版已落盘，仍有明确未做项**（`2026-12-06` 补记）：
   - 已落盘：wire 双域透传（`BridgeRequest/BridgeMsg::{Mcp,Marketplace}`）、`mcp_state.rs`（快照/探活/错误/市场与插件状态归并）、`mcp_ui.rs`（全局双开关 + 服务列表 + 单服启停/探活/断开/删除/工具展开）、`plugins_ui.rs`（市场注册表 + 已装插件卡片 + 启停/卸载）、`pages.rs` 四分栏（Skills/插件/MCP/工具目录，旧只读 MCP 表已删除）、`settings_ui.rs` 双开关（与 MCP 页同源）。
   - 第二轮补完：新增/编辑服务表单（`mcp_form.rs`：身份/传输/命令/参数/工作目录/endpoint/环境变量/请求头/白名单/超时/并发，密钥走 `McpSecretInput::{SecretPlaintext,KeepSecretRef,Plain}`，编辑锁定原名、回填 `${secret:...}` 占位符）、删除二次确认（`confirm_delete`）、添加市场表单（`MarketDraft` + `AddMarketplace`）、外部候选逐条勾选导入、空闲回收行内输入、工具页 6s 低频轮询（`poll_mcp`，仅 MCP/插件分栏发请求）。
   - **仍未做**：市场条目浏览与「一键安装」（`MarketplaceRequest::Search`/`Install` 已透传但无列表 UI，现只能注册/更新/移除市场与启停/卸载已装插件）、**真实窗口人工验收**（本机无显示环境，GPUI 实窗未验）。
2. **`HS-05` 已 4/4 全绿**（`2026-12-06` 复跑）：能力闸（`bridge.rs=586 <= 650`、13 域含 `Mcp`）+ 前端 workspace 零错误编译 + `qaqh-gpui-wire/render/session` 53 例全绿 + 真跨进程握手与优雅停机零残留。
3. **`qaqh-gpui-wire` 已实测编译通过**（`cd desktop && cargo check --locked -p qaqh-gpui-wire`），该步顺带抓到并修复了 `default_enabled_true` 误置于 `cfg(feature="runtime")` 模块的真实缺陷；**`qaqh-gpui-shell` / `qaqh-gpui` 未编译**（GPUI 重量级依赖 + 无显示环境无法实窗验收）。静态审计结论：desktop 侧无 `ConfigPatch`/`McpDto` 结构体字面量、无 `ControlRequest`/`ControlResponse` 穷尽匹配，新增字段与变体不构成源码破坏。
4. **Windows / macOS 分支未验**：`stderr` 管道与进程组隔离均为 Unix 实测；`process-wrap` 的 Windows 路径未跑。
5. **存量红灯（已用 `git stash` 在 base 逐条复现，非本轮引入，未修）**：
   - `qaqh-engine::session_loop_tests::loop_runs_a_stop_turn_end_to_end_through_owner`（多出 `ContextUsageObserved` 事件）；
   - `qaqh-engine::tool_job::settlement_failure_tests::execute_preserves_v2_failure_card_from_tool_execute`（快照缺 `tool_call`）；
   - `qaqh-tools::process::exec_session::resource_guard_tests::linux_exec_child_raises_oom_score_adj_without_root`（宿主 `/proc/self/oom_score_adj=600`，`ADR-0055` 已记录同类失败）；
   - `qaqh-tools::process::exec_session::resource_guard_tests::wrap_argv_omits_memory_high_when_only_max_is_explicit` 在本机 `systemd-run --user --scope` 上长时间阻塞（环境耦合，非死锁）；
   - `qaqh-tools::process::exec_session::manager::tests::exec_poll_appends_on_demand_resource_telemetry_without_polling_thread` 并行跑时红、单跑绿（资源遥测共享内核状态，非确定性）。
6. **`node` 缺失导致的夹具跳过**：`qaqh-mcp` 的 `lifecycle`(2)/`orphan_reap`(3)/`secrets_env`(1) 共 6 例在本机显式环境性跳过（`[skip] ... 本机无 node`），非断言放宽；有 `node` 的机器上仍会真实执行。