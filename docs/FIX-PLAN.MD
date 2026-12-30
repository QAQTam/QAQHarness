# Windows 沙箱自检挂死、用户残留与工具链/审批修复指南

> **文档状态**: 方案已拍板（P0-2 方案 A、P1-5 方案 B），待实施（本文档不包含代码变更）
> **已拍板决策**: `2026-12-30` — **P0-2 采用方案 A**（steps 0–4 通过后先行签发单层证明并释放 `ProbeDirs`，步骤 5 带超时异步/后置实测并按 `run_id`/`generation` 原子升级双层证明）；**P1-5 采用方案 B**（支持系统级共享只读 Rust 工具链目录 + 可写 `<scratch>\cargo`）
> **基线环境**: Windows 11 Pro 26H2 (`Build 26340.10280`, x86_64) · `IsolationSession` / `IsoSessionCore` 均 `RUNNING` · `niugit 2.56.0.windows.4.niugit`
> **关联 ADR**: [ADR-0080](adr/0080-windows-mxc-execution-layer-and-linux-freeze.md)（已实施）、[ADR-0073](adr/0073-unclassified-auto-allow-and-admission-order.md)（已实施）、[ADR-0090](adr/0090-windows-agentic-account-and-layered-sandbox.md)（已实施，需在实施本指南时同步补充本轮修订与未验项）

---

## 1. 问题总览与优先级矩阵

| ID | 优先级 | 问题现象 | 根因定位 | 关键涉及文件 |
| --- | --- | --- | --- | --- |
| **P0-1** | **P0** | 自检永久卡在 83%，`qaqh` 线程与优雅停机可能无限阻塞 | WinRT `IAsyncOperation::join()` 无超时，阻塞在 `stop_session` / `remove_user` | `core/crates/qaqh-sandbox/src/win_iso/winrt_ops.rs`、`session.rs` |
| **P0-2** | **P0** | 可选步骤 5 卡死导致 `EnforcementProof` 永不签发、全部命令退回 `user_approved`、前端冻在 `检测中 83%` | 步骤 5 在 `finish_mxc_run()` 前同步执行；前端 `MAX_POLLS=80`（20s）后停止轮询且无超时提示 | `core/crates/qaqh-sandbox/src/mxc/preflight/mod.rs`、`preflight/guard.rs`、`enforcement.rs`、`desktop/crates/qaqh-gpui-shell/src/sandbox_ui.rs` |
| **P0-3** | **P0** | Preflight 创建的 `AgentUser`（`Y2-E7`/`R3-F4`/`D7-U3`/`C8-P2`）永不自愈回收 | ① preflight 用私有临时 WAL，启动回收只扫 `default_wal_path()`；② `shutdown()` / `teardown_best_effort()` / `recover_orphans()` 在 `remove_user` 失败时仍无条件删 WAL；③ `Drop` 吞掉错误 | `core/crates/qaqh-sandbox/src/win_iso/mod.rs`、`session.rs`、`acl_ledger.rs` |
| **P0-4** | **P0** | 会话关闭/删除/空闲卸载后 `AgentUser` 与临时目录不释放；预检未过仍创建双层账户 | `release_session_process_state()` 未调用 `evict_session()`；`should_use_layered_pty()` 未门禁 `enforcement_proof()` | `core/crates/qaqh-engine/src/service.rs`、`core/crates/qaqh-tool-exec/src/exec_session/iso_pty_session.rs` |
| **P1-1** | **P1** | 无害只读 `cat ... \| head -60` 弹窗显示红色「高风险」且误报「sandbox not enforced / full user privileges」 | `summarize_permission_action()` 把“缺少证明”与“无沙箱裸跑”混为一谈；`classify_risk()` 对所有 `Exec` 一刀切返回 `High`；未显示 `allow_network=true` 状态 | `core/crates/qaqh-tools/src/permission/permission.rs`、`workspace/authorization.rs`、`core/crates/qaqh-engine/src/session_interaction.rs`、`desktop/crates/qaqh-gpui-session/src/permission_card.rs` |
| **P1-2** | **P1** | 沙箱内 `TMP`/`TEMP` 指向不存在的 `Packages\sandbox.{GUID}\AC\Temp`，写入失败 | AppContainer/PSEC 重写了 `LOCALAPPDATA`/`TEMP`/`TMP`；`mxc/env.rs` 未设置 `TMPDIR`（且 `mxc_support.rs` 过滤掉了 `TMPDIR`） | `core/crates/qaqh-sandbox/src/mxc/env.rs`、`core/crates/qaqh-sandbox/src/win_iso/psec_pty.rs`、`core/crates/qaqh-tool-exec/src/exec/mxc_support.rs` |
| **P1-3** | **P1** | 沙箱内任意 `git` 命令报 `failed to stat '                               C:/Users/QAQTam/.qaqh/workspace': Permission denied`；且宿主 `.gitconfig` 被只读暴露 | ① 空 `.git` 占位导致向上查找越界到无 ACL 父目录；② 缺少 `GIT_CEILING_DIRECTORIES`；③ `GIT_CONFIG_GLOBAL` 指向含 `[safe]` 与 `gh.exe` credential helper 的宿主 `.gitconfig`；④ 31 空格是 `niugit` 自身格式化串 `failed to stat '%*s%s%s'` bug | `core/crates/qaqh-tool-exec/src/exec/mxc_support.rs`、`mxc_toolchain.rs` |
| **P1-4** | **P1** | 沙箱内 `python`/`python3` 不在 `PATH` | `mxc_toolchain.rs` 漏扫 Python Install Manager 目录 `%LOCALAPPDATA%\Python`（`bin` 与 `pythoncore-*`） | `core/crates/qaqh-tool-exec/src/exec/mxc_toolchain.rs` |
| **P1-5** | **P1** | 双层模式下 `cargo`/`rustup` 报 `could not create home directory` 且不可用 | `mxc_toolchain.rs` 将 `CARGO_HOME`/`RUSTUP_HOME` 指回不可写宿主目录；而 `iso_pty_session.rs` 的 `needs_host_ntfs_acl()` 刻意跳过 `.cargo\registry`/`.rustup\toolchains` | `core/crates/qaqh-tool-exec/src/exec/mxc_toolchain.rs`、`core/crates/qaqh-tool-exec/src/exec_session/iso_pty_session.rs` |
| **P2-1** | **P2** | 缺乏分段耗时日志，难区分 `StopSessionAsync` 与 `RemoveUserAsync` 卡死点 | `probe_layered_conpty_psec` 仅在超时/断言失败时输出耗时，正常/清理卡死无分段日志 | `core/crates/qaqh-sandbox/src/win_iso/mod.rs`、`session.rs`、`winrt_ops.rs` |
| **非 bug** | — | `git init` 无法创建 `.git/HEAD.lock` | **预期安全保护**：`TOP_LEVEL_PROTECTED` 将工作区顶层 `.git` 预建为空占位并放入 PSEC `fs_read_only`，阻止篡改 `.git/hooks`/`config`/`fsmonitor` | `core/crates/qaqh-sandbox/src/protected_paths.rs`、`mxc/plan.rs`（仅需澄清文档/报错提示，**不得弱化**） |
| **上游/外部** | — | `git` 错误信息路径前带 31 个空格 | `niugit 2.56.0.windows.4.niugit` 二进制含 `failed to stat '%*s%s%s'`，且 `len("C:/Users/QAQTam/.qaqh/workspace") == 31` | 外部 `niugit`；设置 `GIT_CEILING_DIRECTORIES` 可在非 git 工作区避免触发 |

