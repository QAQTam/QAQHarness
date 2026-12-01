# SPEC: P9-2 — `HS-03`（并发、32 MiB 泄洪与 100h 加速老化压测）+ `HS-06`（PTC & Teammate 准入基线闸）

> **所属阶段**：`v4.15` Phase B 第 3 棒 · **工作树**：`../qaqh-wt-v4.15`（分支 `feat/v4.15-hard-standard-and-memory`） · **前置要求**：[M0](../v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md)、[M1](../v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md)（Phase A 内存硬化）与 [P9-1](P9-1-hs02-e2e-and-hs04-faults.spec.md) 已通过并提交 · **下游交付**：[P9-3](P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md)（`HS-05` + `PRE_27_0_0_SIGN_OFF.md` + `4.15.0` 封板）
> **执行蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **100h 老化规格真源**：[M4 Part A](../v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md) · **架构 ADR**：[ADR-0053](../../../adr/0053-agent-teammate-peer-model.md)、[ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)

---

## 1. `HS-03`：并发、背压、32 MiB 泄洪与 100h 加速老化（`crates/qaqh-daemon/src/hard_standard/concurrency.rs`）

1. **`hs03_per_root_zero_stall_and_v3_guard_matrix`**：
   - 验证 Per-Root 零阻塞（L-01：Root A 持锁/阻塞 `300ms` 时，Root B 的 `session.list` / `create` / 控制探针全部 `< 20ms`，复用并收口 `cross_root_isolation` 契约）；
   - 在验收脚本中同窗复跑 `v3_server::invariants::` 全部 6 组守卫（`guard_01..06`）。
2. **`hs03_32mib_exec_flood_spill_gate_bounds_rss_and_preserves_full_log`**：
   - 经真实 `exec` / `ExecSessionManager` 产生 **32 MiB** 连续输出洪峰，触发 [ADR-0035](../../../adr/0035-exec-flood-model-spill-gate.md) / [ADR-0059](../../../adr/0059-model-face-output-slimming-and-pty-cr-collapse.md) 模型面泄洪闸；
   - **硬断言**：① 泄洪后交付给模型的输出满足 `MODEL_FACE_BUDGET_BYTES`（`64 KiB`）且含完整外置引用通告；② 磁盘原始日志文件字节长度与内容**逐字节等于 32 MiB 原文**（零截断丢失）；③ Linux 下 `/proc/self/status` 采集进程 `RssAnon + VmSwap` 净增量 **`< 128 MiB`**（在 7.7 GiB 宿主机实测留痕）。
3. **`hs03_100h_aging_memory_and_fd_plateau`（完整吸纳 [M4 Part A](../v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md) 规格）**：
   - 在单次 `~10–25s` 测试内模拟 100h 高强度工作负载（4 组并发 × 20 会话轮转，模拟 `27.0` 多队友态）：
     - 累计执行 ≥1,000 次短命 PTY/Pipe `exec` 命令（覆盖正常退出、超时、取消）；
     - 推入 50,000 帧流式事件（`AnswerDelta`、`ToolCallUpdated`、`TimelineAppended`、`ExecSessionUpdated`）；
     - 经 `McpCallTool` 生产 `ArtifactBlobStore` 外置 64 次 × 512 KiB 载荷。
   - **硬断言（全部 Fail-Closed）**：
     - **FD 零泄漏（Linux）**：全部 exec 终态后 `/proc/self/fd` 指向 `/dev/ptmx` 的净增量 **`== 0`**；
     - **空闲卸载零残留**：将 20 会话置空闲并触发 `unload_idle_sessions(1)` 后，活跃 `RootDirectory` 根数 **`== 0`**、无订阅者 `SessionOwner` 数 **`== 0`**、`ExecSessionManager` 终态 `Capture` 残余字节 **`== 0`**；
     - **平台斜率（Linux `/proc/self/status`）**：在第 200 轮与第 1,000 轮分别采样 `RssAnon + VmSwap`，断言峰值 **`< 90 MiB`** 且后 800 轮净增量 **`< 12 MiB`**（证明收敛为水平平台而非 O(n) 爬升），并在 stdout 打印精确数值供 `PRE_27_0_0_SIGN_OFF.md` 留痕。
4. **`hs03_concurrent_tool_batch_read_parallel_write_serial_and_cancel_shortcircuit`**：
   - 同波次下发多个只读工具与写工具：断言只读工具真实并发重叠执行、写工具严格串行互斥；触发取消信号或前置致命错误时，未启动/后续波次确定性短路且不泄漏在飞任务。

