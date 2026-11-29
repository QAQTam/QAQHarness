# SPEC: P6-2 — 物理处决 `qaqh-ringing`、`ringing/` 与 `service/handlers/`，建立 `SessionId` 对称内部命令

> **所属阶段**：`v4.12` 第 3 棒（本版本最大结构手术） · **前置要求**：`P6-1` 绿灯 · **下游交付**：`P6-3`（纯异步化与处决 `async_rt`）
> **工作区**：`../qaqh-wt-v4.12`（分支 `refactor/v4.12-async-service-and-demolish-v2-ghost`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §四 `P6-2` · **架构 ADR**：[ADR-0054](../../../adr/0054-v4-12-async-service-and-v2-ghost-demolition.md) §2.2–2.3、[ADR-0053](../../../adr/0053-agent-teammate-peer-model.md)

---

## 1. 勘察基线（2026-11-30 实测，已确认零越界依赖）

1. **外部与客户端边界核实**：
   - `qaqh-acp`：**0 引用** `qaqh-ringing`；
   - `../qaqh-gpui`：**0 引用** `qaqh-ringing`（仅依赖 `qaqh-ringing-v3`）；
   - `crates/qaqh-ffi`（已从根 `Cargo.toml` exclude，归属 `27.0.0` Mobile）：仍引用 `qaqh-ringing`，**本切片严禁改动它**，静态扫描按 `.github/workflows/v3-ci.yml` 同款口径豁免 `--glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'`。
2. **仅 5 个活跃 crate 依赖 `qaqh-ringing`**：
   - `qaqh-agent-runtime`：仅用 `ConversationSendMessage`（`session_input.rs`、`session_loop.rs`、单测）；
   - `qaqh-ringing-runtime`：仅 `pending_store.rs` 用 6 个回执状态/结果类型，`attachment.rs` 为 0 调用者死文件；
   - `qaqh-subagent`：仅 `host.rs:438` `SubagentHost::send_ringing(&self, session_id: &str, command: RingingCommand)`；
   - `qaqh-runtime`：`actors/{root_actor,directory,directory_sweeps}.rs`、`registry/{messaging,lifecycle,goal,spawn,mod,tests}.rs`、`host_impl.rs`、`ringing/**`、`service/{handlers/**,command.rs,params.rs}`、`service.rs` + 6 个集成测试文件；
   - `qaqh-daemon`：`v3_bridge/{receipts.rs, config_account.rs, session.rs, session/commands.rs, session/mappings.rs, shell.rs, system.rs}`。
3. **待物理删除路径（总计 ~6,400 行旧 V2 幽灵代码）**：
   - `crates/qaqh-ringing/`（整 crate + 从根 `Cargo.toml` `members` 移除）
   - `crates/qaqh-runtime/src/ringing/`（含 `mod.rs`、`views.rs`、`service_methods.rs`、`service_methods/accounts.rs`）
   - `crates/qaqh-runtime/src/service/handlers/`（7 个 handler 文件）
   - `crates/qaqh-runtime/src/service/command.rs`、`crates/qaqh-runtime/src/service/params.rs`
   - `crates/qaqh-ringing-runtime/src/attachment.rs`（0 外部调用者）
   - `QaqhService::handle`、`QaqhService::execute_ringing_command`、`QaqhService::send_ringing_command`

---

## 2. 冻结目标架构（精确类型与文件落点，禁止小模型自由发挥）

### 2.1 自有内部命令与输入类型（零触碰 `qaqh-core-vocab` / `qaqh-ringing-v3`）

1. **`crates/qaqh-agent-runtime/src/session_input.rs`**（替换 `qaqh_ringing::ConversationSendMessage`）：
   ```rust
   /// 会话输入载荷（纯内部类型，不走 V2 JSON tag 序列化；直接复用 V3/vocab 原语）。
   #[derive(Debug, Clone)]
   pub struct SessionTurnInput {
       pub text: String,
       pub images: Vec<qaqh_ringing_v3::ImageRefView>,
       pub input_purpose: qaqh_core_vocab::InputPurpose,
       pub inter_agent: Option<qaqh_core_vocab::InterAgentEnvelope>,
   }
   ```
   - 核对现 `ConversationSendMessage` 实际字段（如 `client_message_id` / `attachments` / `source` 等）——凡 `session_input.rs` / `session_loop.rs` / `registry/messaging.rs` 真实读取的字段一律保留为原生 Rust 强类型，**严禁保留任何未读死字段**；
   - 从 `crates/qaqh-agent-runtime/Cargo.toml` 删除 `qaqh-ringing`。

