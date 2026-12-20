# QAQHarness 27.0.0 最终计划：多 Agent（ACP）接入与 RingingV3 标签吸收 ACP

> **归档冻结说明（2026-12-20）**：所有者已拍板**冻结现有 `agy` 复用路线**，取消 `beta.4` / `beta.5` 提前改名计划（未来如有需要再独立重写），整体切换至 **[`../V27_0_RC_PLAN.md`](../V27_0_RC_PLAN.md)**（`rc.1 → rc.5 → 27.0.0`）。本草案仅作历史备查。

- **状态**: 已冻结归档（原草案未立 ADR-0073）
- **日期**: 2026-12-18
- **基线**: `27.0.0-beta.2`（`81364324`；ADR-0072 控制面多路复用已落码未升版，`protocol_rev = 11`，`SCHEMA_VERSION = 25`；ADR-0069 多 ACP Agent 配置/探测/会话选项已落地）
- **终局版本**: `27.0.0` 正式版
- **关联 ADR**: 待立 ADR-0073（本计划架构决策）；沿用 ADR-0069（ACP Client / `MemberBackend`）、ADR-0072（控制面全双工）
- **一句话目标**: `27.0.0` GA 时，桌面端能像原生会话一样承载多家 ACP Agent 会话；RingingV3 的强类型“前端标签”完成对 ACP `SessionUpdate` / 会话生命周期语义的逐步吸收，使新 Agent 与新 ACP 前端的接入都退化为**一次映射**而非一次前端改造。

---

## 一、完成定义（DoD）

1. **多 Agent 可插拔**：除内置 `agy` 预设外，任意 ACP 兼容 Agent 只需在 `config.toml [acp]` 登记（或经桌面/CLI）即可被探测、启停、编辑、删除并用于新建/恢复会话；不出现针对单一 Agent 硬编码的 UI 分支（除显示名/图标）。
2. **agy 基础体验达标**：思考链、正文消息、工具卡片、权限审批、模型/思考深度/模式选择、中断、恢复、标题、用量、计划、斜杠命令在桌面端真实可见且可操作；无孤儿进程、无丢错吞错。
3. **RingingV3 标签吸收 ACP**：ACP `SessionUpdate` 的每一种语义在 `qaqh-protocol` 中都有等价（或更一般）的强类型标签；`qaqh-gpui` 只消费这些统一标签；反向 `qaqh acp` 适配器与它们 1:1 映射，ACP 前端接入只走标准词汇。
4. **零兼容层**：不引入 `serde_json` 进 `qaqh-protocol`、不保留 `Acp*` 旧名别名、不做 V2/V3 转换壳；破坏性改名在同提交物理删除旧标签并递增 `protocol_rev`。
5. **诚实封板**：全部自动化门禁绿 + 每家 Agent 真机手工验收记录入 ADR；未验项逐条登记。

**非目标**：
- 不在 GPUI/桌面前端直连 ACP（宪法第 5 条）。
- 不把 `agent-client-protocol` 类型或 JSON 逃逸口引入 `qaqh-protocol`。
- 不让 ACP 取代 `NativeSession`；原生会话仍是默认一等公民。
- 不在 27.0.0 内实现 ACP 前端（Zed 等）的完整替代品。

---

## 二、术语：什么叫“RingingV3 标签吸收 ACP 标签”

**RingingV3 协议标签** = `qaqh-protocol` 中外前端消费的强类型判别标签：
- `SessionEvent` 各变体（`AnswerDelta`/`ReasoningDelta`/`BlockFinal`/`ToolCallUpdated`/`ToolOutputDelta`/`InteractionRequested`/`InteractionResolved`/`AcpOptionsUpdated`/`ContextUsageObserved`/`SessionMetaChanged`/`TodosUpdated`/`PinnedCompactionChanged`/`SubagentUpdated`/`Resumable…` 等）；
- `BlockKind` / `AssistantBlockKind` / `ToolCallView` / `InteractionView` / `PermissionRequestView` / `ContentRef`；
- `SessionSnapshot` / `SessionSummary` / `AcpSessionOptionsView`（将至泛化）等快照视图字段；
- `CommandRequest` / `CommandResponse` 的命名与载荷。

