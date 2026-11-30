# SPEC: P7-1 — 清剿生产路径 `thread::sleep` 轮询与 3s 僵尸回执巡检

> **所属阶段**：`v4.13` 第 2 棒 · **前置要求**：`P7-0` 绿灯 · **下游交付**：`P7-2`（多胞胎 DTO 归一与处置 `ModelToolPlan`）
> **工作区**：`../qaqh-wt-v4.13`（分支 `refactor/v4.13-single-bus-dedup-and-turn-trunk`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §五 `P7-1` · **架构 ADR**：[ADR-0056](../../../adr/0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md) §2.2

---

## 1. 勘察基线（`main @ 14ec6404` 实码全量清点）

1. **已提前达标项（实码核验，无需返工）**：
   - `crates/qaqh-session/src/db/read_pool.rs`：已采用 `Condvar`（`released.notify_one()`），100ms/40ms `sleep` 仅位于 `#[cfg(test)]` 单测；
   - `crates/qaqh-ringing-runtime/src/pairing.rs:98` 与 `crates/qaqh-tool-core/src/tool_api/context.rs:302`：均位于测试代码。
2. **待物理删除的定时巡检**：
   - `crates/qaqh-daemon/src/server.rs:123-147`：每 3 秒锁一次 `Arc<Mutex<PendingCommandStore>>` 的 `warn_stale_running` 后台任务；核查 `PendingCommandStore::warn_stale_running` 若无其他调用者则一并物理删除。
3. **生产路径非测试 `std::thread::sleep` 全量清单（21 处，不含 example/fixture/poc）**：
   - **必须替换为事件驱动 / 异步唤醒（4 处）**：
     1. `crates/qaqh-oauth-core/src/loopback.rs:115`（`ACCEPT_POLL = 20ms` 同步 non-blocking `TcpListener::accept` 轮询）；
     2. `crates/qaqh-runtime/src/registry/mod.rs:156`（`PROBE_POLL = 10ms` 探测轮询）；
     3. `crates/qaqh-runtime/src/shell/mod.rs:453`（`SHELL_EXIT_POLL = 100ms` 退出轮询——若跨平台 `portable_pty` 无阻塞 `wait` 事件且需响应 cancel，则拆清退出条件或登记白名单）；
     4. `crates/qaqh-dsaccount/src/manager.rs:447`（后台撤销重试退避——用可取消等待或评估是否登记为 `ALLOW-POLL` 退避，绝不无条件睡死）。
   - **OS 级必然等待（需逐条审计：能改 `Condvar`/事件则改，不可消除的必须标 `// ALLOW-POLL: <原因>`，共 15 处）**：
     - `crates/qaqh-process-tools/src/process_registry.rs`（L530、L571、L1021）
     - `crates/qaqh-process-tools/src/exec_session/manager.rs`（L194、L907、L1002、L1032、L1146、L1394、L1494、L1774）
     - `crates/qaqh-process-tools/src/exec_session/resource_guard.rs`（L950）
     - `crates/qaqh-process-tools/src/exec/pipe.rs`（L62、L106）
     - `crates/qaqh-process-tools/src/exec/pty_exec.rs`（L121）
     - `crates/qaqh-process-tools/src/exec/sbx_bypass.rs`（L367）
     - `crates/sbx-cli/src/win.rs`（L833）

---

## 2. 冻结目标架构与改造规范

### 2.1 删除 3s 僵尸回执巡检
- 删除 `crates/qaqh-daemon/src/server.rs:123-147` 整个 `tokio::spawn` 3 秒 `warn_stale_running` 任务块；
- 检查 `crates/qaqh-ringing-runtime/src/pending_store.rs` 中的 `warn_stale_running` 及其死辅助状态：若全仓 0 生产调用者，同步物理删除（避免产生 `dead_code` 警告或留空壳）。

### 2.2 消除应用层 `thread::sleep` 轮询
1. **`qaqh-oauth-core/src/loopback.rs`**：
   - 将同步 `TcpListener::set_nonblocking(true)` + `sleep(20ms)` 改为无忙等实现（例如使用当前阻塞等待 + `SO_RCVTIMEO` / 自连唤醒哨兵，或将回环监听切到 `tokio::net::TcpListener` + `tokio::select!` 取消/超时信号）；
   - 保持 `qaqh-siwc` 与 `qaqh-dsaccount` 全部回环登录/取消/超时单测绿灯，且取消响应延迟 `< 20ms`。