2. **`crates/qaqh-runtime/src/actors/command.rs`**（新建，`< 120` 行；替换 `RingingCommand` + `RingingWorkerCommandEnvelope`）：
   ```rust
   /// Per-Root Actor 内部会话命令（ADR-0053 前置接缝：按任意 session_id 对称，
   /// 严禁包含 AgentPath 或 "仅 root 可直聊" 的类型约束）。
   #[derive(Debug, Clone)]
   pub enum InternalSessionCommand {
       SendInput(qaqh_agent_runtime::session_input::SessionTurnInput),
       CancelTurn { turn_id: Option<String> },
       Truncate { turn_id: String },
       RespondPermission {
           call_id: String,
           approved: bool,
           scope: qaqh_core_vocab::PermissionGrantScope,
       },
       RespondAsk {
           interaction_id: String,
           answers: Vec<qaqh_ringing_v3::AskAnswer>,
       },
       DismissAsk {
           interaction_id: String,
       },
       ReloadConfig,
   }
   ```
   - `RootMsg::SendRinging { session_id, env, reply }` 改名为：
     ```rust
     RootMsg::Dispatch {
         session_id: String,
         command: InternalSessionCommand,
         reply: tokio::sync::oneshot::Sender<QaqhResult<()>>,
     }
     ```
   - `RootDirectory::send_ringing` → `RootDirectory::dispatch(&self, session_id: &str, command: InternalSessionCommand) -> QaqhResult<()>`；
   - `RootDirectory::broadcast_ringing` → `RootDirectory::broadcast_reload_config(&self) -> Vec<String>`（实码仅用于广播 `ReloadConfig`！）；
   - `QaqhService` 暴露 `pub fn dispatch_session_command(&self, session_id: &str, command: InternalSessionCommand) -> QaqhResult<()>`（以及 `pub fn broadcast_reload_config(&self) -> Vec<String>`）。

3. **`crates/qaqh-subagent/src/host.rs`**（消灭 `send_ringing`）：
   - 核对 `qaqh-subagent/src/**` 中对 `host.send_ringing(...)` 的实际调用（仅发送跨代理消息与中断子代理两种操作）；
   - 将 `SubagentHost::send_ringing(&self, session_id: &str, command: RingingCommand)` 替换为窄强类型方法：
     ```rust
     fn deliver_message(
         &self,
         session_id: &str,
         text: String,
         purpose: qaqh_core_vocab::InputPurpose,
         envelope: qaqh_core_vocab::InterAgentEnvelope,
     ) -> Result<(), String>;
     fn cancel_session_turn(&self, session_id: &str) -> Result<(), String>;
     ```
     （若实码仅有其中之一或有更多真实调用，按真实调用精确收敛，零无用方法）；
   - 从 `crates/qaqh-subagent/Cargo.toml` 删除 `qaqh-ringing`；同步更新 `crates/qaqh-runtime/src/host_impl.rs` 与 `registry/spawn.rs` 实现。

4. **`crates/qaqh-ringing-runtime/src/pending_store.rs`**（自持回执类型）：
   - 将 `pending_store.rs` 依赖的 6 个 V2 回执类型直接收敛为本模块自有的简洁类型（`CommandReceiptState` / `CommandReceiptStatus` / `SyncCommandResult` / `ExistingCommandResult` 等），不再带 `RingingV2*` 前缀（**注意避开 `v3-ci` 禁词 `RINGING_V2`**）；
   - 删除未使用的 `crates/qaqh-ringing-runtime/src/attachment.rs` 及其 `lib.rs` 导出；
   - 同步更新 `crates/qaqh-daemon/src/v3_bridge/receipts.rs` 与 `pending_store/boundary_tests.rs`；
   - 从 `crates/qaqh-ringing-runtime/Cargo.toml` 删除 `qaqh-ringing`。

### 2.2 活跃业务逻辑迁出映射（防 `service.rs` 膨胀！）

> **铁律**：`service.rs`（当前 `1,455` 行）在本切片完成后**净行数必须显著下降**（至少 `-50` 行，因为删除了 `handle` / `execute_ringing_command` / `send_ringing_command`）。严禁把被删目录的逻辑塞回 `service.rs`！