**ACP 标签** = ACP v1 的会话语义标签：
- `SessionUpdate` 全量变体：`user_message_chunk`、`agent_message_chunk`、`agent_thought_chunk`、`tool_call`、`tool_call_update`、`plan`、`plan_update`、`plan_removed`、`available_commands_update`、`current_mode_update`、`config_option_update`、`session_info_update`、`usage_update`、`notice`、`compaction_update`、`compaction_summary_chunk`、`subagent_update`、`session_message`、`session_message_chunk`；
- 会话生命周期/选项：`modes`、`config_options`、`models`、`agent_capabilities`、`auth_methods`、`promptCapabilities`、`sessionCapabilities`、`mcpCapabilities`；
- 工具/权限/输入：`ToolKind`、`ToolCallStatus`、`ToolCallContent`（`content`/`diff`/`terminal`/`session`）、`locations`、`rawInput`/`rawOutput`、`PermissionOption` 的 `optionId/name/kind`、`ContentBlock`（text/image/audio/resource_link/resource）。

**吸收** = 每引入一类 ACP 语义，就在 RingingV3 中补齐对应的强类型标签（可命名更一般，如 `SessionOptionsView` 而非 `AcpSessionOptionsView`），由投影层填充、前端统一渲染；反向 `qaqh acp` 用它生成标准 ACP `SessionUpdate`。**不是**把 ACP JSON 塞进协议，**不是**保留旧名做别名。

---

## 三、终局路线与版本位（单版本单主轴）

| 版本位 | 主轴 | 状态 | 范围 |
| --- | --- | --- | --- |
| `27.0.0-beta.2` | 已发布（A2UI / 控制面） | ✅ 已完成 | 基线 |
| `27.0.0-beta.3` | 控制面多路复用与 HTTP 包袱清剿（ADR-0072，`protocol_rev 11`） | ✅ 已落码待封板 | 不叠加本计划范围 |
| **`27.0.0-beta.4`（本计划 Phase A）** | **agy 基础适配 + ACP 专属页面** | ⬜ 下一步 | 见第五章 |
| **`27.0.0-beta.5`（Phase B）** | **多 Agent 通用化 + RingingV3 标签吸收 ACP + ACP 前端通道验证** | ⬜ 规划 | 见第六章 |
| **`27.0.0-rc.1`（Phase C）** | 协议/存储冻结、多 Agent 真机矩阵、文档与 ADR 封板 | ⬜ 规划 | 见第七章 |
| `27.0.0` | 正式版 GA（含既有移动端/TUI/桌面回归） | ⬜ 规划 | 见第七章 |

**为什么先做 beta.4（agy 基础 + ACP 专属页）**：当前 ACP 仅达“能跑通”里程碑（会话创建/选项/权限原型 + 设置页表单）；实测暴露的丢弃项（见 §4）恰好是“思考链/消息/模型选择”体验的核心。先把 agy 这条线做扎实并获得独立管理界面，beta.5 的“吸收 ACP 标签”才有真实消费方与验收样本。

---

## 四、现状基线与实测缺口（2026-12-18，agy 1.6.0）

**已有（ADR-0069 / 阶段 1）**
- `qaqh-core/src/acp_client/`：`agy` 预设，多 Agent 注册表（路径探测 `$PATH` + 常见目录）、8s 初始化探测、按 `agent_id` 懒连接与死连接摘除、权限双向桥、`SessionOwner` 落库与 V3 事件投影；
- 协议：`AcpAgentView` / `AcpProbeResultView` / `AcpSessionOptionsView`（`modes` + `config_options`，类别 Mode/Model/ThoughtLevel/Other，Select/Boolean）、`AcpOptionsUpdated` 事件、`SetAcpMode`/`SetAcpConfigOption` 命令（`protocol_rev = 10` 时并入，现 rev 11）；
- 桌面：`backend_picker.rs`、`acp_state.rs`、`acp_settings_ui.rs`（`SettingsEditor::Acp`）、`qaqh-gpui-session/src/acp_controls.rs`（按类别渲染模型/模式/思考深度下拉 + 布尔开关）。

