# SPEC: P7-2 — 多胞胎 DTO 单源归一与物理处置 `ModelToolPlan`

> **所属阶段**：`v4.13` 第 3 棒 · **前置要求**：`P7-1` 绿灯 · **下游交付**：`P7-3`（Loop 树干剥权 `turn_engine/`）
> **工作区**：`../qaqh-wt-v4.13`（分支 `refactor/v4.13-single-bus-dedup-and-turn-trunk`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §五 `P7-2` · **架构 ADR**：[ADR-0056](../../../adr/0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md) §2.3

---

## 1. 勘察基线（`main @ 14ec6404` 逐符号实测）

| 符号 | 当前定义数 | 实测落点 | 处置策略 |
|---|---|---|---|
| `TodoItemView` | `1`（已达标） | `qaqh-core-vocab/src/domain.rs:315` | 保持唯一 |
| `GoalStatus` | `1`（已达标） | `qaqh-core-vocab/src/domain.rs:83` | 保持唯一 |
| `PermissionGrantScope` | `1`（已达标） | `qaqh-core-vocab/src/domain.rs:71` | 保持唯一 |
| `ExecSessionState` | `1`（已达标） | `qaqh-core-vocab/src/exec.rs:6` | 保持唯一 |
| `TodoListSnapshot` | **2** | `qaqh-core-vocab/src/domain.rs:330`（**0 外部调用者残壳**）<br>`qaqh-ringing-v3/src/team.rs:93`（真实 3 字段线缆视图） | 物理删除 `qaqh-core-vocab` 残壳，唯一权威归 `qaqh-ringing-v3` |
| `InputPurpose` | **2** | `qaqh-core-vocab/src/domain.rs:248`（**0 外部调用者 2 变体残壳**）<br>`qaqh-ringing-v3/src/session.rs:189`（4 变体权威枚举） | 物理删除 `qaqh-core-vocab` 残壳，唯一权威归 `qaqh-ringing-v3` |
| `WorktreeView` | **3** | `qaqh-core-vocab/src/domain.rs:336`（**0 外部调用者残壳**）<br>`qaqh-ringing-v3/src/control.rs:515`（V3 线缆视图）<br>`qaqh-gitx/src/wire.rs:12`（8+ 字段 managed worktree 工具记录） | 删除 `qaqh-core-vocab` 残壳；`qaqh-gitx::wire::WorktreeView` 更名为 `ManagedWorktreeRecord`；`WorktreeView` 唯一归 `qaqh-ringing-v3` |
| `InterAgentEnvelope` | **2** | `qaqh-core-vocab/src/agent.rs:305`（**0 外部调用者 3 字段残壳**）<br>`qaqh-agent-runtime/src/session_input.rs:38`（10 字段运行态信封） | 删除 `qaqh-core-vocab` 残壳，唯一归 `qaqh-agent-runtime` |
| `InterAgentDelivery` | **2** | `qaqh-subagent/src/host.rs:12`（5 变体）<br>`qaqh-agent-runtime/src/session_input.rs:17`（**完全同构 5 变体**） | 提升单一权威定义至 `qaqh-core-vocab/src/agent.rs`，`qaqh-subagent` 与 `qaqh-agent-runtime` 直接 `pub use`（彻底消灭 `host_impl.rs` 的 5 分支逐变体搬运） |
| `UsageInfo` | **2** | `qaqh-core-vocab/src/domain.rs:43`（规范 V3 统计）<br>`qaqh-types/src/api_types.rs:9`（LLM 原始响应统计） | `qaqh-types::api_types::UsageInfo` 更名为 `ProviderUsage`（如实表达 LLM 原始计数与规范统计的差异），`UsageInfo` 唯一归 `qaqh-core-vocab` |
| `ToolError` | **3** | `qaqh-tool-core/src/tool_api/error.rs:128`（权威 `struct ToolError`）<br>`qaqh-workspace/src/lib.rs:92`（执行期 `enum ToolError`）<br>`qaqh-types/src/tool_payload.rs:29`（旧 v1 `struct ToolError`） | `qaqh-workspace::ToolError` 更名为 `WorkspaceToolError`；核实并清理/更名 `qaqh-types::tool_payload::ToolError`（如 `LegacyToolPayloadError` 或若 0 生产调用者直接物理删除），使 `ToolError` 全仓 `count == 1` |

