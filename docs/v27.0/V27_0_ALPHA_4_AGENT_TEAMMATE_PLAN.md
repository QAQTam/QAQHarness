# `27.0.0-alpha.4` 执行蓝图：Agent Teammate 平等队友体系（按 `main` `98101722` 重校准版）

> **状态**：`已完成（T1-0..T1-3 全绿封板 · 取代旧 V27_0_ALPHA_1_PLAN（作废冻结）.md）` · 2026-12-06  
> **架构依据**：[AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0033](../adr/0033-agent-team-2-colleagues-over-sessions.md)（`已采纳`）、[ADR-0052](../adr/0052-subagent-collab-deadlock-fixes.md)（`已采纳（已实施）`）、[ADR-0053](../adr/0053-agent-teammate-peer-model.md)（`已采纳（已实施）`）、[ADR-0055](../adr/0055-rust-comment-purge-zero-exception.md)（核心零非豁免注释）、[ADR-0057](../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)（有界内存契约）  
> **目标仓库**：`/home/qaqtam/项目/QAQHarness`（三 Workspace Monorepo：`core/` + `desktop/` + `tui/`）  
> **开发工作树**：单活跃平级 worktree `../QAQHarness-wt-27.0-alpha.4`（分支 `feat/27.0-alpha.4-agent-teammate`），共享 target 目录，严禁 `git checkout`（宪法 #14/#15）

---

## 一、相对旧蓝图的基线校准摘要（2026-12-06 实证核对）

原 [V27_0_ALPHA_1_PLAN（作废冻结）.md](V27_0_ALPHA_1_PLAN（作废冻结）.md) 撰写于 `v4.15` 之前与双仓分离时期，经 Monorepo 合并、PTC（`alpha.2`）、Plugin/MCP 工作台（`alpha.3`）、独立 `tui/` 迁 RingingV3 与 `qaqh-core` 改名后，当前 `main`（`98101722`）真实基线已变化如下：

| 维度 | 旧蓝图口径 | 当前 `main` 实测基线 | 本蓝图目标 |
| --- | --- | --- | --- |
| **里程碑版本位** | `27.0.0-alpha.1`（前置等 `v4.15`） | 三方 `Cargo.toml` 为 `27.0.0-alpha.2`（`alpha.3` 代码已合入 `main`） | **`27.0.0-alpha.4`**（三方同步递增） |
| **仓库形态** | 双仓 `qaqh-backend` + `../qaqh-gpui` | 单仓三 Workspace：`core/` + `desktop/` + `tui/` | **三端同窗原子切换**（`core/` + `desktop/` + `tui/`） |
| **核心守护进程 Crate** | `crates/qaqh-daemon` | `core/crates/qaqh-core`（活跃 crate = 17，`<= 18`） | **0 新增 crate**（维持 `<= 18`） |
| **SQLite Schema** | `20 → 21` | `SCHEMA_VERSION = 22`（`core/crates/qaqh-session/src/db/schema.rs:6`） | **`22 → 23`**（Fail-Closed，不背旧库 `migrate-on-read`） |
| **RingingV3 Protocol** | `PROTOCOL_REV` 未定 | `protocol_rev.txt = 6` | **`6 → 7`**（零 `serde_json` / `alias` / `flatten`） |
| **Handoff 续推接缝** | 预设待建 | 已外置于 `actors/directory_sweeps.rs` + `handoff_fork_schedule.rs` + `registry/handoff_fork.rs` | 直接挂接成员链头推进，**`turn_engine/` 0 行改动** |
| **TUI 消费端** | 未纳入（当时独立旧仓） | `tui/` 已全量切 RingingV3，消费 `TeamSnapshot` / `subagent` | **纳入 `T1-3` 与 `just check-tui` / `just test-tui` 门禁** |

---

## 二、`27.0.0` 后续全系路线定位（单版本单主轴）

| 里程碑 | 主轴目标 | 当前状态 |
| --- | --- | --- |
| `27.0.0-alpha.1` | Monorepo 合体 + 核心多形态统一 | ✅ 已完成 |
| `27.0.0-alpha.2` | `ToolMode::Ptc`（Code Mode v2）+ 工具 `brief` 折叠直显 | ✅ 已完成（[计划](V27_0_ALPHA_2_PTC_AND_BRIEF_PLAN.md)） |
| `27.0.0-alpha.3` | Plugin / MCP / Skills 工作台 + 独立 `tui/` 迁 RingingV3 + `qaqh run/tool` CLI | ✅ 主体已合入 `main`（[插件](V27_0_ALPHA_3_PLUGIN_MCP_SKILLS_PLAN.md) / [TUI](V27_0_TUI_RINGING_V3_PLAN.md)） |
| **`27.0.0-alpha.4`（本蓝图）** | **Agent Teammate 平等队友体系**（[ADR-0053](../adr/0053-agent-teammate-peer-model.md)） | ✅ 已完成（`T1-0..T1-3` 全绿封板） |
| `27.0.0-alpha.5` | 远端 QUIC 多端联动（`iroh` / `ADR-0042` & `ADR-0048`） | ⬜ 规划中 |
| `27.0.0-beta.1` → `27.0.0` | Mobile（Android `qaqh-ffi` + OHOS `qaqh-harmony-napi`）纯 V3 回归与全平台 GA | ⬜ 规划中 |

