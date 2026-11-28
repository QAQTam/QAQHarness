# SPEC: P5-3 — Per-Root Actor 消除 `Mutex<AgentRegistry>` 与显式 `TrustedFolderStore`

> **所属阶段**：`v4.10` 第 4 棒 · **前置要求**：`P5-2` 合入（`SessionLoop` 对外句柄稳定）· **下游交付**：`P5-4`
> **本切片职责**：① 在 `crates/qaqh-runtime/` 用 `RootDirectory` + 每根会话树独占异步 `RootActor` 替换中央 `Arc<Mutex<AgentRegistry>>`（彻底根除 `L-01` 锁争用）；② 清除 `crates/qaqh-workspace/src/authorization.rs:515` 的进程全局 `static GLOBAL_TRUSTED`，改为由 `QaqhService` 持有的显式 `TrustedFolderStore` 并随 `ToolPolicySnapshot` 下传。

---

## 1. Frozen Signatures（逐字冻结契约）

### 1.1 Per-Root Actor 模型（`crates/qaqh-runtime/src/actors/`，单文件 `< 600` 行）

```rust
// actors/directory.rs
pub struct RootDirectory {
    roots: RwLock<HashMap<qaqh_core_vocab::SessionId, RootHandle>>,
    owners: Arc<qaqh_session::owner::OwnerDirectory>,
    exec_sessions: Arc<qaqh_agent_runtime::ExecSessionManager>,
    trusted_folders: Arc<qaqh_workspace::TrustedFolderStore>,
    tool_hosts: Arc<crate::tool_hosts::SessionToolHosts>,
}

// actors/root_actor.rs
#[derive(Clone)]
pub struct RootHandle {
    root_id: qaqh_core_vocab::SessionId,
    tx: tokio::sync::mpsc::Sender<RootMsg>,
    /// 纯内存只读活动快照（供 `session.activity` / `is_loaded` / `is_tool_surface_frozen` 无阻塞亚毫秒读）。
    activity: Arc<RwLock<RootActivitySnapshot>>,
}

pub enum RootMsg {
    EnsureLoaded { session_id: String, reply: oneshot::Sender<Result<(), String>> },
    SendRinging { session_id: String, env: RingingWorkerCommandEnvelope, reply: oneshot::Sender<QaqhResult<()>> },
    SpawnSubagent { opts: SubagentSpawnRequest, reply: oneshot::Sender<QaqhResult<SpawnedSubagentInfo>> },
    OnTurnTerminal(qaqh_agent_runtime::session_loop::TurnTerminalNotice),
    ReloadConfig { session_id: String, reply: oneshot::Sender<Result<(), String>> },
    UnloadSessionTree { reply: oneshot::Sender<()> },
    Shutdown,
}
```

- **单根串行不变量**：一棵根会话树（root + 所有子代）仅归属一个 `RootActor` Tokio task；父子血缘、配额 `QuotaLedger`、子代理回传路由与后序 unload 在该 Actor 内部无锁推进；不同根树之间 **0 共享互斥锁**。
- **跨层解耦**：[crates/qaqh-runtime/src/service.rs](../../../../crates/qaqh-runtime/src/service.rs) 移除 `registry: Arc<Mutex<AgentRegistry>>` 字段，替换为 `roots: Arc<RootDirectory>`；除读/写 SQLite 外，任意跨 root RPC 不得阻塞另一棵 root。

### 1.2 显式 `TrustedFolderStore`（取代 `static GLOBAL_TRUSTED`）

```rust
// crates/qaqh-workspace/src/permission/trusted.rs（或 authorization.rs 提取）
#[derive(Debug, Clone, Default)]
pub struct TrustedFolderStore {
    inner: Arc<RwLock<crate::permission::TrustedFolderSet>>,
}

impl TrustedFolderStore {
    pub fn load_default() -> Self;
    pub fn snapshot(&self) -> HashSet<PathBuf>;
    pub fn trust(&self, dir: &Path) -> Result<(), String>;
}
```

- 物理删除 `crates/qaqh-workspace/src/authorization.rs` 中的 `static GLOBAL_TRUSTED` 与进程级全局读写函数（或仅保留纯无状态解析辅助函数 `load_persisted_trusted_folders()`）；`QaqhService` 持有唯一实例 `trusted_folders: Arc<TrustedFolderStore>`，装配会话与持久化授权（`"persistent"` scope）时显式调用 `trusted_folders.trust(&dir)` 并同步刷新该根树策略快照。

---

## 2. Field-Level Dataflow Matrix（禁止占位）

