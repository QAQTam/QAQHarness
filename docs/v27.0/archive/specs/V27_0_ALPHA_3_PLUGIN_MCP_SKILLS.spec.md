# SPEC: `27.0.0-alpha.2` — Claude/Codex 插件生态兼容、MCP 引擎补全与桌面端管控工作台

> **执行蓝图**：[V27_0_ALPHA_2_PLUGIN_MCP_SKILLS_PLAN.md](../V27_0_ALPHA_2_PLUGIN_MCP_SKILLS_PLAN.md)
> **适用范围**：`core/` + `desktop/`（`../QAQHarness-wt-27.0-alpha.2`，分支 `feat/27.0-alpha.2-plugin-mcp-workbench`）
> **前置门禁**：遵守 [AGENTS.md](../../../AGENTS.md) 全部 17 条宪法、[ADR-0055](../../adr/0055-rust-comment-purge-zero-exception.md) 与 `HS-01`..`HS-06` 硬标准。
> *注：若执行时 `27.0.0-alpha.1` 的 `qaqh-daemon -> qaqharness-core` 改名已合入，下文中 `qaqh-daemon` 路径对应 `qaqharness-core`。*

---

## 1. 各切片精确契约与实施规范

### 1.1 `E2-0`: ADR-0062 + `qaqh-config` 扩展 + `qaqh-protocol` v6 契约冻结

1. **新增 `docs/adr/0062-plugin-ecosystem-claude-codex-union-and-workbench.md`**（并在 `docs/adr/README.md` 登记）：
   - 说明在 `ADR-0022` 基础上演进原因：纯路径交集导致绝大多数 Claude Code（`.claude-plugin/marketplace.json`、`github`/`git-subdir`）与 Codex（`local`）生态仓库无法直接读取；
   - 明确**生态双兼容不等于引擎混杂**：Plugin 是打包与启停外壳；Skill（上下文）、MCP（工具进程/网络与审批）、Hook（生命周期拦截）三层内核保持隔离；
   - 明确不写双向配置文件转换器，直接按中立结构消费两端已约定字段。
2. **`core/crates/qaqh-config` 变更**：
   - `McpServerOrigin` 枚举：`Local`、`External { source: String }`、`Plugin { marketplace: String, plugin: String }`；
   - `McpServerConfig` 与 `PersistentMcpServerConfig` 新增 `enabled: bool`（TOML 缺省反序列化为 `true`，无需迁移脚本）；
   - `McpDto`（`profile/dto.rs`）补齐 `explicit_enabled: Option<bool>`、`import_external: bool`；`McpServerDto` 补齐 `enabled: bool`、`origin: String`；
   - `ConfigPatch` 新增 `mcp: Option<McpPatch>`：
     ```rust
     pub struct McpPatch {
         pub auto_mode: Option<bool>,        // true=设为 None（跟随 servers 非空自动）
         pub enabled: Option<bool>,          // 显式 true/false
         pub import_external: Option<bool>,
         pub idle_shutdown_secs: Option<u64>,
     }
     ```
     在 `ConfigPatch::validate` 校验 `idle_shutdown_secs <= 86400`，在 `dto::apply_patch` 正确映射并覆盖；
   - `mcp_import.rs`：`merge_external` 跳过 `enabled == false` 时的连接请求并在 `ExternalServer` 保留来源标识（`codex` / `claude-user` / `opencode`）。
