# SPEC: P7-3 — `SessionLoop` 轻量化树干剥权（`turn_engine/`）与 `27.0.0` 插件/队友接缝固化

> **所属阶段**：`v4.13` 第 4 棒（本版本最核心架构手术） · **前置要求**：`P7-2` 绿灯 · **下游交付**：`P7-4`（`v4.13.0` 封板与 Reviewer 终审）
> **工作区**：`../qaqh-wt-v4.13`（分支 `refactor/v4.13-single-bus-dedup-and-turn-trunk`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §五 `P7-3` · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.2 · **架构 ADR**：[ADR-0056](../../../adr/0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md) §2.4、[ADR-0053](../../../adr/0053-agent-teammate-peer-model.md)

---

## 1. 勘察基线（`main @ 14ec6404` 实码核验）

1. `crates/qaqh-agent-runtime/src/` 当前共有 38 个非测试生产 `.rs` 文件，合计 **9,018 生产行**。
2. `SessionLoop`（`session_loop.rs:28-62`）当前承载 **19 个字段**：
   - 核心调度态：`session_id`、`sm`、`runtime`、`effects_tx`、`driver`、`draining`、`last_activity_ms`；
   - 寄生/外围态：`owner`、`port`、`lifecycle`、`spec`、`cwd`、`last_occupancy`、`activity_out`、`terminal_port`、`hooks`、`workspace_resolver`、以及 3 把交互挂起锁（`permissions`、`asks`、`pending_interactions`）。
3. 五大寄生职责现状：
   - **重试与续写**：`MAX_TURN_RETRIES` 在 `session_loop.rs:26` 与 `loop_provider.rs`（547 行）；
   - **特权工具硬编码**：`tool_dispatch.rs:9-13` `is_control_plane_tool("ask" | "handoff" | "set_title")`（注：`session_title` 已于 `03dcb7ad` 更名为 `set_title`），并在 `tool_dispatch.rs:94-114`、`tool_batch.rs:251/271/361`、`loop_driver.rs:296` 散落 6 处特判；
   - **交互挂起槽**：`permissions` / `asks` / `pending_interactions` 3 把 `Mutex` 挂在 `SessionLoop` 上，由 `interaction_ctrl.rs` 与 `session_interaction.rs` 操作；
   - **上下文与 `<widget-state>` 拼装**：`session_input.rs`（384 行，L233 硬编码 `"<widget-state>"`）与 `session_agent/prompt.rs`（236 生产行）；
   - **Handoff 落盘与输出泄洪闸**：`handoff.rs`（377 行）与 `spill_gate.rs`（332 行）直接耦合进回合执行路径。

---

## 2. 冻结目标架构（严禁假剥权 / 原样挪文件敷衍！）

### 2.1 隔离极简树干目录：`crates/qaqh-agent-runtime/src/turn_engine/`

树干目录只允许承载**状态机 + 薄驱动器 + 端口 Trait + `TurnDirective`**：

| 文件（全部 `< 450` 生产行） | 职责 | 预计生产行数 |
|---|---|---|
| `turn_engine/mod.rs` | 模块导出与公开契约 | `~30` |
| `turn_engine/state.rs` | 纯状态机状态（由现 `loop_sm/state.rs` 精简迁入，移除重试计数等非树干业务） | `~180` |
| `turn_engine/input.rs` | 状态机输入事件（原 `loop_sm/input.rs`） | `~45` |
| `turn_engine/effect.rs` | `LoopEffect`（**变体数严格 `<= 9`**）与 `TurnDirective` | `~45` |
| `turn_engine/reducer.rs` | 纯状态机 `reduce(state, input) -> Vec<LoopEffect>`（原 `loop_sm/reducer.rs`，零 I/O） | `~350` |
| `turn_engine/ports.rs` | 树干依赖的最小端口 Trait（`ModelPort`、`ToolDispatchPort`、`ContextPort`、`SessionSink`） | `~150` |
| `turn_engine/driver.rs` | 极薄效果执行驱动循环（消费 `ModelPort` 单次结果 + `ToolDispatchPort` 返回的 `TurnDirective`） | `~300` |
| `turn_engine/engine.rs` | `TurnEngine` 核心结构体（**字段数 `<= 8` 个**） | `~200` |
| **合计** | **树干总非测试生产代码** | **`<= 1,500` 行** |