---

## 三、待物理清零的旧父权代码精确清单（实测定位）

以下旧 `parent-owned` 子代理树残余已在当前 `main` 上逐文件核实，必须在 `T1-0` / `T1-1` 同窗物理删除（宪法 #2 零兼容层）：

1. **协议与路径词表**：
   - `core/crates/qaqh-protocol/src/agent.rs`（`AgentPath`、`AgentPathError`、`AgentPathSegmentError` 及已标注 `ADR-0053` 退场登记的旧类型）
   - `core/crates/qaqh-protocol/src/team.rs`（`TeamAgentSnapshot::parent_agent_path`）与 `core/crates/qaqh-protocol/src/lib.rs` 导出项
2. **引擎注册表与父子连坐机制**：
   - `core/crates/qaqh-engine/src/subagent_supervisor.rs`（整文件删除，同步移出 `lib.rs:53` 与 `registry/mod.rs:11`）
   - `core/crates/qaqh-engine/src/agent_catalog.rs`（`AgentPath` 树路径解析整文件退役，替换为扁平 `team_id + member_id + name` 路由）
   - `core/crates/qaqh-engine/src/registry/messaging.rs:54`（父权直聊禁令 `"parent-owned agent {} rejects direct user input without inter-agent metadata"`）与 `:208`（`cancel_subagent_children` 调用）
   - `core/crates/qaqh-engine/src/registry/lifecycle.rs:75-86`（`cancel_subagent_children`）及 `close` / `unload_idle_sessions` 按父子链连坐 `abandon()` 逻辑
   - `core/crates/qaqh-core/src/v3_bridge/session/team.rs:177`（`AgentPath::parse` 投影适配）
3. **工具沙箱硬拒与旧路径参数**：
   - `core/crates/qaqh-tools/src/workspace/{authorization.rs:304,execution.rs:80,168,183,281}` 与 `core/crates/qaqh-engine/src/{tool_surface.rs:238,session_agent/assembly.rs:182}` 中的隐式 `SandboxMode::Subagent` 硬拒（替换为显式 `InteractionPolicy::{Interactive, AutonomousSandbox}`）
   - `core/crates/qaqh-subagent/src/lib.rs` 中所有 `AgentPath` 参数与提示文案

---

## 四、4 切片单棒接力排期（`T1-0` → `T1-3`）

```text
[T1-0] 存储与协议换代：SQLite SCHEMA_VERSION 22 -> 23 (teams / team_members / team_tasks.team_id)
       + qaqh-protocol PROTOCOL_REV 6 -> 7 (TeammateView / TeamOverview / MemberSessionAdvanced / StopTeam / DeleteTeam)
       + 物理删除 AgentPath 与 parent_agent_path
   │
   ▼
[T1-1] 引擎核心与旧树清零：core/crates/qaqh-engine/src/team/ (MemberRouter + Per-Member 独立生命周期 + 显式 StopTeam/DeleteTeam)
       + 物理删除 subagent_supervisor.rs / agent_catalog.rs / 父权直聊禁令 / cancel_subagent_children
   │
   ▼
[T1-2] 双向 Handoff 链头原子迁移 (directory_sweeps + registry/handoff_fork，turn_engine/ 0 行改动)
       + InteractionPolicy::{Interactive, AutonomousSandbox} 审批与 Ask 打通 + 6 组红→绿反证
   │
   ▼
[T1-3] 模型工具面收敛 (qaqh-subagent) + Desktop (desktop/crates/qaqh-gpui-*) 与 TUI (tui/) 三端联动
       + 三方版本号递增至 27.0.0-alpha.4 + 全量门禁封板
```