3. **`core/crates/qaqh-protocol` 变更（递增 `protocol_rev.txt`：`5` → `6`）**：
   - 新增模块 `core/crates/qaqh-protocol/src/mcp.rs`，**零 `serde_json`、零 `skip_serializing_if`、零 `#[serde(alias)]`、零 `#[serde(flatten)]`**；
   - 在 `ControlRequest` / `ControlResponse` 挂载 `Mcp(McpRequest)` / `Mcp(McpResponse)`（或在 `ConfigRequest`/`ConfigResponse` 之外作为独立第 13 域，同步确认 `desktop/scripts/check-capabilities.py` 动态解析通过）；
   - `McpRequest` 必须包含：
     - `ListStatus`
     - `UpsertServer { server: McpServerUpsert }`
     - `DeleteServer { name: String }`
     - `SetServerEnabled { name: String, enabled: bool }`
     - `ProbeServer { name: String }`
     - `DisconnectServer { name: String }`
     - `ScanExternal`
     - `ImportExternal { names: Vec<String> }`
   - `McpServerUpsert` 的环境变量与请求头采用 `Vec<McpSecretEntry>`（`key: String`, `value: McpSecretInput`）：
     - `McpSecretInput::Plain(String)`（普通非敏感变量，直接写入配置）
     - `McpSecretInput::SecretPlaintext(String)`（敏感密钥：服务端调 `SecretStore::set_mcp`，配置内仅保存 `${secret:mcp-<server>-<key>}`）
     - `McpSecretInput::KeepSecretRef(String)`（编辑既有服务时未改动的 `${secret:...}` 占位符，保持原引用不覆盖密钥）
   - `McpRuntimeSnapshot` 包含：全局开关状态、`import_external`、`idle_shutdown_secs`、`servers: Vec<McpServerRuntimeView>`（含完整配置展示字段 + `McpConnState` + `cached_tools: Vec<McpToolBrief>` + `last_error: Option<String>`）；
   - `MarketplaceRequest` / `MarketplaceResponse` 扩展：`ListMarketplaces`、`AddMarketplace { name, location, is_local }`、`RemoveMarketplace { name }`、`UpdateMarketplace { name }`、`SetPluginEnabled { marketplace, plugin, enabled }`；`Installed` 返回带 `enabled` 与贡献组件列表（`skills` / `mcp_servers` / `hooks` / `commands`）的强类型视图。
   - 同步更新 `core/crates/qaqh-protocol/src/tests.rs` 中的 `PROTOCOL_REV` 断言为 `6`。

---

### 1.2 `E2-1`: 核心 MCP 缺口修复、权限隔离与 Skill 纠偏

1. **实装 `server_cfg.tools` 白名单过滤（`core/crates/qaqh-mcp/src/gateway.rs`）**：
   - `ManagerTransport::list_tools` 读取该 Server 的 `McpServerConfig.tools`；若为 `Some(allowlist)`，仅返回 `allowlist` 命中的工具；
   - `McpCallTool::run` 在调用前经过同样白名单过滤，未命中工具一律返回 `ErrorStage::Policy`（`ToolUnknown` / `PolicyDenied`），严禁靠“客户端不显示”假装安全。
2. **单 Server `enabled` 开关与热断联（`core/crates/qaqh-mcp/src/{manager,gateway}.rs`）**：
   - `ManagerTransport::authorized_servers()` 只返回 `cfg.servers` 中 `s.enabled == true` 的服务名；
   - `McpManager::get_or_connect` 对 `enabled == false` 的服务直接返回 `McpErrorKind::Disabled`；
   - `McpManager::apply_config` 在检测到某服务 `enabled` 由 `true` 变为 `false` 或被移除时，立即 `conn.shutdown().await` 回收进程/连接并清扫进程组。
3. **Stdio `stderr` 有界环形缓冲捕获（`core/crates/qaqh-mcp/src/adapter.rs` + `connection.rs`）**：
   - 将 `TokioChildProcess::builder(command).stderr(Stdio::piped())` 接入后台轻量读取任务，仅保留最近 `4096` 字节（严格 O(1) 有界，符合 `ADR-0057`）；
   - 连接超时、进程崩溃或 `ProbeServer` 失败时，将脱敏后（经 `redact_secrets`）的 `stderr` 尾部附入 `last_error` 与诊断回执。