**实测 agy `acp` 可传输、当前被丢弃或写死的项**
| agy 数据 | 现状 | 影响 |
| --- | --- | --- |
| `agentCapabilities.promptCapabilities`（image/audio/embeddedContext）、`sessionCapabilities`（list/resume/fork/close/additionalDirectories）、`mcpCapabilities`、`_meta.antigravity` | 只读 `loadSession` | 能力不可见、选项/会话操作无法按能力显隐 |
| `session/new` 扩展 `models`（19 变体 + `currentModelId`）、`_meta.antigravity.tier` | SDK v1 无字段，丢弃 | 无法展示完整模型/档位 |
| `session_info_update.title` | 忽略 | 会话标题不更新 |
| `usage_update` + `_meta.turnUsage`、`PromptResponse.usage` | 忽略/丢弃 | 无上下文用量、回合无 usage |
| `available_commands_update`（14 命令） | 忽略 | 无斜杠命令 |
| `plan` / `plan_update` / `plan_removed` | `plan` 仅转成 “ACP 计划（N 项）” 文本 | 无结构化计划/待办 |
| `tool_call` 的 `name`、`args`/`rawInput`、`locations`、`rawOutput`、`content`（text/diff/terminal/session） | 仅 kind 当工具名、text+diff 拼输出 | 工具卡片丢参数/路径/真名/diff/终端内容 |
| `session/request_permission` 的 `toolCall` 明细与 `option.name/optionId` | 取 `title` 当工具名、写死 exec/medium、中文写死选项 | 审批卡信息失真 |
| `stopReason`（max_tokens/refusal/cancelled…） | 恒报 Completed | 终态失真 |
| `messageId`（step-1…） | 忽略 | 整回合单块，无 step 分段 |
| `session/load` 回放 | 每次 `SendPrompt` 都重发 `session/load`；agy 回放完整历史 | 线性开销与潜在串流 |
| `models` 之外的未知 `SessionConfigKind` | 伪造成 `Boolean{false}` | 违反 Fail-Closed |

---

## 五、Phase A（`27.0.0-beta.4`）：agy 基础适配 + ACP 专属页面

> 目标：**把 agy 的思考链、正文消息、工具轨迹、权限审批、模型/思考深度/模式选择做到真实可用**，并上线独立的 ACP 管理页面。`protocol_rev 11 → 12`（协议视图扩展，破坏性允许，无别名）。

### A0. 架构留痕（前置）
- 立 **ADR-0073**（草案 → 实现后改“已实施”）：记录 §2 的标签吸收定义、`beta.4/5/rc` 版本位、ACP 专属页面定位、被否决方案（GPUI 直连 ACP；把 ACP JSON/schema 引入 `qaqh-protocol`；旧标签兼容壳；把 ACP 页面做成第二套前端协议）。
- 红线自检：不新增 crate（维持 ≤ 18）、`qaqh-protocol` 零 `serde_json`、零 `#[serde(alias)]`、零 V2 字面量。

### A1. ACP Client 投影补齐（`qaqh-core/src/acp_client/*`，独立文件/受控增长）
1. **消息与思考链**
   - 按 `messageId` 边界切分 `AgentMessageChunk`/`AgentThoughtChunk` 为独立块（同 messageId 连续合并，跨 step 断开）；保持 `turn::flush_segments` 在块切换与回合结束时落库。
   - 非文本 `ContentBlock`（image/audio/resource_link/resource）先**显式忽略并计数**（不吞错）；图片/附件在 `beta.4` 可仅保留占位文案，正文处理在 Phase B 统一接入（避免半吊子）。
   - `UserMessageChunk` 明确忽略（桌面已落用户块，避免回显重复）。
2. **模型 / 思考深度 / 模式选择**
   - 以 ACP `configOptions`（`model`/`thought_level`/`mode`）为权威可写控件（现有 `SetAcpConfigOption` / `SetAcpMode` 已走通命令）；用**真实 agy** 验证写入后 `ConfigOptionUpdate` / `CurrentModeUpdate` 回推并刷新桌面底栏。
   - 解析并投影 agy 扩展 `models.availableModels` + `currentModelId`、`_meta.antigravity.tier` 为**只读**新视图（Phase B 再决定是否做成统一模型选择器）；扩展解析失败不影响 configOptions。
   - 未知 `SessionConfigKind` 改为显式错误或保留枚举扩展，删除“伪 Boolean”分支（Fail-Closed）。
   - `AcpSessionOptionsView` 保持结构，新增 `models`/`tier` 字段（Phase B 再泛化改名）。