| 原位置 | 活跃内容 | 新落点（单文件非测试 `< 600` 行） |
|---|---|---|
| `ringing/views.rs` | `SessionActivity`（**直接用 `qaqh_core_vocab::ActivityState` 替换重复的 `SessionActivityState`**）；`ExecSessionView` / `ContentValue` 仅被已删的 `handlers/session.rs` 使用 → **随 `ringing/views.rs` 一起物理删除** | `crates/qaqh-runtime/src/activity.rs`（`< 80` 行） |
| `ringing/service_methods.rs` | `ShellOpenParams` / `ShellView` / `ShellCloseResult` / `ShellListResult` | `crates/qaqh-runtime/src/shell/types.rs`（`< 120` 行，由 `shell/mod.rs` 重导出） |
| `service/handlers/providers.rs`（828 行，超 600！） | `session_tool_catalog`、`provider_catalog`、`provider_presets`、`provider_upsert`、`provider_delete`、`provider_model_upsert`、`provider_model_delete`、`set_default_model_selection`、`patch_session_settings`、`reconcile_dsaccount_*`；其中 `ProviderUpsertDto` / `SecretWrite` / `SessionSettingsPatch` / `ToolsSettingPatch` 直接复用 `qaqh-ringing-v3` 或定义在 `service/providers/types.rs` | **必须拆分**为 `crates/qaqh-runtime/src/service/providers/{mod.rs, types.rs, catalog.rs, dsaccount.rs}`（每个文件 `< 450` 行） |
| `service/handlers/goal.rs`（245 行） | `goals_config`、`publish_goal`、`set_goal`、`clear_goal`（给 `goal_host.rs` 与 `v3_bridge/session.rs` 直接调用；使用 `qaqh_core_vocab::GoalStatus`！） | `crates/qaqh-runtime/src/service/goal.rs`（`< 260` 行） |
| `service/handlers/session.rs`（437 行）+ `service/params.rs`（38 行） | `create_session_command`、`optional_tool_mode`、`validate_tool_mode`（`handle()` 中的 V2 JSON 分发和 `exec_session.list`/`output` 死转换一并删除） | 并入 `crates/qaqh-runtime/src/service/session_ops.rs`（保证 `< 450` 行） |
| `service/handlers/system.rs` + `service/stats.rs` | `save_config_patch`（原 `RingingCommand::ConfigSave`）；`dashboard`/`activity` 如仅被 V2 `handle` 用则物理删除 | 并入 `crates/qaqh-runtime/src/service/config_ops.rs`（`< 200` 行） |
| `service/handlers/{gitx,task,workspace}.rs` + `service/{fs_git,plan}.rs` | 核实全部生产调用者：V3 的 `gitx`/`fs`/`workspace` 已直接走 `v3_bridge/{gitx,fs,workspace}.rs`！`service/fs_git.rs` 若仅被集成测试 `remote_fs_allowlist.rs` 用，核实 `remote_fs_allowlist.rs` 测试目标后要么迁至 `v3_bridge/fs` 同源校验，要么保留最小 `fs_allowlist` 函数于 `service/fs_allowlist.rs`（`< 150` 行），删除死 V2 `plan.rs` / `handlers/{gitx,task,workspace}.rs` | 无死文件残留，触及 crate `0 warnings` |

### 2.3 6 个 `qaqh-runtime/tests/` 集成测试迁移清单（防断言退水！）

| 集成测试文件 | 原调用方式 | 迁后调用方式（**保持全部断言等价，禁止删弱！**） |
|---|---|---|
| `tests/config_single_writer.rs` | `service.execute_ringing_command(Global, ConfigSave)` | `service.save_config_patch(patch)` |
| `tests/cross_root_isolation.rs` | `service.handle("session.list" / "session.activity")` + `service.send_ringing_command` | `service.list_sessions(true)` + `service.activity_snapshot()` + `service.dispatch_session_command(...)` |
| `tests/list_sessions_lock_boundary.rs` | `service.handle("session.list" / "session.activity")` | `service.list_sessions(true)` + `service.activity_snapshot()` |
| `tests/provider_catalog_cas.rs` | `use qaqh_ringing::{ProviderUpsertDto, SecretWrite}` | 改用 `qaqh_runtime::service::providers::types::{ProviderUpsertDto, SecretWrite}` |
| `tests/provider_revision_zero.rs` | 同上 | 同上 |
| `tests/tool_surface_freeze_rpc.rs` & `tool_surface_schema_shape.rs` | `use qaqh_ringing::{SessionSettingsPatch, ToolsSettingPatch, RingingCommand}` | 改用 `qaqh_runtime::service::providers::types::{SessionSettingsPatch, ToolsSettingPatch}` + 新 `SubagentHost` 签名 |
| `tests/remote_fs_allowlist.rs` | `service.handle("fs.read" / "fs.list")` | 改调强类型 `service.read_remote_file` / `service.list_remote_directory`（或对应保留函数，**禁止删除该安全测试**） |

---

## 3. 小模型防歪红线（本切片最容易写歪的 6 个坑）

