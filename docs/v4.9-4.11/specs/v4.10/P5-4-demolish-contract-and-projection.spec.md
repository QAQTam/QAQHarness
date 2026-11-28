# SPEC: P5-4 — `v3_bridge` 直通与物理删除 `qaqh-ringing-contract`、`projection/`、`tool_result.rs`

> **所属阶段**：`v4.10` 第 5 棒（终局清场）· **前置要求**：`P5-3` 合入 · **下游交付**：`v4.10` 合入 `main` 并开启 `v4.11` 桌面真机联调
> **本切片职责**：① 令 `qaqh-daemon/src/v3_bridge/` 直接消费 `SessionOwner` 产出的 `qaqh_ringing_v3::SessionEventFrame` 流，整目录物理删除 `crates/qaqh-daemon/src/v3_bridge/projection.rs` 与 `projection/`；② 切换 `qaqh-runtime`、`qaqh-ringing`、`qaqh-ringing-runtime` 消除最后引用后，**整目录物理删除 `crates/qaqh-ringing-contract/`** 与 **`crates/qaqh-types/src/tool_result.rs`**；③ 跑通 `v3_server` 六大跨代不变量守卫与全仓最终验收。

---

## 1. Frozen Signatures & Demolition List（物理拆除清单）

### 1.1 必须物理删除的目录与文件
1. `crates/qaqh-daemon/src/v3_bridge/projection.rs`
2. `crates/qaqh-daemon/src/v3_bridge/projection/`（含 `content.rs`, `epoch.rs`, `events.rs`, `timeline.rs`, `views.rs`）
3. `crates/qaqh-ringing-contract/`（整 crate 目录物理删除，从根 `Cargo.toml` `members` 及所有成员 `Cargo.toml` 中移除）
4. `crates/qaqh-types/src/tool_result.rs`（以及 `crates/qaqh-types/src/lib.rs` 中全部 `pub use tool_result::*;`；若 `qaqh-gate` / `qaqh-workspace` 测试或模型块仍依赖 `ToolResult`，在本切片统一收敛到强类型 `ModelToolMessage` / `ToolOutputPayload` 与 `qaqh_tool_core::v2` 原语，绝不复制粘贴第二个 `ToolResult` 七层信封）

### 1.2 `crates/qaqh-daemon/src/v3_bridge/streams.rs`（或 `events.rs`）直通拓扑
```text
SessionOwner::attach_after(since_seq)
   ├─ replay: Vec<qaqh_ringing_v3::SessionEventFrame>  (直接发入 V3 SessionEvents 流)
   └─ live: broadcast::Receiver<qaqh_ringing_v3::SessionEventFrame> (仅需合并高频 delta 或直接转发，零结构枚举翻译)
```

---

## 2. Field-Level Dataflow Matrix（终局端到端验证）

| V3 帧字段 | 端到端链路来源（零中间翻译） | 禁止现象 |
|---|---|---|
| `SessionEvent::ToolCallUpdated.call.view` | `ToolArtifact` → `project_v3_view` → `ToolArtifactView` → `ToolSettlement` → `SQLite view_postcard` & `SessionOwner` 广播 → `v3_bridge` 原封出线 | 禁止在 `v3_bridge` 再解析 `output_text` 字符串拼视图 |
| `SessionEvent::ToolCallUpdated.call.failure` | `ToolFailure` → `project_v3_failure` → `ToolFailureView` → `ToolSettlement` → `SQLite failure_postcard` & `SessionOwner` 广播 | 禁止把 `internal_cause_chain` 传到 V3 线缆 |
| `SessionSnapshot.{turns, timeline, exec_sessions, active_interactions}` | `qaqh_session::db::view` 直接查询返回 `qaqh_ringing_v3::SessionSnapshot` | 禁止由 `v3_bridge` 手工遍历老结构体重新组装 |

---

## 3. Hard File & Dependency Boundaries