3. **工具与权限**
   - `ToolCall`/`ToolCallUpdate` 投影进现有 `ToolCallView`：`tool_name = name`（缺失再退 `kind`）、`args_json = args/rawInput`、`brief = title`、`locations`、`output_text = rawOutput/content text`、`diff_text = content diff.newText`、`metrics` 从 `rawOutput.exit_code` 起、状态映射（`pending→Pending`、`in_progress→Running`、`completed→Succeeded`、`failed→Failed`；未知状态显式失败而非误判完成）；start/settle 使用同一工具名；`cancelled` 不留在运行中。
   - `session/request_permission`：从 `toolCall.name/kind/args/rawInput/locations/title` 填 `PermissionRequestView.action_summary/paths/category/level/risk`；选项 label 用 agent 的 `name` 并保留 `optionId` 映射；`allow_always/reject_always` 仅在 agent 真提供时出现，否则不展示“始终允许”假语义；同一会话并发权限请求不可相互覆盖（`pending_permissions` 由单槽改为按 `tool_call_id/interaction` 键控）。
4. **回合闭环与状态**
   - `send_prompt` 解析 `PromptResponse.stopReason` → `TurnTerminal`（`end_turn→Completed`、`cancelled→Cancelled`、`max_tokens/refusal/max_turn_requests→Failed` 带 code）；`usage` → `UsageInfo`；未知 stopReason 显式失败（Fail-Closed）。
   - `usage_update`（`used/size` + `_meta.turnUsage`）→ 已有 `SessionEvent::ContextUsageObserved`（带 `size` 作为上下文窗口来源，桌面 `telemetry` 能算百分比）；`PromptResponse.usage` 进 `finish_turn`。
   - `session_info_update.title` → 落库重命名 + `SessionMetaChanged`（桌面标题/会话列表刷新）。
   - `available_commands_update` → 新强类型视图（见 Phase B 标签，beta.4 先随快照下发最小 `Vec<AcpCommandView>`）。
   - `plan`/`plan_update`/`plan_removed` → 结构化计划视图（beta.4 走 `PlanView`，桌面按 todo 卡片样式渲染；映射规则见 Phase B）。
   - `session/load`：仅在**连接重建/首次绑定**时调用；同一连接已绑定会话不再每轮重发。
5. **存储**：优先不升 `SCHEMA_VERSION`（新视图多由事件/内存投影派生；标题复用既有 `rename_session`）；若确需落盘（如命令/计划），按破坏性升级（25→26）并同步 `schema.rs` 与兼容门槛，严禁非必要落盘。

### A2. ACP 专属页面（首次把 ACP 从设置页提升为一级管理面）
- **导航**：桌面新增一级入口 **Agents**（ACP），与原生会话区分；原设置页 `SettingsEditor::Acp` 保留跳转/兼容入口但不放主入口（导航项由 `daemon` 页签列表增加；`pages.rs`/`daemon.rs` 各 ≤10 行薄接线）。
- **新独立模块**（遵守上帝文件规则）：
  - `desktop/crates/qaqh-gpui-shell/src/acp_workbench.rs`：页面骨架、导航状态、事件动作；
  - `desktop/crates/qaqh-gpui-session/src/acp_workbench_state.rs`：agent 卡片视图模型、会话入口状态、探测/表单状态复用 `acp_state`；
  - 复用 `acp_settings_ui.rs` 的卡片/表单控件（抽出共享子模块，二者都不再增长为巨文件）。
- **功能**：
  1. Agent 列表卡片：名称/ID、命令与参数、启用、探测状态（协议版本、agentInfo、loadSession、authMethods、能力摘要：prompt/session/mcp 能力、模型数/档位）；操作：测试握手、启用/停用、编辑、删除（`agy` 预设不可删）、重新扫描、添加自定义 Agent；
  2. 会话入口：选择 Agent + 工作区目录创建 ACP 会话；展示该 Agent 的会话列表（先本地会话库过滤；`session/list` 接入放 Phase B）；
  3. 错误显式化：未探测到二进制/握手失败/已停用等禁用态与原因（不静默回退 Native）；
  4. 会话内底栏仍由 `acp_controls.rs` 渲染模型/思考深度/模式；`Agents` 页只做管理。
- **原生会话零影响**：`MemberBackend::NativeSession` 行为不变；ACP 页面全部逻辑不得污染原生会话路径。