4. **过期 Skill 文档与无服务隐藏（`core/crates/qaqh-skills` + `core/crates/qaqh-engine`）**：
   - 重写 `core/crates/qaqh-skills/assets/bundled/qaqh-mcp/SKILL.md`：准确说明 `mcp_list`（先发现工具与紧凑参数）和 `mcp_call`（显式指定 `server` / `tool` / `args` 调用），彻底删除已废弃的 `mcp__<server>__<tool>` 与 `mcp` 聚合工具文案；
   - `qaqh-skills/src/lib.rs` 中 `bundled_policy("qaqh-mcp")` 改为 `BundledPolicy::Lazy { gate: Some("mcp_list") }`；
   - `core/crates/qaqh-engine/src/tool_hosts.rs`：当 `!config.mcp.effective_enabled()` 或不存在任何 `enabled == true` 的 Server 时，不向 `v2_tools` 注入 `McpListTool` / `McpCallTool`（配置变更经 `ReloadConfig` 更新工具面）。
5. **`mcp_call` 审批摘要与按 Server 粒度会话授权（`core/crates/qaqh-tools` + `core/crates/qaqh-engine`）**：
   - `qaqh-tools/src/permission/permission.rs` 的 `summarize_permission_action` 支持 `mcp_call`：生成 `server: <server> · tool: <tool>`（若参数较小可附前 120 字符摘要，经过脱敏边界，绝不超 `MAX_CHARS`）；
   - `qaqh-engine/src/tool_job.rs` 的 `SessionApprovals` 新增 `allowed_mcp_servers: HashSet<String>`：`mcp_call` 在 `PermissionGrantScope::Session` 批准时仅将该 `server` 加入 `allowed_mcp_servers`，**不得置位 `allow_exec = true`**（`exec_command` 仍需独立审批）。
6. **多宿主 Skills 目录对齐（`core/crates/qaqh-skills/src/lib.rs`）**：
   - `discovery_roots_with_home` 支持按优先级扫描项目级（`.qaqh/skills`、`.agents/skills`、`.claude/skills`）与用户级（`~/.qaqh/skills`、`~/.agents/skills`、`~/.claude/skills`、`~/.codex/skills`）以及“已启用插件”贡献的技能目录；同名技能以高优先级先出现者为准并出诊断警告。

---

### 1.3 `E2-2`: Claude Code + Codex 插件全兼容与 Daemon V3 Bridge

1. **升级 Marketplace 清单与源解析（`core/crates/qaqh-daemon/src/marketplace/manifest.rs`）**：
   - 市场清单探测顺序：`.agents/plugins/marketplace.json` → `.claude-plugin/marketplace.json`；
   - 插件条目兼容 Claude/Codex 字段差异（如 `source` 支持字符串相对路径、`{ "source": "local", "path": ... }`、`{ "source": "url", "url": ..., "path": ... }`、`{ "source": "github", "repo": ..., "ref": ..., "path": ... }`、`{ "source": "git-subdir", "url": ..., "path": ..., "ref": ... }`、`{ "source": "npm", "package": ..., "version": ... }`）；
   - 路径合法性 Fail-Closed：拒绝 `..`、绝对路径与反斜杠逃逸。
2. **独立插件包清单与全组件投影（新增 `marketplace/plugin_pkg.rs`，控制单文件 `< 600` 行）**：
   - 读取 `.codex-plugin/plugin.json` → `.claude-plugin/plugin.json`（缺失时允许按标准目录扫描）；
   - 投影并记录到一个插件的四大组件：
     1. `skills/<name>/SKILL.md`
     2. `commands/*.md`（自动检查/补齐 `name` 与 `description` frontmatter 后投影为 Skill）
     3. `.mcp.json`（或 `plugin.json` 内嵌 `mcpServers`）→ 转 `McpServerConfig`，`origin = Plugin { marketplace, plugin }`，敏感环境变量入 `SecretStore`
     4. `hooks/hooks.json` → 校验结构并登记到插件托管 hooks 列表（接入 `qaqh-config::hooks` 发现链，执行走既有 `HookTrustStore` 安全门禁）