---

## 2. 现场取证基线（供回归对比）

### 2.1 自检挂死与 `AgentUser` 残留证据

- **PID `1628`**（`22:42:32` 启动，截至 `22:48:02` 已运行 >5 分钟）：
  - 前 5 步总耗时 `2324 ms`（`3 + 14 + 647 + 355 + 1305`）。
  - `22:42:35.811` 创建 `qaqh-iso-preflight-1628-1798641755811`；`22:42:36.312`（`+501 ms`）写 `iso-wal.json`（`C8-P2`）；`22:42:37.443` 写 `ws\ok.txt`；`22:42:37.899`（`+2.088 s`）写 `ws\probe.txt`，6 项断言全部通过（`CONPTY_SIZE=100x30`、`IS_OUT_REDIR=False`、`TOKEN_LOW=True TOKEN_AGENT=True`、`WS_WRITE=ALLOWED`、`GIT_WRITE=DENIED`、`NET_443=DENIED`）。
  - `ws`/`scratch`/`bin` 的 `C8-P2` NTFS ACE **均已撤销**，`qwinsta` 中**已无 `C8-P2` 会话**；但 `iso-wal.json`、`qaqh-iso-preflight-1628-*`、`qaqh-mxc-preflight-1628-*`、`.qaqh-mxc-preflight-canary-1628-*.txt`、`C8-P2`（`S-1-5-32-586` / `ProfileList` / `C:\Users\C8-P2`）全部残留。
  - **历史复现**：`3180`/`X4-M3`（`12/29 10:09`）、`6668`/`Y2-E7`（`12/30 17:02`）、`2008`/`R3-F4`（`12/30 20:31`）、`20216`/`D7-U3`（`12/30 22:38`）均命中同一断点。其中 `Y2-E7` 与 `R3-F4` 的 `C:\Users\<name>` 已不存在，但仍留在 `S-1-5-32-586`、`Get-LocalUser` 与 `ProfileList`（`State=0x80000`）。
  - **活跃会话（勿误删）**：`N7-P6`（`22:44:09`）属于活跃会话 `ses_01MB3PGX9S2AETG1993ZKZYWJN`（`qwinsta` 会话 `23`，记录在 `%LOCALAPPDATA%\QAQHarness\iso-session-wal-v1.json`）。注意：所有 `AgentUser` 按设计本身就是 `Enabled=False`（ADR-0090 T1）。
  - **其他残留**：`qaqh-mxc-preflight-14876-1798520913992` + canary（无对应 `iso` 目录）；`12/27`、`12/28` 的两对 `qaqh-iso-bin-*` / `qaqh-iso-scratch-*`。
  - **副作用**：`audit.csv` 中 `22:44:11` 之后 `ses_01MB3PGX9S2AETG1993ZKZYWJN` 的 `exec_command` 全部为 `user_approved` 而非 `auto`。
- **未验证边界**：未对 PID `1628` 抓原生线程栈 / ETW trace，因此尚不能 100% 区分阻塞在 `StopSessionAsync` 尾段还是 `RemoveUserAsync` 内部（基于 `Y2-E7`/`R3-F4` 的 `C:\Users\*` 已消失而 SAM/`ProfileList` 仍在，`RemoveUserAsync` 为首要嫌疑）。

### 2.2 工具链与配置证据

- `C:\Users\QAQTam\.gitconfig`：**321 字节**（并非 0 字节），含 `[safe]` 与 `gh.exe` 的 `[credential "https://github.com"]` / `[credential "https://gist.github.com"]` helper。
- `C:\Users\QAQTam\.qaqh\workspace\ses_01MB3PGX9S2AETG1993ZKZYWJN\.git`：空目录（0 项）；父目录 `C:\Users\QAQTam\.qaqh\workspace` 无 `N7-P6` ACL；`winuxcmd\opt\niugit\mingw64\bin\git.exe` 含 `failed to stat '%*s%s%s'`；`len("C:/Users/QAQTam/.qaqh/workspace") == 31`。
- `N7-P6` ACL：`cargo\bin`、`cargo\config.toml`、`rustup\settings.toml`、`.gitconfig` **有** `N7-P6`；`.cargo`、`.cargo\registry`、`.rustup`、`.rustup\toolchains` **无** `N7-P6`。
- `qaqh-iso-scratch-8c4u7f\tmp` 存在，但 `qaqh-iso-scratch-8c4u7f\localappdata` 为空。
- 本机 Python 路径：`%LOCALAPPDATA%\Python\bin` 与 `%LOCALAPPDATA%\Python\pythoncore-3.15-64`（Python Install Manager），另有 `WindowsApps` 别名。

---

## 3. 工程约束与红线（实施前必读）

1. **守卫脚本**（`scripts/sandbox-b12-guard.sh`）：
   - `Windows.AI.IsolationSession` 与 `processmodel.dll` **只能**出现在 `core/crates/qaqh-sandbox/src/win_iso/`；
   - `mxc_sdk` **只能**出现在 `core/crates/qaqh-sandbox/src/mxc/policy.rs`；
   - 严禁生产代码调用 `icacls.exe`，必须继续使用 Win32 `SetSecurityInfo`；
   - 严禁引入 `CaptureDenialsMode::Allow`、`permissiveLearningMode`、`SpawnStdio::Inherit`、`available_tools_policy`、`user_profile_policy`、`temporary_files_policy`、`learning_mode: true`、`unwrap_or(true)`；
   - 严禁 `std::env::set_var` 出现在 `qaqh-sandbox/src/lib.rs`。
2. **零兼容层与 Fail-Closed**：
   - 修改函数签名（如 `summarize_permission_action`）时直接同步更新全部调用方，不留 `legacy_*` / wrapper；
   - 任何错误/超时都不得吞掉或伪造 `EnforcementProof`；不得回退无沙箱裸跑；
   - 不得为了修 `git init` 而放开 `.git` 的 `ReadOnlyDir` 保护。
3. **资源与工具链规则**：
   - 每次执行 `cargo` 前先跑 `scripts/cargo-guard.ps1`；
   - 定向 `-p <crate>` 测试，避免无谓全 workspace 构建；
   - 若涉及 `qaqh-protocol` 变更（如 P1-1 若新增字段），须单独评估 `PROTOCOL_REV` 与 ADR；推荐 P1-1 首版先不改协议。
4. **并发协作**：修改共享文件前先执行 `git fetch`，使用单个工作树或独立分支。

---

## 4. 逐项详细修复方案

### P0-1：WinRT `IAsyncOperation` 有界超时与分阶段诊断

**目标文件**：
- `core/crates/qaqh-sandbox/src/win_iso/winrt_ops.rs`（L547-L743）
- `core/crates/qaqh-sandbox/src/win_iso/session.rs`（L137-L185、L192-L251）
- `core/crates/qaqh-sandbox/src/win_iso/mod.rs`（`IsoErrorCode`、`probe_layered_conpty_psec`）

**根因**：`add_user`（L565）、`start_session`（L622）、`stop_session`（L646）、`remove_user`（L670）、`run_process`（L743）均直接调用无限阻塞的 `op.join()`。

