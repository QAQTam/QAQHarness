# ADR-0054: v4.12 斩断同步跳床与 V2 幽灵中转——`QaqhService` 纯异步化、`qaqh-ringing`/`async_rt` 物理处决与 `SessionId` 对称内部命令

状态: `已采纳（未实施 · 排期 v4.12 P6-0..P6-4）` · 2026-11-30 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1、2、3、5、6、7、8、10、12、13、14 条）、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0050](0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)、[ADR-0053](0053-agent-teammate-peer-model.md)、[V4_12_TO_V4_15_REFORM_PLAN.md](../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md) §四 · **决策人：仓库所有者**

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

---

## 五、落地清单与切片规格

所有切片规格统一落于 `docs/v4.12-4.15/specs/v4.12/`，执行严格遵循 `handoff` 一会话一切片协议：

- [ ] `P6-0`：[P6-0-zombies-fossils-and-warnings.spec.md](../v4.12-4.15/specs/v4.12/P6-0-zombies-fossils-and-warnings.spec.md)
- [ ] `P6-1`：[P6-1-eliminate-json-call-and-command-detour.spec.md](../v4.12-4.15/specs/v4.12/P6-1-eliminate-json-call-and-command-detour.spec.md)
- [ ] `P6-2`：[P6-2-demolish-qaqh-ringing-and-v2-ghost-layer.spec.md](../v4.12-4.15/specs/v4.12/P6-2-demolish-qaqh-ringing-and-v2-ghost-layer.spec.md)
- [ ] `P6-3`：[P6-3-async-qaqh-service-and-kill-async-rt.spec.md](../v4.12-4.15/specs/v4.12/P6-3-async-qaqh-service-and-kill-async-rt.spec.md)
- [ ] `P6-4`：[P6-4-v4120-seal-and-reviewer-gate.spec.md](../v4.12-4.15/specs/v4.12/P6-4-v4120-seal-and-reviewer-gate.spec.md)