3. **插件级隔离安装与原子启停（升级 `marketplace/installer.rs` + `installed.toml`）**：
   - 插件资产存放在 `~/.qaqh/plugins/installed/<marketplace>/<plugin>/`（不再暴力平铺混合进用户手写目录），安装账本记录 `enabled: bool` 与其贡献的 `skills` / `mcp_servers` / `hooks`；
   - `SetPluginEnabled { marketplace, plugin, enabled }` 切换 `enabled` 时：
     - 同步更新账本与托管的 `[mcp.servers]` 对应 `enabled` 状态；
     - 立即触发 `qaqh_config::watch::reload_from_disk()`（或直接 `QaqhService::update_config_and_reload`）+ 通知活跃会话 `ReloadConfig`；
   - 严禁触碰 `~/.codex/config.toml` 与 `~/.claude.json`（保留 `ADR-0022` 只读复用、不代写外部宿主配置红线）。
4. **Daemon V3 Bridge 接线**：
   - 新增 `core/crates/qaqh-daemon/src/v3_bridge/mcp.rs`（以及 `v3_server/facade` 中对应的 `McpFacade` Trait），实现全部 `McpRequest`；
   - `v3_bridge/marketplace.rs` 补齐新增的 `MarketplaceRequest` 变体，且在 `Install` / `Uninstall` / `SetPluginEnabled` 后立即刷新内存配置发布通道（不等待 1.5s 文件轮询）。

---

### 1.4 `E2-3`: 桌面端开关、MCP 管理页与插件市场工作台（`desktop/`）

> **文件规模铁律**：禁止向 `pages.rs`、`settings_ui.rs`、`daemon.rs` 堆砌新业务代码；`bridge.rs` 保持 `<= 650` 行。

1. **GPUI Wire 层（`desktop/crates/qaqh-gpui-wire/src/bridge/requests.rs`）**：
   - 透传 `BridgeRequest::Mcp(McpRequest)` 与扩展后的 `BridgeRequest::Marketplace(MarketplaceRequest)`，回执走 `BridgeMsg::Mcp(McpResponse)` / `BridgeMsg::Marketplace(MarketplaceResponse)`。
2. **GPUI Shell 状态与新模块（`desktop/crates/qaqh-gpui-shell/src/`）**：
   - 新增 `mcp_state.rs`：存放 `McpRuntimeSnapshot`、`ExternalMcpCandidate`、探测结果、编辑表单草稿（`McpServerDraft`）与市场目录/已装插件列表；`DaemonStore` 内仅挂一个轻量字段引用；
   - 新增 `mcp_ui.rs`（渲染函数 `< 600` 行）：
     - 顶部控制卡：全局「启用 MCP 服务」Switch（发 `ConfigPatch { mcp }`）、「自动复用 Claude / Codex 配置」Switch、「空闲回收时长」行内输入框、「添加服务」「扫描导入」「刷新状态」按钮；
     - Server 列表卡：服务名、传输标签（`stdio` / `http` / `unix`）、来源标签（`本地` / `自动导入:codex` / `插件:xxx`）、**实时连接状态点**（已连接 + 并发数 / 冷却倒计时 / 未连接 / 红色报错信息）、**单服务启停 Switch**、`测试连接`、`断开`、`编辑`、`删除` 按钮；
     - 展开手风琴：点击展示该 Server 已缓存工具清单（工具名、描述、参数摘要）或最近一次 `stderr` 诊断；
     - 新增/编辑内嵌表单：选择 `Stdio`（`command`、`args`、`cwd`、`env` 列表且支持勾选“加密存为 Secret”）或 `Http`（`url`、`headers` 列表且支持勾选 Secret）、超时、并发上限、允许的工具白名单（逗号分隔或勾选）；
     - 同步修正空状态引导文案为 `[mcp.servers.<name>]`（删除错误的 `[[mcp.servers]]`）。
   - 新增 `plugins_ui.rs`（渲染函数 `< 600` 行）：
     - 已注册市场管理区：显示 `.agents/plugins` / `.claude-plugin` 市场列表、支持「添加市场（Git URL 或本地目录）」「更新」「移除」；
     - 插件列表区：搜索框 + 插件卡片（名称、版本、所属市场、描述、包含组件 Pill：`Skills ×N` / `MCP ×N` / `Hooks ×N`）、**安装 / 卸载按钮** + **插件启停 Switch**（联动关闭/开启其下的 Skill + MCP + Hook）。
   - 薄接线：
     - `settings_ui.rs`（`<= 10` 行改动）：将 `"工具集成（只读）"` 改为使用 `inline_switch_row` 的 **「启用 MCP 服务」** 与 **「自动导入 Claude / Codex 外部配置」** 两个开关，并提供跳转按钮切换到「工具 -> MCP / 插件」；
     - `pages.rs`（`<= 10` 行改动）：`ToolsTab` 扩展为 `Plugins` / `Mcp` / `Skills` / `Catalog`，调用 `plugins_ui::render(...)` 与 `mcp_ui::render(...)`。

