# ADR-0054: v4.12 斩断同步跳床与 V2 幽灵中转——`QaqhService` 纯异步化、`qaqh-ringing`/`async_rt` 物理处决与 `SessionId` 对称内部命令

状态: `已采纳并实施（v4.12 P6-0..P6-4 已在 refactor/v4.12-async-service-and-demolish-v2-ghost 全部落地、六道门全绿并通过终审门禁；已于 2026-11-30 由 Reviewer GO 后以 --no-ff 合入 main（merge c91dc98a））` · 2026-11-30 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1、2、3、5、6、7、8、10、12、13、14 条）、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0050](0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)、[ADR-0053](0053-agent-teammate-peer-model.md)、[V4_12_TO_V4_15_REFORM_PLAN.md](../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md) §四 · **决策人：仓库所有者**

> 一句话：在 `v4.11` 双仓封板基线（`main @ 5738e310`）上，通过 `P6-0`–`P6-4` 五个严密受控切片，**物理清零** V2 幽灵分发层（`qaqh-ringing`、`qaqh-runtime/src/ringing/`、`service/handlers/`、`RealBackend::json_call`）、僵尸目录与化石（`qaqh-ptc-*`、`docs/api-surface/`）、以及 `async → RealBackend::blocking → QaqhService(sync) → async_rt::block_on_host` 三明治跳床，同时保证 **`qaqh-core-vocab` / `qaqh-ringing-v3` 零改动（`PROTOCOL_REV = 2` 与封板指纹零漂移）**，并为 `27.0.0-alpha.1`（ADR-0053）锁死 `SessionId` 对称内部命令接缝。

---

## 一、背景（2026-11-30 `main @ 5738e310` 实码核验）