| 目标状态 / 通道 | 权威来源 | 禁止占位值 | 消费方 |
|---|---|---|---|
| `RootActivitySnapshot` | 每次 `RootActor` 处理 `Start/TurnTerminal/Loaded/Unloaded` 时原位刷新 | 禁止每次 `session.activity` 发阻塞消息卡等磁盘 IO | `QaqhService::session_activity`、`list_sessions` |
| `is_tool_surface_frozen(session_id)` | 从对应 `RootHandle.activity` 中的 per-session `frozen` 布尔快照原子读取（与 `SessionLoop::is_tool_surface_frozen` 同源写入） | 禁止恒返 `false` 绕开首回合冻结闸 | `ensure_tool_surface_mutable` |
| `ToolPolicySnapshot.trusted_dirs` | `trusted_folders.snapshot()` 与会话内存 `session_trust` 合并 | 禁止回读静态全局 `GLOBAL_TRUSTED` | `WorkspaceToolPort::precheck` / `execute` |

---

## 3. Hard File & Dependency Boundaries

- **允许修改/新增白名单**：
  - `crates/qaqh-workspace/src/{authorization.rs, permission/**, lib.rs}`
  - `crates/qaqh-runtime/src/{service.rs, actors/**, registry/**, tool_hosts.rs, lib.rs}` 与 `crates/qaqh-runtime/tests/**`
  - 若 `qaqh-agent-runtime` 需要接收 `Arc<TrustedFolderStore>`（在持久 `"persistent"` scope 时写 `store.trust(...)`），仅加窄字段，不改状态机。
- **清零红线**：
  - `rg -n "Mutex<AgentRegistry>|static GLOBAL_TRUSTED" crates/` **恒为 0**；
  - `crates/qaqh-runtime/src/actors/*.rs` 每文件非测试代码 `< 600` 行。

---

## 4. Red → Green Test Contract（不可弱化断言）

1. **`cross_root_isolation_root_a_blocking_never_stalls_root_b`（核心 `L-01` 反证）**：
   - 在隔离目录创建 Root A 与 Root B；让 Root A 通过挂起的测试 `EnsureLoaded`/阻塞操作持有其 `RootActor` 超过 `300ms`；期间向 Root B 发送 `session.list`、`session.activity` 与 `SendRinging`，断言 Root B 全部响应耗时 `< 20ms`（旧 `Mutex<AgentRegistry>` 必红，新 Per-Root Actor 必绿）。
2. **`trusted_folder_store_isolated_per_service_instance`**：在同一进程构造两份 `TrustedFolderStore` 实例 A 与 B，向 A 调用 `trust(dir_a)`，断言 B 绝不感知 `dir_a` 且拒绝无授权访问（旧 `GLOBAL_TRUSTED` 全局串台必红）。
3. **现有 `qaqh-runtime` 全部护栏不降级**：`list_sessions_does_not_hold_registry_lock_across_db_io`、`tool_surface_freeze_rpc`、`tool_surface_schema_shape` 全绿。

---

## 5. Escalation Triggers & Handoff Exit Criteria

### 越界停机条件
1. 发现某跨 root 查询必须持锁阻塞才能保证一致性，且无法通过 per-root `activity` 快照解决；
2. 子代理级联 `cancel_subagent_children` / `UnloadSessionTree` 与 `RootActor` channel 出现死锁闭环；
3. 同一编译/并发测试失败超过 2 轮。

### Handoff 交付必填
- `RootDirectory` / `RootHandle` 在 `QaqhService` 中的方法列表；
- `qaqh-runtime` 中 `qaqh-ringing-contract` 剩余最后几处依赖清单（供 `P5-4` 最终清理）。

---

## 6. Machine Verification Script

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 中央 AgentRegistry 互斥锁与静态 GLOBAL_TRUSTED 物理清零
! rg -n "Mutex<AgentRegistry>|static GLOBAL_TRUSTED" crates/

# 2. 新增 actors 模块单文件非测试 < 600 行
python3 - <<'PY'
import glob, sys
for p in glob.glob("crates/qaqh-runtime/src/actors/*.rs"):
    lines = open(p).read().splitlines()
    cut = next((i for i, l in enumerate(lines) if l.strip().startswith("#[cfg(test)]")), len(lines))
    assert cut < 600, f"{p}: {cut} lines >= 600"
print("OK: all runtime/actors modules < 600 non-test lines")
PY

# 3. 回归验证
cargo test -j2 -p qaqh-workspace --lib
cargo test -j2 -p qaqh-agent-runtime -p qaqh-runtime
cargo check -j2 --workspace --all-targets
```