**`TurnEngine` 核心字段上限（`<= 8`）示例形状**：
```rust
pub struct TurnEngine {
    session_id: String,
    sm: Mutex<LoopState>,
    runtime: Mutex<Option<TurnRuntime>>,
    effects_tx: mpsc::UnboundedSender<DriverMsg>,
    driver: Mutex<Option<tokio::task::JoinHandle<()>>>,
    ports: Arc<TurnEnginePorts>,
    draining: AtomicBool,
    last_activity_ms: AtomicU64,
}
```
（现有 `SessionLoop` 作为薄外观组合 `TurnEngine` + 外置 `InteractionBroker` / `ContextManager` / `SessionHooks` / 配置热重载槽，保持外部 `qaqh-runtime` 消费面平滑衔接。）

### 2.2 五大寄生职责剥离（全部位于 `turn_engine/` 之外）

1. **`ModelLayer`（重试与续写上提）**：
   - 在 `crates/qaqh-agent-runtime/src/model_layers.rs`（或 `qaqh-gate` + `qaqh-agent-runtime` 适配）落地 `RetryLayer`（瞬态错误重试与退避，承接原 `MAX_TURN_RETRIES`）与 `ContinuationLayer`（A/B/D 路截断续写）；
   - `turn_engine/driver.rs` 通过 `ModelPort::complete_round(...)` **只消费一次完整的 `ProviderOutcome`**，树干内零 `MAX_TURN_RETRIES`、零重试循环；
   - **必补真调用证明**：新增红→绿单测验证 `RetryLayer` 在 429/5xx 瞬态失败时真实重试、`ContinuationLayer` 在 `max_tokens` 截断时真实续写（禁止空壳！）。

2. **统一 `ToolCapabilities` + `TurnDirective`（物理消灭 `is_control_plane_tool`）**：
   - 在 `qaqh-tool-core/src/v2/`（或 `turn_engine/effect.rs` + `qaqh-tool-core` 契约）定义：
     ```rust
     #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
     pub enum TurnDirective {
         #[default]
         Continue,
         PauseForInteraction,
         TerminateTurn { sealed: bool },
     }
     ```
     并在 `ToolCapabilities`（或工具元数据特征）上声明 `bypass_permission_and_hooks: bool` / `control_plane: bool` 等能力位；
   - `ask`、`handoff`、`set_title` 均经统一工具执行入口结算并返回 `TurnDirective`（`handoff` 成功返回 `TurnDirective::TerminateTurn { sealed: true }`，`ask` 经 `InteractionBroker` 返回 `Continue` / `PauseForInteraction`，`set_title` 返回 `Continue`）；
   - **物理删除** `is_control_plane_tool` 函数及树干内所有工具名字面量判断。

3. **`InteractionBroker`（面向 `27.0.0-alpha.1` ADR-0053 对称接缝）**：
   - 新建 `crates/qaqh-agent-runtime/src/interaction_broker.rs`（`< 350` 生产行），收容 `permissions`、`asks`、`pending_interactions` 3 把 `Mutex`；
   - **硬约束（ADR-0053）**：`InteractionBroker` 必须按任意 `SessionId` 键控注册与应答（`register_permission(session_id, call_id, tx)` / `respond_permission(session_id, call_id, ans)` / `register_ask(session_id, interaction_id, tx)` / `respond_ask(session_id, interaction_id, reply)` / `dismiss_ask(session_id, interaction_id)`），**严禁隐含「仅 root 会话能发起交互审批」假设**；
   - 新增单测证明两个不同 `SessionId`（含非 root 模拟队友会话）可并发挂起并独立应答互不串台。

4. **`ContextManager`**：
   - 新建 `crates/qaqh-agent-runtime/src/context_manager.rs`（`< 400` 生产行），收口历史重建、消息折叠、系统提示词组装与 `<widget-state>` 注入；
   - `turn_engine/` 通过 `ContextPort` 获取本轮消息列表，内部零 `<widget-state>` 字面量。

