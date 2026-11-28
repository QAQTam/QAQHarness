# SPEC: P5-1 — 纯血新 SQLite（`schema=20`）、V3 `SessionOwner` 与工具 crate 脱钩旧契约

> **所属阶段**：`v4.10` 第 2 棒 · **前置要求**：`P5-0` 合入且 `handoff` 锚点就绪 · **下游交付**：`P5-2`
> **本切片职责**：① 彻底废除 `qaqh-session/src/db/schema.rs`（1,577 行）的 `schema 5..13` 迁移阶梯，建立纯血新库（`SCHEMA_VERSION = 20`）；② 将 `store.rs`（2,462 行）与 `owner.rs`（2,205 行）拆小为 `< 600` 行/文件的领域子模块；③ `SessionOwner` 直接广播 `qaqh_ringing_v3::SessionEvent`（零 `qaqh-ringing-contract` 依赖）；④ `qaqh-process-tools`、`qaqh-gitx`、`qaqh-subagent` 同步改用 `qaqh-core-vocab`，斩断对 `qaqh-ringing-contract` 的依赖。

---

## 1. Frozen Signatures（逐字冻结契约）

### 1.1 `crates/qaqh-session/Cargo.toml` 依赖切换
- **删除**：`qaqh-ringing-contract = ...`（普通依赖与 dev-dependencies 全部移除）；
- **接入**：`qaqh-core-vocab = { path = "../qaqh-core-vocab" }`、`qaqh-ringing-v3 = { path = "../qaqh-ringing-v3" }`、`postcard = { version = "1", default-features = false, features = ["use-std"] }`。

### 1.2 纯血 SQLite Schema 规范（`crates/qaqh-session/src/db/schema.rs`，严格 `< 600` 行）

```rust
pub const SCHEMA_VERSION: u32 = 20;
pub const MIN_SUPPORTED_SCHEMA: u32 = 20;
```

- **Fail-Closed 版本门禁**：`schema_version < 20`（含 5..13）或 `schema_version > 20` 一律返回 `DbError::UnsupportedSchema { found, expected: 20 }`，**禁止任何 `ALTER TABLE` / `migrate-on-read` 历史兼容性升级路径**。
- **`tool_calls` 表必须直接存储结构化状态与 V3 视图二进制载荷（禁止旧 `ToolResult` JSON 糊）**：
  ```sql
  CREATE TABLE tool_calls (
      call_id            TEXT PRIMARY KEY,
      turn_id            TEXT NOT NULL REFERENCES turns(turn_id),
      session_id         TEXT NOT NULL REFERENCES sessions(session_id),
      tool_name          TEXT NOT NULL,
      status             TEXT NOT NULL, -- 'pending'|'awaiting_interaction'|'running'|'cancelling'|'succeeded'|'failed'|'cancelled'|'indeterminate'
      args_json          TEXT,
      output_text        TEXT,
      output_content_id  TEXT,
      output_truncated   INTEGER NOT NULL DEFAULT 0,
      diff_text          TEXT,
      code_delta_blob    BLOB,          -- postcard(Option<CodeDeltaView>)
      metrics_blob       BLOB,          -- postcard(Option<ToolMetricsView>)
      effects_blob       BLOB,          -- postcard(Vec<ToolEffectView>)
      view_postcard      BLOB,          -- postcard(Option<ToolArtifactView>)
      failure_postcard   BLOB,          -- postcard(Option<ToolFailureView>)
      exec_session_id    TEXT,
      interaction_id     TEXT,
      started_at_ms      INTEGER NOT NULL,
      finished_at_ms     INTEGER
  );
  ```
- **核心表拆分**：沿领域保留全部业务表（`sessions`, `turns`, `blocks`, `tool_calls`, `exec_sessions`, `interactions`, `session_contents`, `workspaces`, `workspace_sessions`, `session_goals`, `team_tasks`, `team_task_dependencies`, `team_task_artifacts`, `team_task_acceptance`, `session_todos`, `session_todo_state`, `paired_devices`, `command_receipts`, `quota_reservations`），但**严禁新建 `outcome_json` 之类非类型化黑洞字段存储新业务，所有回放投影事实走强类型列或 `postcard` BLOB**。