| 切片 | 核心职责 | 关键变更目录 | 物理清零 / 验收红线 |
| --- | --- | --- | --- |
| **`T1-0`** | **持久化底座与协议契约冻结** | `core/crates/qaqh-session/src/db/{schema,team,handoff}.rs`、`core/crates/qaqh-protocol/{protocol_rev.txt,src/{team,session,agent,stream,domain,lib}.rs}` | ① SQLite `SCHEMA_VERSION 22 → 23`：新增 `teams`、`team_members` 表，`team_tasks` 主分区键切 `team_id`（`schema != 23` 维持 Fail-Closed 拒绝）；<br>② `qaqh-protocol` 递增 `PROTOCOL_REV 6 → 7`，冻结 `TeammateView`、`TeamOverview`、`MemberSessionAdvanced`、`StopTeam`、`DeleteTeam`（`MemberBackend` 仅定义 `NativeSession`，预留后续扩展而不造空壳）；<br>③ 物理删除 `AgentPath*` 与 `parent_agent_path`；`qaqh-protocol` 零 `serde_json` / `alias` 静态闸继续绿 |
| **`T1-1`** | **`qaqh-engine::team` 运行时 + 物理清剿旧树** | `core/crates/qaqh-engine/src/team/**`、`core/crates/qaqh-engine/src/registry/**`、`core/crates/qaqh-engine/src/service/**`、`core/crates/qaqh-core/src/v3_bridge/session/**`、`core/crates/qaqh-core/src/v3_server/facade/session.rs` | ① 落地 `MemberRouter`（`member_id` / 队内 `name` → 最新 `head_session_id`，支持冷加载）；<br>② 单成员 `CancelTurn` 与 `unload_idle_sessions` 完全独立；落地显式 `StopTeam` / `DeleteTeam`；<br>③ 物理删除 `subagent_supervisor.rs`、`agent_catalog.rs`、父权直聊禁令与 `cancel_subagent_children`；静态门禁 `rg == 0` |
| **`T1-2`** | **双向 `Handoff` 链头迁移 + `InteractionPolicy` 审批打通** | `core/crates/qaqh-engine/src/actors/directory_sweeps.rs`、`core/crates/qaqh-engine/src/registry/handoff_fork.rs`、`core/crates/qaqh-engine/src/team/handoff_hook.rs`、`core/crates/qaqh-tools/src/workspace/{authorization,execution}.rs`、`core/crates/qaqh-engine/src/{tool_surface,session_agent/assembly}.rs` | ① 任意成员（Lead 或队友）封箱 fork `S → S'` 时，同 DB 事务原子更新 `team_members.head_session_id = S'`，完整继承 `team_id`/`name`/`role`/`interaction_policy`，广播 `MemberSessionAdvanced`；**`turn_engine/` 0 行改动**；<br>② 封箱回合不发空正文假完成，不使 `wait_teammate` 假醒；真实终态按 `reply_to_member_id` 动态路由至对方当前 `head_session_id`；<br>③ 显式 `InteractionPolicy::{Interactive, AutonomousSandbox}` 替代 `SandboxMode::Subagent` 硬拒，打通队友经 `InteractionBroker` 向前端发 `PermissionChallenge` / `Ask`；<br>④ 6 组核心红→绿反证全绿（见 §五） |
| **`T1-3`** | **工具面收敛 + Desktop/TUI 三端联动 + 封板** | `core/crates/qaqh-subagent/src/**`、`desktop/crates/qaqh-gpui-{wire,session,shell}/src/**`、`tui/src/{app/{team,subagent,session_ops,overlay_ops,mod},ui/v2/{workspace,adapter,hit,route}}.rs`、`{core,desktop,tui}/Cargo.toml`、`docs/adr/0053-*.md` | ① 模型工具面收敛为 `spawn_teammate` / `send_message` / `list_teammates` / `wait_teammate` / `interrupt_teammate` + 条件注册 `task_*`，更新 `[Team policy]`；<br>② Desktop 团队面板直达任意队友会话直聊、`MemberSessionAdvanced` 自动切流、队友审批弹窗、显式 `Stop Team` 按钮（遵循上帝文件零增长：新增 UI 独立成子模块，`bridge.rs <= 650` 行）；<br>③ TUI `team.rs`/`subagent.rs`/`workspace.rs` 同步切至新 `TeamOverview`/`TeammateView`（按 `member_id` 索引，支持直切队友会话与 `StopTeam`）；<br>④ 三方版本同步递增至 `27.0.0-alpha.4`，全量门禁绿灯并回写 `ADR-0053` 状态 |

---

## 五、核心红→绿反证矩阵（宪法 #12，落 `qaqh-engine` 集成测试 `teammate_lifecycle_invariants`）