**修复步骤**：

1. **新增统一辅助函数 `await_async_op<T>(op_name, op, timeout)`**（位于 `winrt_ops.rs`）：
   - 实施前先核对 `windows-future = "0.3"` 缓存源码确认精确 trait/方法签名（`SetCompleted`、`AsyncOperationCompletedHandler`、`GetResults`、`Cancel`、`AsyncStatus`）。
   - 用 `Arc<(Mutex<Option<AsyncStatus>>, Condvar)>` 配合 `SetCompleted` 回调，在 `Condvar::wait_timeout` 上等待：
     - **零轮询**，符合 `gate-6`（无需 `// ALLOW-POLL`）；
     - 回调被调用时写入 `status` 并 `notify_one()`；
     - 等待返回且状态为 `Completed` 时调用 `GetResults()`；
     - 状态为 `Error` / `Canceled` 时提取 `HRESULT` 并返回 `IsoError`；
     - **超时**时尝试调用 `op.Cancel()`（忽略 cancel 本身失败但打 warn 日志），并返回带 `op_name`、`timeout_ms`、`failing_stage` 的 `IsoError::with_diagnostics(IsoErrorCode::WinRtError, ...)`（或新增 `IsoErrorCode::Timeout`——注意检查所有 exhaustive match 调用方）。
   - **COM 生命周期注意**：若超时返回，回调闭包只持有 `Arc<(Mutex<...>, Condvar)>`，不借用栈变量，防止后续迟到回调引发 UAF。

2. **分操作超时预算**（基于 ADR-0090 亚秒级实测基线留足安全余量，并保留常量便于调优）：
   - `add_user`: `15s`
   - `start_session`: `15s`
   - `run_process`: `15s`（仅启动句柄返回，不等于子进程运行时间）
   - `stop_session`: `10s`
   - `remove_user`: `15s`

3. **在 `session.rs` 的 `shutdown()` / `teardown_best_effort()` / `recover_orphans()` 记录分阶段耗时**：
   - 分别计时并 `log::info!` / `log::warn!` 输出：`revoke_sid_ace`（逐路径）、`stop_session`、`remove_user`、`remove_wal_entry`。
   - 这样一旦 Windows `26340` 再次在 cleanup 中卡住，日志会立即精确指出卡在 `stop_session` 还是 `remove_user` 以及耗时。

4. **Red → Green 验证**：
   - 在 `winrt_ops.rs` 增加单测：构造一个永不完成的 stub/fake waitable（或抽出纯逻辑 `wait_with_deadline`）验证超时必定返回 `Err` 且迟到通知不 panic；
   - 真机运行 `windows_layered_iso_psec`，确认 `stop_session`/`remove_user` 正常耗时日志落地。

---

### P0-2：解耦可选步骤 5，修复 `EnforcementProof` 签发阻塞与前端 20s 冻屏

**目标文件**：
- `core/crates/qaqh-sandbox/src/mxc/preflight/mod.rs`（L318-L376）
- `core/crates/qaqh-sandbox/src/preflight/guard.rs`（`finish_mxc_run`、`execute_guarded`）
- `core/crates/qaqh-sandbox/src/enforcement.rs`（`settle_mxc_run`）
- `core/crates/qaqh-sandbox/src/win_iso/mod.rs`（`probe_layered_conpty_psec`）
- `desktop/crates/qaqh-gpui-shell/src/sandbox_ui.rs`（L26-L27、L129-L145、L183-L205）

**已拍板决策（2026-12-30）：采用方案 A**。

**方案对比留痕**：
- **方案 A（已选定）**：steps 0–4 通过后**立刻**调用 `finish_mxc_run(run_id, WindowsProcessContainer, { write: true, read: true, network: network_verified, pty: false })` 并**显式 `drop(dirs)`**（立即清理 `qaqh-mxc-preflight-*` 和 `%USERPROFILE%` canary），随后在同一轮或独立工作线程中跑可选的步骤 5（受 P0-1 超时保护 + 总预算 e.g. `35s`）：
  - 若步骤 5 通过且 `enforcement_proof()` 仍属于当前 `run_id` / `generation`（防止重跑竞争），原子升级报告与证明为 `WindowsLayeredIsolationPsec` + `pty_verified = true`；
  - 若步骤 5 超时或失败，将步骤 5 记为 `Warning` 并保留已签发的单层 `WindowsProcessContainer` 证明（`pty_supported = false`）。
- **方案 B（未采纳）**：保持顺序不变，仅依赖 P0-1 超时确保步骤 5 最多 ~35s 内必退出。缺点：冷启动前 35s 内日常命令仍全部退回 `user_approved`。

**方案 A 的实现细节与不变量**：
1. **`enforcement.rs` 安全性**：新增 `pub(crate) fn promote_mxc_pty(run_id: &str, generation: u64)`，仅当 `state.current` 存在且 `current.run_id == run_id && current.generation == generation && current.backend == SandboxBackend::WindowsProcessContainer && current.write_verified && current.read_verified` 时，将其替换为 `WindowsLayeredIsolationPsec`（保留原 `network_verified` 与 `run_id`/`generation`，设 `pty_verified = true`）。**不得**在已撤销、已失败或已开始新一轮的情况下升级。
2. **状态机契约**：steps 0–4 完成后 `state` 已变为 `Completed`（用户可立即享受自动放行，顶部写隔离/网络隔离胶囊立刻变绿），步骤 5 保持 `Running`（UI 在步骤 5 行继续显示 spinner 与「可选双层探测中…」），并在完成后更新 `effective_backend`/`pty_supported`。
   - 核查 `preflight::start(false)` 幂等逻辑：步骤 5 运行中若用户点击「重新检测 (`force=true`)」，新一轮 `begin_run()` 会递增 `generation`，旧步骤 5 完成后因 `run_id`/`generation` 不匹配自动丢弃结果，不会覆盖新报告。
   - **重要并发控制**：如果 `force=true` 触发了新一轮，应避免两个 `probe_layered_conpty_psec` 并发争抢 `IsolationSession`；可用一个轻量的 `AtomicBool`（如 `LAYERED_PROBE_IN_FLIGHT`）或 `Mutex<()>` 串行化/拒绝重叠启动。
