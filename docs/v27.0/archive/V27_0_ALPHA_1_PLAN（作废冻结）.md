# `27.0.0-alpha.2` 排期与执行蓝图：Agent Teammate 平等队友体系（`27.0.0` 全系路线总览）

> **作废与替代说明（2026-12-06）**：本历史文档已按当前 Monorepo `main` 基线（`core/` + `desktop/` + `tui/`、`qaqh-core`、`SCHEMA_VERSION 22→23`、`PROTOCOL_REV 6→7`）重校准并由 **[`V27_0_ALPHA_4_AGENT_TEAMMATE_PLAN.md`](V27_0_ALPHA_4_AGENT_TEAMMATE_PLAN.md)** 正式取代，请以新蓝图为准。

> **排期顺延说明（2026-12-02）**：因三仓合并为 `QAQHarness` Monorepo（`v27.0.0-alpha.0`）并优先推进核心多形态与 TUI 合体，**`27.0.0-alpha.1`** 已调整为 [`V27_0_ALPHA_1_TUI_AND_CORE_PLAN.md`](V27_0_ALPHA_1_TUI_AND_CORE_PLAN.md)（`qaqharness-core` + 原生 TUI + 单次 CLI/SDK + ACP 收编）；本文件承载的 Agent Teammate 平等队友体系顺延至 **`27.0.0-alpha.2`**（并预留 `MemberBackend::ExternalAcp` 外部异构队友接缝），后续 PTC / `iroh` QUIC / Mobile 依次顺延。

> **状态**：`已定稿（待实施 · 硬前置为 v27.0.0-alpha.1 封板）` · 2026-11-29（2026-12-02 顺延标注） · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md)、[ADR-0052](../adr/0052-subagent-collab-deadlock-fixes.md)、[ADR-0053](../adr/0053-agent-teammate-peer-model.md)
>
> **上游门禁**：[V4_11_EXECUTION_PLAN.md](../v4.9-4.11/V4_11_EXECUTION_PLAN.md)（`4.11.0` 桌面封板 + OOM 免疫） → [V4_12_TO_V4_15_REFORM_PLAN.md](../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md)（`4.12.0`–`4.15.0` 反腐清场 + 18 crate 合并 + 六维硬标准 `HS-01..HS-06` 全绿）

---

## 一、`27.0.0` 全系里程碑切分（单版本单主轴，零大杂烩）

为避免 `27.0.0` 同时爆改「多代理范式 + PTC 沙箱 + 远端 QUIC + 移动端 FFI」导致不可控回归，整个 `27.0.0` 周期拆分为 4 个清晰递增的预发里程碑：

| 里程碑 | 主轴目标 | 核心交付物 | 准入 / 封板门槛 |
| --- | --- | --- | --- |
| **`27.0.0-alpha.1`**（本蓝图） | **Agent Teammate 平等队友体系**（[ADR-0053](../adr/0053-agent-teammate-peer-model.md)） | `Team` + `TeamMember` + 双向 `Handoff` 链头自动迁移 + 用户直聊任意队友 + `InteractionPolicy` 审批打通 + 物理清剿旧 `parent-owned` 子代理树与 `AgentPath` + `../qaqh-gpui` 队友直聊面板 | `v4.15` `HS-01..HS-06` 绿灯入场；`T1-0..T1-3` 与 6 组反证全绿 |
| **`27.0.0-alpha.2`** | **PTC（Code Mode v2）正式接线**（[ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md)） | 基于 `qaqh-tool-core` 纯契约与 `oxc + rquickjs` 零侵入 `turn_engine/` 落地可编程工具调用，复核 8 GiB 内存预算与安全沙箱 | `turn_engine/` 0 行改动；`HS-01..HS-06` 无退化 |
| **`27.0.0-alpha.3`** | **远端 QUIC 多端联动**（[ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md) / [ADR-0048](../adr/0048-permanently-abolish-session-driver-seat.md)） | `qaqh-transport` 生产接入 `iroh`/QUIC（`EndpointId` 公钥寻址 / NAT 打洞 / Wi-Fi↔5G 迁移）+ 多端并发队列投递与队友团队远端同步 | 真实跨网络迁移与断联重连不杀队实测通过 |
| **`27.0.0-beta.1` → `27.0.0`** | **Mobile 回归与原生体验封板** | Android（`qaqh-ffi`）与 OHOS（`qaqh-harmony-napi`）移回默认 workspace 并纯 V3 联调 + [ADR-0046](../adr/0046-native-structured-visualization-no-webview.md) 原生可视化 + [ADR-0024](../adr/0024-home-control-mcp-transport.md) 硬件 MCP 接线 + 全平台 GA | Desktop + Mobile 全端纯 V3 联调闭环，签发 `27.0.0` |