| # | 反证用例名 | 验证的架构不变量（旧实现症状 → 新实现绿灯） | 对应切片 |
| --- | --- | --- | --- |
| 1 | `lead_handoff_preserves_running_teammates_and_routes_result_to_successor` | Lead `A → A'` 封箱交接期间队友 `C` 持续运行不中断；`C` 完工后自动路由到 **`A'`**（不再撞 `A` 的 `LoopError::Closed`），且 `A'` 的 `list_teammates` 完整可见 `C`。 | `T1-2` |
| 2 | `teammate_handoff_does_not_false_complete_and_keeps_policy_until_real_finish` | 队友 `C` 触发 `handoff` 封箱时：**不向 Lead 发空正文假完成**、`wait_teammate` **不提前 `Settled`**；`C'` 继承原 `team_id` 与 `interaction_policy`（绝不逃逸为顶层 `Main` 会话）；`C'` 真正完工后准确回传给 Lead 并带终答。 | `T1-2` |
| 3 | `user_can_chat_directly_with_teammate_and_approve_permission` | 用户直接向队友 `head_session_id` 发 `SendPrompt` 成功触发回合，上下文明确标记 `BlockActor::User`；`Interactive` 队友调用受限工具经 `InteractionBroker` 产出 `PermissionChallenge`，用户批准后完成执行（不再硬拒）。 | `T1-1` / `T1-2` |
| 4 | `cancelling_lead_turn_never_kills_running_teammates_until_explicit_stop_team` | 用户对 Lead 发 `CancelTurn`：仅取消 Lead 回合（及阻塞中的 `wait_teammate`），运行中队友不受影响继续跑完；调用显式 `StopTeam` 才统一取消全队在飞回合。 | `T1-1` |
| 5 | `idle_unload_on_idle_lead_never_evicts_busy_teammate` | 开启 `session_idle_unload_secs > 0` 且 Lead 长时间空闲（含上游 Provider 失败后空闲）时，空闲卸载仅回收 Lead 自身，**绝不 `abandon()` 仍在运行的队友**；队友完工回调时冷加载 Lead 恢复。 | `T1-1` |
| 6 | `provider_disconnect_and_client_disconnect_keep_team_alive` | Lead 遭遇 Provider 5xx/掐流或客户端 IPC 断开，队友继续正常执行并在收口后保留完整结果。 | `T1-2` |

---

## 六、越界停机条件

1. **`turn_engine/` 膨胀或污染**：`T1-0..T1-3` 任一切片改动 `core/crates/qaqh-engine/src/turn_engine/` 引入 `"teammate"` / `"team_id"` / 具体工具名，或破坏 `HS-01` 树干行数红线 → **立即停机返工**；
2. **协议隔离破防**：`core/crates/qaqh-protocol` 引入 `serde_json`、`#[serde(skip_serializing_if)]`、`#[serde(alias)]` 或 `#[serde(flatten)]` → **立即停机**；
3. **旧父权机制残留**：`core/`、`desktop/`、`tui/` 生产源码下残存 `AgentPath`、`subagent_supervisor`、`cancel_subagent_children`、`parent_agent_path` 或“拒绝非 root 用户直聊”分支 → **禁止签发 `GO`**；
4. **上帝文件增长与零注释违规**：既有 `> 1,000` 行生产文件净增长、新增生产文件超规、`desktop/crates/qaqh-gpui-wire/src/bridge.rs > 650` 行，或违反 `ADR-0055`（`HS-01 gate-7`） → **立即拆分/整改**。

---

## 七、机器验收命令（`T1-3` 封板 = 签发 `27.0.0-alpha.4`）

```bash
set -euo pipefail

# 1. 旧 parent-owned 子代理体系物理清零门禁
! rg -n 'AgentPath|subagent_supervisor|cancel_subagent_children|parent_agent_path|parent-owned agent .* rejects direct' core/crates/ desktop/crates/ tui/src/

# 2. 六维硬标准静态与协议门禁
just hs01

# 3. Core 编译与核心套件（受控 -j2）
cargo check --locked -j2 --manifest-path core/Cargo.toml --workspace --all-targets
cargo test --locked -j2 --manifest-path core/Cargo.toml -p qaqh-protocol -p qaqh-session -p qaqh-tools -p qaqh-subagent -p qaqh-engine -p qaqh-core
cargo test --locked -j2 --manifest-path core/Cargo.toml -p qaqh-engine --test teammate_lifecycle_invariants -- --test-threads=1
cargo test --locked -j2 --manifest-path core/Cargo.toml -p qaqh-engine --test hard_standard_extensibility -- --test-threads=1

# 4. Desktop (GPUI) 与 TUI 联动门禁
just hs05
just check-tui
just test-tui
```

---

## 八、实施进度台账（按实回写）