3. **检查 `probe_layered_conpty_psec` 内部清理顺序与 `reader.join()` 阻塞风险**：
   - 当前 [win_iso/mod.rs](file:///d:/QAQHarness/core/crates/qaqh-sandbox/src/win_iso/mod.rs#L357) 在 `wait_for_exit` 返回后直接 `reader.join()`（无超时）。若子孙进程意外继承了 stdout 管道句柄未关闭，`reader.join()` 也会挂住。
   - 修复：在 `session.shutdown()` 前对 `reader` 使用有界等待（或先关闭/终止残留句柄再 join，或使用 `mpsc::channel::recv_timeout` 等待 reader 完成标志），防止管道句柄泄漏导致卡死。
   - 同时保留 `Cleanup::drop` 的有界重试，但对最终仍删除失败打 `log::warn!`（不再静默吞错）。
4. **前端 `sandbox_ui.rs` 修复**：
   - 适当放宽轮询预算（例如 `MAX_POLLS = 240` → 60s，覆盖冷启动慢机），且当 `poll_count >= MAX_POLLS` 时**不要静默返回 `None` 冻结在 `检测中 83%`**，而是转入低频 `WATCH_INTERVAL`（如 2s）并在卡片顶部展示提示：「自检耗时超出预期，仍在等待后台收敛；可点击重新检测重试。」
   - 当 `report.state == Completed` 且 `steps` 中存在 `step.status == Running`（采用方案 A 时），卡片标题可显示「基础隔离已就绪（双层探测中…）」，`写隔离`/`网络隔离` 胶囊正常显示「已实测」。

5. **Red → Green 验证**：
   - 单元测：`enforcement.rs` 测试 `promote_mxc_pty` 在 `generation` 不匹配、`Failed`、重跑后均 Fail-Closed 拒绝升级；
   - 单元测：`sandbox_ui.rs` 测试 `refresh_delay` 在超过快速轮询上限后仍降频观察并提示超时，且支持 `Completed + optional step Running` 投影。

---

### P0-3：统一 WAL 账本与修正清理失败时的数据丢失 bug

**目标文件**：
- `core/crates/qaqh-sandbox/src/win_iso/mod.rs`（L237）
- `core/crates/qaqh-sandbox/src/win_iso/session.rs`（L137-L185、L192-L251）
- `core/crates/qaqh-sandbox/src/win_iso/acl_ledger.rs`（`upsert_wal_entry`、`remove_wal_entry`、`revoke_sid_ace`）

**根因**：
1. `probe_layered_conpty_psec()` 用 `base.join("iso-wal.json")`，导致 `recover_orphans_on_startup()` 永远看不到 preflight 孤儿。
2. `shutdown()`、`teardown_best_effort()`、`recover_orphans()` 在 `stop_session()` 或 `remove_user()` 失败时**仍无条件调用 `remove_wal_entry()`**，把唯一可恢复的证据抹掉了。
3. `teardown_best_effort()` 用 `let _ = ...` 吞掉了全部错误。

**修复步骤**：

1. **Preflight 改用 `default_wal_path()`**：
   - `probe_layered_conpty_psec` 中将 `let wal = base.join("iso-wal.json");` 改为 `let wal = default_wal_path();`。
   - **安全核验**：`LayeredAgentSession` 写入的 `owner_pid` 是当前进程 PID；并发其他 daemon 运行时，`recover_orphans()` 仅回收 `!is_pid_alive(entry.owner_pid)` 的条目，不会误伤活跃 daemon 或本进程正在进行的会话。
   - **附加防护（避免 PID 复用误删）**：在 `IsoSessionWalEntry` 中可选记录进程创建时间（或保持 `version: 1` 仅在需要时升 `version: 2`——按仓库原则**不做 `migrate-on-read`**，若改 schema 则直接升文件名 `iso-session-wal-v2.json` 并单独说明）。推荐本轮先不改 schema，保持低风险。

2. **仅在完全回收成功（或确认账户不存在）时删除 WAL**：
   - 新增辅助判定 `is_user_not_found_error(err: &IsoError) -> bool`（核对 Windows `ERROR_NO_SUCH_USER` / `0x80070525` / `NERR_UserNotFound` `2221` 对应 HRESULT；实施前通过实测对已删除账户调用一次 `remove_user` 确认真实返回值，**不得靠猜测错误码**）。
   - 修改 `shutdown()` 与 `teardown_best_effort()`：
     1. 逐个执行 `revoke_sid_ace`；成功的路径从 `self.granted` 移除，失败的保留并记录 `first_err`；若仍有未撤销的路径，更新 WAL 仅保留失败路径（或保留原条目），**不得删 WAL**。
     2. 调用 `stop_session()`；仅记录错误，不阻断尝试 `remove_user()`（`stop_session` 返回“会话已不存在”不算致命）。
     3. 调用 `remove_user()`；**只有** `remove_user()` 返回 `Ok(())` 或 `is_user_not_found_error(&err)` **且**第 1 步所有 ACL 已撤销时，才调用 `remove_wal_entry()`。
     4. 否则**保留 WAL 条目**并 `log::warn!` 输出完整 `user_name`、`sid`、未撤销路径与错误详情（含 `format_detailed()`），待下次启动 `recover_orphans_on_startup()` 继续重试自愈。
   - 同步修改 `recover_orphans()`（[session.rs](file:///d:/QAQHarness/core/crates/qaqh-sandbox/src/win_iso/session.rs#L215-L249)）：
     - 同样遵循“仅在所有 ACE 已撤销 **且** `remove_user` 成功或账户已不存在时才 `remove_wal_entry`”；否则保留条目并写入 `report.warnings`，避免一次失败后永久丢失孤儿记录。
   - `teardown_best_effort()` 不再静默 `let _ = ...`，每一步失败都要 `log::warn!`。

3. **一次性历史目录孤儿清理（可选辅助命令/工具，不混入热路径）**：
   - 历史遗留的 `%TEMP%\qaqh-iso-preflight-*\iso-wal.json` 不会在 `default_wal_path()` 里出现；建议通过第 5 节的一次性运维脚本清理即可，不在 daemon 启动期扫描 `%TEMP%` 搞隐式迁移。

4. **Red → Green 验证**：
   - 抽出纯状态推进 helper（传入 fake ops 回调）验证：
     - `remove_user` 失败 → WAL 条目必须保留；
     - `revoke_sid_ace` 失败 → WAL 条目必须保留；
     - `remove_user` 返回 `Ok` 且 ACL 全撤销 → WAL 条目移除；
     - `recover_orphans` 在 `remove_user` 失败时保留 WAL 供重试，第二次成功时移除。

---

### P0-4：接通会话生命周期驱逐与双层证明门禁

**目标文件**：
- `core/crates/qaqh-engine/src/service.rs`（L237-L240）
- `core/crates/qaqh-tool-exec/src/exec_session/iso_pty_session.rs`（L52-L61、L283-L299）
- `core/crates/qaqh-core/src/runtime/mod.rs`（L198-L207）

**根因**：
1. `delete_session()` 与 `unload_idle_sessions()` 调用的 `release_session_process_state()` 只调了 `qaqh_tool_fs::read_image::reset_images(session_id)`，从未驱逐 `iso_pty_session` 或 `sandbox_fs`。
2. `should_use_layered_pty()` 只检查 `is_available()`，未检查当前进程是否持有效双层证明。
3. `runtime.shutdown()` 中 `evict_all()` 在 P0-1 修复前可能永久卡住停机。

**修复步骤**：

1. **接通 `release_session_process_state()`**：
   - 在 `core/crates/qaqh-engine/src/service.rs:237` 的 `release_session_process_state(session_id)` 中追加：
     ```rust
     qaqh_tool_fs::sandbox_fs::evict_session(session_id);
     #[cfg(all(feature = "local-exec", windows))]
     qaqh_tool_exec::exec_session::iso_pty_session::evict_session(session_id);
     ```
   - **注意异步阻塞**：`LayeredAgentSession::drop` 会调用 Win32 `SetSecurityInfo` 与 WinRT `stop_session` / `remove_user`。检查 `delete_session()` 和 `unload_idle_sessions()` 的调用上下文，确保在 `spawn_blocking` 中执行（`runtime/mod.rs:242` 的 `unload_idle_sessions` 已在 `spawn_blocking` 内；`service/session_ops.rs:206` 的 `delete_session` 末尾处于 async 上下文，应包进 `tokio::task::spawn_blocking` 避免阻塞 tokio worker！）。
   - **并发顺序**：`delete_session()` 中应确保先完成 `shutdown_session(id)`（停掉子进程，释放 `IsoPtySession` 持有的 `_pooled: Arc<PooledAgent>`），再执行 `evict_session(id)`，保证 `Arc` 引用计数归零立即触发回收。

2. **核查 `POOL` 驱逐与 `evict_all()` 的锁作用域**：
   - 在 `iso_pty_session.rs` 中，`evict_session` 和 `evict_all` **先在持锁状态下 `remove` / `mem::take` 出 `Arc<PooledAgent>`，释放 `POOL` 锁之后再 `drop`**。这样某一个会话的 `stop_session`/`remove_user` 变慢或超时时，不会全局锁死其他会话的 `spawn_layered_pty_session`！
   - 同样检查 `get_or_create_pooled()`（L193-L238）：`guard.remove(owner_session_id)` 与 `LayeredAgentSession::create(...)` 也应尽量移出全局 `POOL` 锁，避免创建/销毁账户阻塞全进程其他会话。

3. **收紧 `should_use_layered_pty()` 的证明门禁**：
   - 在 `iso_pty_session.rs:52-61`：
     - 当 `spec.backend == SandboxBackend::Auto` 时，要求 `qaqh_sandbox::preflight::enforcement_proof().is_some_and(|p| p.holds_for(SandboxBackend::WindowsLayeredIsolationPsec) && p.pty_enforced())`；未取得双层证明时回落单层 MXC 管道（诚实报告 `view.tty = false`），避免步骤 5 挂死/失败时仍然私自创建 `AgentUser`。
     - 当调用方显式指定 `spec.backend == SandboxBackend::WindowsLayeredIsolationPsec` 时，仍允许按显式请求尝试（若不可用或失败则 fail-closed 报错，不悄悄降级）。

4. **Red → Green 验证**：
   - 单测：`should_use_layered_pty` 在 `Auto` + 无双层证明时返回 `false`；
   - 单测/集成测：`evict_session` / `evict_all` 释锁后 `drop`（可通过测试注入钩子或验证无死锁）；
   - 真机：`delete_session` 后立即核验 `qwinsta`、`Get-LocalGroupMember -SID S-1-5-32-586` 与 `iso-session-wal-v1.json` 中对应条目立即归零。

---

### P1-1：审批卡片警告文案诚实化、风险分级细化与网络状态透明化

**目标文件**：
- `core/crates/qaqh-tools/src/permission/permission.rs`（L14-L37、L122-L190、L473、L583-L591）
- `core/crates/qaqh-tools/src/workspace/authorization.rs`（L169）
- `core/crates/qaqh-tools/src/permission/permission_w3_w7_tests.rs`
- `core/crates/qaqh-engine/src/session_interaction.rs`（可选文案细化）
- `desktop/crates/qaqh-gpui-session/src/permission_card.rs`（可选，视是否调整风险色）

**根因**：
- `permission.rs:178-187` 仅检查 `SandboxCapabilities::detect().filesystem_write_isolation`，把“本进程尚未拿到 preflight 证明”误报为 `WARNING: sandbox not enforced on this platform — the command will run with full user privileges (filesystem & network)`。
- 实际 Windows 上只要 `sandbox.enabled == true` 且无 `escalate_reason`，执行层必定进入 MXC ProcessContainer 或报错失败（`mxc_exec.rs:3-6`、`manager.rs:294-360`），绝不裸跑。
- `classify_risk()`（L14-L21）对所有 `ToolCategory::Exec` 一律返回 `PermissionRisk::High`，导致无风险信号的只读 `cat ... | head -60` 与 `rm -rf` 同样挂红色「高风险」。
- `allow_network = true`（`NetworkPolicy::Allow`）没有在卡片摘要中显式展示。

**修复步骤**：

1. **给 `summarize_permission_action` 传入真实的 `sandbox_spec: Option<&SandboxSpec>`**（同步更新 `authorization.rs:169` 和 `permission_w3_w7_tests.rs` 共 5 处，零兼容层）：
   - 按 4 种真实状态输出诚实文案：
     1. `with_escalated`（`escalate_reason` 非空）：已显示 `escalated: true (runs outside the OS sandbox)`；
     2. `sandbox_spec.is_some_and(|s| !s.enabled)`：明确提示 `WARNING: sandbox disabled for this call — runs with full user privileges (filesystem & network)`；
     3. `sandbox_spec.is_some_and(|s| s.enabled)` 且当前**有**覆盖该后端的 `EnforcementProof`：不显示未生效警告；若 `spec.network == NetworkPolicy::Allow`，追加 `network: allowed (configured)`；
     4. `sandbox_spec.is_some_and(|s| s.enabled)` 且**无**有效 `EnforcementProof`：区分平台后端是否存在：
        - Windows/Linux/macOS 有真实后端（如 `WindowsProcessContainer` / `LinuxBubblewrap` / `MacosSeatbelt`）：显示 `sandbox: enabled (preflight proof not yet issued in this process; command will still execute inside the sandbox or fail closed, never bare)`，若 `spec.network == NetworkPolicy::Allow` 一并追加 `network: allowed (configured)`；
        - 无真实后端（`SandboxBackend::None` / `ProcessHardening`）：保留原 `WARNING: sandbox not enforced on this platform — ...`。

2. **细化 `reason` 与风险等级（不弱化任何硬门！）**：
   - 仅在 `level >= WorkspaceWrite`、`category == ToolCategory::Exec`、无 `escalate_reason`、无 ①②③ 硬门命中（`!exec_requires_fresh_approval`）且 `classify_exec_command` 为 `ReadOnly`（POSIX 白名单正向命中）时：
     - 若只是缺证明：可将 `reason` 改为 `"'exec_command' is read-only but sandbox preflight proof is not ready in this process."`；
     - `PermissionRisk` 降为 `Medium`（或 `Low`——建议保守用 `Medium` 并明确 `consequence` 为「受沙箱保护（或未获证明待确认）的只读命令；网络策略按配置生效」，若 `allow_network == true` 写明「网络已开启」）。
   - **安全铁律**：这只改善风险展示文案与颜色，**不改变** `sandbox_classified_auto()` 与 `exec_requires_fresh_approval()` 的任何放行判定！缺证明时依然停在审批。
   - **不要**在本轮动 `qaqh-protocol` 协议结构；直接复用既有 `PermissionRequestView` 的 `reason` / `action_summary` / `risk` / `consequence` 字段，避免无谓升 `PROTOCOL_REV`。

3. **Red → Green 验证**：
   - 在 `permission_w3_w7_tests.rs` 覆盖 4 态文案矩阵（`escalated`、`sandbox disabled`、`sandbox enabled + no proof + network allow`、`no backend`），断言“沙箱已开但缺证明”绝不再出现 `full user privileges`；
   - 覆盖 `cat ... | head -60` 缺证明时仍 `AskUser`，但不再标注 `高风险` 且 `reason` 如实说明缺证明。

---

### P1-2：Windows AppContainer / PSEC 下 `TMP` / `TEMP` / `TMPDIR` 写入失败

**目标文件**：
- `core/crates/qaqh-sandbox/src/mxc/env.rs`（L124-L137）
- `core/crates/qaqh-sandbox/src/win_iso/psec_pty.rs`（L118-L243）
- `core/crates/qaqh-tool-exec/src/exec/mxc_support.rs`（L84）

**根因**：
- `mxc/env.rs` 已创建 `<scratch>\tmp` 并传了 `TEMP`/`TMP`/`LOCALAPPDATA`，但未设置 `TMPDIR`；
- Windows AppContainer / PSEC 启动子进程时，OS 会把子进程环境里的 `LOCALAPPDATA`/`TEMP`/`TMP` 重映射到 `Packages\sandbox.{GUID}\AC` 与 `...\AC\Temp`，而 `AC\Temp` 目录未被预建，导致写入失败；bash/POSIX 工具又因缺 `TMPDIR` 回退到不可写的 `/tmp`。

**修复步骤**：

1. **先补最小验证探针（在动手改 `psec_pty.rs` 之前确认 OS 精确行为）**：
   - 在 `windows_layered_iso_psec` 测试里打印子进程内实际的 `env:TEMP`、`env:TMP`、`env:TMPDIR`、`env:LOCALAPPDATA` 以及 `Test-Path $env:TEMP`、`Test-Path $env:LOCALAPPDATA`；
   - 确认两件事：
     - `TMPDIR` 是否会被 OS 改写（预计**不会**，因为它不是 Windows 已知变量）；
     - `CreateProcessW` 是在进程启动时改写 `TEMP`/`TMP`，还是在 `processmodel.dll` 侧创建环境时改写；以及 `scratch\localappdata\Packages\sandbox.{GUID}` 是每次随机还是按 SID/路径可预测。

2. **明确修复**：
   - 在 `core/crates/qaqh-sandbox/src/mxc/env.rs` `windows_default()` 中新增 `("TMPDIR", join("tmp"))`（同步更新 `windows_default_is_explicit_and_complete` 单测断言）。这立即修复 bash / POSIX / Python / Rust 等尊重 `TMPDIR` 的工具。
   - 针对 `TEMP`/`TMP` 指向不存在的 `AC\Temp`：
     - 若步骤 1 证实 OS 强制改写 `TEMP`/`TMP` 到 `AC\Temp` 且不自动创建该目录：**禁止**在生产代码使用宽松审计模式或扩大授权；可行干净方案是在 `psec_pty.rs` 的子进程启动封装或最小受控启动器中，确认 `AC\Temp` 在 AppContainer **自身可写**的 `AC` 目录下，由 **PSEC 子进程启动前**执行一次 `CreateDirectoryW`（或若父目录 `AC` 对 Low IL 可写，在薄启动参数/环境钩子中创建 `TEMP` 目录）。
     - 若 `shell.rs` 启动 bash 且 OS 允许在 shell 内创建 `AC\Temp`：注意不要在用户命令前拼不可靠的 shell 前缀（容易污染退出码或破坏非交互脚本），优先在 `win_iso` / `psec_pty.rs` 层解决，并同步验证单层 MXC `ProcessContainer`（`mxc_windows`）是否也有同样问题。
   - **同时在 `probe_layered_conpty_psec` 中增加一条轻量断言**：验证 `TMPDIR` 可写且 `TEMP`/`TMP` 指向的目录存在并可写入探测文件（防回归）。

3. **Red → Green 验证**：
   - 在 `windows_layered_iso_psec` 与 `mxc_windows` 中实测：写 `$env:TEMP\t.txt`、`$env:TMP\t.txt`、POSIX `mktemp` 全部成功且落在隔离目录内（越界写 `/tmp` 仍被拒绝）。

---

### P1-3：`git` 向上探测越界、`GIT_CEILING_DIRECTORIES` 与宿主 `.gitconfig` 暴露

**目标文件**：
- `core/crates/qaqh-tool-exec/src/exec/mxc_support.rs`（`build_environment`、新增 `GIT_CEILING_DIRECTORIES` / `GIT_CONFIG_GLOBAL` 处理）
- `core/crates/qaqh-tool-exec/src/exec/mxc_toolchain.rs`（L230-L249）

**根因**：
1. 非 git 工作区（如 `ses_01MB3PGX9S2AETG1993ZKZYWJN`）顶层的 `.git` 是 `mxc::plan` 预建的空占位目录，`git` 判断它不是合法仓库后向上遍历到无 ACL 的父目录 `C:\Users\QAQTam\.qaqh\workspace`，触发 `Permission denied`（`niugit` 的 `failed to stat '%*s%s%s'` 再在前面填充 31 个空格）。
2. `mxc_toolchain.rs:230-249` 直接把宿主 `~/.gitconfig`（321 字节，含 `[safe]` 和 `gh.exe` credential helper）授为只读并设为 `GIT_CONFIG_GLOBAL`。

**修复步骤**：

1. **注入 `GIT_CEILING_DIRECTORIES`**：
   - 在 `build_environment`（或 `exec_session/iso_pty_session.rs` 与 `exec/mxc_exec.rs` 共用入口——推荐把 `writable_roots` / `workspace_root` 传给 `build_environment` 的小结构体参数，保持单一入口）计算每个 `writable_root` 的父目录（若存在），用 `;` 拼接后设置为 `GIT_CEILING_DIRECTORIES`（注意不要覆盖 `layers.caller`/`layers.forced` 显式值，放在 `toolchain` 同级或 `minimal` 之后的默认层）。
   - **语义核验**：Git 的 `GIT_CEILING_DIRECTORIES` 指定的是“遇到此目录时停止，不再检查该目录本身”。例如工作区为 `C:\Users\QAQTam\.qaqh\workspace\ses_XXX`，则 `GIT_CEILING_DIRECTORIES=C:\Users\QAQTam\.qaqh\workspace` 会让 Git 检查 `ses_XXX` 后在进入父目录前停下，不会 `stat` 父目录。实施时务必用本机 `niugit 2.56.0` 实测 Windows 分隔符（`\` vs `/` 与 `;`）及空占位 `.git` 场景下的实际行为！

2. **隔离 `GIT_CONFIG_GLOBAL`（消除宿主 `.gitconfig` 凭据助手与 `[safe]` 泄漏）**：
   - **不再**把宿主 `%USERPROFILE%\.gitconfig` 加入 `toolchain.readonly_paths`；
   - 在 `scratch` 下生成一个受控空/极简 `.gitconfig`（例如仅在需要时配置 `safe.directory` 为当前 `workspace_root`，**绝不**拷贝 `[credential]`、`helper = !...` 或个人 token/URL 替换规则），将 `GIT_CONFIG_GLOBAL` 指向 `<scratch>\home\.gitconfig`（同时设 `GIT_CONFIG_NOSYSTEM=0` 保留无害系统级 `sslBackend=schannel` 或按需审查）。
   - 如用户确有配置需要，应通过显式白名单键导出（如 `user.name`/`user.email` 若业务需要），严禁整文件透传。

3. **关于 `git init` 与 `.git` 空占位目录**：
   - **保持 `TOP_LEVEL_PROTECTED` 中 `.git` 为 `ReadOnlyDir` 不变**（防止沙箱内改写 `.git/hooks`/`config`/`fsmonitor` 逃逸到宿主执行）。
   - 在 `mxc/preflight` / 工具文档或错误提示中明确说明：工作区顶层 `.git` 在沙箱内受只读保护；若在新建空会话工作区需要执行 `git init`，须在子目录创建或在沙箱外显式批准执行。

4. **关于 `niugit` 的 31 空格格式 bug**：
   - 无需在 QAQH 中写脆弱的字符串 hack 掩盖第三方二进制 bug；通过 `GIT_CEILING_DIRECTORIES` 即可避免正常非 git 工作区触发该错误路径。若需彻底消除，可向上游 `niugit` 提交 issue 反馈 `failed to stat '%*s%s%s'` 在 Windows 路径上打印 `len` 个前导空格。

5. **Red → Green 验证**：
   - 在 `mxc_windows` 与 `windows_layered_iso_psec` 中于无 `.git/HEAD` 的空工作区运行 `git config --file /dev/null --list` 与 `git status`：修复前报 `failed to stat ... workspace: Permission denied`，修复后 `git config` exit 0、`git status` 正常报 `not a git repository`；
   - 验证沙箱内读不到宿主 `C:\Users\QAQTam\.gitconfig` 的 `credential.helper`；
   - 验证已有 `.git` 的仓库内 `git status` / `git diff` 可正常只读执行，且写 `.git/HEAD.lock` / `.git/hooks/*` 依然被拒绝。

---

### P1-4：补扫 Python Install Manager 安装目录

**目标文件**：
- `core/crates/qaqh-tool-exec/src/exec/mxc_toolchain.rs`（L193-L225）

**修复步骤**：

1. 在 Python 扫描段增加 `%LOCALAPPDATA%\Python`：
   - 若 `%LOCALAPPDATA%\Python\bin\python.exe` 存在且目录本身非符号链接/重解析点，授只读并加入 `PATH`；
   - 遍历 `%LOCALAPPDATA%\Python` 下匹配 `pythoncore-*`（大小写不敏感）且非符号链接/重解析点的真实目录，若含 `python.exe` 则授只读并加入 `PATH`（及其 `Scripts` 子目录）；
   - **严禁**授予 `Microsoft\WindowsApps`（MSIX 打包应用别名，MXC 无法启动）。
   - 注意核验 `pythoncore-*` 目录体积：本机一般数千文件，若双层模式 `SetSecurityInfo` 耗时明显，需实测并打耗时日志；必要时先确认 `%LOCALAPPDATA%\Python\bin\python.exe` 是否依赖读 `pythoncore-3.15-64`（一定是依赖的，两者都需授只读）以及 `bin\python.exe` 是真实 exe 还是重解析点（若 `bin\python.exe` 是 symlink/appexec link，`grant_dir` 后的 `CreateProcessW` 行为需实测验证）。

2. **Red → Green 验证**：
   - 在 `mxc_toolchain` 单元测试中构造 fake `%LOCALAPPDATA%\Python\{bin,pythoncore-3.15-64}` 验证授予与 `PATH` 顺序；
   - 真机在沙箱内执行 `python --version` 与 `python3 --version`，确认成功退出且不走 `WindowsApps`。

---

### P1-5：双层模式下 `cargo` / `rustup` 不可用

**目标文件**：
- `core/crates/qaqh-tool-exec/src/exec/mxc_toolchain.rs`（L127-L154）
- `core/crates/qaqh-tool-exec/src/exec_session/iso_pty_session.rs`（L246-L278）

**根因**：双层模式下 `needs_host_ntfs_acl()` 跳过 `.cargo\registry`/`.cargo\git`/`.rustup\toolchains`/`.rustup\update-hashes`，但 `mxc_toolchain.rs` 仍把 `CARGO_HOME`/`RUSTUP_HOME` 设为不可读写的宿主 `%USERPROFILE%\.cargo`/`.rustup`。

**已拍板决策（2026-12-30）：采用方案 B**。

**方案对比留痕**：
- **方案 B（已选定）**：支持用户或安装器将 Rust 工具链放在**系统级共享只读目录**（如 `C:\ProgramData\rust` 或用户配置的非 `%USERPROFILE%` 目录，该目录本身对 `Users`/`S-1-5-32-586` 只读，无需每会话递归 `SetSecurityInfo`），同时在沙箱内：
  - `RUSTUP_HOME` 指向该共享只读工具链目录（配合只读环境变量；严禁写回宿主目录）；
  - `CARGO_HOME` 指向可写 `<scratch>\cargo`（`cargo` 的 `.package-cache` / locks / tmp 可写），通过配置支持共享只读离线源（若存在）；
  - 绝不授予宿主 `.cargo\credentials.toml`；
  - **过渡行为**：在宿主机尚未配置共享只读 Rust 工具链目录时，双层模式**不得**再把 `CARGO_HOME`/`RUSTUP_HOME` 强制指向不可读写的 `%USERPROFILE%\.cargo`/`.rustup`，改为指向 `<scratch>\cargo` / `<scratch>\rustup`（避免报误导性的 `could not create home directory`）并在诊断/文档中明确提示如何配置共享目录。
- **方案 A（仅作为未配置共享目录时的诚实退化语义，并入方案 B）**：单独落地时无法离线复用已安装的 rustc/crates。
- **方案 C（未采纳）**：一次性给内置组 SID `S-1-5-32-586` 授只读 ACL 到宿主 `.cargo\registry`/`.rustup\toolchains`。因扩大了本机所有后续 `AgentUser` 对宿主用户目录的长期可见面，本轮不采纳。

---

### P2-1：观测性与分段日志补齐

**目标文件**：`core/crates/qaqh-sandbox/src/win_iso/{mod,session,winrt_ops}.rs`

- 在 `probe_layered_conpty_psec` 与 `LayeredAgentSession::create` / `shutdown` 中，统一输出结构化 `info!` / `warn!` 分段耗时：
  `copy_ms`、`add_user_ms`、`wal_ms`、`start_session_ms`、`grant_acl_ms`、`spawn_ms`、`wait_ms`、`reader_join_ms`、`revoke_acl_ms`、`stop_session_ms`、`remove_user_ms`、`remove_wal_ms`。
- 在 `qaqh-sandbox` P0-1 超时触发时，保留 `IsoError::format_detailed()` 输出，便于排查 Windows `26340` 后续 OS 更新的行为变化。
- 注意确认 `qaqh-core.log` 写入 flush 行为（现场取证时 `22:42:33` 后无 `cold-start sandbox preflight triggered` 行，排查是否因日志异步缓冲未 flush 或日志文件切换，确保启动关键日志实时可见）。

---

## 5. 本机历史残留的安全清理指南（运维步骤，按需手工执行）

> **注意**：以下为**一次性手工清理参考**，**切勿删除正在会话 23 活跃使用的 `N7-P6`**！请先确认 `qwinsta` 与 `%LOCALAPPDATA%\QAQHarness\iso-session-wal-v1.json` 中没有对应账户，再执行清理。

1. **查看当前活跃账户与待清理账户**：
   ```powershell
   qwinsta
   Get-Content "$env:LOCALAPPDATA\QAQHarness\iso-session-wal-v1.json"
   Get-LocalGroupMember -SID "S-1-5-32-586" | Format-Table Name, SID -AutoSize
   ```
2. **清理 4 个确认孤儿的 `AgentUser`**（`Y2-E7`、`R3-F4`、`D7-U3`、`C8-P2`；若用非管理员方式，优先用新修好超时和日志后的 `recover_orphans` 调用 `RemoveUserAsync`；若 `RemoveUserAsync` 确实卡死，则需管理员终端执行）：
   - 先备份再确认目标名称不包含 `N7-P6`：
     ```powershell
     # 仅在确认这些账户不在 iso-session-wal-v1.json 且无活跃 UTILITY 会话后、于管理员 PowerShell 执行
     $orphans = @('Y2-E7','R3-F4','D7-U3','C8-P2')
     foreach ($u in $orphans) {
         $user = Get-LocalUser -Name $u -ErrorAction SilentlyContinue
         if ($user) {
             $sid = $user.SID.Value
             Remove-LocalUser -Name $u
             # 仅清理仍存在的 ProfileList 注册表项与残余目录
             $prof = Get-CimInstance Win32_UserProfile -Filter "SID='$sid'" -ErrorAction SilentlyContinue
             if ($prof) { $prof | Remove-CimInstance }
         }
     }
     Get-LocalGroupMember -SID "S-1-5-32-586"
     ```
   - > **注意**：手工 `Remove-LocalUser` 仅用于清理已被旧版缺陷遗留且 `RemoveUserAsync` 无法处理的孤儿；平时严禁绕过 `IsoEnvBroker` 管理正常账户（见 ADR-0090 方案 B）。
3. **清理历史 `%TEMP%` 与 `%USERPROFILE%` 预检残留**（仅针对已退出 PID，排除活跃 PID `1628` 的 `qaqh-iso-scratch-8c4u7f` / `qaqh-iso-bin-574Mfr`）：
   - 先核对 PID 是否仍存活，再删除 `qaqh-iso-preflight-{3180,6668,2008,20216,1628}-*`、`qaqh-mxc-preflight-{3180,14876,6668,2008,20216,1628}-*`、对应 `.qaqh-mxc-preflight-canary-*.txt`，以及确认所属 daemon 已退出的 `12/27`、`12/28` `qaqh-iso-bin-*` / `qaqh-iso-scratch-*` 目录。
   - **删除前**建议先用 `Get-Acl` 再次确认各目录已无残留 `AgentUser` SID（本轮已核验 `3180`/`6668`/`2008`/`20216`/`1628` 的 `ws`/`scratch`/`bin` 均已撤销）。

---

## 6. 建议实施批次与验证清单

### 实施顺序

1. **第 1 批（核心止血：P0-1 + P0-2 + P0-3 + P0-4 + P2-1）**：
   - 修复 WinRT 有界超时、分段耗时日志、解耦可选步骤 5 + `promote_mxc_pty`、前端超限提示、统一 `default_wal_path()` + 仅成功才删 WAL、接通 `release_session_process_state()` 驱逐与 `should_use_layered_pty()` 门禁。
   - 同时可先用本批产出的超时/日志做一次真机复现，定位 Windows `26340` 下 `stop_session` / `remove_user` 的真实卡点与耗时。
2. **第 2 批（文案诚实化：P1-1）**：
   - `summarize_permission_action` 四态诚实文案、网络开启状态透出、缺证明只读命令降级提示（不弱化硬门）。
3. **第 3 批（沙箱工具链可用性：P1-2 + P1-3 + P1-4 + P1-5 方案 B）**：
   - 先跑 `AC\Temp` / `GIT_CEILING_DIRECTORIES` 最小实测，再落地 `TMPDIR` / `AC\Temp`、`GIT_CEILING_DIRECTORIES` + 隔离 `.gitconfig`、Python Install Manager 路径补扫，以及 P1-5 方案 B（共享只读 Rust 工具链目录支持 + `<scratch>\cargo` 可写目录 + 未配置共享目录时的诚实退化提示）。
4. **第 4 批（文档与清理）**：
   - 更新 [ADR-0090](adr/0090-windows-agentic-account-and-layered-sandbox.md)（补充 `26340` `RemoveUserAsync` / `AC\Temp` / `GIT_CEILING_DIRECTORIES` / WAL 删除不变量修正与验证记录）；
   - 按第 5 节清理历史 4 个孤儿账户与残留目录，核验 `S-1-5-32-586` 成员归零。

### 必跑验证命令（Windows）

每次 `cargo` 命令前**必须**执行单飞守卫：

```powershell
# 1. 静态守卫（repo root）
bash scripts/sandbox-b12-guard.sh

# 2. 沙箱单测与双层/MXC 真机集成测试（每条 cargo 前先跑 cargo-guard）
pwsh -File scripts/cargo-guard.ps1
cargo test --manifest-path core/Cargo.toml -p qaqh-sandbox --lib -- --test-threads=1

pwsh -File scripts/cargo-guard.ps1
cargo test --manifest-path core/Cargo.toml -p qaqh-sandbox --test windows_layered_iso_psec --test mxc_windows -- --test-threads=1 --nocapture

# 3. 准入/文案与工具链测试
pwsh -File scripts/cargo-guard.ps1
cargo test --manifest-path core/Cargo.toml -p qaqh-tools --lib -- --test-threads=1

pwsh -File scripts/cargo-guard.ps1
cargo test --manifest-path core/Cargo.toml -p qaqh-tool-exec --lib mxc_ -- --test-threads=1

pwsh -File scripts/cargo-guard.ps1
cargo test --manifest-path core/Cargo.toml -p qaqh-engine --lib -- --test-threads=1

# 4. 桌面端 UI 投影与检查
pwsh -File scripts/cargo-guard.ps1
cargo test --manifest-path desktop/Cargo.toml -p qaqh-gpui-shell --lib sandbox_ui::tests -- --test-threads=1
```

### 端到端验收标准

- [ ] 冷启动后 `qaqhd` 在数秒内完成 steps 0–4 并签发单层证明（即使步骤 5 慢/失败/超时，常规工作区只读命令也不再退回 `user_approved`）。
- [ ] 若步骤 5 在 `26340` 上发生 cleanup 挂起，必须在超时预算内收敛为 `Warning` 并打出精确卡住的阶段名（`stop_session` 或 `remove_user`）与耗时，**不再**冻在 `检测中 83%`。
- [ ] 强杀测试与 `mem::forget` 测试后，重启 daemon 能够通过 `default_wal_path()` 自动回收 preflight 和会话产生的全部孤儿 `AgentUser`；模拟 `remove_user` 失败时 WAL 记录仍保留并可重试。
- [ ] 关闭/删除/空闲卸载会话后，`qwinsta`、`S-1-5-32-586` 成员、`iso-session-wal-v1.json`、`qaqh-iso-bin-*` / `qaqh-iso-scratch-*` 同步归零。
- [ ] 缺证明时的弹窗不再显示误导性的 `full user privileges`，并如实区分沙箱启用状态与 `allow_network=true`。
- [ ] 沙箱内 `TMPDIR`/`TEMP`/`TMP` 可写，`git config --file /dev/null --list` 与 `git status`（非 git 空工作区）不再越界 `stat` 父目录且不暴露宿主 `.gitconfig` 的 `credential.helper`，`.git/HEAD.lock` 仍被阻断，`python --version` 可用，`cargo`/`rustup` 行为与文档一致。
- [ ] 尚未覆盖的环境须诚实登记（非管理员无 UAC、企业 `AgentGovernanceCSP`、GitHub Actions Windows runner、Linux/macOS 分支回归）。