### A3. 验收（beta.4 封板）
- **自动化（红→绿，mock stdio ACP fixture）**：
  - 流式 Thinking/Message 按 `messageId` 分块与回退；
  - model/thought_level/mode 设置 → 事件刷新；未知 config kind Fail-Closed；
  - ToolCall 字段投影（name/args/locations/output/diff）与四种状态；
  - Permission 请求字段/选项映射/并发不覆盖；
  - `stopReason`/`usage` → 回合终态与 usage；`usage_update` → ContextUsageObserved；`session_info_update` → SessionMetaChanged；
  - `session/load` 不在同连接重复触发；
  - ACP 页面状态单测（agent 列表/禁用态/表单）。
- **命令**：`just hs01`、`just check`、`cargo test -p qaqh-protocol`、`cargo test -p qaqh-core --lib acp_client`、`just test-desktop`、`cargo test -p qaqh-gpui-shell --lib acp_workbench`。
- **真机手工清单（agy 1.6.0）**：新建 ACP 会话 → 提问 → 思考链/正文流式 → 工具调用卡（含参数/输出）→ 权限卡（allow/deny）→ 中断 → 模型切换 → 思考深度切换 → 模式切换 → 标题更新 → 用量更新 → 重启恢复（`session/load`）→ 关闭后零 `agy` 孤儿进程。
- **未验项如实登记**：其他平台/其他 Agent；`set_model` 等扩展。

---

## 六、Phase B（`27.0.0-beta.5`）：多 Agent 通用化与 RingingV3 标签吸收 ACP

### B1. 多 Agent 通用化
- **能力驱动 UI**：`AcpProbeResultView`/`AcpAgentView` 扩展为 `AgentCapabilitiesView`（prompt/session/mcp/auth/模型/协议版本），桌面按能力显示/禁用控件；未支持的能力明确置灰或隐藏并说明原因。
- **认证流**：`authMethods` → `authenticate`（及 `logout`，若声明）；未认证时创建会话失败要给出可操作提示；桌面 `Agents` 页提供“登录/授权”入口。
- **会话生命周期**：按能力接入 `session/list`（列出 agent 侧既有会话并可导入）、`session/resume`、`session/fork`、`session/close`、`additionalDirectories`；接入前每个方法必须先由 mock + 某家真实 agent 双绿。
- **模型选择统一**：以 `configOptions` 为主；对只提供 `models`/`set_model` 的 Agent，映射到同一 `SessionModelView`；不支持的字段留 `None`，不伪造。
- **各家 Agent 接入流程（每家具名验收，不预设已支持）**：
  1. 登记预设/自定义配置 → 2. `probe_agent` 握手并记录能力 JSON → 3. 跑统一会话/审批/取消/恢复 checklist → 4. 差异写入 ADR-0073 兼容矩阵（能力支持表）→ 5. 才在文档宣称“支持”。
  - 已知可作首批样本：`agy acp`（已实测）；其余 ACP 兼容 CLI 由所有者定优先级后逐个登记（**未实测者不得写入支持列表**）。
- **工具面接管（可选，需所有者确认是否进 beta.5）**：
  - `local-work-mcp` 新增 `--stdio` 模式（复用现有 MCP 分发 + `QaqhBridge`，不打 banner、不读写 `.mcp-config.json`、stdin EOF 清理 `exec_command` 子进程）；
  - `qaqh-core` 在 `session/new.mcpServers` 注入 stdio 条目指向 `local-work`（`--workspace <session.cwd>`）；
  - agy 工作区 `.agents/hooks.json` `PreToolUse` 白名单策略：只放行 `call_mcp_tool` 且 `ServerName == "qaqh"`（可选放行 agy 内部 MCP 缓存只读），其余 `deny`；钩子二进制随 QAQH 发布、失败即暴露不静默。
  - 该能力默认关闭（显式设置开启），不影响原生会话与未开启用户。

### B2. RingingV3 标签吸收 ACP（破坏性，`protocol_rev 12 → 13`，同提交删旧名）
**命名原则**：会话语义标签不再带 `Acp` 前缀（ACP 是接入协议，不是前端协议字段）；仅 Agent 注册表配置保留 `AcpAgent*`。