### 1.3 `crates/qaqh-session/src/db/` 与 `owner/` 模块拓扑（每文件非测试代码 `< 600` 行）

- `db/mod.rs`、`db/schema.rs`、`db/sessions.rs`、`db/turns.rs`、`db/timeline.rs`、`db/tool_calls.rs`、`db/exec_sessions.rs`、`db/interactions.rs`、`db/view.rs`（`qaqh_ringing_v3::SessionSnapshot` / `TranscriptPage` 直接生成入口）；
- `owner/mod.rs`、`owner/directory.rs`、`owner/pump.rs`、`owner/lifecycle.rs`、`owner/tool_lifecycle.rs`、`owner/events.rs`：
  - `SessionOwner::subscribe_v3(&self)` / `attach_after(&self, after_seq: Option<u64>) -> AttachResult<qaqh_ringing_v3::SessionEventFrame>`；
  - 保留 **单调 `seq` + 原子回放尾订阅不变量**（回放尾部与实时广播无缝衔接，不丢帧、不乱序）。

### 1.4 工具 crate 脱钩清单
- `crates/qaqh-process-tools/Cargo.toml`、`crates/qaqh-gitx/Cargo.toml`、`crates/qaqh-subagent/Cargo.toml` 移除 `qaqh-ringing-contract`，改从 `qaqh-core-vocab` 引入 `ExecSessionState` / `ExecStopReason` / `ExecOutputSource` / `WorktreeView` / `WorktreeBindingView` / `GitSnapshot` / `GoalStatus` / `AgentPath` / `InterAgentEnvelope` 等。

---

## 2. Field-Level Dataflow Matrix（禁止占位）

| 目标字段 | 权威来源 | 禁止占位值 | 消费方 |
|---|---|---|---|
| `tool_calls.view_postcard` | `postcard::to_stdvec(&settlement.view)` | 禁止在 `ToolSettlement` 中省略 `view` 而写恒定 `None` | `db::view::get_session_snapshot`、`P5-4` `v3_bridge` |
| `tool_calls.failure_postcard` | `postcard::to_stdvec(&settlement.failure)`（已通过 `project_v3_failure` 脱敏） | 禁止写入 `internal_cause_chain`；禁止丢弃真实 `code`/`retryable` | `db::view`、`P5-2`、`qaqh-gpui` |
| `SessionEvent::ToolCallUpdated.call` | 由 `ToolSettlement` 直接构建 `qaqh_ringing_v3::ToolCallView` | 禁止中转 `qaqh_ringing_contract::ToolCallView` | `SessionOwner` 订阅流、`P5-4` `v3_bridge` |
| `AttachResult.replay` | 从内存环形回放尾或 SQLite 事务一致读出 | 禁止放宽 `gap == true` 静默继续 | `v3_server` 回放尾不变量守卫 |

---

## 3. Hard File & Dependency Boundaries

- **允许修改白名单**：
  - `crates/qaqh-session/**`
  - `crates/qaqh-process-tools/**`
  - `crates/qaqh-gitx/**`
  - `crates/qaqh-subagent/**`
  - **过渡期薄适配（仅限让 `agent-runtime` / `runtime` / `v3_bridge` 继续编过，禁止新增兼容库，将在 `P5-2`–`P5-4` 删除）**：仅允许在 `qaqh-agent-runtime` / `qaqh-runtime` / `qaqh-daemon` 调用 `qaqh_session` 的极少数边界做临时对齐，但不得扩展 `qaqh-ringing-contract`。
- **规模红线**：
  - `crates/qaqh-session/src/db/**/*.rs` 与 `crates/qaqh-session/src/owner/**/*.rs` **每一个文件非测试代码必须严格 `< 600` 行**（彻底消灭 `2,462` 行 `store.rs` 与 `2,205` 行 `owner.rs`）。