---

## 2. 红→绿反证矩阵（宪法 #12，验收必跑）

| # | 反证用例名 | 验证的架构不变量（旧实现必红 → 新实现变绿） | 所在位置 |
| :---: | :--- | :--- | :--- |
| 1 | `mcp_server_tools_allowlist_filters_list_and_blocks_call` | `McpServerConfig.tools = Some(["allowed"])` 时，`mcp_list` 不返回未授权工具，直接调 `mcp_call` 调用隐藏工具被 Fail-Closed 拒绝（旧实现放行全部工具）。 | `core/crates/qaqh-mcp` |
| 2 | `disabled_mcp_server_rejected_and_shut_down_on_toggle` | 单个 Server 设 `enabled = false` 后，`apply_config` 立即断开该 Server 连接，其他 Server 保持连接；`mcp_list`/`mcp_call` 不再可见该 Server。 | `core/crates/qaqh-mcp` |
| 3 | `mcp_call_session_approval_scoped_to_server_not_exec` | 对 `mcp_call(server="docs", ...)` 授予 `Session` 级批准后，同 Server 下一次调用免批，但 `exec_command` 与 `mcp_call(server="ops", ...)` **仍触发审批**（旧实现错把 `allow_exec` 全开）。 | `core/crates/qaqh-engine` |
| 4 | `marketplace_accepts_claude_manifest_commands_hooks_and_toggle` | 读取 `.claude-plugin/marketplace.json`（含 `local`/`github` 样式测试仓），安装包含 `skills/` + `commands/*.md` + `.mcp.json` + `hooks/hooks.json` 的插件；关闭插件开关后 MCP Server 与 Hook 立即停用，重新打开恢复。 | `core/crates/qaqh-daemon` |
| 5 | `mcp_upsert_writes_secret_store_without_plaintext_in_config` | 通过 `McpRequest::UpsertServer` 提交带 `SecretPlaintext` 的 `env`/`headers`，校验明文进入 `SecretStore`、`config.toml` 仅存 `${secret:...}`、`ListStatus` 不回传明文。 | `core/crates/qaqh-daemon` |
| 6 | `stdio_probe_failure_surfaces_bounded_stderr_tail` | 启动报错退出并向 stderr 输出多于 8 KiB 的 mock stdio MCP，`ProbeServer` 失败返回不超过 4 KiB 的脱敏 `stderr` 尾部，且不发生无界内存增长。 | `core/crates/qaqh-mcp` |

---

## 3. 权威机器验收脚本（`E2-4` 与强模型 Reviewer 共用，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/home/qaqtam/项目/QAQHarness/core/target}"

# 1. 静态反腐与代码质量门禁（18 crate / 协议纯净 / 上帝文件零增 / ADR-0055）
bash scripts/hard-standard-static.sh --base main

# 2. 过期 mcp__ 提示词文档清零门禁
! rg -n 'mcp__<server>__<tool>|aggregate `mcp` tool' core/crates/qaqh-skills/

# 3. 核心零告警编译与精准套件（-j2 宿主机内存保护）
(cd core && RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins)
(cd core && cargo check --locked -j2 --workspace --all-targets)
(cd core && cargo test --locked -j2 -p qaqh-protocol -p qaqh-config -p qaqh-mcp -p qaqh-skills -p qaqh-tools -p qaqh-engine)
(cd core && cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1)