**改名（无别名，直接替换）**：
- `AcpSessionOptionsView` → `SessionOptionsView`；
- `SessionEvent::AcpOptionsUpdated` → `SessionOptionsUpdated`；
- `CommandRequest::SetAcpMode/SetAcpConfigOption` → `SetSessionMode/SetSessionConfigOption`；
- `SessionSnapshot.acp_options` → `options`（或 `session_options`）；
- 类别/形态枚举泛化：`AcpOptionCategory`→`SessionOptionCategory`、`AcpOptionKindView`→`SessionOptionKindView`、`AcpConfigValue`→`SessionConfigValue`、`AcpConfigOptionView`→`SessionConfigOptionView`、`AcpSelectChoiceView`→`SessionSelectChoiceView`（`AcpMode*View` → `SessionMode*View`）。

**新增/补齐的强类型标签（对应 ACP 语义，全部 `postcard`，零 `serde_json`）**：

| ACP 标签 | RingingV3 标签（落点） |
| --- | --- |
| `agent_message_chunk` | 既有 `SessionEvent::AnswerDelta` + `BlockKind::Answer`（按 `messageId` 分块） |
| `agent_thought_chunk` | 既有 `ReasoningDelta` + `BlockKind::Reasoning` |
| `user_message_chunk` | 既有用户块（不回显） |
| `tool_call` / `tool_call_update` | 扩展既有 `ToolCallView`：`kind: ToolKindView`、`locations: Vec<ToolLocationView>`、`content: Vec<ToolContentView>`（Text/Diff/Terminal/Session）、`raw_output`/`raw_input: ContentRef`、`status` 增补 `Cancelled`（若 agent 提供） |
| `plan` / `plan_update` / `plan_removed` | 新 `SessionEvent::PlanUpdated { plan: Option<PlanView> }` + `PlanView { entries: Vec<PlanEntryView { content, priority, status }> }`（桌面复用 todo 卡样式；不与原生 `TodosUpdated` 混库） |
| `available_commands_update` | 新 `SessionEvent::CommandsUpdated { commands: Vec<SessionCommandView { name, description, input }> }` + 快照 `SessionSnapshot.available_commands` |
| `current_mode_update` | 既有 `SessionOptionsUpdated`（`modes.current_mode_id`） |
| `config_option_update` | 既有 `SessionOptionsUpdated`（`config_options`） |
| `session_info_update` | 既有 `SessionMetaChanged`（标题/更新时间） |
| `usage_update` | 既有 `ContextUsageObserved` 扩展 `context_window` + 新 `TurnUsageView`（`SessionEvent::UsageUpdated`）以承载 `_meta.turnUsage` |
| `notice` | 新 `SessionEvent::Notice { level, title, body }`（或复用 `BlockKind::System` 块，ADR-0073 定稿二选一） |
| `compaction_update` / `compaction_summary_chunk` | 既有 `PinnedCompactionChanged` + 新压缩状态视图（若需进度） |
| `subagent_update` | 既有 `SubagentUpdated` / team 视图（字段对齐） |
| `session_message` / `session_message_chunk` | 既有 `InterAgentView` 块（不足则新增 `SessionMessageView`） |
| `prompt` 的 `ContentBlock`（image/audio/resource_link/resource） | 扩展 `SessionRequest::SendPrompt` 载荷与 `BlockView.images/attachments`（blob 引用；不再只发文本） |
| `models` + `currentModelId` + tier `_meta` | 新 `SessionModelsView`（`available` + `current`）与 `AgentTierView` |
| `agentCapabilities` / `authMethods` | `AgentCapabilitiesView`（`AcpProbeResultView` 内）与 `AcpAgentView.capabilities` |
| `PermissionOption{option_id,name,kind}` | 既有 `InteractionView` 保留 `option_id`/`name`/`kind` 与 `PermissionRequestView` 工具明细 |

**同步改造**：
- `qaqh-core/src/acp_client/`：新增投影分支（替换当前 `Ignore`），补齐单测；
- `qaqh-core/src/acp/`（反向适配，QAQH 作为 ACP Agent）：把上述新标签反向映射为 ACP `SessionUpdate` 与 `session/new` 响应（`models` 等），使 ACP 前端接入拿到标准全量更新；
- 前端：`qaqh-gpui-session`（`reducer.rs`/`store.rs`/`timeline.rs`/新 `plan`/`commands`/`notice` 渲染子模块）与 `qaqh-gpui-shell` 消费新标签；`acp_controls.rs` 改为 `session_options` 通用命名；TUI 至少完成编译适配与未知事件忽略（按既有 TUI 约定）；
- 旧 `Acp*` 标签/变体同提交物理删除；`protocol_rev` 递增；文档全面同步；`qaqh-protocol/src/tests.rs` 更新 wire key 基线。