- **依赖清零红线**：
  - `qaqh-session`、`qaqh-process-tools`、`qaqh-gitx`、`qaqh-subagent` 四家 `Cargo.toml` 与源码对 `qaqh-ringing-contract` **恒为 0 引用**。

---

## 4. Red → Green Test Contract（不可弱化断言）

1. **`legacy_schema_13_is_rejected_fail_closed`**：构造 `schema_version = 13` 的旧 `qaqh.db` 文件并打开 `OwnerDirectory::open`，必须返回 `Err(DbError::UnsupportedSchema { found: 13, expected: 20 })`，绝不触发静默建新库或 `migrate-on-read`。
2. **`tool_call_view_and_failure_roundtrip_through_sqlite_snapshot`**：写入带非空 `ToolArtifactView::FileMutation`（含 `lines_added`/`diff`）与失败态带 `ToolFailureView`（`code="permission_denied"`、`retryable=false`）的回合；关闭重开 DB 后调用快照读取，断言取回的 `ToolCallView.view` 与 `ToolCallView.failure` **逐字段与写入前相等**。
3. **`owner_attach_after_is_atomic_with_v3_events`**：并发发送连续 `SessionEvent::AnswerDelta` 与 `ToolCallUpdated` 时调用 `attach_after`，验证 replay + live 严格连续递增 `seq`（无缺口、无重复、不漏帧）。
4. **`backward_pagination_rejects_stale_timeline_epoch`**：在 `truncate_from_turn` 递增 `timeline_epoch` 后使用旧 `epoch` 调分页接口，必须返回 `StaleCursor` 错误。

---

## 5. Escalation Triggers & Handoff Exit Criteria

### 越界停机条件
1. 发现某高频生产路径仍需往 `db` 写回 `qaqh_types::ToolResult` 结构且无法通过 `ToolSettlement`（`view`/`failure`/`output_text`）表达；
2. `store.rs` 或 `owner.rs` 拆分后任一生产源文件超过 `600` 行非测试代码；
3. 发现下游 `qaqh-agent-runtime` 或 `qaqh-runtime` 需要比预期更深的重写才能编译（若只是接口签名对齐未入预期，须立刻暂停确认）。

### Handoff 交付必填
- `SCHEMA_VERSION = 20` 的 DDL 摘要与模块清单；
- `SessionOwner` 广播 `v3::SessionEvent` 与 `ToolSettlement` 新签名精确列表（供 `P5-2` 状态机对接 `SessionSink`）。

---

## 6. Machine Verification Script

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 四家 crate 对 qaqh-ringing-contract 零引用
! rg -n "qaqh[-_]ringing[-_]contract" crates/qaqh-session crates/qaqh-process-tools crates/qaqh-gitx crates/qaqh-subagent

# 2. 禁止残留 schema 5..13 迁移分支
! rg -n "MIN_SUPPORTED_SCHEMA.*=.*5|upgrade_.*_to_|tool_calls_v6" crates/qaqh-session/src/

# 3. 单文件非测试行数 < 600 检查
python3 - <<'PY'
import glob, sys
bad = []
for pat in ["crates/qaqh-session/src/db/**/*.rs", "crates/qaqh-session/src/db/*.rs", "crates/qaqh-session/src/owner/**/*.rs", "crates/qaqh-session/src/owner/*.rs"]:
    for p in glob.glob(pat, recursive=True):
        lines = open(p).read().splitlines()
        cut = next((i for i, l in enumerate(lines) if l.strip().startswith("#[cfg(test)]")), len(lines))
        if cut >= 600:
            bad.append((p, cut))
if bad:
    print("FAIL >= 600 non-test lines:", bad)
    sys.exit(1)
print("OK: all db/owner modules < 600 non-test lines")
PY

# 4. 定向测试 & 全工作区检查
cargo test -j2 -p qaqh-session -p qaqh-process-tools -p qaqh-gitx -p qaqh-subagent
cargo check -j2 --workspace --all-targets
```