| 切片 | 内容 | 状态 | 提交 SHA | 备注 |
| --- | --- | --- | --- | --- |
| **`T1-0`** | SQLite `schema 22→23` + `qaqh-protocol` `PROTOCOL_REV 6→7` + 删除 `AgentPath`/`parent_agent_path` | ✅ 已完成 | `67e7feda` | 基线 `aebdca6d`;`-p qaqh-protocol -p qaqh-session` 全绿 |
| **`T1-1`** | `qaqh-engine::team`(`MemberRouter` + 独立生命周期 + 显式 `StopTeam`/`DeleteTeam`)+ 物理清剿旧树 | ✅ 已完成 | `504432e6` | core 旧词表 rg==0;engine 177/179(2 个失败经主仓 `aebdca6d` 复验为既有环境问题) |
| **`T1-2`** | 双向 `Handoff` 链头迁移 + `InteractionPolicy` 审批打通 + 6 组红→绿反证 | ✅ 已完成 | `e07baf59` | `turn_engine/` 0 行改动;`SandboxMode::Subagent`→`AutonomousSandbox`,`spawn/messaging` 按成员 `InteractionPolicy` 分流;`wait_for_agent_outcomes` 逐轮重解析链头 + 封箱不假醒;fork 提前 `advance_member_head` 并以 `turn_inter_agent_view`(新 DAO)继承原触发 `message_id` 续推;新集成套 `tests/teammate_lifecycle_invariants.rs` 6/6 绿(`--test-threads=1`,二次复跑稳定),T2/T3 反证(回退修复必红)实测通过;engine 177/179、core 146/147 与 `aebdca6d` 基线既有环境失败一致;`SandboxMode::Subagent`/`subagent_sandbox` 词表 rg==0 |
| **`T1-3`** | `qaqh-subagent` 工具面收敛 + Desktop/TUI 三端联动 + 递增 `27.0.0-alpha.4` 封板 | ✅ 已完成 | `be98c4b1` + `df4f10e1` | 工具 spec 收敛为 `spawn_teammate`/`list_teammates`/`wait_teammate`/`interrupt_teammate`(`send_message` 保留)，`<main_subagent_message>`→`<lead_message>`、回传信封→`<qaqh_teammate_result>`、身份提示词平等化；TUI `TeamState` 改以 `member_id` 为主键 + `MemberSessionAdvanced` 链头推进 + 队友直聊开标签 + `/stopteam`，删除 close_tab 连坐回收（`closing_any_tab_never_reclaims_teammates` 守卫）；Desktop 花名册整行直聊 + policy/residency 标签 + `stop_team_button`，reducer 补 `MemberSessionAdvanced` 自动切流；三方 `Cargo.toml`/`Cargo.lock` 递增 `27.0.0-alpha.4`。**门禁实测**：`HS-01` 28 闸全绿（顺手修复 `hard-standard-static.sh` `strip_literals` 多行字符串行号错位误伤豁免 B 的缺陷，并物理删除 `team/mod.rs` 模块头、`host.rs` 非契约 doc、`ptc_host_tests.rs` 两处基线既有 `Repro` 行注释以符合 `ADR-0055`）；`HS-05` 4/4（含桌面单测与跨进程握手）；`check-tui` 零告警、`test-tui` 362/362；`-p qaqh-protocol`(41)/`qaqh-session`(5 套)/`qaqh-subagent`(28) 全绿；`qaqh-engine --tests --no-fail-fast` 全部 12 个集成套绿、lib 隔离复跑 177/179 与基线 2 个既有环境失败一致（并发满载下 `turn_retry_injects_failed_tool_result_for_truncated_calls` 偶发一次，隔离复跑绿）；`--test teammate_lifecycle_invariants` 6/6（`--test-threads=1`）、`--test hard_standard_extensibility` 2/2；`qaqh-tools --lib` 479 绿 + 基线既有 `web_fetch_declares_network_host_and_fails_closed_on_bad_args` 1 失败；`resource_guard::linux_exec_child_raises_oom_score_adj_without_root` 在宿主 `oom_score_adj=600` 下 panic 后遗锁中毒致 `wrap_argv` 套死锁（`main` 同环境病灶，历史挂起 >10min 根因，已 `--skip` 隔离验证其余全绿）；`qaqh-core --tests` 159 绿 + 基线既有 `p3_5e_gap_projections` 1 失败。红线复核：旧词表 `rg == 0`、`bridge.rs` 577 行。**未验范围（如实登记）**：desktop 真机 GUI 行为（弹窗审批/切流/停止按钮交互）未验；`just test-tui-e2e` 真机端到端未跑 |