---

## 二、`27.0.0-alpha.1` 入场硬前提（开工前逐条勾选）

开工前必须全部满足，缺一不可：

1. [ ] `docs/v4.12-4.15/PRE_27_0_0_SIGN_OFF.md` 已签发，根 `Cargo.toml` 版本为 `4.15.0`；
2. [ ] 六维硬标准 `HS-01`–`HS-06` 在 `main` 上全绿（特别是 `HS-06` 已实证 `InteractionBroker` / `SessionOwner` / `SessionCommand` 按任意 `SessionId` 对称工作，且 `Handoff` 续推钩子位于 `turn_engine/` 之外）；
3. [ ] 后端工作区已合并至 `<= 18` 个 crate（`qaqh-protocol`、`qaqh-transport`、`qaqh-engine`、`qaqh-session`、`qaqh-tools`、`qaqh-llm` 边界稳定），无 `RingingCommand` 与同步 `RealBackend::blocking` 残余；
4. [ ] 双仓独立平级 worktree 就绪：
   - 后端：`../qaqh-wt-27.0-alpha.1`（分支 `feat/27.0-alpha.1-agent-teammate`）
   - 前端：`../qaqh-gpui-wt-27.0-alpha.1`（分支 `feat/27.0-alpha.1-teammate-ui`）
   - 全程遵守 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target`、`-j2` 与禁用 `git checkout`（宪法 #14/#15）。

---

## 三、`27.0.0-alpha.1` 切片排期（`T1-0` → `T1-3`，4 切片单棒接力）

```text
[T1-0] 存储与协议换代：SQLite schema=21 (teams/team_members/team_tasks.team_id)
       + qaqh-protocol 升级 PROTOCOL_REV (TeammateView / MemberSessionAdvanced / StopTeam)
   │
   ▼
[T1-1] 引擎核心与旧树清零：qaqh-engine::team (MemberRouter + Per-Member 独立生命周期)
       + 物理处决 subagent_supervisor / AgentPath / 父权直聊禁令 / 连坐取消
   │
   ▼
[T1-2] 双向 Handoff 链头迁移 + InteractionPolicy 审批打通 + 6 组生命周期红→绿反证
   │
   ▼