---

## 2. `HS-06`：`27.0.0` PTC 零侵入与 Teammate 对称性准入闸（`crates/qaqh-engine/tests/hard_standard_extensibility.rs`）

1. **`hs06_external_async_tool_plugs_in_zero_touch_to_turn_engine`**（PTC / Code Mode v2 零侵入证明）：
   - 仅依赖公开 `qaqh_tool_core`（`AsyncTool`、`ToolSpec`、`ToolDomain`、`ResourceScope`、`ToolArtifact`、`ToolFailure`、`TurnDirective`）与 `qaqh_engine` 公开注册接口，在集成测试外部定义一个全新的自定义只读工具与写工具（含自定义 `ToolArtifact` 投影与权限校验）；
   - **硬断言**：① **零修改 `crates/qaqh-engine/src/turn_engine/`** 即可接入并发波次、权限审批与 `V3ToolView` 投影；② `TurnDirective` 控制流指令经声明式注册正确驱动回合状态机；③ 外部 crate 视角下 `qaqh-tool-core` 不泄漏任何运行时内部锁或引擎私有类型。
2. **`hs06_teammate_peer_symmetry_for_arbitrary_non_root_session_id`**（[ADR-0053](../../../adr/0053-agent-teammate-peer-model.md) 对称性前置闸）：
   - 构造两个独立/非 root `SessionId`（非 `AgentPath` 层级假设）：
     - 验证 `InteractionBroker` 可按任意 `SessionId` 独立挂起、查询与恢复权限审批及 `Ask` 交互槽，彼此零串扰；
     - 验证 `SessionOwner` 与 `QaqhService` 内部 `SessionCommand::SendInput` 对非 root 会话对称工作（不硬编码「仅 root 允许收用户输入」）；
     - 验证 `Handoff` 后继创建回调钩子位于 `turn_engine/` 之外，自定义 `SuccessorHook` 可在零触碰 `turn_engine/` 前提下注入后继会话元数据（为 `27.0.0-alpha.1` `team_members.head_session_id` 迁移留好清洁接缝）。

---

## 3. 存量负载竞态顺手加固（可选、仅当压测暴露时）

- 若 `qaqh-mcp/tests/orphan_reap.rs:183`（`connect_failure_leaves_no_group` 在子进程已被 drop 链提前收割时 `pgrp_of(pid).expect("pgrp readable")` panic）在矩阵中复现，允许改为先检测进程是否已退出再校验 `group_empty`（**严禁弱化「连接失败必组杀」的核心断言**）。

---

## 4. CI 接入

- 在 `.github/workflows/ci.yml` 增加强阻断测试步：
  - `cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::concurrency:: -- --test-threads=1 --nocapture`
  - `cargo test --locked -j2 -p qaqh-engine --test hard_standard_extensibility -- --nocapture`

---

## 5. 允许修改白名单

- 新增：`crates/qaqh-daemon/src/hard_standard/concurrency.rs`、`crates/qaqh-engine/tests/hard_standard_extensibility.rs`
- 修改：`crates/qaqh-daemon/src/hard_standard/mod.rs`、`.github/workflows/ci.yml`（按需含 `crates/qaqh-mcp/tests/orphan_reap.rs`）
- 台账回填：`docs/v4.12-4.15/V4_15_EXECUTION_PLAN.md`（§五 `P9-2` 行）与 `docs/v4.12-4.15/V4_13_1_MEMORY_AND_RENDER_PLAN.md`（§五 `HS-03` 行）

---

## 6. 越界停机条件

1. 100h 加速老化压测出现 `/dev/ptmx` 净增量 `> 0` 或后 800 轮匿名内存增长 `>= 12 MiB` → **立即停机**定位真实泄漏源（严禁调松阈值放水）。
2. 发现 `InteractionBroker` / `SessionOwner` / `SessionCommand` 仍存在隐式 root-only 假设，或外部 `AsyncTool` 无法在不改 `turn_engine/` 的前提下接入 → **立即停机**上报并根治。

---

## 7. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

bash scripts/hard-standard-static.sh --base main
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets

# 空载独立跑 HS-03（含 L-01 / 32MiB 泄洪 / 100h 老化）与 HS-06
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::concurrency:: -- --test-threads=1 --nocapture
cargo test --locked -j2 -p qaqh-engine --test hard_standard_extensibility -- --nocapture
cargo test --locked -j2 -p qaqh-engine --test cross_root_isolation -- --nocapture
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon v3_server::invariants:: -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```
