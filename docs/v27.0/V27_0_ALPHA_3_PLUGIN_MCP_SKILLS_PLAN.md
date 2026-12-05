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

## 四、实施进度台账（按实回写）

| 切片 | 状态 | Core SHA | Desktop/Root SHA | 备注 |
| :--- | :---: | :---: | :---: | :--- |
| `E2-0` ADR-0062 + Config + Protocol v6 | ⬜ 待启动 | — | — | 冻结 `McpRequest` / `MarketplaceRequest` / `ConfigPatch.mcp` |
| `E2-1` 核心 MCP 修复 + 按服授权 + Skill 对齐 | ⬜ 待启动 | — | — | `tools` 白名单 + `stderr` 环形缓冲 + 权限拆分 |
| `E2-2` Claude/Codex 插件兼容 + V3 Bridge | ⬜ 待启动 | — | — | 双清单元 + `hooks/commands` 投影 + 原子启停 |
| `E2-3` 桌面端开关 + Plugins/MCP 工作台 | ⬜ 待启动 | — | — | `mcp_ui.rs` / `plugins_ui.rs` 独立子模块 |
| `E2-4` 红→绿反证 + `HS-01`/`HS-05` 封板 | ⬜ 待启动 | — | — | 签发 `27.0.0-alpha.2` |