- **允许修改白名单**：
  - `Cargo.toml`、`Cargo.lock`
  - `crates/qaqh-daemon/src/v3_bridge/**`
  - `crates/qaqh-runtime/**`、`crates/qaqh-ringing/**`、`crates/qaqh-ringing-runtime/**`
  - `crates/qaqh-types/src/**`、`crates/qaqh-gate/src/**`、`crates/qaqh-workspace/src/**`（仅清理最后 `tool_result` 与 `ringing_contract` 残余）
  - `docs/adr/0050-...md` 与 `docs/v4.9-4.11/V4_10_EXECUTION_PLAN.md`（按实回写完成状态与未验范围，并补齐供 `../qaqh-gpui` 对接的 V3 `PROTOCOL_REV` 与 `ToolCallView` 变更说明）
- **禁止事项**：
  - 严禁在其他 crate 中“原地新建小号 `Contract` 模块”来逃避清零目标；
  - 严禁为跳过 `v3_server` 不变量守卫而注释或弱化 `qaqh-daemon/src/v3_server/` 任何测试。

---

## 4. Red → Green Test Contract（终局验收红绿测试）

1. **`v3_bridge_streams_deliver_tool_artifact_view_and_failure_view_end_to_end`**：
   - 通过真实 `QaqhService` / `v3_server` 启动一个最小会话，执行 1 个成功工具（产生 `ToolArtifactView`）与 1 个失败工具（带 `.with_cause("INTERNAL_SECRET")`），从 `SessionEvents` 订阅端直接断言收到的 `SessionEventFrame` 中 `ToolCallView.view == Some(...)` 与 `failure == Some(ToolFailureView { ... })`（且 `summary` 不含 `"INTERNAL_SECRET"`）。
2. **`v3_server` 六大跨代不变量守卫**：重新跑通 `qaqh-daemon::v3_server` 全部守卫用例，特别确认回放尾原子订阅与四流隔离无回退（环境敏感测试如 `guard_02` 延迟红线须如实记录实测数值）。

---

## 5. Escalation Triggers & Handoff Exit Criteria

### 越界停机条件
1. 删除 `qaqh-types/src/tool_result.rs` 时发现 `qaqh-gate` 公共请求/响应结构有大面积未预料依赖；
2. 删除 `qaqh-ringing-contract` 后发现某冷门二进制目标或 example 仍不可编译且未列在依赖清理表；
3. `v3_server` 六大不变量任一语义断言失败超过 2 轮。

### Final Handoff / Merge Checklist
- 本切片已是 `v4.10` 最后一棒：验收全部脚本全绿后，提交并生成《`v4.10` → `v4.11` 桌面联调交接摘要》，明确列出供 `../qaqh-gpui` 同步对齐的 `PROTOCOL_REV`、新增 `ToolArtifactView` 与 `ToolFailureView` 类型详情；
- 更新 `ADR-0050` 状态与落地清单勾选，并把所有剩余未验事项（含 Linux 环境先在项与跨仓 GPUI UI 联调项）如实登记。

---

## 6. Machine Verification Script

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 物理删除断言
test ! -e crates/qaqh-ringing-contract
test ! -e crates/qaqh-daemon/src/v3_bridge/projection.rs
test ! -e crates/qaqh-daemon/src/v3_bridge/projection
test ! -e crates/qaqh-types/src/tool_result.rs

# 2. 全仓零残留扫描
! rg -n "qaqh[-_]ringing[-_]contract|v3_bridge::projection|tool_result::ToolResult|Mutex<AgentRegistry>|static GLOBAL_TRUSTED" crates/
! cargo tree -p qaqh-core-vocab -i serde_json 2>/dev/null
! cargo tree -p qaqh-ringing-v3 -i serde_json 2>/dev/null

# 3. 全仓全目标编译与核心测试集
cargo check -j2 --workspace --all-targets
cargo test -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-tool-core -p qaqh-session -p qaqh-agent-runtime -p qaqh-runtime
cargo test -j2 -p qaqh-workspace --lib
cargo test -j2 -p qaqh-daemon --lib
```
