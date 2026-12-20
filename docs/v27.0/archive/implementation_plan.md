# Step 1 实施计划：通过 `qaqh-core` ACP Client 让 `qaqh-gpui` 原生承载 `agy acp`

## Goal Description

本计划落地**双向协作路线图的第一步（Step 1）**：让 QAQHarness 的原生 GPUI 桌面端（`qaqh-gpui`）能够直接创建、恢复、交互和审批由 `agy acp`（Antigravity ACP Server）驱动的会话。

核心设计原则（严格遵守 [AGENTS.md](file:///home/qaqtam/Projects/QAQHarness/AGENTS.md)）：
1. **RingingV3 单一前端协议（宪法第 5 条）**：`qaqh-gpui` 不直接拉起或解析 ACP，继续保持“只连 RingingV3 的薄投影”。ACP Client 落在 `qaqh-core/src/acp_client/`，通过现有的 `SessionOwner` 写入 SQLite 并广播 `SessionEvent`，GPUI 自动获得首屏快照、向上分页、断线追帧、流式卡片和权限审批卡。
2. **复用并激活既有 `MemberBackend` 契约**：不新开 crate（遵守 [hard-standard-static.sh](file:///home/qaqtam/Projects/QAQHarness/scripts/hard-standard-static.sh#L64-L69) `<= 18` crates 红线），不把 `agy` 伪装成假 Provider，也不引入任何 V2/JSON 兼容壳。
3. **为 Step 2/3 留出零返工接缝**：Step 1 打通单会话 `Acp` 后端后，Step 2（`TeammateView` + `TaskView` + `qaqh-gitx` worktree 异构阵列）与 Step 3（[local-work-mcp](file:///home/qaqtam/%E6%A1%8C%E9%9D%A2/local-work-mcp/README.md) `--stdio` 接 `V3Client` 反向给 AGY 当子代理）可直接复用同一条通道。

```mermaid
flowchart LR
    GPUI["qaqh-gpui (薄投影)"] <-->|"RingingV3 (Control + SessionEvents)"| Bridge["qaqh-core v3_bridge"]
    Bridge -->|"MemberBackend::NativeSession"| Engine["qaqh-engine SessionLoop"]
    Bridge -->|"MemberBackend::Acp (agent_id)"| AcpClient["qaqh-core acp_client"]
    Engine --> Owner["qaqh-session SessionOwner + SQLite"]
    AcpClient --> Owner
    AcpClient <-->|"stdio JSON-RPC (ACP v1)"| Agy["agy acp 子进程 (托管进程组)"]
```

---

## User Review Required

> [!WARNING]
> **协议与存储破坏性升级（无旧库迁移）**：
> - 修改 `qaqh-protocol` 后将同步递增 [protocol_rev.txt](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-protocol/protocol_rev.txt) 并重算 `PROTOCOL_FINGERPRINT`，`core/`、`desktop/`、`tui/`、`pets/` 四个 workspace 必须同步编译更新。
> - `qaqh-session` 的 [schema.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-session/src/db/schema.rs#L6-L8) 将从 `SCHEMA_VERSION = 23` 升至 `24`。按仓库现有纯血策略（无 `migrate-on-read`），本机既有的旧 `qaqh.db` 会在启动时触发 `UnsupportedSchema` 并需要清理或备份重建。

> [!IMPORTANT]
> **Step 1 工具边界决策**：
> - Step 1 将 `ClientCapabilities` 保持最小（先仅接 `session/request_permission` 权限审批，**暂不开启 `fs` / `terminal` 劫持**），让 `agy acp` 先用自己调优过的内置工具与账号配额跑通全链路。
> - 动态注入 `mcp_servers`（对接你的 HTTP `local-work-mcp`）以及可选的 `fs`/`terminal` 沙箱接管留到 Step 2/3 按需开启，避免在 Step 1 增加多余轮次或破坏性变更。

> [!NOTE]
> **宿主机资源护栏（宪法第 14 条）**：
> - 当前宿主机为 ~7.7 GiB RAM（可用 ~4.1 GiB，Swap 已使用 ~2.3 GiB）。所有检查与测试严格使用 `justfile` 既有 `-j2` 并发上限与精准 `-p` 单包验证，不在本机反复跑全量 `--release`。

---

## Proposed Changes

### 0. 架构决策记录（ADR）

#### [NEW] [0069-acp-client-and-member-backend.md](file:///home/qaqtam/Projects/QAQHarness/docs/adr/0069-acp-client-and-member-backend.md)
- 记录核心决策：**ACP Client 驻留 `qaqh-core` 并复用 `SessionOwner` 投影至 RingingV3**；明确记录被否决方案（1. 在 `qaqh-gpui` 直连 ACP 导致双协议分裂；2. 将 `agy` 伪装为 `ProvidersDocument` 模型）。

---

### 1. 强类型协议层（`core/crates/qaqh-protocol`）

> 铁律检查：全 crate 禁止依赖 `serde_json`，禁止使用 `#[serde(skip_serializing_if)]` / `#[serde(alias)]`。

#### [MODIFY] [team.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-protocol/src/team.rs)
- 扩展 `MemberBackend`（由 `Copy` 调整为 `Clone`，全仓已核实无 `Copy` 依赖）：
  ```rust
  #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(rename_all = "snake_case")]
  pub enum MemberBackend {
      /// 本守护进程内的原生 `SessionLoop` 会话。
      #[default]
      NativeSession,
      /// 由 `qaqh-core` ACP Client 托管的外部 ACP Agent（如 `agy`）。
      Acp {
          /// ACP Agent 配置标识（如 `"agy"`）。
          agent_id: String,
      },
  }
  ```

#### [MODIFY] [session.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-protocol/src/session.rs)
- `SessionRequest::Create` 增加 `backend: Option<MemberBackend>`（`None` 等价 `NativeSession`）。
- `SessionSummary` 增加 `pub backend: MemberBackend`。

#### [MODIFY] [config.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-protocol/src/config.rs)
- 新增强类型视图 `AcpAgentView { pub id: String, pub display_name: String, pub available: bool }`。
- `ConfigRequest` 新增 `ListAcpAgents`；`ConfigResponse` 新增 `AcpAgents(Vec<AcpAgentView>)`。

#### [MODIFY] [protocol_rev.txt](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-protocol/protocol_rev.txt) & [tests.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-protocol/src/tests.rs)
- 递增 `protocol_rev.txt` 整数修订号；补齐 `MemberBackend::Acp`、`SessionRequest::Create`、`SessionSummary` 与 `ConfigRequest::ListAcpAgents` 的 `postcard` 往返单测。

---

### 2. 会话持久化层（`core/crates/qaqh-session`）

#### [MODIFY] [schema.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-session/src/db/schema.rs)
- `SCHEMA_VERSION` 与 `MIN_SUPPORTED_SCHEMA` 同步升至 `24`。
- `sessions` 表新增强类型列：
  - `backend_kind TEXT NOT NULL DEFAULT 'native'`（`'native' | 'acp'`）
  - `acp_agent_id TEXT`（如 `'agy'`）
  - `acp_session_id TEXT`（外部 ACP `session/new` 返回的权威 `sessionId`）

#### [MODIFY] [sessions.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-session/src/db/sessions.rs) & [meta.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-session/src/meta.rs)
- `NewSession` / `SessionRow` / `SessionMeta` 读写上述三列，并提供 `set_acp_session_id(conn, session_id, acp_session_id)` 原子绑定函数，供首次 `session/new` 落盘与重启 `session/load` 恢复。

---

### 3. 核心后端与 ACP Client（`core/crates/qaqh-core` & `core/crates/qaqh-engine`）

> `agent-client-protocol = "=5.2.0"` 已在 `qaqh-core` 的 `desktop` feature 下启用，无需修改 `qaqh-engine` 依赖树。

#### [NEW] `core/crates/qaqh-core/src/acp_client/`（独立子模块，严格拆分职责）
- `mod.rs`：`AcpClientManager`（挂载在 `RealBackend` 上），负责：
  - **后端注册与探测**：内置 `"agy"` 预设（探测 `$PATH` 下的 `agy`，启动参数 `["acp"]`；预留读取配置扩展自定义 ACP 命令的入口）。
  - **进程托管**：按 `agent_id` 懒启动并复用 ACP Client 连接，绑定进程组销毁（复用 `qaqh-core` 停机清理链路，在 `server::run()` 退出前显式关闭所有 ACP 子进程，杜绝孤儿进程）。
  - **会话映射与懒恢复**：维护内存活跃会话状态；首次发消息按需调 `session/new { cwd }` 并落盘 `acp_session_id`；daemon 重启后收到首条指令时自动调 `session/load(acp_session_id)` 接回上下文。
- `bridge.rs`：**ACP ↔ `SessionOwner` 翻译器**：
  - `send_prompt`：在 `SessionOwner` 开启 Turn（`start_turn`）并落盘用户 `BlockView` → 发 ACP `PromptRequest` → 处理 `PromptResponse` 终态并调 `finish_turn`。
  - `cancel_turn`：发 ACP `CancelNotification`（`session/cancel`）。
  - `SessionNotification` 消费：
    - `AgentMessageChunk` / `AgentThoughtChunk` → 按当前块切换/追加到 `owner.message_delta(...)` 并在块结束或 Turn 结束时 `append_block` 落盘；
    - `ToolCall` / `ToolCallUpdate` → 映射为 `owner.declare_tool_call` / `lifecycle().started` / `lifecycle().finished`（`ToolCallView` 与 `ToolArtifact` 保持结构化摘要）；
    - `Plan` / 其他非终态提示 → 转化为可读正文或忽略未知扩展通知（不吞主流程错误，断流即按失败结算 Turn）。
- `permission.rs`：**权限双向桥**：
  - 收到 ACP `RequestPermissionRequest` → 构造 `InteractionView`（含选项映射：`allow_once` / `allow_always` / `reject_once`）调 `owner.interaction_requested(...)` + `owner.tool_awaiting_interaction(...)`，挂起等待 `oneshot` 回执；
  - 收到 GPUI 发来的 `CommandRequest::RespondInteraction` → `v3_bridge` 转交 `AcpClientManager::resolve_interaction` → 触发 `owner.interaction_resolved(...)` 并回传 `RequestPermissionResponse` 给 `agy acp`；
  - 若 Turn 被取消，自动以 `Cancelled` 释放挂起的权限请求防止死锁。
- `tests.rs`：基于 `tokio::io::duplex`（或内存假 ACP stdio worker）的红→绿集成测试，覆盖握手、流式文本与 ToolCall 卡片投影、权限批准/拒绝、`session/load` 重建恢复与断联失败结算。

#### [MODIFY] [session.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-core/src/v3_bridge/session.rs), [commands.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-core/src/v3_bridge/session/commands.rs), [mappings.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-core/src/v3_bridge/session/mappings.rs), [config_account.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-core/src/v3_bridge/config_account.rs)
- `create`：支持传入 `backend: Option<MemberBackend>`；当 `backend == MemberBackend::Acp { .. }` 时，允许 `model_selection` 为 `None`（不强制要求先配置内置 LLM Provider）。
- `handle_command`（`SendPrompt` / `CancelTurn` / `RespondInteraction`）：查询会话 `backend`，若为 `Acp` 则薄路由至 `backend.acp_clients`；`NativeSession` 原路径不变。
- `config_account.rs`：接入 `ConfigRequest::ListAcpAgents` → 返回探测结果。
- `qaqh-engine/src/service/session_ops.rs`：在 `create_session_command` / `create_session_row` 传入并落盘 `backend`（`Acp` 会话跳过本地 `default_model_selection` 必填检查）。
- 同步补齐 [acp/agent.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-core/src/acp/agent.rs)、[cli/oneshot.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-core/src/cli/oneshot.rs)、[sdk/mod.rs](file:///home/qaqtam/Projects/QAQHarness/core/crates/qaqh-core/src/sdk/mod.rs) 及测试里的 `SessionRequest::Create` 字段（默认 `backend: None`）。

---

### 4. GPUI 桌面端（`desktop/crates/`，严守上帝文件净行数管制）

> `daemon.rs`（1,804 行）与 `pages.rs`（2,298 行）均超过 1,000 行阈值，新增代码全部抽入独立小模块，两文件内仅允许 `<= 10` 行薄接线。

#### [NEW] `desktop/crates/qaqh-gpui-shell/src/backend_picker.rs`
- 独立渲染启动栏的**执行引擎切换器**（`Native` / `AGY (ACP)`）及状态徽章（未检测到 `agy` 或未登录时给出明确禁用态/提示，不做假回退）。
- 维护会话列表中 `Acp` 会话的简短标签显示。

#### [MODIFY] [daemon.rs](file:///home/qaqtam/Projects/QAQHarness/desktop/crates/qaqh-gpui-shell/src/daemon.rs) & [pages.rs](file:///home/qaqtam/Projects/QAQHarness/desktop/crates/qaqh-gpui-shell/src/pages.rs)
- `daemon.rs`：启动时请求 `ConfigRequest::ListAcpAgents`；`SessionRequest::Create` 携带用户选择的 `backend`；为 `Acp` 会话免除“必须先选默认模型”的前端拦截。
- `pages.rs`：启动栏调用 `backend_picker::render(...)`（选中 `AGY (ACP)` 时隐藏或弱化本地模型选择框）。

---

### 5. 兄弟 Workspace 字段同步（`tui/` & `pets/`）

#### [MODIFY] `tui/` & `pets/` 相关文件
- 更新 [tui/src/app/session_ops.rs](file:///home/qaqtam/Projects/QAQHarness/tui/src/app/session_ops.rs)、[tui/src/ui/v2/sidebar.rs](file:///home/qaqtam/Projects/QAQHarness/tui/src/ui/v2/sidebar.rs)、[tui/src/ui/v2/workspace.rs](file:///home/qaqtam/Projects/QAQHarness/tui/src/ui/v2/workspace.rs)、[tui/src/app/overlay_ops.rs](file:///home/qaqtam/Projects/QAQHarness/tui/src/app/overlay_ops.rs) 与 [pets/src/ringing/tests.rs](file:///home/qaqtam/Projects/QAQHarness/pets/src/ringing/tests.rs) 中 `SessionRequest::Create` / `SessionSummary` 的字段补齐（默认 `MemberBackend::NativeSession` / `backend: None`）。

---

## Verification Plan

### Automated Tests
1. **静态铁闸（HS-01）**：
   ```bash
   just hs01
   ```
   确认 `core/` 活跃 crate `<= 18`、`qaqh-protocol` 零 `serde_json`、零 V2 字面量回流。
2. **协议与会话存储精准单测**：
   ```bash
   cargo test --manifest-path core/Cargo.toml --locked -j2 -p qaqh-protocol -p qaqh-session
   ```
3. **ACP Client 红→绿集成测试（无外部账号依赖的 mock stdio）**：
   ```bash
   cargo test --manifest-path core/Cargo.toml --locked -j2 -p qaqh-core acp_client
   ```
4. **四端全量零告警检查与双端联动门禁（HS-05）**：
   ```bash
   just check
   just test-desktop
   just hs05
   ```

### Manual Verification
1. 备份或清理旧 `qaqh.db`（因 `SCHEMA_VERSION` 升至 24），通过 `just install-local` 或本地 debug 运行 `qaqh --desktop`。
2. 在启动栏将引擎切换为 `AGY (ACP)`（确认未配置本地 API Key 也可直接建会话），发送一条需要调用工具的指令（如读取仓库某文件并执行检查命令）。
3. 验证 GPUI 实时流式渲染输出、ToolCall 卡片状态流转、以及权限审批卡（点 `AllowOnce` 与 `RejectOnce` 均符合预期）。
4. 关闭并重启 `qaqh`，重新打开刚才的 AGY 会话继续追问，验证能通过 `session/load` 无缝续接历史上下文，且退出时无残留 `agy acp` 孤儿进程。