2. **`qaqh-runtime/src/registry/mod.rs`**：
   - 核查 L156 `PROBE_POLL` 所在探针循环，改为子进程退出事件 / `Condvar` 通知或 `Child::wait_timeout` 无忙等实现；若确为 OS 限制则走白名单。
3. **`qaqh-runtime/src/shell/mod.rs`**：
   - 核查 L453 `SHELL_EXIT_POLL`：优先利用 PTY EOF / `try_wait` + `Condvar`/通知收口；若 `portable_pty` 在跨平台下无阻塞 `wait` 可取消接口，最小化轮询面并登记 `// ALLOW-POLL: portable_pty cross-platform child exit wait without cancellable fd`。
4. **`qaqh-dsaccount/src/manager.rs:447`**：
   - 后台撤销线程重试退避改为 `Condvar::wait_timeout`（响应退出信号）或显式登记 `// ALLOW-POLL: remote token revoke exponential backoff on dedicated thread`。

### 2.3 `// ALLOW-POLL:` 机器静态白名单规范（为 `v4.15 HS-01` 铺路）
- 凡经审计确属 OS 级不可避免轮询（PTY/pipe 非阻塞读、Win32/cgroup 进程收尸、子进程退出探测）的 `std::thread::sleep`，**必须**在同行的行尾或紧邻前一行写明：
  ```rust
  // ALLOW-POLL: <简洁英文/中文原因，说明为何无 OS 事件原语>
  ```
- **硬红线**：除 `examples/`、`fixture.rs`、`#[cfg(test)]` 与 `qaqh-ffi`/`qaqh-harmony-napi` 外，全仓生产代码中**不得存在任何未带 `// ALLOW-POLL:` 登记的 `std::thread::sleep`**。

---

## 3. 允许修改白名单

- `crates/qaqh-daemon/src/server.rs`
- `crates/qaqh-ringing-runtime/src/pending_store.rs`（及关联边界测试）
- `crates/qaqh-oauth-core/{Cargo.toml, src/loopback.rs}`
- `crates/qaqh-dsaccount/src/manager.rs`
- `crates/qaqh-runtime/src/{registry/mod.rs, shell/mod.rs}`
- `crates/qaqh-process-tools/src/{process_registry.rs, exec_session/manager.rs, exec_session/resource_guard.rs, exec/pipe.rs, exec/pty_exec.rs, exec/sbx_bypass.rs}`
- `crates/sbx-cli/src/win.rs`
- `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md`（仅回填 §九 `P7-1` 台账行）

---

## 4. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. warn_stale_running 物理清零
! rg -n 'warn_stale_running' crates/

# 2. 生产代码零未登记 thread::sleep（每处必须同行或上一行含 ALLOW-POLL:）
python3 - <<'EOF'
import os
violations = []
for root, _, files in os.walk("crates"):
    if any(ex in root for ex in ("qaqh-ffi", "qaqh-harmony-napi", "/tests", "/examples", "security-audit")):
        continue
    for fn in sorted(files):
        if not fn.endswith(".rs") or "test" in fn or fn == "fixture.rs":
            continue
        p = os.path.join(root, fn)
        lines = open(p, encoding="utf-8").read().splitlines()
        prod_end = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
        for i in range(prod_end):
            if "thread::sleep" in lines[i]:
                prev = lines[i - 1] if i > 0 else ""
                if "ALLOW-POLL:" not in lines[i] and "ALLOW-POLL:" not in prev:
                    violations.append(f"{p}:{i+1}: {lines[i].strip()}")
if violations:
    raise SystemExit("UNREGISTERED PROD thread::sleep:\n" + "\n".join(violations))
print("PASS: all prod thread::sleep eliminated or registered with ALLOW-POLL")
EOF

# 3. 编译与受影响测试套件全绿
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-oauth-core -p qaqh-siwc -p qaqh-dsaccount -p qaqh-ringing-runtime -p qaqh-process-tools -p qaqh-runtime --lib
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```