5. **`Handoff` 外置钩子与 `SpillGate` 中间件化**：
   - `handoff` 磁盘镜像落盘与后继触发钩子保留在 `turn_engine/` 之外（暴露薄后继创建元数据钩子 trait/closure，供 `27.0.0-alpha.1` 在 `turn_engine/` 零侵入下接入 `team_members.head_session_id` 迁移）；
   - `SpillGate` 挂入工具执行结算中间件，不耦合进 `turn_engine/` 状态机。

---

## 3. 防作弊铁律（Reviewer 逐条核查）

1. **`turn_engine/` 零业务词**：`rg -n '"handoff"|"set_title"|"session_title"|"ask"|"ask_user"|"<widget-state>"|MAX_TURN_RETRIES|is_control_plane_tool' crates/qaqh-agent-runtime/src/turn_engine/` **必须 0 命中**；
2. **`is_control_plane_tool` 全仓清零**：`rg -n 'is_control_plane_tool' crates/` **必须 0 命中**；
3. **体积硬闸**：`turn_engine/` 总非测试生产行 **`<= 1,500`**，单文件 **`< 450`**，`TurnEngine` 字段 **`<= 8`**，`LoopEffect` 变体 **`<= 9`**；
4. **零断言退水**：现有 `qaqh-agent-runtime` 全部 103 个单测（含 `handoff_tests`、`set_title`、`ask` 多选、`permission_reject_verify_tests`、`<widget-state>`、`disk_full_fail_closed`）**全部不弱化全绿**，且新增 `RetryLayer` / `ContinuationLayer` / `InteractionBroker` 多会话对称性测试。

---

## 4. 允许修改白名单

- `crates/qaqh-tool-core/src/v2/**`（仅新增 `TurnDirective` / 能力位，不破坏既有 `AsyncTool` 签名）
- `crates/qaqh-agent-runtime/src/**`（含新建 `turn_engine/**`、`model_layers.rs`、`interaction_broker.rs`、`context_manager.rs`、以及删除旧 `loop_sm/` 目录如已完整迁入 `turn_engine/`）
- `crates/qaqh-gate/src/**`（仅当 `RetryLayer`/`ContinuationLayer` 需暴露无副作用辅助类型时）
- `crates/qaqh-session/src/**`（仅当 handoff 镜像落盘助手归位 `qaqh-session` 时）
- `crates/qaqh-runtime/src/**`（仅适配 `SessionLoop` 薄构造/钩子接线）
- `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md`（仅回填 §九 `P7-3` 台账行）

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 零特权工具硬编码与树干零业务词
! rg -n 'is_control_plane_tool' crates/
! rg -n '"handoff"|"set_title"|"session_title"|"ask"|"ask_user"|"<widget-state>"|MAX_TURN_RETRIES' \
  crates/qaqh-agent-runtime/src/turn_engine/

# 2. 树干体积红线（单文件 < 450、总非测试 <= 1500、LoopEffect <= 9 变体）
python3 - <<'EOF'
import os, re
trunk = "crates/qaqh-agent-runtime/src/turn_engine"
assert os.path.isdir(trunk), "turn_engine directory missing"
total = 0
for root, _, files in os.walk(trunk):
    for fn in sorted(files):
        if not fn.endswith(".rs") or "test" in fn:
            continue
        p = os.path.join(root, fn)
        lines = open(p, encoding="utf-8").read().splitlines()
        prod = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
        print(f"  {prod:4d} | {p}")
        assert prod < 450, f"trunk file too large: {p} = {prod}"
        total += prod
print(f"turn_engine total prod lines = {total}")
assert total <= 1500, f"turn_engine exceeds 1500 lines: {total}"

eff = open(os.path.join(trunk, "effect.rs"), encoding="utf-8").read()
m = re.search(r"pub enum LoopEffect\s*\{(.*?)\n\}", eff, re.S)
assert m, "LoopEffect enum not found in turn_engine/effect.rs"
variants = [l for l in m.group(1).splitlines() if re.match(r"^\s+[A-Z]\w+", l)]
print(f"LoopEffect variants = {len(variants)}")
assert len(variants) <= 9, f"LoopEffect variants > 9: {len(variants)}"
EOF

# 3. 编译与核心测试全绿
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-tool-core -p qaqh-session -p qaqh-agent-runtime -p qaqh-runtime
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```
