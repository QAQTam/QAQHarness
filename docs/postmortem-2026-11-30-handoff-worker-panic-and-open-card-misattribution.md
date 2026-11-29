# 事故复盘与错题录 — 自动交接 Tokio Worker Panic × 前端开箱卡误归属（2026-11-30）

> 严重级：**P1**（`v4.11.0` 桌面端自动交接 100% 失败，后继会话空壳化且用户输入被误装入「开箱交接」卡）
> 现场会话：源 `ses_01M8M4CGJZ433RDRXTTN9J3K1N` → 空后继 `ses_01M8M5RNYNV7XRT8KSMA20PTNB`
> 引入提交：`4286ff84`（`v4.10 P5-3: per-root actor`）；擦肩而过：`a35b90dd`（`v4.11 D1-1`）
> 修复提交：`qaqh-backend` `ab036660` · `qaqh-gpui` `da09a0e`
> 关联文档：[ADR-0016](adr/0016-handoff-kernel-fork.md) · [ADR-0054](adr/0054-v4-12-async-service-and-v2-ghost-demolition.md) · [Reviewer 审阅手册 §二 #9](v4.12-4.15/V4_12_TO_V4_15_REVIEWER_GUIDE.md)

---

## 一、事故现象（一句话版）

`v4.12 P6-0` 会话执行 `handoff` 封箱后，后端 10s 定时任务建出后继会话却未投递 8,332 字符的交接文档；用户切入空后继会话并在输入框键入 `"1"` 试探时，前端将 `"1"` 直接渲染进「开箱交接」卡片正文，导致后继模型只收到 `"1"` 且完全丢失上下文。

---

## 二、行级取证时间线（`~/.config/qaqh/qaqh.db` + `qaqh-daemon.log`）

| 时刻（unix ms） | 证据源 | 事实 |
|---|---|---|
| `1795973459936` → `1795973460131` | `tool_calls` (`call_ae7700b4bcff4c4e9ddbb56c`) | `handoff` 工具执行成功，`args_json` 完整保存 `auto_continue: true` 与 8,332 字符 `handoff_doc`，磁盘镜像 `handoff-11-30-013100.md` 同步落盘 |
| `1795973460119` | `sessions.handoff_sealed_at_ms` | 源会话 `ses_01M8M4CG...` 权威封箱 |
| `1795973470166`（`+10.047s`） | `sessions` (`title_source='auto'`) | 10s 定时任务 `schedule_after_terminal` 醒来，在 SQLite 写入空后继 `ses_01M8M5RN...`（`handoff_from_session_id = ses_01M8M4CG...`） |
| `1795973470` | `qaqh-daemon.log` | 仅打印 `[root-directory] ensured root tree actor for ses_01M8M5RN...`，**随后既无 `[session] spawned session loop`，也无 `[handoff-fork] ... forked successor` 日志** |
| `1795973477`（`+7s`） | `qaqh-daemon.log` | 用户手动点开后继会话触发订阅，才首次打印 `spawned session loop`，此时后继会话 0 回合、0 块 |
| `1795973501045` | `turns` / `blocks` | 用户在输入框发送 `"1"`（`input_id = inp_01M8M5SM2W001YHZH3RCYR2D1A`），成为首条 `BlockKind::User` 块并被 GPUI 误渲染为「开箱交接」卡 |

---

## 三、根因拆解（双仓叠加）

### 1. 后端：`tokio::spawn` worker 上误调 `block_on_host` 必现 panic（`qaqh-backend`）

- **发生位点**：`crates/qaqh-runtime/src/handoff_fork_schedule.rs` 在 `tokio::spawn(async move { ... })` 中直接同步调用 `directory.fork_handoff_successor(&sealed)`。
- **引爆链路**：
  1. `fork_handoff_successor` 先写 SQLite 建出后继会话行（`create_handoff_successor`）；
  2. 接着调用 `self.ensure_loaded(&successor_id)` → `ensure_tree`（打印 `ensured root tree actor`）→ `RootHandle::request` → `qaqh_workspace::async_rt::block_on_host(...)`；
  3. 因当前线程为 Tokio worker，`Handle::block_on` 当场 panic：`Cannot start a runtime from within a runtime`；
  4. `tokio::spawn` 的 `JoinHandle` 被丢弃，panic 静默吞失；
  5. **连带破坏**：建行后 panic 跳过 `if let Err` 删行回滚、跳过 `send_ringing`（交接文档未投递）、跳过 `HandoffSealed` 广播；且因后继行已落库，`handoff_chain_head` 已前移至该空后继，60s 兜底任务 `sweep_handoff_forks` 见链头已前移亦不再重试。

### 2. Git 溯源三步曲

1. `c6aaded3`（2026-11-13）：初建 `handoff_fork_schedule.rs` 时，在 `tokio::spawn` 里调 `service.registry()?.fork_handoff_successor`；当时 `fork_handoff_successor` 直接持中央互斥锁走同步 `spawn_new`，不含 `block_on_host`，尚未炸雷。
2. **`4286ff84`（2026-11-29 04:07，`v4.10 P5-3`）**：将 `fork_handoff_successor` 迁至 `RootDirectory` 并经 `RootHandle::request`（内部 `block_on_host`）通信，**收紧了线程前提（禁止在 Tokio worker 上调用）**。60s 兜底点 `daemon/src/server.rs` 原本包在 `spawn_blocking` 中幸免；但同提交机械改写 `handoff_fork_schedule.rs` 时漏加 `spawn_blocking`，自此自动交接 100% 必炸。
3. `a35b90dd`（2026-11-29 22:31，`v4.11 D1-1`）：新增 `subagent_handoff_successor_stays_under_parent` 单测时**已发现**该约束（测试注释明写「`runtime worker 内误用当场 panic`」），但测试手工包了 `spawn_blocking(|| directory.fork_handoff_successor(...))` 绕过 `schedule_after_terminal`，错失在发版前捕获生产调度点漏改的机会。

### 3. 前端：开箱判定宽松兜底 + 手动分叉借道输入框（`qaqh-gpui`）

- `crates/qaqh-gpui-session/src/handoff.rs::detect_open_source` 在 `turn.input_id` 不是 `handoff-doc:` 时，仍无条件命中 `store.handoff_incoming` 与 `.or_else(|| store.handoff_from_session_id.clone())`，把空后继里用户的普通消息（`inp_*`）错装进「开箱交接」卡。
- `crates/qaqh-gpui-shell/src/daemon.rs` 的手动分叉路径原通过 `composer.set_value(doc)` + `composer_send(cx)` 投递，发出的是普通 `inp_*` 而非 `handoff-doc:`（这也是最初被迫写宽松血缘兜底的诱因）。

---

## 四、修复与红→绿反证

- **后端（`qaqh-backend` `main @ ab036660`）**：
  - `handoff_fork_schedule.rs`：将 `directory.fork_handoff_successor` 迁入 `tokio::task::spawn_blocking`，显式记录 `JoinError`。
  - 回归反证：`scheduled_handoff_fork_does_not_panic_on_tokio_worker_and_delivers_doc`（`multi_thread` runtime 下经 `schedule_after_terminal_with_delay` 实跑；修前当场复现 `Cannot start a runtime from within a runtime` panic 红灯，修后验证 `input_id = handoff-doc:...`、正文落库与 `HandoffSealed` 广播全绿；`qaqh-runtime --lib` 75/75 通过）。
  - 长期根治：`v4.12 P6-3`（见 [P6-3 Spec](v4.12-4.15/specs/v4.12/P6-3-async-qaqh-service-and-kill-async-rt.spec.md)）将物理删除 `block_on_host` 与 `async_rt.rs`，`RootHandle` 全量升 `async fn`，从类型系统上永久消灭此类同步跳床暗雷。
- **前端（`qaqh-gpui` `main @ da09a0e`）**：
  - `detect_open_source` 改为 Fail-Closed：仅认权威 `handoff-doc:<parent>` 指纹，彻底移除按 `handoff_from_session_id` / `handoff_incoming` 对非 `handoff-doc:` 消息的兜底。
  - 引入 `PendingFirstMessage::{UserPrompt, HandoffDoc}` 与 `SessionStore::send_handoff_doc`，手动分叉直发 `handoff-doc:<parent>:manual` 且不触碰用户输入框草稿。
  - 单测：`qaqh-gpui-session --lib` 24/24 通过（含新增 2 项开箱判定反证）；`qaqh-gpui-shell` / `qaqh-gpui` 0 警告编译通过。

---

## 五、沉淀规则（防同类复发）

1. **收紧线程/异步前置条件 = 全调用点审计义务**：只要重构给函数新增了「不得在 Tokio worker 调用」「不得在锁内调用」等隐式前提，必须 `rg` 穷举所有生产调用者逐一核验，**绝不只看同步调用点或只靠单测通过**。
2. **禁止丢弃后台 `tokio::spawn` 的 panic 信号**：fire-and-forget 定时/回调任务内部调用任何同步桥或可能 panic 的路径，必须显式隔离在 `spawn_blocking` 并记录 `Err(join_err)`，或直接走原生 `async fn`（`P6-3` 终态）。
3. **测试不得替生产补外层包装**：测试若必须加 `spawn_blocking` 才能不炸，第一反应必须是检查生产调度入口（如 `schedule_after_terminal`）是否同样跑在 async worker 上，并直接把回归测试打在生产调度入口上。
4. **消费端识别协议指纹一律 Fail-Closed**：当某个特殊视图（如「开箱交接」卡）依赖权威协议指纹（`handoff-doc:`）时，前端绝不得因另一条写入路径偷懒借道普通输入框而补写血缘兜底；应先让所有合法写入路径都带权威指纹，再对无指纹消息一律按普通用户消息渲染。