1. **僵尸目录、V2 化石与 21 条存量告警**：
   - `crates/qaqh-import` 已物理删除，但根 [Cargo.toml](../../Cargo.toml#L47) `exclude` 仍残留该行；
   - `crates/qaqh-ptc-{core,bun,sdk,tools}` 在 workspace 外部零调用者，`crates/qaqh-ptc-qjs` 为未纳入 workspace 的独立 PoC；
   - `docs/api-surface/`（8.2 MiB）为已退役的 V2 金标准化石；`v4.11` 延后的 TS 重生成在 V2 退场后无任何活跃消费端，需显式裁决退役；
   - 全仓 `cargo check --workspace` 实测残留 **21 条告警**（`qaqh-file-tools` 12、`qaqh-workspace` 4、`qaqh-subagent` 2 + manifest 1、`qaqh-runtime` 1、`qaqh-gitx` manifest 1）。
2. **`v3_bridge` 残留 5 处 `json_call` + 1 处 `RingingCommand` JSON 伪装解码**：
   - [config_account.rs:57](../../crates/qaqh-daemon/src/v3_bridge/config_account.rs#L57) 与 [:241](../../crates/qaqh-daemon/src/v3_bridge/config_account.rs#L241)（`config.load`）、[:396](../../crates/qaqh-daemon/src/v3_bridge/config_account.rs#L396)（`account.*`）、[session.rs:172](../../crates/qaqh-daemon/src/v3_bridge/session.rs#L172)（`todo.list`）、[:395](../../crates/qaqh-daemon/src/v3_bridge/session.rs#L395)（`skills.catalog`），外加 [config_account.rs:167](../../crates/qaqh-daemon/src/v3_bridge/config_account.rs#L167) 经 `serde_json::from_value::<RingingCommand>` 绕路解析 `provider.model.upsert`。
3. **V2 幽灵中转层（6,432 行）仅服务 5 个活跃内部 crate**：
   - 核验确认 `qaqh-acp` 与姐妹仓 `../qaqh-gpui` **均已 0 引用 `qaqh-ringing`**；
   - 仅 `qaqh-agent-runtime`、`qaqh-ringing-runtime`、`qaqh-subagent`、`qaqh-runtime`、`qaqh-daemon` 仍在内部引用 `qaqh-ringing` / `qaqh-runtime/src/ringing/` / `service/handlers/`；
   - 已 exclude 出 workspace 的 `crates/qaqh-ffi`（27.0.0 Mobile 回归目标）仍引用 `qaqh-ringing`，须与 [.github/workflows/v3-ci.yml](../../.github/workflows/v3-ci.yml#L38-L39) 保持一致豁免口径。
4. **同步跳床与进程级兜底 Runtime**：
   - `v3_bridge` 存在 **64 处 `RealBackend::blocking`** 把 async 请求抛进阻塞池调同步 `QaqhService`；
   - `QaqhService` / `RootHandle::call` / `session_meta` / `SessionLoop::truncate_turn` / `qaqh-mcp` 内部再经 [crates/qaqh-tool-core/src/async_rt.rs](../../crates/qaqh-tool-core/src/async_rt.rs) 的 `block_on_host` 与 `static FALLBACK: OnceLock<Runtime>` 回跳 Tokio；
   - 上帝文件 [crates/qaqh-runtime/src/service.rs](../../crates/qaqh-runtime/src/service.rs) 当前 `1,455` 行（超千行红线，只减不增）。

---

## 二、决策

### 2.1 清理僵尸目录、退役 V2 `docs/api-surface/` 与 TS 重生成（`P6-0`）
- 物理删除 `crates/qaqh-ptc-{core,bun,sdk,tools,qjs}` 与 `docs/api-surface/`，同步清理根 `Cargo.toml` `exclude` 中的 `qaqh-import` 与 `qaqh-ptc-*`（保留 `qaqh-ffi`、`qaqh-harmony-napi`）。
- 正式关闭 [ADR-0050](0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md) 收口表中延后的「TS 导出重生成」项：主干已纯血 RingingV3（Rust Native 二进制契约），`docs/api-surface/` 物理退役，不再维护旧 V2 TS 金标准。
- 清零全仓 21 条存量 `dead_code` / `unused_imports` / unused manifest 依赖告警。

### 2.2 强类型替代 `json_call`，物理删除 `qaqh-ringing` 与幽灵分发层（`P6-1` + `P6-2`）
- `P6-1` 在 `QaqhService` 补齐 5 类直接强类型入口（`config_load_json`、`list_todos`、`skills_catalog`、`accounts::*`、`provider_model_upsert` 直传 `ModelDef`），物理删除 `RealBackend::json_call`。
- `P6-2` 物理删除 `crates/qaqh-ringing/`、`crates/qaqh-runtime/src/ringing/`、`crates/qaqh-runtime/src/service/handlers/`、`crates/qaqh-runtime/src/service/command.rs`、`crates/qaqh-runtime/src/service/params.rs`、`crates/qaqh-ringing-runtime/src/attachment.rs`（0 调用者），以及 `QaqhService::{handle, execute_ringing_command, send_ringing_command}`。
- **领域模块归位（严禁向 `service.rs` 倒垃圾）**：原 `handlers/` 与 `ringing/` 中的活跃业务逻辑一律按域拆迁至单文件 `< 600` 行的自有模块：
  - `crates/qaqh-runtime/src/activity.rs`：`SessionActivity`（直接复用 `qaqh_core_vocab::ActivityState`，消灭重复的 `SessionActivityState`）；
  - `crates/qaqh-runtime/src/shell/types.rs`：`ShellOpenParams` / `ShellView` / `ShellCloseResult` / `ShellListResult`；
  - `crates/qaqh-runtime/src/service/accounts/{mod.rs, siwc.rs, dsaccount.rs}`：账号业务；
  - `crates/qaqh-runtime/src/service/providers/{mod.rs, catalog.rs, dsaccount.rs}`：provider 目录、CAS 与模型管理；
  - `crates/qaqh-runtime/src/service/goal.rs`、`session_ops.rs`、`config_ops.rs`：目标、会话创建/todo/skills/tool_mode、配置读写。
  - **实施落地（as-built，2026-11-30 复核）**：`service/accounts` 最终是**单文件** `mod.rs`（308 行，8 个 `siwc_*` 方法与账号 CRUD 同处一文件——同域合计远低于 `< 600` 行，再拆只会切碎内聚）；`service/providers` 实为 `{mod.rs, types.rs, catalog.rs, dsaccount.rs}`（`types.rs` 在本决策原文中漏写）。
- **零触碰 V3 线缆契约**：内部命令类型定义在 `qaqh-agent-runtime` / `qaqh-runtime` / `qaqh-ringing-runtime` 内部，**不修改 `qaqh-core-vocab/src/**` 与 `qaqh-ringing-v3/src/**`**，确保 `PROTOCOL_REV = 2` 与封板指纹全程零漂移。

### 2.3 `SessionId` 对称内部命令契约（面向 ADR-0053 前置接缝）
- `qaqh-agent-runtime/src/session_input.rs` 定义自有 `SessionTurnInput { text, images: Vec<ImageRefView>, purpose: InputPurpose, inter_agent: Option<InterAgentEnvelope> }`，替换 `qaqh_ringing::ConversationSendMessage`。
- `qaqh-runtime/src/actors/command.rs` 定义自有 `InternalSessionCommand` 枚举（`SendInput` / `CancelTurn` / `Truncate` / `RespondPermission` / `RespondAsk` / `DismissAsk` / `ReloadConfig`），替换 `RootMsg::SendRinging` 为 `RootMsg::Dispatch { session_id: String, command: InternalSessionCommand, reply }`。
  - **硬约束（ADR-0053）**：新内部命令与 `QaqhService` 门面必须按任意 `session_id` 对称工作，**禁止引入 `AgentPath` 或「仅 root 会话可收用户输入」的签名假设**。
- `qaqh-subagent/src/host.rs` 删除 `send_ringing(session_id, RingingCommand)`，改为窄强类型方法 `deliver_message` / `cancel_turn`（彻底移除 `qaqh-subagent` 对 `qaqh-ringing` 依赖）。
- `qaqh-ringing-runtime/src/pending_store.rs` 自持 4 个回执状态/结果类型（`CommandReceiptState` / `CommandReceiptStatus` / `SyncCommandResult` / `ExistingCommandResult`），移除对 `qaqh-ringing` 依赖。

### 2.4 `QaqhService` 纯异步化与物理处决 `async_rt`（`P6-3`）
- `RootHandle::call`、`RootDirectory::{dispatch, ensure_loaded, spawn_subagent, reload_config, unload_tree_of, broadcast_reload_config}`、`session_meta::{update_metadata, set_title}`、`SessionLoop::truncate_turn` 与 `QaqhService` 面向 `v3_bridge` 的全部方法改 `pub async fn`，直接 `.await`。
- `QaqhService::delete_session` 重构为**先释放同步树锁再 `.await` `SessionOwner::flush()`**，消除锁内 `block_on_host`。
- 物理删除 `RealBackend::blocking`（64 处归零）、`crates/qaqh-tool-core/src/async_rt.rs`、`qaqh-workspace::async_rt` 重导出与 `qaqh-mcp::bridge::get_prompt_blocking`。
- **同步阻塞叶子规则**：仅在真正无异步 API 的最内层 OS/FS/`git2`/同步 SQLite 叶子调用处局部使用 `tokio::task::spawn_blocking`；需要宿主句柄处一律显式 `tokio::runtime::Handle::current()`（或 `try_current()`），严禁在库内新建任何 `OnceLock<Runtime>` / `static FALLBACK`。
- **明确边界**：`crates/qaqh-client/src/discovery.rs::runtime_handle()` 属于客户端（GPUI/CLI 传输侧）独立设施，不在本次 `async_rt` 处决范围内。

### 2.5 静态扫描豁免口径统一
- 全仓 `v4.12` 静态验收扫描沿用 `.github/workflows/v3-ci.yml` 口径，排除已从 workspace exclude 的 `crates/qaqh-ffi/**` 与 `crates/qaqh-harmony-napi/**`；所有活跃 crate 必须 0 命中 `qaqh[-_]ringing\b|RingingCommand|RingingWorkerCommandEnvelope|service_methods::|RealBackend::blocking|json_call\(|block_on_host|fallback_runtime|static FALLBACK`。

---

## 三、被否决方案（防反复重提）

| 被否决方案 | 否决理由 |
|---|---|
| 删除 `qaqh-ringing` 后在 `qaqh-runtime` 里建一份字段照抄的 `MiniRingingCommand`（含 `serde(tag = "type")` / JSON 解析） | 换皮搬家，违反宪法 #2 与反退化纪律 #5；V3 后端内部命令不需要 JSON tag 序列化 |
| 把 `service/handlers/{providers,session,goal}.rs` 直接内联回 `service.rs` | `service.rs` 已有 1,455 行，违反宪法 #8 上帝文件只减不增红线 |
| 把内部命令类型放进 `qaqh-core-vocab` | 导致 `PROTOCOL_FINGERPRINT` 不必要漂移，迫使 GPUI 在非协议变更窗口联动；内部调度命令不应污染线缆词表 |
| 删除 `async_rt` 后在 `qaqh-session` 或 `qaqh-mcp` 各自私建 `OnceLock<Runtime>` | 重造 `FALLBACK` runtime，违反 `P6-3` 核心目标与 `v4.4 LOCK_AUDIT_REPORT` 教训 |
| 在 `v4.12` 重生成 `docs/api-surface/` TS 导出 | V2 已物理退场、无活跃 TS 消费端，继续维护 8.2 MiB 化石属于技术债倒灌 |
| 在 `P6-2` 顺手修改已 exclude 的 `crates/qaqh-ffi` | `qaqh-ffi` 明确归属 `27.0.0` Mobile 纯 V3 回归窗口，在 `v4.12` 越界改它既无构建验证又偏离范围 |

---

## 四、后果与风险

1. **同步单测需迁为 `#[tokio::test]`**：移除 `static FALLBACK` 后，原在裸 `#[test]` 线程里触发 `OwnerDirectory::get_or_create` / `RootDirectory::ensure_tree` / `qaqh-mcp` 连接的测试会因无 ambient Tokio runtime 而直接 panic（刻意响法），须在 `P6-3` 同窗升级为 `#[tokio::test]` 或显式单次 `Runtime::new()`。
2. **`QaqhService::delete_session` 释放锁与 flush 的时序**：拆锁后必须通过红→绿并发反证保证「关闭会话树 → 刷新所有待落库写入 → 删除 DB 行 → 释放资源」的屏障不变量不被并发写打破。
3. **`v4.12.0` 版本位联动**：`P6-4` 根 `Cargo.toml` 由 `4.11.0` 递增至 `4.12.0` 后，需在同窗同步核验 `../qaqh-gpui/Cargo.lock`（path 依赖版本位随动）以保 `--locked` 绿灯。

**实施后回看（2026-11-30）**：风险 1 已按 `P6-3` 落地兑现——裸 `#[test]` 测试全部升级为 `#[tokio::test]`，全仓仅余 `crates/qaqh-gate/tests/{gate_test,response_stream_limits}.rs` 各 1 处 `static TEST_RT: LazyLock<tokio::runtime::Runtime>`（`v4.10 P5-4` 既有测试二进制基建，不是库内私建 runtime），按既有口径登记为 test-only 豁免；风险 2 由 `crates/qaqh-runtime/tests/cross_root_isolation.rs` 的红→绿并发反证覆盖（恢复 spec §4.1 的 `HOLD_MS=300` 真实停摆窗口，三探针各 < 20ms）；风险 3 由 `P6-4` 的 `cargo update --workspace`（31 个 workspace 成员版本位成对刷新、零第三方漂移）+ `cargo metadata --locked` 绿灯 + 姐妹仓 `../qaqh-gpui/Cargo.lock` 同窗刷新闭环。

---

## 五、落地清单与切片规格

所有切片规格统一落于 `docs/v4.12-4.15/specs/v4.12/`，执行严格遵循 `handoff` 一会话一切片协议：

- [x] `P6-0`：[P6-0-zombies-fossils-and-warnings.spec.md](../v4.12-4.15/specs/v4.12/P6-0-zombies-fossils-and-warnings.spec.md) — 已落地（`e7c3ac8a`）
- [x] `P6-1`：[P6-1-eliminate-json-call-and-command-detour.spec.md](../v4.12-4.15/specs/v4.12/P6-1-eliminate-json-call-and-command-detour.spec.md) — 已落地（`316d83a9`）
- [x] `P6-2`：[P6-2-demolish-qaqh-ringing-and-v2-ghost-layer.spec.md](../v4.12-4.15/specs/v4.12/P6-2-demolish-qaqh-ringing-and-v2-ghost-layer.spec.md) — 已落地（`f53db9ae`；`761beb91` 是 `Merge main into` 分支，方向 main→分支）
- [x] `P6-3`：[P6-3-async-qaqh-service-and-kill-async-rt.spec.md](../v4.12-4.15/specs/v4.12/P6-3-async-qaqh-service-and-kill-async-rt.spec.md) — 已落地（`a565ab99`，台账 `fee3c72d`）
- [x] `P6-4`：[P6-4-v4120-seal-and-reviewer-gate.spec.md](../v4.12-4.15/specs/v4.12/P6-4-v4120-seal-and-reviewer-gate.spec.md) — 已落地（版本递增 `b1480a25`、测试面补漏 `40839b0d`，实测数据见 §六；**已于 `c91dc98a` 合入 `main`**）

---

## 六、实施实测数据（2026-11-30 收官复核）

> 全部数字均由本节末列出的机器命令实测产出，未做人工估算。

1. **规模**（两种口径都给，均可由所载命令复现；整窗数字含文档回写本身，会随后续文档提交漂移，故代码面单独记一行）：
   - 整窗：`git diff --shortstat main..HEAD` = **2,068 文件 / `+5,209` / `−62,241`**（净删 57,032 行）；
   - 代码面：`git diff --shortstat main..HEAD -- crates/` = **160 文件 / `+5,110` / `−16,903`**；
   - 删除主体：`crates/qaqh-ringing`（926）、`qaqh-runtime/src/ringing/`（2,448）、`service/handlers/`（2,039）、5 个 `qaqh-ptc-*` 僵尸 crate 与 `docs/api-surface/`（8.2 MiB 化石）。
2. **上帝文件**：`crates/qaqh-runtime/src/service.rs` 总行数 `1,455 → 1,283`，生产行数（截到 `#[cfg(test)]`）`1,235 → 1,129`，净行数只减不增达标（宪法 #8）。`crates/qaqh-mcp/src/connection.rs` 生产行数 `1,040 → 1,039`。
3. **新增生产文件**：`git diff --diff-filter=A` 共 13 个新增生产 `.rs`，全部 `< 600` 生产行（最大 `service/session_ops.rs` 349 行、`service/accounts/mod.rs` 308 行）。
4. **幽灵与跳床归零**（订正正则 `qaqh[-_]ringing(?![-_a-zA-Z0-9/])|RingingCommand|RingingWorkerCommandEnvelope|RingingV2SyncResult|service_methods::|RealBackend::blocking|json_call\(|block_on_host|fallback_runtime|static FALLBACK`，豁免 `crates/qaqh-ffi/**`、`crates/qaqh-harmony-napi/**`、`crates/qaqh-ringing-v3/Cargo.toml`）：**0 命中**。`git diff -U0 main..HEAD -- crates/` 侧实测 `-RealBackend::blocking` **63**（`P6-3` 单提交内为 **68**，差额 5 处是 `P6-1`/`P6-2` 期间新引入、又被 `P6-3` 一并拔掉的调用点）、`-block_on_host` 20、`-runtime_handle()` 20、`-get_prompt_blocking` 7，`+` 侧全部为 0。
5. **物理删除目标**：`crates/qaqh-ringing`、`crates/qaqh-import`、`crates/qaqh-ptc-{core,bun,sdk,tools,qjs}`、`crates/qaqh-tool-core/src/async_rt.rs`、`crates/qaqh-runtime/src/ringing/`、`service/handlers/`、`service/{command,params}.rs`、`qaqh-ringing-runtime/src/attachment.rs`、`docs/api-surface/` 共 14 个路径 `test -e` 全部不存在。
6. **协议零漂移**：`crates/qaqh-core-vocab` 与 `crates/qaqh-ringing-v3` 对 `main` **零 diff**；`4.12.0` 构建期由 `build.rs` 生成的契约常量为 `PROTOCOL_REV = 2`、`PROTOCOL_FINGERPRINT = 345f5823e3e63ab1a5180ff89b44839247845c4e271e0da337e39a489b59128d`（与 `v4.11` 封板指纹逐字节一致）。V3 CI 源码红线（`axum_server|RINGING_V2|/ringing/v2|/control/v1|/marketplace/v1|v2_stream|qaqh-contract-export`）与依赖树红线（`qaqh-core-vocab`/`qaqh-ringing-v3`/`qaqh-v3-transport` 依赖树无 `serde_json`/`iroh`；`qaqh-daemon` 无 `iroh`）均 0 命中。
7. **编译与测试**（命令见本节末「复核命令」）：`RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins` **0 告警**；`cargo check --locked -j2 --workspace --all-targets` **0 error**（仅余 `qaqh-subagent` 2 / `qaqh-workspace` 2 / `qaqh-process-tools` 1 条既有 test-only 未用告警，与 `v4.11` 封板基线同源，非本版引入）。
8. **未验范围（诚实登记，宪法 #13）**：
   - **Windows 只做到交叉 `check`，未做实机行为验收**：宿主机 `rustup target list --installed` **确实包含** `x86_64-pc-windows-msvc`，已按 spec §1.3 执行 `cargo check --target x86_64-pc-windows-msvc -p qaqh-process-tools -p qaqh-tool-core --locked -j2` → **exit 0**（`cfg(windows)` 分支通过类型检查）；但**未**在 Windows 上跑任何测试/实机验收（PTY、Job Object 护栏、真窗口全部未验）。该 target 下 `qaqh-process-tools` 报 **2 条 `v4.11` `5738e310` 既有的 windows-only 未用告警**（`resource_guard.rs:19` 无条件导入的 `OnceLock` 仅 linux 分支使用、`manager.rs:250` 的 `mut guard_unit` 仅 linux 分支重新赋值），两文件在 `v4.12` **零改动**，不属本版 `-D warnings` 原生门禁范围，故本版不越界修改。
   - **`crates/qaqh-ffi` / `crates/qaqh-harmony-napi` 未编译**：二者在根 `Cargo.toml` `exclude` 中，`--workspace` 不构建，其 `qaqh-ringing` 引用按 spec §1 豁免归 `27.0.0` Mobile 窗口处理。
   - **GPUI 真窗口**：本版只核验 `../qaqh-gpui/Cargo.lock` 与 `qaqh-gpui-wire` `--locked` 编译，未做实机窗口联调（归 `v4.11` 已登记的 W-01..W-12 未验项与 `v4.15` `HS-05`）。

9. **封板门禁暴露并根治的 3 处 `P6-3` 测试面缺口**（`40839b0d`，零生产代码改动）：`P6-4` 首次把 spec §2 的全量 `cargo test` 七个 crate 套件跑穿，暴露 `P6-3` 切片未覆盖的集成 target 红灯——正是 §四.1 预判的「移除 `static FALLBACK` 后裸 `#[test]` 线程 panic」：① `qaqh-agent-runtime/tests/concurrent_tool_ports_p0_2.rs` 与 ② `tests/todo_host_isolation.rs` 在 8/2 个裸 `std::thread` 里直接 `owners.get_or_create()`，`SessionOwner::new` 的 `Handle::current()` 报 `there is no reactor running`；③ `qaqh-runtime` lib 的 `wait_agent_does_not_settle_while_child_turn_is_inflight` 在等待面改为 `tokio::time::sleep` 后失去旧 `thread::sleep` 的「钉死 runtime」副作用，1s 观察窗与子代理回合收口时间赛跑（连跑 3 次 2 绿 1 红，红跑 0.99s 正常收口）。修法：①② 测试内显式建共享 multi-thread runtime 并在各 worker `enter()`，泵任务落在真实宿主 runtime；③ 把上游首个 500 响应推迟 1.5s，使「在飞」在 1s 观察窗内成为确定性事实（连续 5 跑全绿）。三者均为测试面修正，未放宽任何断言、未改生产语义。

**复核命令**（`P6-4` spec §2 与本 ADR 数字的唯一来源，宿主机 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target`、全程 `-j2`）：

```bash
# 规模 / 上帝文件 / 新增文件
git diff --shortstat main..HEAD
git diff --diff-filter=A --name-only main..HEAD -- crates/
# 幽灵与跳床扫描（订正正则，见 §2.5 与 §五 P6-2 行）
rg -nP 'qaqh[-_]ringing(?![-_a-zA-Z0-9/])|RingingCommand|RingingWorkerCommandEnvelope|RingingV2SyncResult|service_methods::|RealBackend::blocking|json_call\(|block_on_host|fallback_runtime|static FALLBACK' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**' --glob '!crates/qaqh-ringing-v3/Cargo.toml'
# 协议常量（4.12.0 构建期真值）
grep -o 'PROTOCOL_REV: u32 = [0-9]*' "$CARGO_TARGET_DIR"/debug/build/qaqh-ringing-v3/*/out/contract.rs
# 编译与测试
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-v3-transport \
  -p qaqh-tool-core -p qaqh-session -p qaqh-agent-runtime -p qaqh-runtime
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --lib shell_lock_tests -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture
```