# 4. 前端能力闸、编译、交付语义单测与真实跨进程握手（HS-05）
bash scripts/hard-standard-gpui-bridge.sh
```

---

## 4. 越界停机条件

1. **`qaqh-protocol` 污染**：引入 `serde_json`、`skip_serializing_if`、`#[serde(alias)]` 或 `#[serde(flatten)]` → **立即停机返工**；
2. **上帝文件膨胀**：`pages.rs`、`settings_ui.rs`、`daemon.rs`、`service.rs`、`execution.rs`、`authorization.rs` 任一净行数增加，或 `bridge.rs > 650` 行 → **立即拆分子模块**；
3. **明文密钥泄密**：`UpsertServer` / `ImportExternal` / `Marketplace::Install` 将用户提供的敏感密钥以明文写进 `config.toml` 或协议回传 → **禁止合入**；
4. **越权代写外部宿主**：任何路径修改 `~/.codex/config.toml` 或 `~/.claude.json` → **立即停机**；
5. **跳过反证或跨仓门禁**：未实测 `scripts/hard-standard-gpui-bridge.sh` 或删改已有测试断言绕过失败 → **禁止签发 `27.0.0-alpha.2`**。

---

## 5. 实测结果（2026-12-06 · 工作树 `../QAQHarness-wt-27.0-alpha.3`）

### 5.1 六组反证逐条对位

| # | 用例名（真实） | 文件 | 结果 |
| :---: | :--- | :--- | :---: |
| 1 | `mcp_server_tools_allowlist_filters_list_and_blocks_call` | `core/crates/qaqh-mcp/tests/allowlist_and_enabled.rs` | ✅ |
| 2 | `disabled_mcp_server_rejected_and_shut_down_on_toggle` | 同上 | ✅ |
| 3 | `mcp_call_session_approval_is_scoped_to_one_server` | `core/crates/qaqh-engine/src/tool_job/mcp_approval_tests.rs` | ✅ |
| 4 | `marketplace_accepts_claude_manifest_and_toggles_plugin_atomically` | `core/crates/qaqharness-core/src/v3_bridge/marketplace/toggle_tests.rs` | ✅ |
| 5 | `mcp_upsert_writes_secret_store_without_plaintext_in_config` | `core/crates/qaqharness-core/src/v3_bridge/mcp/upsert_tests.rs` | ✅ |
| 6 | `stdio_probe_failure_surfaces_bounded_redacted_stderr_tail` | `core/crates/qaqh-mcp/tests/stderr_ring.rs` | ✅ |

### 5.2 命令与结果（本机实测）

```text
bash scripts/hard-standard-static.sh --base main      → HS-01 ALL GREEN (10/10)
cargo test -p qaqh-protocol                            → 44 lib + 6 mcp_contract 全绿
cargo test -p qaqh-config                              → 64 lib + 5 mcp_boundary 等全绿
cargo test -p qaqh-mcp                                 → 全绿（6 例 node 缺失环境性跳过）
cargo test -p qaqh-skills                              → 5 绿
cargo test -p qaqh-engine --lib mcp_approval           → 4 绿
cargo test -p qaqharness-core --lib toggle_tests upsert→ 2 + 3 绿
```

### 5.3 已知未跑 / 存量红灯

1. **`E2-3` 桌面端未动工**，故 `bash scripts/hard-standard-gpui-bridge.sh`（`HS-05`）**未跑**；本 Spec §3 第 4 步因此不构成本轮签发依据。
2. 存量红灯（与本轮改动面无交集，未修）：`qaqh-engine` 两例（`loop_runs_a_stop_turn_end_to_end_through_owner`、`execute_preserves_v2_failure_card_from_tool_execute`）；`qaqh-tools` 的 `resource_guard` 三例（`oom_score_adj` 宿主值、`systemd-run` 阻塞、并行不确定）。逐条说明见 PLAN §七。
3. `qaqh-mcp` 的 6 例真 stdio 夹具（`lifecycle` ×2 / `orphan_reap` ×3 / `secrets_env` ×1）在**无 `node`** 的宿主上显式打印 `[skip]` 并返回；这是环境门控，不是放宽断言——有 `node` 的机器上照常执行全部断言。