### B3. ACP 前端接入通道与验证
- 用 SDK 客户端（`agent-client-protocol`）或测试脚手架对 `qaqh acp` 做全量往返测试：`initialize` → `session/new` → `session/prompt` → 覆盖全部 `SessionUpdate` → `session/load` → 权限结算 → 取消；
- 输出《ACP 前端接入速查》（协议元数据/环境变量/会话字段/能力表）；
- 验证“前端只渲染统一标签，ACP 接入只做字段映射”的架构承诺（新增一个 mock Agent 的接入成本只含：配置 + 投影映射 + 能力表，无 UI 新增）。

---

## 七、Phase C（`27.0.0-rc.1` → `27.0.0` GA）

1. **冻结**：`protocol_rev` 与 `SCHEMA_VERSION` 冻结；不再接受新标签吸收，只允许 bugfix。
2. **多 Agent 真机矩阵**：按 B1 已验收名单逐家重跑；记录每家能力表、差异、未验项入 ADR-0073。
3. **回归**：`just hs01`、`just check`、`just test-desktop`、TUI 测试、既有移动端纯 V3 回归（沿用既有 GA 路线，不在本计划扩散范围）。
4. **文档**：README / AGENTS / ADR-0069、0072、0073 状态核对；`Acp*`→`Session*` 改名清单；**严禁把“已采纳（未实施）”写成已完成**。
5. **发布检查**：三方 `Cargo.toml` 版本递增至 `27.0.0`，`Cargo.lock` 同步；`ADR-0073` 状态更新为“已实施”，附实测输出与未验范围。
6. **风险闸口（未满足则延迟 GA）**：
   - agy 真实会话全链路手工验收未过；
   - 任一已宣称支持的 Agent 在目标平台无验收记录；
   - `protocol_rev` 仍有未消费的 ACP 标签映射缺口；
   - 孤儿进程/失败不结算路径复现。

---

## 八、待所有者确认的开放决策

1. **ACP 专属页面形态**：建议“一级导航 Agents 页 + 设置页保留入口”；是否一步到位替换原设置入口？
2. **标签改名**：是否同意 beta.5 将通用会话标签的 `Acp` 前缀全部去掉（`protocol_rev 13`，破坏性、无别名）？
3. **beta.5 是否包含**“`local-work-mcp --stdio` + agy PreToolUse 白名单钩子”的工具接管线（默认关闭）？
4. **各家 Agent 的接入优先级**（除 agy 外，先接哪两家；以可获取、可登录、可验收为准）。
5. **版本位**：`beta.4`（agy 基础 + ACP 页）与 `beta.5`（多 Agent + 标签吸收）是否接受，或合并为一个 beta？
6. **`notice` / `plan` / `compaction` 的落点**：是否同意走新 `SessionEvent` 变体而非复用既有 `BlockKind::System` / `TodosUpdated`（建议前者以保证 ACP 语义不丢）。

---

## 九、验证命令与红线（全阶段沿用）

```bash
just hs01                         # 静态铁闸：≤18 crates、qaqh-protocol 零 serde_json/alias/V2 词表
just check                        # 多 workspace 编译与告警（CARGO_BUILD_WARNINGS=deny）
just test-desktop                 # 桌面组测试（含 ACP 页面/控件）
cargo test -p qaqh-protocol       # 协议基线 + wire key 重基
cargo test -p qaqh-core --lib acp_client
cargo test -p qaqh-gpui-shell --lib acp_workbench
```

- 每个切片必须附红→绿反证（旧实现必红 / 新实现必绿）与真实 agy 手工验收记录；
- 上帝文件守卫：`daemon.rs`、`pages.rs`、`bridge.rs` 等新增代码一律独立文件、薄接线 ≤10 行；
- 所有未真机验证的范围（跨平台、真机 GUI、未接 Agent）在 ADR 与交付说明中逐条登记。