[T1-3] 模型工具面收敛 + qaqh-gpui 队友直聊/审批/显式 StopTeam 联动 + 27.0.0-alpha.1 封板
```

| 切片 | 核心职责 | 关键变更目录（基于 `v4.14` 合并后目录） | 物理清零 / 验收红线 |
| --- | --- | --- | --- |
| **`T1-0`** | **持久化底座与协议契约冻结** | `crates/qaqh-session/src/db/{schema,team,handoff}.rs`、`crates/qaqh-protocol/src/{team,session,command}.rs`、`crates/qaqh-protocol/protocol_rev.txt` | ① SQLite `schema=20 → 21`：新增 `teams`、`team_members` 表，`team_tasks` 分区键改为 `team_id`（`schema != 21` 维持 Fail-Closed 拒绝）；<br>② `qaqh-protocol` 递增 `PROTOCOL_REV`，冻结 `TeammateView`、`TeamOverview`、`MemberSessionAdvanced`、`StopTeam`、`DeleteTeam`，**物理删除 `AgentPath` 与 `parent_agent_path`**；<br>③ `qaqh-protocol` 零 `serde_json` / `iroh` 静态闸继续绿 |
| **`T1-1`** | **`qaqh-engine::team` 运行时 + 物理处决旧子代理树** | `crates/qaqh-engine/src/team/**`、`crates/qaqh-engine/src/service/**`、`crates/qaqh-daemon/src/v3_bridge/**` | ① 落地 `MemberRouter`（`member_id` / 队内 `name` → 最新 `head_session_id`，支持冷加载）；<br>② 成员级独立取消与独立 `unload_idle_sessions`；显式 `StopTeam` / `DeleteTeam` 独立命令；<br>③ **物理删除** `subagent_supervisor.rs`、`cancel_subagent_children`、父权直聊禁令（原 `messaging.rs:17-29`）、`AgentPath` 与 `/morpheus` 树路径解析；`rg 'AgentPath\|subagent_supervisor\|cancel_subagent_children' crates/` == 0 |
| **`T1-2`** | **双向 `Handoff` 链头原子迁移 + `InteractionPolicy` 交互打通** | `crates/qaqh-engine/src/team/handoff_hook.rs`、`crates/qaqh-engine/src/handoff_fork*.rs`、`crates/qaqh-tools/src/permission/**`、`crates/qaqh-tools/src/authorization.rs` | ① 通过 `v4.13` 预留的 `HandoffSuccessorHook`（**`turn_engine/` 0 行改动**）实现任意成员封箱 fork 后原子更新 `team_members.head_session_id`，完整继承 `team_id`、`name`、`role`、`interaction_policy`；<br>② 封箱回合不发空正文假完成，不使 `wait_teammate` 假醒；真正完工按 `reply_to_member_id` 动态路由至对方当前 `head_session_id`；<br>③ 用显式 `InteractionPolicy::{Interactive, AutonomousSandbox}` 取代 `SandboxMode::Subagent` 硬拒，打通队友向 `InteractionBroker` 发起权限审批与 Ask；<br>④ 6 组核心红→绿反证全部通过（见 §四） |
| **`T1-3`** | **工具面收敛、`../qaqh-gpui` 联动与 `27.0.0-alpha.1` 签发** | `crates/qaqh-subagent/src/**`（或并入 `qaqh-tools/src/team/**`）、`../qaqh-gpui/crates/**`、根 `Cargo.toml`、`Cargo.lock`、`docs/adr/0053-*.md` | ① 模型工具面收敛为 `spawn_teammate` / `send_message` / `list_teammates` / `wait_teammate` / `interrupt_teammate` + 任务板 `task_*`，更新 `[Team policy]`（对齐 `dpsk-harness`：直聊共存、任务变更不唤醒、`write_scopes` 协作）；<br>② `../qaqh-gpui` 团队面板直达任意队友会话直聊、`MemberSessionAdvanced` 自动切流、队友审批卡弹窗、显式 `Stop Team` 按钮；<br>③ `HS-01`–`HS-06` 全绿 + 根版本递增至 `27.0.0-alpha.1` + 同步双仓 `Cargo.lock` 与本蓝图台账 |

---

## 四、`27.0.0-alpha.1` 核心红→绿反证矩阵（宪法 #12，直接钉死 2026-11-29 四大病灶）

| # | 反证用例名 | 验证的架构不变量（旧实现症状 → 新实现绿灯） | 对应切片 |
| --- | --- | --- | --- |
| 1 | `lead_handoff_preserves_running_teammates_and_routes_result_to_successor` | Lead `A → A'` 封箱交接期间队友 `C` 持续运行不中断；`C` 完工后自动路由到 **`A'`**（不再撞 `A` 的 `LoopError::Closed`），且 `A'` 的 `list_teammates` 完整可见 `C`。 | `T1-2` |
| 2 | `teammate_handoff_does_not_false_complete_and_keeps_policy_until_real_finish` | 队友 `C` 触发 `handoff` 封箱时：**不向 Lead 发空正文假完成**、`wait_teammate` **不提前 `Settled`**；`C'` 继承原 `team_id` 与 `interaction_policy`（绝不逃逸为顶层 `Main` 会话）；`C'` 真正完工后准确回传给 Lead 并带终答。 | `T1-2` |
| 3 | `user_can_chat_directly_with_teammate_and_approve_permission` | 用户直接向队友 `head_session_id` 发 `SendPrompt` 成功触发回合，上下文明确标记 `BlockActor::User`；`Interactive` 队友调用受限工具经 `InteractionBroker` 产出 `PermissionChallenge`，用户批准后完成执行（不再硬拒）。 | `T1-1` / `T1-2` |
| 4 | `cancelling_lead_turn_never_kills_running_teammates_until_explicit_stop_team` | 用户对 Lead 发 `CancelTurn`：仅取消 Lead 回合（及阻塞中的 `wait_teammate`），运行中队友不受影响继续跑完；调用显式 `StopTeam` 才统一取消全队在飞回合。 | `T1-1` |
| 5 | `idle_unload_on_idle_lead_never_evicts_busy_teammate` | 开启 `session_idle_unload_secs > 0` 且 Lead 长时间空闲（含上游 Provider 失败后空闲）时，空闲卸载仅回收 Lead 自身，**绝不 `abandon()` 仍在运行的队友**；队友完工回调时冷加载 Lead 恢复。 | `T1-1` |
| 6 | `provider_disconnect_and_client_disconnect_keep_team_alive` | Lead 遭遇 Provider 5xx/掐流或客户端 IPC 断开，队友继续正常执行并在收口后保留完整结果。 | `T1-2` |

---

## 五、越界停机条件

1. **`turn_engine/` 膨胀或污染**：`T1-0..T1-3` 任一切片触碰 `crates/qaqh-engine/src/turn_engine/` 引入 `"teammate"` / `"team_id"` / 任何具体工具名，或导致 `HS-01` 树干行数 `> 1,500` → **立即停机返工**；
2. **协议隔离破防**：`qaqh-protocol` 新增类型引入 `serde_json`、`skip_serializing_if` 或 `#[serde(alias)]` → **立即停机**；
3. **旧父权机制复活**：`crates/` 下残存 `AgentPath`、`subagent_supervisor`、`cancel_subagent_children` 或“拒绝非 root 用户直聊”分支 → **禁止签发 `GO`**；
4. **单文件超行**：新增生产文件 `>= 600` 行或既有 `> 1,000` 行生产文件净增长 → **立即拆分**。

---

## 六、机器验收脚本（`T1-3` 封板 = 签发 `27.0.0-alpha.1`）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 旧 parent-owned 子代理体系物理清零门禁
! rg -n 'AgentPath|subagent_supervisor|cancel_subagent_children|parent-owned agent .* rejects direct' crates/

# 2. 六维硬标准静态与协议门禁（承接 v4.15）
bash scripts/hard-standard-static.sh

# 3. 全仓编译与核心套件（7.7 GiB 宿主机 -j2 纪律）
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-protocol -p qaqh-session -p qaqh-tools -p qaqh-engine
cargo test --locked -j2 -p qaqh-engine --test teammate_lifecycle_invariants -- --test-threads=1
cargo test --locked -j2 -p qaqh-daemon --test hard_standard_e2e -- --test-threads=1
cargo test --locked -j2 -p qaqh-daemon --test hard_standard_concurrency -- --test-threads=1

# 4. 姐妹仓 qaqh-gpui 联动门禁
bash scripts/hard-standard-gpui-bridge.sh
```

---

## 七、实施进度台账（按实回写）

| 里程碑 | 切片 | 状态 | 后端 SHA | GPUI SHA | 备注 |
| --- | --- | --- | --- | --- | --- |
| **`27.0.0-alpha.1`** | `T1-0` SQLite `schema=21` + `qaqh-protocol` `TeammateView` 升级 | ⬜ 待启动（等 `v4.15` 绿灯） | — | — | 含 `PROTOCOL_REV` 递增 |
| | `T1-1` `qaqh-engine::team` + 物理清剿 `AgentPath` / `subagent_supervisor` / 直聊禁令 | ⬜ 待启动 | — | — | Per-Member 独立生命周期 + 显式 `StopTeam` |
| | `T1-2` 双向 `Handoff` 链头迁移 + `InteractionPolicy` + 6 组反证 | ⬜ 待启动 | — | — | `turn_engine/` 0 行改动 |
| | `T1-3` 工具面收敛 + GPUI 队友直聊/审批面板 + `27.0.0-alpha.1` 封板 | ⬜ 待启动 | — | — | `HS-01..06` 全绿签发 |
| **`27.0.0-alpha.2`** | PTC（Code Mode v2）零侵入接线 | ⬜ 规划中 | — | — | 见 `ADR-0049` |
| **`27.0.0-alpha.3`** | `iroh`/QUIC 远端多端联动与团队远端同步 | ⬜ 规划中 | — | — | 见 `ADR-0042` / `ADR-0048` |
| **`27.0.0-beta.1` → `27.0.0`** | Mobile（Android/OHOS）回归纯 V3 + 原生可视化 + 硬件 MCP + GA | ⬜ 规划中 | — | — | 见 `ADR-0046` / `ADR-0024` |