**`ModelToolPlan` / `native-tool-plan` 全部落点**：
- `crates/qaqh-tool-core/src/model_tool_plan.rs`（物理删除）
- `crates/qaqh-tool-core/{Cargo.toml, src/lib.rs}`（删除 `native-tool-plan` feature 与 `pub mod model_tool_plan;`）
- `crates/qaqh-gate/{Cargo.toml, src/lib.rs, src/responses_sdk/{mod.rs, reconcile.rs, tests.rs}}`（删除 `native-tool-plan` feature、可选依赖 `qaqh-tool-core` 及全部 `ModelToolPlan` 形参/分支）
- `crates/qaqh-runtime/Cargo.toml`（移除 dev-dep 的 `features = ["native-tool-plan"]`，同步清理只测试 `model_tool_plan` 的死测试或改为测真实工具适配）

---

## 2. 协议指纹与 `v3-ci` 硬约束

1. **零 `serde_json` / 零禁词红线**：向 `qaqh-core-vocab/src/agent.rs` 迁入 `InterAgentDelivery` 时，**严禁**引入 `serde_json`、`skip_serializing_if`、`serde(tag/flatten/untagged/alias)` 或在源码/注释里写任何 `v3-ci.yml` 禁词（`serde_json`、`legacy_`、`compat_` 等）。
2. **`protocol_rev.txt` 与指纹同步**：
   - 因 `qaqh-core-vocab/src/{domain.rs, agent.rs}` 发生增删，`qaqh-ringing-v3/build.rs` 会重新计算 `PROTOCOL_FINGERPRINT`（实际线缆帧二进制格式不变）；
   - 将 `crates/qaqh-ringing-v3/protocol_rev.txt` 由 `2` 递增为 `3`，并在 commit message 与台账中显式记录新旧指纹与原因；
   - 同窗核验 `../qaqh-gpui` 的 `check-capabilities.py` 与 `cargo check --locked -p qaqh-gpui-wire` 绿灯（若 `qaqh-gpui` 中有任何引用旧名的测试或代码，登记交接并在 `P7-4` 收官时同步双仓）。

---

## 3. 允许修改白名单

- 物理删除：`crates/qaqh-tool-core/src/model_tool_plan.rs`
- `crates/qaqh-core-vocab/src/{lib.rs, domain.rs, agent.rs}`
- `crates/qaqh-ringing-v3/{protocol_rev.txt, src/**}`（仅同步 re-export 与测试，不改实际线缆语义）
- `crates/qaqh-tool-core/{Cargo.toml, src/**}`
- `crates/qaqh-gitx/src/**`
- `crates/qaqh-types/src/**`
- `crates/qaqh-workspace/src/**`
- `crates/qaqh-file-tools/src/**`、`crates/qaqh-process-tools/src/**`（随 `WorkspaceToolError` / `ProviderUsage` 改名同步）
- `crates/qaqh-gate/{Cargo.toml, src/**, tests/**}`
- `crates/qaqh-subagent/src/**`
- `crates/qaqh-agent-runtime/src/**`
- `crates/qaqh-runtime/{Cargo.toml, src/**, tests/**}`
- `crates/qaqh-daemon/src/v3_bridge/**`
- `Cargo.lock`（仅随 `qaqh-gate` 移除可选 `qaqh-tool-core` 依赖刷新）
- `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md`（仅回填 §九 `P7-2` 台账行）

---

## 4. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. ModelToolPlan 物理清零
test ! -e crates/qaqh-tool-core/src/model_tool_plan.rs
! rg -n 'native-tool-plan|ModelToolPlan|model_tool_plan' crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'

# 2. 11 个核心领域 DTO 全仓唯一定义（count == 1）
for sym in TodoItemView TodoListSnapshot WorktreeView InterAgentEnvelope InterAgentDelivery ToolError UsageInfo GoalStatus PermissionGrantScope InputPurpose ExecSessionState; do
  count=$(rg -n "^pub (struct|enum) ${sym}\b" crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**' | wc -l)
  echo "$sym -> count=$count"
  test "$count" -eq 1 || { echo "DUPLICATE OR MISSING SYMBOL: $sym (count=$count)"; exit 1; }
done

# 3. v3-ci 隔离与依赖树红线
! rg -n 'axum_server|RINGING_V2|v2_stream|serde_json|skip_serializing_if|serde\([^)]*(tag|flatten|untagged|alias)|legacy_|compat_' \
  crates/qaqh-core-vocab crates/qaqh-ringing-v3 crates/qaqh-v3-transport/src \
  crates/qaqh-daemon/src/v3_server crates/qaqh-client/src/v3
for crate in qaqh-core-vocab qaqh-ringing-v3 qaqh-v3-transport; do
  ! cargo tree --locked -p "$crate" -e normal,build | rg 'serde_json|iroh'
done

# 4. 全仓 0 warnings 编译 + 受影响测试全绿
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-tool-core -p qaqh-gate -p qaqh-gitx -p qaqh-workspace -p qaqh-subagent -p qaqh-agent-runtime -p qaqh-runtime
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```