1. **严禁换皮保留 `RingingCommand`**：如果新枚举里还带着 `#[serde(tag = "type")]` 或 `ConfigSave` / `ProviderUpsert` / `WorkspaceCreate` 等非会话命令，就是换皮搬家，Reviewer 必签 `NO-GO`。`InternalSessionCommand` 只收**发往单会话 `RootActor` 的 7 个变体**。
2. **严禁修改 `qaqh-core-vocab/src/**` 与 `qaqh-ringing-v3/src/**`**：`git diff main..HEAD -- crates/qaqh-core-vocab crates/qaqh-ringing-v3` 必须为空！
3. **严禁新建 `> 600` 行的 `.rs` 文件**：特别注意 `handlers/providers.rs` 原有 828 行，必须拆成多文件，禁止整文件 `git mv` 敷衍。
4. **严禁往 `InternalSessionCommand` 或 `SubagentHost` 塞 `AgentPath`**：严格遵守 ADR-0053 前置接缝。
5. **严禁动 `crates/qaqh-ffi/`**：它是 workspace exclude 成员，留给 `27.0.0`。
6. **保留幂等回执与权限范围映射语义**：`v3_bridge/session/commands.rs` 里 `PermissionGrantScope`、`AskAnswer`、`GoalStatus` 现在可直接复用 `qaqh_core_vocab` / `qaqh_ringing_v3`，连带把 `v3_bridge/session/mappings.rs` 里重复的转换函数一并清掉！

---

## 4. 允许修改白名单

- 根 `Cargo.toml`、`Cargo.lock`（移除 `crates/qaqh-ringing`）
- 物理删除：`crates/qaqh-ringing/`、`crates/qaqh-runtime/src/ringing/`、`crates/qaqh-runtime/src/service/handlers/`、`crates/qaqh-runtime/src/service/command.rs`、`crates/qaqh-runtime/src/service/params.rs`、`crates/qaqh-ringing-runtime/src/attachment.rs`
- `crates/qaqh-agent-runtime/{Cargo.toml, src/{session_input.rs, session_loop.rs, session_loop_tests.rs, permission_reject_verify_tests.rs}}`
- `crates/qaqh-ringing-runtime/{Cargo.toml, src/{lib.rs, pending_store.rs, pending_store/**}}`
- `crates/qaqh-subagent/{Cargo.toml, src/{host.rs, lib.rs, v2.rs, lib_tests.rs, host_isolation_tests.rs}}`
- `crates/qaqh-runtime/{Cargo.toml, src/**, tests/**}`
- `crates/qaqh-daemon/{Cargo.toml, src/v3_bridge/**}`
- `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md`（仅回填 §九 `P6-2` 台账行）

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 物理删除断言
for p in crates/qaqh-ringing crates/qaqh-runtime/src/ringing \
         crates/qaqh-runtime/src/service/handlers crates/qaqh-runtime/src/service/command.rs \
         crates/qaqh-runtime/src/service/params.rs crates/qaqh-ringing-runtime/src/attachment.rs; do
  test ! -e "$p" || { echo "STILL EXISTS: $p"; exit 1; }
done

# 2. 零幽灵引用扫描（沿用 v3-ci.yml 口径豁免 excluded mobile FFI）
! rg -n 'qaqh[-_]ringing\b|RingingCommand|RingingWorkerCommandEnvelope|RingingV2SyncResult|service_methods::|execute_ringing_command|send_ringing_command' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'

# 3. V3 协议零改动自证
test -z "$(git diff main..HEAD -- crates/qaqh-core-vocab crates/qaqh-ringing-v3)"

# 4. 新文件 < 600 行 & service.rs 净减自证
python3 - <<'EOF'
import subprocess
before = len(subprocess.check_output(["git", "show", "main:crates/qaqh-runtime/src/service.rs"]).decode().splitlines())
after = len(open("crates/qaqh-runtime/src/service.rs").read().splitlines())
print(f"service.rs: {before} -> {after} (delta {after - before})")
assert after < before, f"service.rs must shrink, got {before} -> {after}"
added = subprocess.check_output(["git", "diff", "--diff-filter=A", "--name-only", "main..HEAD", "--", "crates/"]).decode().splitlines()
for p in added:
    if not p.endswith(".rs") or "test" in p:
        continue
    lines = open(p).read().splitlines()
    prod = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
    assert prod < 600, f"added file too large: {p} ({prod} prod lines)"
print(f"checked {len(added)} added files: all < 600 prod lines")
EOF

# 5. 编译与全套关键测试（0 warnings）
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-ringing-runtime -p qaqh-subagent -p qaqh-agent-runtime --lib
cargo test --locked -j2 -p qaqh-runtime
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture

# 6. 主仓干净
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```

---

## 6. Reviewer 速审卡片（低成本验收）

1. 看 `git diff --diff-filter=A --name-only main..HEAD` 确认所有新文件按 §2.2 域拆分、单文件 `< 600` 行，且无 `MiniRingingCommand` / `serde(tag = "type")` 换皮壳；
2. 看 `crates/qaqh-runtime/src/actors/command.rs` 确认 `InternalSessionCommand` 仅含 7 个单会话变体且零 `AgentPath`；
3. 看 `git diff main..HEAD -- crates/qaqh-runtime/tests/` 确认 7 个集成测试全部迁至强类型入口且**核心断言未删弱**；
4. 复跑 §5 脚本（含 `service.rs` 净减与 `v3-ci` 静态扫描）。
