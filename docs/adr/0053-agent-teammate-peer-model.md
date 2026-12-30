# ADR-0053: Agent Teammate 平等队友管理体系（退役旧 parent-owned 子代理树，排期 `27.0.0-alpha.1`）

状态: `已采纳（已实施 · 2026-12-06 于 27.0.0-alpha.4 落地，分支 feat/27.0-alpha.4-agent-teammate 切片 T1-0..T1-3；原排期 27.0.0-alpha.1，2026-12-06 重校准至 27.0.0-alpha.4；2026-12-30 修订：废除 team_mode 开关，已实施）` · 2026-11-29 拍板 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1、2、3、5、10、12 条）、[ADR-0014](0014-subagent-as-session.md)、[ADR-0016](0016-handoff-kernel-fork.md)、[ADR-0018](0018-subagent-terminal-truth.md)、[ADR-0033](0033-agent-team-2-colleagues-over-sessions.md)、[ADR-0052](0052-subagent-collab-deadlock-fixes.md) · **决策人：仓库所有者**

> **2026-12-30 修订（已采纳·已实施）**：同步 [ADR-0033 2026-12-30 修订](0033-agent-team-2-colleagues-over-sessions.md#2026-12-30-修订废除-team_mode-开关与语义冲突工具裁剪)，正式废除 `team_mode` 开关（§2.1 第 1 条 `teams.team_mode` 不再引入，旧 `sessions.team_mode` 与 `SessionSettingsPatch.team_mode` 一并移除；§2.1 第 6 条 `task_*` 不再按 `team_mode` 条件注册，统一纳入 [ADR-0097](0097-tool-load-and-dual-gated-deferred-tools.md) `tool_load` 延迟加载体系，且非 lead 队友始终保留 `send_message` / `list_teammates` 等通信能力）。

> 一句话：将多代理协作范式从旧的「父权从属子代理树（`parent_session_id → child` + `AgentPath` + 父停连坐杀子 + 禁用户直聊）」升级为「**平等团队容器（`Team`）+ 稳定逻辑成员（`Teammate`）+ 会话链头指针（`head_session_id`）**」；保留本仓 70%+ 优质会话/任务板底座，于 `v4.12`–`v4.15` 清债收口后在 **`27.0.0-alpha.1`** 一次性物理替换落地，零兼容层、零二次返工。

---

## 一、背景（2026-11-29 全链路代码审查实证）

本仓底层经 `ADR-0014` / `ADR-0018` / `ADR-0033` / `ADR-0052` 已具备「独立 SQLite 会话 + `SessionLoop` Effect 状态机 + CAS 共享任务板（`write_scopes`/`ready`/依赖 DAG）+ 单通道投递」底座，但顶层仍残留 5 条旧「父权从属（parent-owned subagent）」假设，与对标 `dpsk-harness` 的并行伙伴（Teammate）团队设想根本冲突：

1. **禁止用户与队友直接对话**：`crates/qaqh-runtime/src/registry/messaging.rs:17-29` 硬拒对非 root 会话发送不带 `inter_agent` 元数据的 `ConversationSendMessage`（`"parent-owned agent rejects direct ConversationSendMessage"`）。
2. **父停连坐取消全部队友**：`crates/qaqh-runtime/src/registry/messaging.rs:213-218` 与 `crates/qaqh-runtime/src/registry/lifecycle.rs:88-101`（`cancel_subagent_children`）在主代理收到任何 `ConversationCancel`（甚至主代理自身已空闲时）无条件递归取消全部已加载子孙回合。
3. **父空闲/关闭连坐中止在飞队友**：`crates/qaqh-runtime/src/registry/lifecycle.rs:47-56`（`close`）与 `:112-135`（`unload_idle_sessions`）只判定父会话自身状态，不检查子代是否仍在运行，直接遍历 `subagent_supervisor` 对运行中子代 `abandon()`。
4. **双向 `handoff` 造成系统性断链与沙箱逃逸**：
   - **主代理 `handoff`**：`directory_sweeps.rs:128-172` 将后继 `A'` 建在全新独立根树上；旧子代理 `C` 随后完成时，`lifecycle.rs:195-299`（`route_turn_terminal`）仍按 `owners.session_parent(C)` 投向已封箱闭门的 `A`，撞 `LoopError::Closed` 丢回调，且 `A'` 的 `list_agents` 看不到 `C`。
   - **子代理 `handoff`**：`assembly.rs:85` 为子代理声明了 `handoff`；子代理 `C` 封箱后 `reducer.rs:250-252` 立即发 `TurnTerminal::Completed`（无 `Answer` 块），导致主代理立刻收到空正文「假完成」且 `wait_agent` 提前 `Settled`；10 秒后 `directory_sweeps.rs:141-202` 以硬编码 `parent_session_id: None` 和 `inter_agent: None` fork 出 `C'`——**子代理后继叛逃为顶层普通用户会话，逃逸 `SandboxMode::Subagent` 为 `SandboxMode::Main`，且真正完工后永不回传主代理**。
5. **交互审批一刀切硬拒**：`crates/qaqh-workspace/src/authorization.rs:450-486` 假设非 root 会话永无审批通道，遇 `AskUser` 直接 `Admission::Denied`，无法支撑「用户打开队友标签页直接交互与审批」。

---

## 二、决策

### 2.1 一等公民模型：`Team` + `Teammate` + `Handoff Chain Head`

1. **引入独立团队与成员持久化表（SQLite `schema = 21`）**：
   - `teams(team_id, name, workspace_root, created_at_ms, updated_at_ms)`：团队生命周期独立于某条会被 `handoff` 封箱的具体 `session_id`（**2026-12-30 修订移除原 `team_mode` 列**：不再保留团队模式开关列，实际建表亦未加该列）；
   - `team_members(team_id, member_id, name, role, head_session_id, interaction_policy, created_at_ms, archived_at_ms)`：`name` 在同一 `team_id` 内唯一（替代 `AgentPath`）；`head_session_id` 指向该成员当前活跃会话；
   - `team_tasks` 主分区键由 `root_session_id` 泛化为 `team_id`（完整复用现有 CAS `claim_epoch` / `depends_on` / `write_scopes` / `ready` / 游标分页）。
2. **成员级 `handoff` 链头原子迁移**：
   - 任意成员（无论 Lead 还是队友）封箱 fork 后继 `S → S'` 时，经 `HandoffSuccessorHook` 在同一 DB 事务内原地更新 `team_members.head_session_id = S'`，完整继承 `team_id`、`name`、`role`、`interaction_policy` 与工作区边界，并向 `team_id` 广播 `MemberSessionAdvanced { team_id, member_id, from_session_id, to_session_id }`。
   - **封箱回合不是任务终结**：`handoff` 封箱收口时**不触发**对调用方的完成回传，也不使 `wait_teammate` 提前 `Settled`；等待者继续跟踪该 `member_id` 新推进后的 `head_session_id`，直到真实非封箱终态才结算。
3. **动态成员路由器（`MemberRouter`）**：
   - `send_message`、`wait_teammate`、`interrupt_teammate` 与终态自动回传统一以 `member_id`（或队内 `name`）为逻辑目标，投递瞬间解析为最新的 `head_session_id`（冷会话自动加载）——**发方或收方历经任意次 `handoff`，通信与回调均无缝穿越**。
4. **生命周期完全独立（Peer Independence）**：
   - 单成员 `CancelTurn` 只取消目标成员自身回合（及目标正在等待的 `wait_teammate` 工具调用），**严禁级联取消其他队友**；
   - `unload_idle_sessions` 与单会话关闭按单个会话独立判定，**严禁按父子链连坐 `abandon()` 仍在运行的队友**；
   - 提供显式团队控制原语：`StopTeam { team_id }`（显式一键停全队在飞回合）与 `DeleteTeam { team_id }`（显式销毁整队）。
5. **允许用户与任意队友直接 Chat + 显式 `InteractionPolicy`**：
   - 物理删除“拒绝非 root 会话接收用户直聊消息”的硬门；用户在前端打开任意队友的 `head_session_id` 即可直接发消息、`steer`、看流、审权限；上下文通过 `BlockActor::User` 与 `BlockActor::Subagent` + `InterAgentView` 清晰区分来源；
   - 将隐式 `SandboxMode::Subagent` 硬拒替换为显式成员策略 `InteractionPolicy::{Interactive, AutonomousSandbox}`：默认 `Interactive` 经 `InteractionBroker` 向用户界面上送 `PermissionChallenge` / `Ask`；仅当显式声明无人值守自主跑时切 `AutonomousSandbox`。
6. **单通道通信 + 单共享任务板（承 `dpsk-harness` & `ADR-0033`）**：
   - 任务板变更**永不**自动推送、通知或唤醒空闲成员；需要谁行动必须显式 `send_message`；
   - 模型工具面收敛为队友编排（`spawn_teammate` / `send_message` / `list_teammates` / `wait_teammate` / `interrupt_teammate`）+ ~~条件注册的~~共享任务板工具（`task_*`），彻底移除 `AgentPath` 词汇（**2026-12-30 修订**：废除按 `team_mode` 条件注册，统一交由 [ADR-0097](0097-tool-load-and-dual-gated-deferred-tools.md) `tool_load` 按需激活；所有队友保持一致的通信与协作工具面，若需防递归拉人仅单独限制 `spawn_teammate`，严禁摘除 `send_message` / `list_teammates`）。

### 2.2 资产处置矩阵（复用 / 移除 / 强化）

- **直接复用**：`SessionOwner` + SQLite 单权威、`turn_engine/` 纯状态机与波次并发、`qaqh-session/src/db/team.rs` CAS 任务板核心、`ADR-0052` 投递与 `turn_inflight` 不变量、`qaqh-protocol` 多会话流订阅。
- **物理移除（宪法 #2，同窗清零，零兼容层）**：
  - `messaging.rs:17-29` 父权直聊禁令；
  - `subagent_supervisor.rs`、`cancel_subagent_children`、`close`/`unload_idle_sessions` 的父子级联连坐；
  - `AgentPath`（`/root/...`、`/morpheus/...`）及 `agent_catalog` 树路径解析；
  - 静态绑定 `owners.session_parent(child)` 的旧终态回传逻辑与同步 `SubagentHost` 胶水。
- **重点强化**：`teams`/`team_members` 持久化 + `HandoffSuccessorHook` 链头推进、`MemberRouter`、`Per-Member` 独立并发、团队协议帧 `TeammateView`/`MemberSessionAdvanced`、GPUI 队友直聊标签/分屏与审批面板。

### 2.3 排期与分阶段落地策略

- **正式实施版本位**：原定 `27.0.0-alpha.1`，经 Monorepo 合体、PTC（`alpha.2`）、Plugin/MCP 与独立 TUI 迁 V3（`alpha.3`）顺延后，2026-12-06 重校准至 **`27.0.0-alpha.4`**（对应最新 `SCHEMA_VERSION 22→23`、`PROTOCOL_REV 6→7`、`core/`+`desktop/`+`tui/` 三端同步，施工蓝图见 [V27_0_ALPHA_4_AGENT_TEAMMATE_PLAN.md](../v27.0/V27_0_ALPHA_4_AGENT_TEAMMATE_PLAN.md)）。
- **`v4.11`–`v4.15` 前置接缝与最小止血**：
  - `v4.11` 不大改旧子代理架构，仅做两处 ≤ 40 行的最小安全止血（防止子代理 `handoff` 逃逸 `SandboxMode::Main` + 防止 `unload_idle_sessions` 连坐杀在飞子代理），且禁止 GPUI 硬编码 `AgentPath`；
  - `v4.12`–`v4.15` 保持 `SessionCommand::SendInput`、`InteractionBroker`、`SessionOwner` 按任意 `SessionId` 对称，预留 `turn_engine/` 外置 `HandoffSuccessorHook` 接缝，并在 `v4.15 HS-06` 纳入对称性准入闸（已同步写入 [V4_12_TO_V4_15_REFORM_PLAN.md](../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md) 与 [V4_12_TO_V4_15_REVIEWER_GUIDE.md](../v4.12-4.15/V4_12_TO_V4_15_REVIEWER_GUIDE.md)）。

---

## 三、被否选项

| 被否选项 | 否决理由 |
| --- | --- |
| 在 `v4.11` 之前直接基于旧 `AgentRegistry` + `RingingCommand` + 同步 `SubagentHost` 重写 Teammate | `v4.12` 将物理删除 `RingingCommand` 并全量异步化 `QaqhService`，`v4.14` 将合并 `qaqh-engine` 并改名 `qaqh-protocol`；现在重写会造成整套代码重复重写一次，并打破 `v4.12`–`v4.15` 四版本止损线。 |
| 保留 `parent-owned` 子代理与新 `Teammate` 双轨并存 | 违反宪法 #2「零兼容层与一次性清剿」；双套身份与两套通信/取消语义是死锁与权限矛盾的根源。 |
| 保留 `AgentPath` 作为兼容别名映射到 `member_id` | 违反宪法 #2/#6；`ADR-0033` 已证明 `AgentPath` 是模型面冗余负担，扁平 `(team_id, member_id, name)` 已完备覆盖。 |
| 让任务板变更自动推送/唤醒空闲队友 | `dpsk-harness` 与 `ADR-0033` 已证伪：无关编辑频繁打断等待成员并制造未读同步债；显式 `send_message` 单通道严格更优。 |

---

## 四、后果与对现有闸门的冲击

1. **协议与数据库实变（归 `27.0.0-alpha.1` 一次吸收）**：
   - SQLite `schema = 20 → 21`（新增 `teams` / `team_members` 表，`team_tasks` 切 `team_id`；沿用 Fail-Closed 策略，不背旧库 `migrate-on-read`）；
   - `qaqh-protocol` 递增 `PROTOCOL_REV`（`TeammateView` / `TeamOverview` / `MemberSessionAdvanced` / `StopTeam` / `DeleteTeam`，物理删除 `AgentPath` 与 `parent_agent_path`），`../qaqh-gpui` 同窗口原子切换。
2. **行为变更**：
   - 点击主会话 Stop 不再隐式取消后台队友（需全停时走显式 `StopTeam`）；
   - `T-1-4`（父 cancel 递归取消子代）旧不变量于 `27.0.0-alpha.1` 正式退役并由「成员独立生命周期不变量」取代；`T-1-2`（取消终态不复活对方）与 `ADR-0052` 投递/在飞不变量继续保持。

---

## 五、落地清单（排期 `27.0.0-alpha.1`，按实勾选）

- [x] **前置止血（`v4.11` 可选同窗）**：堵住子代理 `handoff` 逃逸 `SandboxMode::Main` 与 `unload_idle_sessions` 连坐杀子（`27.0.0-alpha.4` 未单开 `v4.11` 窗口，由 `T1-2`/`T1-3` 吸收落地：`SandboxMode::Subagent` 改名 `AutonomousSandbox` 并按 `InteractionPolicy` 分流，父关连坐回收已物理删除）
- [x] **前置接缝（`v4.12`–`v4.15`）**：`SessionCommand` / `InteractionBroker` 非 root 对称性、`HandoffSuccessorHook` 外置、`HS-06` 准入闸全绿（broker 对称性与 handoff 后继钩子随 `T1-2` 落地；独立 `HS-06` 脚本闸未单设，验收并入 `HS-01` 全绿 + `teammate_lifecycle_invariants` 反证矩阵）
- [x] **`T1-0`（`27.0.0-alpha.4`）**：SQLite `schema = 21`（`teams` / `team_members` / `team_tasks.team_id`）+ `qaqh-protocol` `PROTOCOL_REV` 升级与旧字段清零（实际按基线递增为 `schema 22→23`、`PROTOCOL_REV 6→7`，`67e7feda`）
- [x] **`T1-1`（`27.0.0-alpha.4`）**：`qaqh-engine::team`（`MemberRouter` + Per-Member 独立生命周期 + 物理删除 `subagent_supervisor` / `AgentPath` / 父权直聊禁令 / 连坐取消）（`504432e6`）
- [x] **`T1-2`（`27.0.0-alpha.4`）**：双向 `Handoff` 链头原子迁移 + `InteractionPolicy`（`Interactive` 审批与 Ask 打通）+ 6 组核心红→绿反证（`e07baf59`）
- [x] **`T1-3`（`27.0.0-alpha.4`）**：Teammate 工具面收敛 + `../qaqh-gpui` 队友直聊/分屏/审批/显式 `StopTeam` 联动 + 签发 `27.0.0-alpha.4`（`be98c4b1` + `df4f10e1`，台账见 [V27_0_ALPHA_4 蓝图](../v27.0/V27_0_ALPHA_4_AGENT_TEAMMATE_PLAN.md) §八）

## 2026-12-30 修订：会话列表按名册归组

状态：`已采纳（已实施）`。`PROTOCOL_REV` 29 → 30。`SessionSummary` 增加 `roster: Option<SessionRoster>`（角色、稳定名、当前链头、lead 链头）。列表投影把非 lead 成员的整条 handoff 链标成 `Teammate`，桌面侧栏不再把这些会话画成用户对话，而是挂在 lead 当前链头下面；标题栏在查看队友时为 `workspace / 会话标题 / 队友名`，角色名不上屏。不恢复 `team_mode`。

## 2026-12-30 修订：完成静默单通道与失败 `Interject` 无结果轨迹

状态：`已采纳（实施中）`。

- **背景**：非 lead 队友保留 `send_message` 后，显式 `send_message(to="lead")` 与 `route_turn_terminal` 对 `TurnTerminal::Completed` 的自动推送（原 `envelope.delivery = Queue` 却硬编码 `input_purpose = TriggerTurn`）会并发触发 lead 两次回合；且原 `body` 直接拼接回合内全部 `BlockKind::Answer` 块，断流/失败时会把中途过程性文本误送给 lead。
- **决策**：
  1. **`Completed` 静默**：`route_turn_terminal` 不再自动推送 `TurnTerminal::Completed`；正常汇报统一由队友显式调用 `send_message` 完成（漏调则静默，不兜底双发）。
  2. **`Failed` 立即 `Interject`**：`route_turn_terminal` 对 `TurnTerminal::Failed` 使用 `InterAgentDelivery::Interject` + `InputPurpose::Interject`（lead 忙碌时并入当前回合下一轮次边界，空闲时直接唤醒报错回合）。
  3. **去正文、带无 `result` 工具轨迹**：失败消息不再读取 `turn_answer_text`；改为直接从 SQLite `tool_calls` 表按执行顺序读取 `(tool_name, status, args_json)`（**严禁**携带 `output_text` / `result` 载荷），连同 `session_id`、`turn_id`、`error_code`、`error` 注入 lead，复用 SQLite 单权威，不创建临时 log 文件。轨迹单条参数按 UTF-8 边界截断（200B），最多保留最近 32 条并显式标注省略数。
  4. **`Cancelled` / `Interrupted` 保持静默**。
  5. **提示词同律**：更新 `TEAMMATE_IDENTITY_PROMPT`、`spawn_teammate` 回执与 `[Team policy]`，消除“final answer 自动回传”的旧口径。
- **被否选项**：仅改提示词要求队员说“我已经完成我的任务”（`route_turn_terminal` 仍二次触发 lead）、写入临时 log 文件（引入第二权威与清理债务）、失败时继续携带 `turn_answer_text`（泄露中途文本）。

## 2026-12-30 修订：移除队友独立权限策略，派生与交接改为快照克隆授权

状态：`已采纳（已实施）`。`PROTOCOL_REV` 31 → 32，SQLite `SCHEMA_VERSION` 28 → 29。

- **决策**：
  1. **物理删除 `InteractionPolicy` / `AutonomousSandbox` / `SandboxMode`**：移除 `team_members.interaction_policy`、`TeammateView.interaction_policy`、`SessionEvent::MemberSessionAdvanced.interaction_policy`、`spawn_teammate` 的 `interaction_policy` 参数、`SandboxMode::AutonomousSandbox` 与 `GrantKind::SandboxAuto` 静默升级分支、以及桌面端「审批直连 / 自主沙箱」标签；零兼容层。
  2. **派生即 fork lead 权限范围**：`spawn_teammate` 创建新队友时，快照克隆同队 `lead` 当前链头的内存 `SessionApprovalStore`（`exec_grants` / `write_grants` / `allowed_mcp_servers`）；未显式传 `tools` 时一并继承 `lead` 的 `tool_mode` / `custom_tools`。超出授权范围的操作仍经队友自身 `SessionOwner` 发起审批。
  3. **handoff 延续会话授权**：`fork_handoff_successor` 在启动后继 `SessionLoop` 前，通过 root actor 消息快照原（已封箱）会话的 `SessionApprovalStore` 并原子注入后继 `WorkspaceToolPort`，避免 lead 或 teammate 在 handoff 后丢失本对话已授予的临时授权。
- **被否选项**：保留 `AutonomousSandbox` 仅隐藏参数（违背零兼容原则并留下 `ReadOnly` 绕过面）；实时共享 `Arc<Mutex<SessionApprovalStore>>`（跨成员授权互相隐式扩权）；仅在 spawn 时 fork 而 handoff 丢弃（与链头透明换代语义冲突）。
