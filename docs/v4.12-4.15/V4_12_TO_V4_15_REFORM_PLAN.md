# V4.12–V4.15 反腐清场、机构改革、树干锁死与硬标准测试执行蓝图（27.0.0 准入定版）

> **状态**：`v4.12 已实施并合入 main（4.12.0）；v4.13 已实施并合入 main（4.13.0，merge 61d0e565；P7-0..P7-4 + 三处审查修正 + protocol_rev 4；gpui 同窗同步 e4939ff）；v4.14 已实施并合入后端 main（4.14.0；P8-0..P8-5；三审整改后后端单仓合入，gpui 由所有者另行同步）；v4.15 待实施（其切片规格随前置版本收官补齐）` · 2026-11-29（2026-11-30 落档 v4.12 ADR-0054/规格/封板台账与 v4.13 ADR-0056/P7-0..P7-4 规格；2026-11-30 v4.13 实施/审查修正/台账订正回写；2026-12-01 v4.14 后端封板合入） · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md)、[ADR-0050](../adr/0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)、[ADR-0053](../adr/0053-agent-teammate-peer-model.md)、[ADR-0054](../adr/0054-v4-12-async-service-and-v2-ghost-demolition.md)、[ADR-0056](../adr/0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md)
>
> **所有者拍板锁定**：
> 1. **不 fork Codex**，坚定延续 QAQHarness 自有护城河（RingingV3 纯血二进制多路流 + `qaqh-gpui` + 四端点平等网关 + `sbx-win` + Per-Root Actor + SQLite 单权威）；
> 2. **严守四版本止损线（绝不扩到 `v4.16–4.20`）**：`v4.11` 桌面封板后，仅用 `v4.12`–`v4.15` 四个版本完成三刀历史包袱卸载 + Loop 轻量化树干剥权 + 一条硬标准测试线，随后立刻进入 **`27.0.0` 系列（`27.0.0-alpha.1` Agent Teammate 平等队友体系 → `alpha.2` PTC / Code Mode v2 → `alpha.3` 远端 QUIC → `beta.1`/`27.0.0` Mobile 适配，见 [V27_0_ALPHA_1_PLAN.md](../v27.0/V27_0_ALPHA_1_PLAN.md)）**；
> 3. **`mutil-ai` 不再独立发布**，于 `v4.14 P8-4` 与 `qaqh-gate` 物理合并为统一基础设施 `qaqh-llm`。
>
> **配套文档**：前置桌面联调蓝图 [V4_11_EXECUTION_PLAN.md](../v4.9-4.11/V4_11_EXECUTION_PLAN.md) · 强模型 / 人工验收手册 [V4_12_TO_V4_15_REVIEWER_GUIDE.md](V4_12_TO_V4_15_REVIEWER_GUIDE.md) · 下游里程碑 [V27_0_ALPHA_1_PLAN.md](../v27.0/V27_0_ALPHA_1_PLAN.md)

---

## 一、核心诊断：为什么必须先卸下这五类历史包袱

基于 `v4.10` 合入后（`c015187e`）的 `codegraph sync`（5,142 节点 / 30,030 引用）与全仓 42 个 crate 依赖图谱实测，主干仍存在五类会持续拖累 `27.0.0` 新功能开发的病灶：

1. **三明治跳床**：`v3_server`（async）→ `RealBackend::blocking`（64 处 `spawn_blocking`）→ `QaqhService`（sync 壳）→ `async_rt::block_on_host`（回跳 async + 进程级 `FALLBACK` runtime）；
2. **V2 幽灵中转层**：仅为了 `v3_bridge` 里 5 处 `json_call(...)` 与若干 `RingingCommand` 中转，保留了 `qaqh-ringing`（904 行）+ `qaqh-runtime/src/ringing/` & `service/handlers/`（5,544 行）；
3. **二道贩子泵与伪防御轮询**：`v3_bridge/projector.rs` 在 `SessionOwner` 与 `SessionRuntime` 之间二次搬运并每 `250ms` 轮询 SQLite `session_exists`；生产路径残存 20+ 处 `thread::sleep` 与 `server.rs` 3s 僵尸 receipt 巡检；
4. **`SessionLoop` 仍被 85% 非核心职责寄生**：`qaqh-agent-runtime` 生产代码 `10,145` 行中，真正纯 Loop 调度树干仅 `1,565` 行（15%）；其余 `8,580` 行把重试续写、Handoff 镜像与窗口观测、特权工具硬编码（`"ask_user"`/`"handoff"`/`"session_title"`）、上下文拼装、交互 `oneshot` 表、输出泄洪闸与配额账本全挂在 `SessionLoop` 身上；
5. **碎片化 42 个 crate + 多胞胎 DTO + 僵尸目录**：10 个 crate 的 fan-in 为 `0` 或 `1`；`qaqh-types` 成为 fan-in = `19` 的大杂烩；`TodoItemView`（4 份）、`WorktreeView`（3 份）、`ToolError`（3 份）、`InterAgent*`（3 份）多处重名；6 个僵尸/孤儿 crate + `docs/api-surface/`（8.2 MiB 旧 V2 金标准化石）持续污染索引。

---

## 二、小模型接力施工铁律（`handoff` 一会话一切片协议）

本蓝图专为**小模型 Agent 按切片接力**设计，强约束以下 7 条纪律：

1. **一会话只做 1 个切片（`P6-X` / `P7-X` / `P8-X` / `P9-X`）**：严禁单会话跨切片混做；每个切片必须全部机器验收脚本 exit 0 且 commit 后，才允许封箱 `handoff` 交下一棒。
2. **每版本 1 个独立平级 worktree**（遵循宪法 #14/#15）：
   - `v4.12`：`../qaqh-wt-v4.12`（分支 `refactor/v4.12-async-service-and-demolish-v2-ghost`）
   - `v4.13`：`../qaqh-wt-v4.13`（分支 `refactor/v4.13-single-bus-dedup-and-turn-trunk`）
   - `v4.14`：`../qaqh-wt-v4.14`（分支 `refactor/v4.14-crate-consolidation-and-rename`）
   - `v4.15`：`../qaqh-wt-v4.15`（分支 `test/v4.15-hard-standard-gate`）
   - **严禁误改主仓 `main` 工作树**（每切片提交前必须确认 `git -C /home/qaqtam/项目/qaqh-backend status -sb` 干净）；**全仓禁用 `git checkout`**。
3. **宿主机资源硬守卫（7.7 GiB RAM / 8 核基线）**：所有 Cargo 命令必须显式携带 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target` 与 `-j2`；严禁每改数行就全量 `--release` 编译。
4. **反退化六不准（汲取 v4.10 审计与录屏复读事故实录）**：
   - **不准占位混编**：严禁用 `Default::default()` / `None` / 空 `Vec` 糊过去求编译；
   - **不准断点弃接**：写了新函数/转换器必须在热路径有真实调用者（触及 crate 必须 `0 warnings`）；
   - **不准丢失被删中间层的隐含语义**：拆除任何旧桥/旧泵前，必须核对它原本承担的语义转换（如增量切片、删除通知、脱敏）是否已由上游显式承接，并用端到端测试证明；
   - **不准断言退水**：不许删弱既有测试，不许新增 `#[ignore]`，不许保留过时旧语义断言；
   - **不准注释写禁词炸 CI**：在协议隔离 crate（`qaqh-core-vocab` / `qaqh-ringing-v3` / `qaqh-protocol` 等）中，**连注释里也不得出现 `serde_json` / `RINGING_V2` / `axum_server` / `legacy_` / `compat_`**；
   - **不准原地建小号 compat 壳或超行红线**：删除旧层直接改调用方；新增/改写生产 `.rs` 文件单文件非测试代码 `< 600` 行，既有 `> 1,000` 行生产文件净行数只减不增（宪法 #8）。
5. **先立红灯再落刀（宪法 #12）**：凡涉及并发、语义迁移、去轮询、树干剥权、硬闸门，必须先写旧实现必红的反证测试或静态扫描，观察红灯后再实施至变绿。
6. **版本收官三件套**：每版本最后一个切片必须同步完成：① 根 `Cargo.toml` 版本递增（`4.12.0` / `4.13.0` / `4.14.0` / `4.15.0`）+ `Cargo.lock` 同步；② 本蓝图 §九进度台账 + 对应 ADR 状态回写；③ 交由 Reviewer 按 [V4_12_TO_V4_15_REVIEWER_GUIDE.md](V4_12_TO_V4_15_REVIEWER_GUIDE.md) 签发 `GO` 后 `--no-ff` 合入 `main` 并删除 worktree。
7. **标准 `handoff` 交接模板（每切片末必填）**：
   ```markdown
   ## Handoff: <SLICE_ID> -> <NEXT_SLICE_ID>
   - Worktree & Branch: `<path>` @ `<branch>`
   - HEAD Commit: `<sha>` (`git log -1 --oneline`)
   - Main Repo Clean Check: `git -C /home/qaqtam/项目/qaqh-backend status -sb` == clean
   - Machine Verification Results: `<逐条命令 + 精确 passed/failed + 触及 crate warnings=0>`
   - Landed Interfaces / Deleted Targets: `<下游需消费的新增符号或已物理删除的路径>`
   - Preserved Semantics Check: `<本次删除的中间层原有职责及其新承接点>`
   - Known Unverified Scope / Notes: `<如实登记，不得隐瞒>`
   - Next Slice Entry: Read `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md` §<NEXT_SECTION>.
   ```

---

## 三、总览拓扑：`v4.12` – `v4.15` 切片地图（4 个版本 / 19 个切片）

```text
[v4.11] 原定计划：桌面端真机全流程联调封板（不在本蓝图改动范围）
   │
   ▼
[v4.12 第一刀：斩断同步跳床与 V2 幽灵中转]         P6-0 → P6-1 → P6-2 → P6-3 → P6-4
   │  产出：QaqhService 纯 async；0 blocking/block_on_host/FALLBACK；
   │       物理删 qaqh-ringing / service_methods / handlers / 6 僵尸 crate / api-surface
   ▼
[v4.13 第二刀：拆二道泵、清轮询、多胞胎与树干剥权]   P7-0 → P7-1 → P7-2 → P7-3 → P7-4
   │  产出：物理删 projector.rs(250ms poll)；事件单总线；清生产 sleep/3s 巡检；
   │       多胞胎 DTO 归一 + 删 ModelToolPlan；
   │       Loop 轻量化树干剥权（RetryLayer / InteractionBroker / Handoff 归位 / 树干<=1500行）
   ▼
[v4.14 第三刀：Crate 机构大合并与去黑话改名]         P8-0 → P8-1 → P8-2 → P8-3 → P8-4 → P8-5
   │  产出：42 crates → <=18 crates；qaqh-protocol / qaqh-transport / qaqh-auth /
   │       qaqh-tools / qaqh-engine / qaqh-llm（并回 mutil-ai）；物理删 qaqh-types；同步 GPUI
   ▼
[v4.15 终极铁闸：六维硬标准测试与 27.0.0 准入]       P9-0 → P9-1 → P9-2 → P9-3
   │  产出：HS-01..HS-06 全量入 CI（含树干体积/禁词/依赖红线、流式真增量、8GiB 压测、
   │       故障注入、GPUI 联动、PTC 扩展点验证），签发 27.0.0 准入绿灯
   ▼
[27.0.0] 全新开发态：PTC (Code Mode v2) 正式接线 + 远端 QUIC + Mobile 适配
```

---

## 四、`v4.12`（第一刀）：斩断同步跳床与 V2 幽灵中转

> **版本目标**：消灭**老虎 1**（`async → spawn_blocking → block_on_host` 三明治跳床）与**老虎 2**（`qaqh-ringing` + `service_methods` + `service/handlers` V2 幽灵分发层），同步清扫 6 个僵尸 crate 与 `docs/api-surface/` 化石。
> **架构 ADR**：[ADR-0054](../adr/0054-v4-12-async-service-and-v2-ghost-demolition.md)（已采纳并实施 · `4.12.0` 已合入 `main`）

### `v4.12` 刚性切片规格（2026-11-30 定稿，接力施工与审阅以此为准）

| 切片 | 设计规格 |
|---|---|
| `P6-0` | [specs/v4.12/P6-0-zombies-fossils-and-warnings.spec.md](specs/v4.12/P6-0-zombies-fossils-and-warnings.spec.md) |
| `P6-1` | [specs/v4.12/P6-1-eliminate-json-call-and-command-detour.spec.md](specs/v4.12/P6-1-eliminate-json-call-and-command-detour.spec.md) |
| `P6-2` | [specs/v4.12/P6-2-demolish-qaqh-ringing-and-v2-ghost-layer.spec.md](specs/v4.12/P6-2-demolish-qaqh-ringing-and-v2-ghost-layer.spec.md) |
| `P6-3` | [specs/v4.12/P6-3-async-qaqh-service-and-kill-async-rt.spec.md](specs/v4.12/P6-3-async-qaqh-service-and-kill-async-rt.spec.md) |
| `P6-4` | [specs/v4.12/P6-4-v4120-seal-and-reviewer-gate.spec.md](specs/v4.12/P6-4-v4120-seal-and-reviewer-gate.spec.md) |

| 切片 | 核心职责 | 允许修改白名单 | 物理清零 / 验收红线 |
|---|---|---|---|
| **P6-0** | **物理清扫僵尸 crate、V2 化石与 v4.9 死代码** | 根 `Cargo.toml`、`Cargo.lock`、`crates/qaqh-ptc-*`、`docs/api-surface/`、`crates/qaqh-file-tools/src/**`、`crates/qaqh-workspace/src/**`、`crates/qaqh-subagent/{Cargo.toml,src/**}`、`crates/qaqh-gitx/Cargo.toml`、`crates/qaqh-runtime/src/registry/**` | 物理删除 `qaqh-ptc-{core,bun,sdk,tools,qjs}`、`docs/api-surface/`（8.2 MiB；`crates/qaqh-import` 已提前清零）；清零全仓存量 21 条 `dead_code` / `unused_imports` / manifest 警告（严禁 `#[allow(dead_code)]` 盖盖子） |
| **P6-1** | **消灭 `v3_bridge` 全部 5 处 `json_call` 与 `RingingCommand` 伪装校验** | `crates/qaqh-daemon/src/v3_bridge/**`、`crates/qaqh-runtime/src/service.rs`、`crates/qaqh-runtime/src/service/{config_ops.rs,session_ops.rs,accounts/**}` | 为 `config_load`、`todo.list`、`skills_catalog`、`account_*`、`provider_model_upsert` 在 `QaqhService` 域模块提供直接强类型 Rust 方法（`service.rs` 不膨胀）；物理删除 `RealBackend::json_call` 与 `config_account.rs:167` 的 `json!({ "type": "provider.model.upsert" })` 绕路；`rg 'json_call\(' crates/` == 0 |
| **P6-2** | **物理处决 `qaqh-ringing`、`service_methods.rs`、`ringing/views.rs` 与 `service/handlers/`** | 根 `Cargo.toml`、`Cargo.lock`、`crates/qaqh-ringing/**`、`crates/qaqh-runtime/**`、`crates/qaqh-agent-runtime/**`、`crates/qaqh-daemon/src/v3_bridge/**`、`crates/qaqh-subagent/**`、`crates/qaqh-ringing-runtime/**` | `RootActor` / `registry/messaging.rs` / `v3_bridge/session.rs` 直接消费 `SessionId` 对称强类型内部命令（零触碰 `qaqh-core-vocab`/`qaqh-ringing-v3`）；**物理删除** `crates/qaqh-ringing/`、`crates/qaqh-runtime/src/ringing/`、`crates/qaqh-runtime/src/service/handlers/`、`crates/qaqh-runtime/src/service/command.rs`、`crates/qaqh-runtime/src/service/params.rs`、`crates/qaqh-ringing-runtime/src/attachment.rs` |
| **P6-3** | **`QaqhService` 全量异步化 + 消灭 64 处 `RealBackend::blocking` 与 `async_rt`** | `crates/qaqh-runtime/src/**`、`crates/qaqh-daemon/src/v3_bridge/**`、`crates/qaqh-agent-runtime/src/**`、`crates/qaqh-session/src/**`、`crates/qaqh-mcp/src/**`、`crates/qaqh-tool-core/src/async_rt.rs`、`crates/qaqh-tool-core/src/lib.rs`、`crates/qaqh-workspace/src/lib.rs` | `QaqhService` 面向 `v3_bridge` 的全部方法改为 `pub async fn`（直接 `.await` `RootActor`、`SessionOwner`、`Db`）；物理删除 `RealBackend::blocking`（64 处归零）与 `crates/qaqh-tool-core/src/async_rt.rs`（`block_on_host` + `FALLBACK` runtime 归零）；仅纯阻塞 OS/FS 局部调用内部使用 `tokio::task::spawn_blocking` |
| **P6-4** | **`v4.12` 收官验收、版本 `4.12.0` 与合入门禁** | 根 `Cargo.toml`、`Cargo.lock`、`docs/v4.12-4.15/**`、`docs/adr/**` | 全仓 `--all-targets` 0 error；触及 crate 0 warnings；`v3-ci.yml` + `v4.12` 机器脚本全绿；bump `4.12.0`（同步 `../qaqh-gpui/Cargo.lock`） |

### `v4.12` 越界停机条件
1. 删除 `qaqh-ringing` 时发现 `qaqh-acp` 或 `../qaqh-gpui` 存在未预料的直接引用（2026-11-30 实码核查均为 0；已 exclude 的 `qaqh-ffi` 按 `v3-ci.yml` 豁免，禁止触碰）；
2. 异步化 `QaqhService` 导致 `shell_lock_tests` 或 `cross_root_isolation`（L-01 `< 20ms`）退化；
3. 删除 `async_rt` 时发现某同步 CLI 入口确实在 Tokio runtime 外调用异步逻辑——必须在入口显式构建单次 runtime，禁止偷偷重建全局 `static FALLBACK`。

### `v4.12` 机器验收脚本（P6-4 终检必全绿）
```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

for p in crates/qaqh-ringing crates/qaqh-import crates/qaqh-ptc-core crates/qaqh-ptc-bun \
         crates/qaqh-ptc-sdk crates/qaqh-ptc-tools crates/qaqh-ptc-qjs \
         crates/qaqh-tool-core/src/async_rt.rs crates/qaqh-runtime/src/ringing \
         crates/qaqh-runtime/src/service/handlers crates/qaqh-runtime/src/service/command.rs \
         crates/qaqh-runtime/src/service/params.rs crates/qaqh-ringing-runtime/src/attachment.rs \
         docs/api-surface; do
  test ! -e "$p"
done

# 修正（`P6-2` 实测登记，非放水）：`qaqh[-_]ringing\b` 的 `\b` 会把**存活**的
# `qaqh-ringing-runtime` / `qaqh-ringing-v3` / ALPN 串 `qaqh-ringing/3` 全部
# 误判（`-`、`/` 都是非单词字符）——改用 PCRE2 前瞻排除这三类后缀。
# `crates/qaqh-ringing-v3/Cargo.toml` 单文件豁免：该 crate 的注释以「永久禁止」
# 名义列举已拆契约 crate 名（名词清单，非引用），而 `P6-2` gate #3 明令该 crate
# 零 diff，两者不可同时满足；其余 `qaqh-ringing-v3` 源码仍在扫描面内。
! rg -nP 'qaqh[-_]ringing(?![-_a-zA-Z0-9/])|RingingCommand|RingingWorkerCommandEnvelope|RingingV2SyncResult|service_methods::|RealBackend::blocking|json_call\(|block_on_host|fallback_runtime|static FALLBACK' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**' \
  --glob '!crates/qaqh-ringing-v3/Cargo.toml'

cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-v3-transport -p qaqh-tool-core -p qaqh-session -p qaqh-agent-runtime -p qaqh-runtime
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture
```

---

## 五、`v4.13`（第二刀）：拆二道泵、清轮询补丁、收敛多胞胎与 Loop 树干剥权

> **版本目标**：消灭**老虎 3**（`projector.rs` 二道泵 + 250ms SQLite 轮询）、**老虎 4**（生产 `sleep` 轮询与 3s 僵尸巡检）、**老虎 5**（0 调用者的 `ModelToolPlan`）、**苍蝇 1**（多胞胎 DTO），并完成 **Loop 轻量化树干剥权**（不追求过度抽象，精准拔除 5 项寄生职责，把纯树干锁死进独立目录 `turn_engine/`）。
>
> **架构 ADR**：[ADR-0056](../adr/0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md)（`已采纳并实施（4.13.0，merge 61d0e565）` · 2026-11-30 基于 `main @ 14ec6404` 实码核查定稿）。

### `v4.13` 刚性切片规格（2026-11-30 定稿，接力施工与审阅以此为准）

| 切片 | 设计规格 |
|---|---|
| `P7-0` | [specs/v4.13/P7-0-single-event-bus-and-demolish-projector.spec.md](specs/v4.13/P7-0-single-event-bus-and-demolish-projector.spec.md) |
| `P7-1` | [specs/v4.13/P7-1-purge-prod-sleep-and-stale-receipt-sweep.spec.md](specs/v4.13/P7-1-purge-prod-sleep-and-stale-receipt-sweep.spec.md) |
| `P7-2` | [specs/v4.13/P7-2-dedup-multi-twin-dtos-and-kill-model-tool-plan.spec.md](specs/v4.13/P7-2-dedup-multi-twin-dtos-and-kill-model-tool-plan.spec.md) |
| `P7-3` | [specs/v4.13/P7-3-turn-engine-trunk-extraction-and-plugin-seams.spec.md](specs/v4.13/P7-3-turn-engine-trunk-extraction-and-plugin-seams.spec.md) |
| `P7-4` | [specs/v4.13/P7-4-v4130-seal-and-reviewer-gate.spec.md](specs/v4.13/P7-4-v4130-seal-and-reviewer-gate.spec.md) |

| 切片 | 核心职责 | 允许修改白名单 | 物理清零 / 验收红线 |
|---|---|---|---|
| **P7-0** | **拆除 `v3_bridge/projector.rs` 二道泵与 250ms SQLite 轮询** | `crates/qaqh-session/src/owner/**`、`crates/qaqh-daemon/src/v3_bridge/**`、`crates/qaqh-daemon/src/v3_server/**`、`crates/qaqh-runtime/src/service/session_ops.rs` | 删除会话由 `OwnerDirectory::delete_session_tree` 主动向受影响 `SessionOwner` 广播 `SessionEvent::SessionRemoved`；`RealBackend::serve_session_events` 直接消费 `SessionOwner::attach_after` 并复用 `v3_server::bus::DeltaCoalescer`（保留 `SkeletonBackend` 供 6 大不变量守卫与新增实后端不变量验证）；**物理删除** `crates/qaqh-daemon/src/v3_bridge/projector.rs`；补红→绿反证：删除会话 `< 50ms` 内订阅端收到 `SessionRemoved` |
| **P7-1** | **清剿生产路径 `thread::sleep` 轮询与 3s 僵尸巡检** | `crates/qaqh-daemon/src/server.rs`、`crates/qaqh-oauth-core/src/loopback.rs`、`crates/qaqh-runtime/src/registry/mod.rs`、`crates/qaqh-runtime/src/shell/mod.rs`、`crates/qaqh-dsaccount/src/manager.rs`、`crates/qaqh-process-tools/src/**`、`crates/sbx-cli/src/win.rs`、`crates/qaqh-session/src/db/read_pool.rs`（已用 `Condvar`，仅核验） | `server.rs` 删除 3s 全表锁 `warn_stale_running` 巡检；`loopback.rs` 改 `tokio::net::TcpListener` 消灭 `ACCEPT_POLL=20ms`；`registry/mod.rs` 改 `Notify`/async 取消消灭 `PROBE_POLL=10ms`；`shell/mod.rs` 改事件驱动退场消灭 `SHELL_EXIT_POLL=100ms`；`dsaccount/manager.rs` 改异步等待；仅 OS 级必然轮询（`qaqh-process-tools` PTY/pipe/进程收割、`sbx-cli/win.rs`）标注 `// ALLOW-POLL: <原因>`（ADR-0055 第 3 类机器豁免） |
| **P7-2** | **多胞胎 DTO 归一 + 处置 `ModelToolPlan` 死代码** | `crates/qaqh-core-vocab/src/**`、`crates/qaqh-ringing-v3/{src/**,protocol_rev.txt}`、`crates/qaqh-tool-core/{Cargo.toml,src/**}`、`crates/qaqh-workspace/src/**`、`crates/qaqh-gitx/src/**`、`crates/qaqh-agent-runtime/src/**`、`crates/qaqh-subagent/src/**`、`crates/qaqh-gate/{Cargo.toml,src/**}`、`crates/qaqh-types/src/**`、`crates/qaqh-runtime/Cargo.toml` | 全仓唯一权威定义（`TodoItemView` / `GoalStatus` / `PermissionGrantScope` / `ExecSessionState` 已在 `14ec6404` 为 1）：清理 `qaqh-core-vocab` 4 个零消费桩定义（`TodoListSnapshot`/`InputPurpose`/`WorktreeView`/`InterAgentEnvelope`），提级 `InterAgentDelivery` 至 `qaqh-core-vocab`，语义更名 `qaqh-gitx::ManagedWorktreeRecord` / `qaqh-types::ProviderUsage` / `qaqh-workspace::WorkspaceToolError` 并收敛 `ToolError` 为单权威；递增 `protocol_rev.txt`（`2 → 3`）；物理删除 `qaqh-tool-core/src/model_tool_plan.rs` 与 `qaqh-gate` `native-tool-plan` 分支 |
| **P7-3** | **Loop 轻量化树干剥权与插件插槽固化** | `crates/qaqh-agent-runtime/src/**`、`crates/qaqh-tool-core/src/**`、`crates/qaqh-gate/src/**`、`crates/qaqh-session/src/**`、`crates/qaqh-workspace/src/**` | ① 建立独立薄目录 `crates/qaqh-agent-runtime/src/turn_engine/`（仅含状态机 `loop_sm` + 薄驱动器 + 端口 Trait + `TurnDirective`，**总非测试代码 `<= 1,500` 行**，单文件 `< 450` 行，核心结构体字段 `<= 8` 个）；<br>② **重试与续写上提**：瞬态重试/退避与 A/B/D 路续写抽出为 `RetryLayer` / `ContinuationLayer`，树干只消费单次完整 `ProviderOutcome`；<br>③ **消灭特权工具硬编码**：删除 `tool_dispatch.rs` 中 `is_control_plane_tool("ask" \| "handoff" \| "set_title")`，改由工具经统一 `ToolCapabilities` + `TurnDirective` 反向通知树干；<br>④ **四大寄生职责剥离 + ADR-0053 接缝**：`InteractionBroker`（按任意 `SessionId` 寻址，不绑 root）、`ContextManager`（历史重建/折叠/提示词/`<widget-state>`）、`HandoffSuccessorHook` 与落盘归 `qaqh-session`、`SpillGate` 挂入工具执行中间件 |
| **P7-4** | **`v4.13` 收官验收、版本 `4.13.0` 与合入门禁** | 根 `Cargo.toml`、`Cargo.lock`、`docs/v4.12-4.15/**`、`docs/adr/**` | 树干目录 `<= 1,500` 行且零具体工具名/业务词；`v3_server` 六大不变量 + `qaqh-agent-runtime` 全部单测全绿；`../qaqh-gpui` 对齐 `protocol_rev = 3 → 4`；bump `4.13.0` |

### `v4.13` 越界停机条件
1. 拆除 `projector.rs` 后 `v3_server` 六大跨代不变量守卫（特别是 `guard_01` 原子回放尾与 `guard_02` 四流背压延迟）任一失败超过 2 轮；
2. 收敛 `qaqh-core-vocab` 多胞胎 DTO 导致 `PROTOCOL_FINGERPRINT` 变化（即使 V3 线缆字段未变），必须同步递增 `protocol_rev.txt`（`2 → 3`）并登记 `../qaqh-gpui` 交接清单，严禁静默漂移；
3. `P7-3` 树干剥权禁止把既有逻辑原样挪文件改个名字敷衍（`turn_engine/` 内必须物理清零 `"handoff"` / `"set_title"` / `"session_title"` / `"ask"` / `"ask_user"` / `"<widget-state>"` / `MAX_TURN_RETRIES`）。

### `v4.13` 机器验收脚本（P7-4 终检必全绿）
```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

test ! -e crates/qaqh-daemon/src/v3_bridge/projector.rs
test ! -e crates/qaqh-tool-core/src/model_tool_plan.rs

for sym in TodoItemView TodoListSnapshot WorktreeView InterAgentEnvelope InterAgentDelivery UsageInfo GoalStatus PermissionGrantScope InputPurpose ExecSessionState ToolError; do
  count=$(rg -n "^pub (struct|enum) ${sym}\b" crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**' | wc -l)
  test "$count" -eq 1 || { echo "DUPLICATE SYMBOL: $sym (count=$count)"; exit 1; }
done

! rg -n 'native-tool-plan|ModelToolPlan|warn_stale_running|is_control_plane_tool' crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n '"handoff"|"set_title"|"session_title"|"ask"|"ask_user"|"<widget-state>"|MAX_TURN_RETRIES' crates/qaqh-agent-runtime/src/turn_engine/

# 树干目录总非测试行数 <= 1500，单文件 < 450
python3 - <<'EOF'
import os
total = 0
for root, _, files in os.walk("crates/qaqh-agent-runtime/src/turn_engine"):
    for fn in files:
        if not fn.endswith(".rs") or "test" in fn:
            continue
        lines = open(os.path.join(root, fn)).read().splitlines()
        prod = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
        assert prod < 450, f"trunk file too large: {fn} = {prod}"
        total += prod
print(f"turn_engine prod lines = {total}")
assert total <= 1500, f"turn_engine exceeds 1500 lines: {total}"
EOF

cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-tool-core -p qaqh-session -p qaqh-agent-runtime -p qaqh-runtime -p qaqh-workspace -p qaqh-gitx
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
```

---

## 六、`v4.14`（第三刀）：Crate 机构大合并、去黑话改名与拆空 `qaqh-types`

> **版本目标**：将剩余 crate 合并改名为 **16–18 个按稳定编译边界划分的现代 crate**，彻底消灭 `fan-in = 1` 碎片、合并 `mutil-ai` + `qaqh-gate` → `qaqh-llm`、物理拆空 `qaqh-types`（fan-in = 19），并同步完成姐妹仓 `../qaqh-gpui` 依赖与锁文件对齐。

### 目标机构架构图（42 → 17 个 active crate）

| 分层 | 目标 Crate 名 | 合并来源 / 改名映射 | 架构职责与硬红线 |
|---|---|---|---|
| **协议与传输层** | `qaqh-protocol` | `qaqh-ringing-v3` + `qaqh-core-vocab` | **全仓唯一协议与领域词表底座**；CI 强制零 `serde_json`、零 `iroh`、零 `skip_serializing_if`/`serde(alias)` |
| | `qaqh-transport` | `qaqh-v3-transport` 改名 | 本地 UDS/Pipe `yamux` + 远端 QUIC 抽象 `MuxTransport` |
| | `qaqh-client` | 保留 | 桌面 / CLI / ACP 共享轻量客户端 |
| **配置与认证层** | `qaqh-config` | `qaqh-config` + `qaqh-profile` + `qaqh-hooks`（配置契约） | 统一配置与 Profile 模型（拆轻量 `schema` feature 供 `qaqh-gpui` 零重依赖消费） |
| | `qaqh-auth` | `qaqh-oauth-core` + `qaqh-siwc` + `qaqh-dsaccount` | 统一 OAuth / 账号认证与凭据生命周期 |
| **模型网关层** | `qaqh-llm` | `qaqh-gate` + `mutil-ai`（+ `qaqh-types` 中 `Message`/`ProviderConfig`/`ToolOutputPayload`） | **已拍板合并**：`mutil-ai` 不再独立发布，整体并回作为内部基础设施；统一四端点（Responses / Messages / Chat / Gemini）流式网关 + `RetryLayer`/`ContinuationLayer`，物理消灭双套 `Message`/`ToolResult`/`StreamEvent` 翻译，移除根 `Cargo.toml` 的 `mutil-ai 0.8.0` 独立声明 |
| **工具与沙箱层** | `qaqh-tool-core` | 保留（纯 Trait / `ToolArtifact` / `ToolFailure` / `ResourceScope` / `TurnDirective` 契约底座） | 零重依赖、零运行时状态；`27.0.0` PTC 接线的唯一稳定契约面 |
| | `qaqh-sandbox` | `qaqh-sandbox` + `sbx-win`（Windows `#[cfg]` 子模块） | 跨平台沙箱内核与自检（保留 `sbx-cli` 独立二进制） |
| | `qaqh-tools` | `qaqh-workspace` + `qaqh-file-tools` + `qaqh-process-tools` + `qaqh-pty` + `qaqh-permission` | 统一内置工具实现、工作区授权与执行会话管理（目录分治，单文件 `< 600` 行） |
| | `qaqh-gitx` | 保留 | 工作区 Git 消费与 linked-worktree 隔离 |
| | `qaqh-mcp` | 保留 | MCP client（`rmcp =3.10.0`）与 `mcp_list`/`mcp_call` 静态网关 |
| | `qaqh-skills`、`qaqh-subagent` | 保留（或按需并入 `qaqh-tools` / `qaqh-engine`） | 技能发现 / 子代理协作与任务板 |
| **内核与服务层** | `qaqh-session` | `qaqh-session` + `RingingHub`（内容存储归位 `db`）+ `Handoff` 落盘 | 纯血 SQLite（`schema=20`）+ `SessionOwner` 事件权威源 |
| | `qaqh-engine` | `qaqh-runtime` + `qaqh-agent-runtime` + `qaqh-memwatch`（轻量化诊断子模块） | 内含隔离的 `turn_engine/` 极简树干 + `ContextManager` + `InteractionBroker` + Per-Root Actor + 纯异步 `QaqhService` |
| | `qaqh-daemon` | `qaqh-daemon` + `qaqh-ringing-runtime`（`pending_store`/`device_registry`/`pairing`）+ `qaqh-marketplace` | 本地/远端服务进程入口 |
| **外围二进制/桥** | `qaqh-acp`、`sbx-cli` | 保留 | 独立 ACP 适配器与 Windows 沙箱 helper CLI |
| **物理清零** | ~~`qaqh-types`~~ | 拆解归位至 `qaqh-protocol` / `qaqh-llm` / `qaqh-config` / `qaqh-tools` 后**整目录物理删除** | 根除 fan-in = 19 的大杂烩抽屉 |

### `v4.14` 切片拆分

| 切片 | 合并 / 改名批次 | 核心验收红线 |
|---|---|---|
| **P8-0** | **外围三小合**：`qaqh-auth`（`oauth-core`+`siwc`+`dsaccount`）、`qaqh-sandbox`（吸收 `sbx-win`）、`qaqh-daemon`（吸收 `qaqh-ringing-runtime` + `qaqh-marketplace`；`RingingHub` 内容存储归 `qaqh-session`） | 减 5 个 crate；`sbx-cli` 编译绿；配对/设备/幂等回执单测全绿 |
| **P8-1** | **内核两合**：`qaqh-engine`（`qaqh-runtime` + `qaqh-agent-runtime` + `qaqh-memwatch`，完整保留 `turn_engine/` 独立隔离目录）、`qaqh-config`（吸收 `qaqh-profile` 与 `qaqh-hooks`） | 减 4 个 crate；`turn_engine/` 行数与禁词红线保持绿；`cross_root_isolation` 与状态机全绿 |
| **P8-2** | **工具域收拢**：`qaqh-tools`（合并 `workspace`+`file-tools`+`process-tools`+`pty`+`permission`），保持 `qaqh-tool-core` 独立纯契约 | 减 4 个 crate；`qaqh-tool-core` 依赖图极简；文件/进程/权限单测全绿 |
| **P8-3** | **协议与传输去黑话改名**：`qaqh-ringing-v3` + `qaqh-core-vocab` → `qaqh-protocol`；`qaqh-v3-transport` → `qaqh-transport`；同步更新 `.github/workflows/v3-ci.yml` 与 `../qaqh-gpui` 依赖路径及 `Cargo.lock` | 减 1 个 crate；`qaqh-protocol` 零 `serde_json` / `iroh` CI 红线继续生效；`../qaqh-gpui` `check-capabilities.py` 与 `cargo check --locked -p qaqh-gpui-wire` 绿 |
| **P8-4** | **网关合入基础设施与拆空 `qaqh-types`**：`qaqh-gate` + `mutil-ai` 物理合并为 `qaqh-llm`（消灭双套 `Message`/`ToolResult`/`StreamEvent` 转换，保留四端点 wire 语义与安全/重试/归一化单测，移除根 `Cargo.toml` 的 `mutil-ai` 独立版本位）；将 `qaqh-types` 剩余模块归位各域并**物理删除 `crates/qaqh-types/`、`crates/qaqh-gate/`、`crates/mutil-ai/`** | `test ! -e crates/qaqh-types && test ! -e crates/mutil-ai && test ! -e crates/qaqh-gate`；`qaqh-llm` 全部四端点与安全/重试单测全绿 |
| **P8-5** | **`v4.14` 收官验收、版本 `4.14.0` 与合入门禁** | 活跃 workspace crate 数 `<= 18`；`v4.14` 机器脚本全绿；bump `4.14.0` |

### `v4.14` 越界停机条件
1. `P8-4` 合并 `mutil-ai` + `qaqh-gate` → `qaqh-llm` 时，**严禁为了赶工保留 `mutil_ai::types` → `qaqh_llm::types` 二级翻译胶水或弱化原 `mutil-ai` 安全/取消/重试/归一化测试**——发现四端点任一语义无法单类型收敛时立即停机上报；
2. `P8-3` 改名 `qaqh-protocol` 时，`../qaqh-gpui` 同步必须在独立分支/worktree 与后端同窗口验收，禁止留断链 path；
3. 合并 crate 过程中**禁止把多个旧文件直接拼成一个 > 600 行的大文件**，必须保持子模块目录分治。

### `v4.14` 机器验收脚本（P8-5 终检必全绿）
```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

for p in crates/qaqh-types crates/mutil-ai crates/qaqh-gate crates/qaqh-ringing-v3 \
         crates/qaqh-core-vocab crates/qaqh-v3-transport crates/qaqh-ringing-runtime \
         crates/qaqh-oauth-core crates/qaqh-siwc crates/qaqh-dsaccount crates/qaqh-memwatch \
         crates/qaqh-profile crates/qaqh-runtime crates/qaqh-agent-runtime; do
  test ! -e "$p"
done

# 活跃 workspace crate 数 <= 18
active_crates=$(cargo metadata --no-deps --format-version 1 | python3 -c "import sys,json; print(len(json.load(sys.stdin)['packages']))")
echo "active workspace crates = $active_crates"
test "$active_crates" -le 18

# 协议层与传输层零 serde_json / iroh
! cargo tree --locked -p qaqh-protocol -e normal,build | rg 'serde_json|iroh'
! cargo tree --locked -p qaqh-transport -e normal,build | rg 'serde_json|iroh'

cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-protocol -p qaqh-transport -p qaqh-tool-core -p qaqh-llm -p qaqh-session -p qaqh-engine -p qaqh-tools
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
python3 ../qaqh-gpui/scripts/check-capabilities.py
```

---

## 七、`v4.15`（硬标准测试铁闸）：27.0.0 准入前不可绕过的六维机器标准

> **版本目标**：在 `27.0.0` 开启 PTC（Code Mode v2）接线与 Mobile 全新开发态之前，先吸收原遗漏未实施的 **`v4.13.1` 100h 内存硬化与 GPUI 视图解耦（`M0`–`M3`，交叉引用 [V4_13_1_MEMORY_AND_RENDER_PLAN.md](V4_13_1_MEMORY_AND_RENDER_PLAN.md) 与 [ADR-0057](../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)）** 及 `v4.14` 延后项 **`L0`（`qaqh-llm` 单消息模型）**，再立起一套**机器可执行、CI 强阻断、零人工放水的六维硬标准测试套件（Hard Standard Suite）**，彻底锁死 `v4.12`–`v4.14` 的反腐战果与 `turn_engine` 树干永不反弹。
>
> **权威执行蓝图与终检脚本**：本节为总蓝图概览；`v4.15` 施工、Phase A/B 切片规格与强模型 Reviewer 终检一律以 [V4_15_EXECUTION_PLAN.md](V4_15_EXECUTION_PLAN.md)、[specs/v4.13.1/](specs/v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md) 及 [P9-3 权威脚本](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) §2 为唯一权威（注：`qaqh-daemon` 无 `lib.rs`，`HS-02`/`HS-03`/`HS-04` 进程内全链路套件按实码落于 `crates/qaqh-daemon/src/hard_standard/`）。

### 硬标准六大维度设计

| 维度 | 闸门代号 | 机器验证内容（全部 Fail-Closed） | 落点 |
|---|---|---|---|
| **1. 反腐结构与树干防膨胀静态闸** | `HS-01` | ① `qaqh-protocol` / `qaqh-transport` 依赖图零 `serde_json` / `iroh`、源码（含注释）零逃生属性与禁词；<br>② 全仓零 `RingingCommand` / `service_methods` / `RealBackend::blocking` / `block_on_host` / `FALLBACK` runtime / `Mutex<AgentRegistry>` / `GLOBAL_TRUSTED` / `qaqh-types` / `is_control_plane_tool`；<br>③ 核心领域 DTO（`TodoItemView`/`WorktreeView`/`ToolError`/`InterAgentEnvelope` 等）全仓唯一定义（`count == 1`）；<br>④ 生产代码零未登记（无 `// ALLOW-POLL:`）的 `std::thread::sleep` 轮询；<br>⑤ **树干防膨胀铁律**：`turn_engine/` 非测试总行数 `<= 1,500`、单文件 `< 450`、零具体工具名/业务字面量、`LoopEffect` 变体数 `<= 9`、树干依赖图反向隔离；<br>⑥ 生产代码零 `unwrap_used`、既有 `> 1,000` 行生产文件零净增长、活跃 crate 数 `<= 18`。 | `scripts/hard-standard-static.sh` + `.github/workflows/ci.yml` |
| **2. 端到端协议保真与流式真增量红线** | `HS-02` | 真实 `QaqhService` + `V3Server` + 本地 IPC（UDS/Pipe）+ `V3Client` 全链路跑完多轮会话：<br>① **流式真增量不变量**：多帧中文 `AnswerDelta` / `ReasoningDelta` / `ToolArgumentsDelta` 经合帧总线与客户端 `push_str` 拼接后**逐字等于最终全文**（永不复发 2026-11-29 $O(n^2)$ 复读 Bug）；<br>② **结构化视图保真**：成功工具 `ToolArtifactView` 与脱敏 `ToolFailureView` 经真实工具执行器 → `SessionOwner` → `V3Client` 原样直达（`with_cause("INTERNAL_SECRET")` 物理不出线）；<br>③ **顺序与瞬时删除**：`TimelineAppended` `ord` 严格单调，删除会话 `< 50ms` 内推送 `SessionRemoved`。 | `crates/qaqh-daemon/tests/hard_standard_e2e.rs` |
| **3. 并发、背压与 8 GiB 资源红线** | `HS-03` | ① **Per-Root 零阻塞（L-01）**：Root A 树锁卡死 300ms 时，Root B 全探针 `< 20ms`；<br>② **四流隔离与原子回放尾**：`guard_01..06` 全量通过；<br>③ **32 MiB exec 洪峰泄洪闸**：真实大输出洪峰触发模型面泄洪，进程 RSS 增量有界（`< 128 MiB`）且日志原文完整；<br>④ **并发工具波次与短路**：只读工具真并发、写工具串行互斥、取消/失败波次确定性短路。 | `crates/qaqh-daemon/tests/hard_standard_concurrency.rs` |
| **4. 故障注入与 Fail-Closed 安全红线** | `HS-04` | ① SQLite 旧库（`schema <= 13`）与未知未来版本拒绝打开；<br>② 协议版本/指纹失配握手直接拒绝；<br>③ 断联不杀在飞进程、重连按 `since_seq` 无缝补帧、命令幂等回执不重复执行；<br>④ 越权路径/符号链接逃逸/权限拒绝/Hook `Blocked`/Provider 中途掐流全部 Fail-Closed 收口（无静默降级、无僵尸 `Running` 状态）。 | `crates/qaqh-daemon/tests/hard_standard_faults.rs` |
| **5. 跨仓前端联动契约闸（`qaqh-gpui`）** | `HS-05` | 在同一脚本中联动校验 `../qaqh-gpui`：<br>① `check-capabilities.py` 绿；<br>② `cargo check --locked -j2 -p qaqh-gpui-wire` 绿；<br>③ `qaqh-gpui-wire` 交付语义测试与真实 `qaqh-daemon` 握手联通测试全绿。 | `scripts/hard-standard-gpui-bridge.sh` |
| **6. 27.0.0 Teammate / PTC / Mobile 准入基线闸** | `HS-06` | ① **PTC 零侵入闸**：验证 `qaqh-tool-core` 契约零泄漏运行时内部细节，外部工具包可直接实现 `AsyncTool` + `ToolLayer` 接入并发波次、权限审批与 V3 `ToolArtifactView`，**零改动 `turn_engine/`**；<br>② **Teammate 对称性前置闸（[ADR-0053](../adr/0053-agent-teammate-peer-model.md)）**：验证 `InteractionBroker`、`SessionOwner` 与内部 `SessionCommand::SendInput` 均按任意 `SessionId` 对称工作（无 root-only 隐式假设），且 `HandoffSuccessorHook` 位于 `turn_engine/` 之外；<br>③ 签发 `docs/v4.12-4.15/PRE_27_0_0_SIGN_OFF.md` 准入报告（含实测延迟/RSS/通过数与未验范围）。 | `crates/qaqh-engine/tests/hard_standard_extensibility.rs` + 准入报告 |

### `v4.15` 切片拆分

| 切片 | 核心职责 | 验收红线 |
|---|---|---|
| **P9-0** | 落地 `HS-01` 反腐结构与树干静态闸脚本并接入 GitHub Actions CI（合并更新 `v3-ci.yml` → `ci.yml`，零 `continue-on-error`） | 故意注入 1 处违例必红，撤销后变绿；静态步 0 error |
| **P9-1** | 落地 `HS-02`（端到端协议保真与流式真增量）与 `HS-04`（故障注入 Fail-Closed）集成测试套件 | 全部场景独立可重复通过，单跑耗时 `< 30s` |
| **P9-2** | 落地 `HS-03`（并发/背压/32 MiB 泄洪压测）与 `HS-06`（PTC 扩展点零侵入树干契约测试） | 在 7.7 GiB 宿主机实测通过，RSS 与延迟数值实测留痕 |
| **P9-3** | 落地 `HS-05`（`qaqh-gpui` 跨仓联动门禁）、签发 `PRE_27_0_0_SIGN_OFF.md`、版本递增 `4.15.0` 并封板 | `HS-01`–`HS-06` 一键全绿；正式签发 `27.0.0` 准入 |

### `v4.15` 机器验收脚本（P9-3 终检 = `27.0.0` 准入绿灯）
```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

bash scripts/hard-standard-static.sh
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-daemon --test hard_standard_e2e -- --test-threads=1
cargo test --locked -j2 -p qaqh-daemon --test hard_standard_faults -- --test-threads=1
cargo test --locked -j2 -p qaqh-daemon --test hard_standard_concurrency -- --test-threads=1
cargo test --locked -j2 -p qaqh-engine --test hard_standard_extensibility
bash scripts/hard-standard-gpui-bridge.sh
```

---

### 面向 `27.0.0-alpha.1`（Agent Teammate 平等队友体系 · [ADR-0053](../adr/0053-agent-teammate-peer-model.md)）的前置接缝纪律（贯穿 `v4.12`–`v4.15`）

> 目的：**绝不把 `27.0.0-alpha.1` 的新功能偷塞进 `v4.12`–`v4.15`**，但必须在清债与机构改革时避免把旧「parent-owned 子代理树」假设二次焊死进新架构，确保跨入 `27.0.0-alpha.1` 时零返工：
>
> 1. **`v4.12`（`P6-2` / `P6-3`）**：替换 `RingingCommand` 为强类型内部命令枚举时，内部 `SessionCommand::SendInput` 与 `QaqhService` 异步门面按 `SessionId` 对称设计——**禁止把 `AgentPath` 或“仅 root 可收用户直聊”写进新内部命令类型签名**；保持 `SubagentHost`/`TaskBoardHost` 桥接为薄适配，不在 `RootActor` 新增只能服务单父树的硬耦合字段。
> 2. **`v4.13`（`P7-3` 树干剥权）**：
>    - `InteractionBroker` 剥离出 `SessionLoop` 后，**按任意 `SessionId` 键控权限审批与 Ask 挂起槽**，不得隐含“只有 root 会话能发起交互审批”的假设（供 `27.0.0-alpha.1` `InteractionPolicy::Interactive` 队友直接复用）；
>    - `Handoff` 落盘与续推归位 `qaqh-session` / 引擎外层时，暴露薄接缝（如后继创建元数据钩子），使 `27.0.0-alpha.1` 接入“推进 `team_members.head_session_id` + 继承 `team_id`/`interaction_policy`”时**零侵入 `turn_engine/`**。
> 3. **`v4.14`（`P8-1`–`P8-4` 机构合并）**：
>    - `qaqh-subagent` 维持为独立薄工具包，**不要在 `v4.14` 把即将于 `27.0.0-alpha.1` 物理退役的 `AgentPath` / `subagent_supervisor` 反向焊死进 `qaqh-engine` 公共 API**；
>    - `P8-4` 拆空 `qaqh-types` 归位策略词表时，把 `SandboxMode` 收敛在单处清晰边界内（便于 `27.0.0-alpha.1` 演进为显式 `InteractionPolicy`），禁止继续在多 crate 散落 `matches!(sandbox, SandboxMode::Subagent)` 判断；
>    - `P8-3` `qaqh-protocol/src/team.rs` 暂保持兼容，但在模块头显式登记 `AgentPath` 与 `TeamAgentSnapshot.parent_agent_path` 为 `27.0.0-alpha.1` 退场目标。
> 4. **`v4.15`（`P9-2` / `HS-06`）**：在 `HS-06` 准入套件中同步钉住 `InteractionBroker` / `SessionOwner` / `SessionCommand` 的非 root 会话对称性，连同 PTC 零侵入契约一并签发 `27.0.0-alpha.1` 开工绿灯。

---

## 八、给接力 Agent 的起跑指令（可直接复制给小模型）

```text
请先阅读 `AGENTS.md` 与 `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md` 的「二、小模型接力施工铁律」和当前切片 `<SLICE_ID>` 节。
确认工作目录位于平级 worktree `../qaqh-wt-v4.1X`（严禁触碰主仓 `main`，严禁使用 `git checkout`），设置 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target` 与 `-j2`。
严格按「先立红灯反证 → 仅改白名单文件 → 核对被删中间层语义已由上游显式承接 → 跑通本切片机器验收脚本 → 确认触及 crate 0 warnings 且主仓干净 → commit + 输出标准 handoff 摘要」执行；触发任意越界停机条件立即停机汇报。
```

---

## 九、实施进度台账（每切片按实回写）

| 版本 | 切片 | 状态 | 提交 SHA | 备注 |
|---|---|---|---|---|
| **v4.12** | `P6-0` 清僵尸 crate / `docs/api-surface` / 死代码 | ✅ 完成 | `e7c3ac8a` | 1,948 文件变更 / 净删 52,915 行；21 条存量告警归零（`--lib --bins` 0 告警）；`qaqh-core-vocab`/`qaqh-ringing-v3` 零改动；诚实登记：`--all-targets` 仍有 v4.9/v4.10 遗留 test-only 告警，且 v4.9 P4-4 遗留的 v1 渲染面（Codex 收据/Multi-file unified diff/grep 上下文行/INCOMPLETE 提示）已无生产消费者，随本切片物理删除并登记缺口 |
| | `P6-1` 拔除 `v3_bridge` 5 处 `json_call` 与伪装校验 | ✅ 完成 | `316d83a9` | `rg 'json_call\('` / daemon `ProviderModelUpsert` / daemon `account_call(` 全 0；新增 `service/{config_ops,session_ops}.rs` 与 `service/accounts/mod.rs`（308 行）承接 config.load / todo.list / skills.catalog / 18 条账号方法，`service.rs` 仅 +3 行 mod；`json_call` 与 `RingingCommand` JSON 伪装物理删除，`service_methods/accounts.rs` 降为转发（`P6-2` 整文件处决）；`-D warnings` check 0 告警、`--workspace --all-targets` 绿、runtime lib 74/74、v3_bridge 18/18（含新增 5 面行为回归）；诚实登记：`siwc.refresh` 在旧方法表中并不存在（spec 表列项无对应实现，未丢能力）；daemon 全量 69/70，`guard_02…_iroh` PTY P99 实测 20.58ms 超 16.6ms 红线——与 `V4_11_ACCEPTANCE_LOG` §M-08 / ADR-0049 同一已知环境抖动，本切片零触碰传输/PTY 路径 |
| | `P6-2` 物理处决 `qaqh-ringing` / `service_methods` / `handlers` | ✅ 完成 | `f53db9ae`（切片）+ `761beb91`（`Merge main into` 分支，方向 main→分支，**不是**并入 main） | **删除面 25 文件 / 6241 行**：`crates/qaqh-ringing/`（926）、`qaqh-runtime/src/ringing/`（2448）、`qaqh-runtime/src/service/handlers/`（2039）、`service/{command,params,plan,stats,fs_git}.rs`（774）、`qaqh-ringing-runtime/src/attachment.rs`（54）；根 `Cargo.toml` members、5 个活跃 crate 的 `qaqh-ringing` 路径依赖与 `Cargo.lock` 包条目同步清零（`crates/qaqh-ffi` 按 spec 豁免未动，`--workspace` 不构建它）。**新建**：`actors/command.rs::InternalSessionCommand`（7 变体，零 serde / 零 `AgentPath`，任意 `SessionId` 对称可达）、`agent-runtime::session_input::SessionTurnInput`、`ringing-runtime::receipt`（回执落库 JSON tag 逐字保留）、`service/{providers/{types,catalog,dsaccount,mod},goal,fs_allowlist}`、`shell/types.rs`（最大 309 生产行）。**命令面收敛**：`RootMsg::SendRinging→Dispatch`（`RootHandle`/`RootDirectory`/`AgentRegistry` 同律）、`ReloadConfig` 专线方法 + `ringing_command_name` + `broadcast_command_id` + `RootDirectory::activity` 删除、`SubagentHost::send_ringing` 删除、`QaqhService` 删 `handle`/`execute_ringing_command`/`send_ringing_command`/`send_ringing_cmd`/`save_config`、`CommandRejection→RejectionCode{TurnActive,TurnNotFound,GoalExists,NoGoal}`；`v3_bridge` 直连 V3 强类型（删 `patch_settings` 的 V2 同形转换层、`permission_scope`、`goal_status_to_stored`，`SetGoal`/`ClearGoal` 转 `service.set_goal`/`clear_goal`）。**gate #2 正则修正（非放水，已写进 spec 同款全局门禁）**：`qaqh[-_]ringing\b` 的 `\b` 会把存活的 `qaqh-ringing-runtime`/`qaqh-ringing-v3`/ALPN `qaqh-ringing/3` 全部误判，改 `rg -P 'qaqh[-_]ringing(?![-_a-zA-Z0-9/])'`；另加单文件豁免 `!crates/qaqh-ringing-v3/Cargo.toml`——该行是 main 既有「永久禁止」依赖黑名单注释（名词清单非引用），而 gate #3 明令该 crate 零 diff，二者不可同时满足。**实测**：`RUSTFLAGS=-D warnings check --locked --workspace --lib --bins` 0 告警、`--workspace --all-targets` 0 error（仅余既有 test-only 告警）；runtime lib 48（并入 main 后 49）+ 8 个集成 target 18、ringing-runtime 25、agent-runtime 103、subagent 29 全绿；daemon bin 合并前 69/70（`guard_02…_iroh` PTY 回显 P99 22.372ms 超 16.6ms，控制面 RTT p99 19.769ms、心跳帧间隔 p99 20.081ms 均达标）、合并后 70/70 全绿——同一宿主机常驻 daemon 抖动，本切片零触碰传输/PTY；gate #1 六处删除断言全 GONE、gate #2 0 命中、gate #3 空 diff、gate #4 `service.rs` 1455→1320（-135）+ 13 个新增 `.rs` 全 <600 生产行、gate #6 主仓 `--porcelain` 空。**有意偏差**：① `SessionTurnInput` 9 字段而非 spec 的 4——`images` 是 base64 原件（非 `ImageRefView`）、`input_purpose` 必须用 `qaqh-ringing-v3`（`qaqh-core-vocab::InputPurpose` 只有 2 变体且本切片禁改）、`inter_agent` 用本地同形信封（`core_vocab` 的 `InterAgentEnvelope` 是 from/to/reply_to 路由头，不同形）；② `SubagentHost::send_ringing` 直接删除、未新建 `deliver_message`/`cancel_session_turn`（生产零调用者）；③ `service/fs_allowlist.rs` 247 行（spec 表写 <150，硬门禁 <600，安全白名单注释不可删）；④ `SessionCreateResult` DTO 不保留，`create_session_command` 直接返 `qaqh-core-vocab::SessionId`；⑤ `plan.*` 能力随 `service/plan.rs` 物理处决（V3 桥零消费者，spec §2.2 明列）。**未验**：Windows/跨平台路径（~~本机无 `x86_64-pc-windows-msvc` target~~ → **订正 2026-11-30：该前提有误，target 一直存在**；`P6-4` 已实跑交叉 `check`（exit 0），详见 `P6-4` 行）。 |
| | `P6-3` `QaqhService` 纯异步化 + 删 `blocking` & `async_rt` | ✅ 完成 | `a565ab99` | **物理删除面**：`crates/qaqh-tool-core/src/async_rt.rs`（131 行：进程级 `FALLBACK` runtime + 同步阻塞桥）连同 `pub mod async_rt` 与 `qaqh-workspace` 的 re-export 一并消失；`v3_bridge` 68 处 `RealBackend::blocking` 调用点归零，且**通用包装壳本体 `async fn blocking` 与只为它存在的 `BlockingError`（5 个 `From` impl）一并物理删除**（不是改名保留）；`qaqh-mcp` 删 `bridge::runtime_handle` / `get_prompt_blocking` / `bridge_for_tests`。`git diff -U0` 实测：`-RealBackend::blocking` 68、`-block_on_host` 20、`-runtime_handle()` 20、`-get_prompt_blocking` 7，`+` 侧全部为 0。**异步化面**：`QaqhService` 会话命令/配置/账号/供应商/shell 六族方法（`dispatch_session_command`/`close_session`/`archive_session`/`resume_session`/`unarchive_session`/`rename_session`/`set_tool_mode`/`sweep_handoff_forks`/`shutdown`/`write_meta`/`write_title`/`broadcast_reload_config`/`shell_{open,close,list,attach,stdin,resize}`/`provider_*`/`ds_login_poll`/`save_config_patch`/`set_permission_level`/`patch_session_settings`/`session_tool_catalog`…）全改 `pub async fn`，纯内存读（`activity_snapshot`/`has_active_work`/`agent_residency_loaded`）保持同步直读、shell 叶子就地 `spawn_blocking`（`Arc::clone` + owned 参数）；`delete_session` 按 spec §2.2 拆四步（短持树锁 close + 取树内 id + 关 exec → **锁外**逐 id `flush().await` → 再短持树锁删行 + `forget_sessions` → 锁外清磁盘资源/进程态）并整体落在 `service/session_ops.rs`（349 行），`create_session` 拆 `create_session_row` + `create_session_command`；`RootHandle::{request,ensure_loaded,dispatch,spawn_subagent,unload_tree}` 与 `RootDirectory` 全链 `async`，`Truncate` 在树锁外 `await`（新增 `registry::TruncateWrite`，同步面拿到 `Ok(None)` 明确报错而非静默），`SessionLoop::truncate_turn` 原生 `await`。**规模**：62 文件 +1793/−1594；`service.rs` 1455 →（P6-2 基线）1320 → **1283**（净行数只减不增达成），无新增生产文件。**有意偏差（3 条，均实测驱动）**：① `SubagentHost` 五端口改 `HostFuture<'a, _>` 异步端口并在 `qaqh-subagent` 内 cascade（spec §4 白名单未含该 crate）——`RootHandle::request` 已无同步桥，同步 trait 无法再 `await` 树 Actor，而工具 future 本就 `.await` 在 worker 上（旧 `block_on_host` 在该处即潜在 panic）；配套 `WaitAgentRequest::should_cancel` 收敛为 `&'a (dyn Fn() -> bool + Sync)`（`HostFuture` 必须 `Send`），`host_impl::wait_for_agent_outcomes` 的 `std::thread::sleep` → `tokio::time::sleep`（原实现会把 worker 钉死）。② `qaqh-oauth-core/Cargo.toml` 自报 tokio `rt-multi-thread`：其 `http.rs` 的 `block_in_place` 原本靠 `qaqh-tool-core` 的特性合并从别处借到，删 `async_rt` 后必须自报（是自报依赖，不是新 runtime）。③ 4 处仅含被禁符号字面的历史**注释**改写（`qaqh-tool-core/Cargo.toml`、`session_meta.rs`、`registry/tests.rs`、`tool_api/context.rs`），使 gate #1 机器可验。**单测升级**：`qaqh-subagent` 4 个 mock（`StubHost`/`DeliverySpyHost`/`MorpheusHost`/`TaggedSubagentHost`）转 `HostFuture` + 6 个用例升 `#[tokio::test]` 并补 `.await`，`two_host_sets_route_concurrently_without_cross_contamination` 改 `tokio::spawn` + `multi_thread(2)`；`qaqh-agent-runtime` 5 个用例（`effective_workspace_follows_resolver_at_turn_boundary`/`for_session_takes_the_allowlist_only_when_it_is_enabled`/`swap_replaces_root_and_rederives_sandbox_spec`/`swap_keeps_trusted_dirs_writable`/`allowlist_change_is_rejected_after_first_turn_freeze`）升 `#[tokio::test]`（`OwnerDirectory::get_or_create` 挂泵任务需 reactor）；`qaqh-runtime` 的 `shell_lock_tests`/`cross_root_isolation`/`config_single_writer`/`provider_catalog_cas`/`provider_revision_zero`/`tool_surface_freeze_rpc`/`tool_surface_schema_shape`/`registry::tests` 全改 `#[tokio::test]` 并补 `.await`，`ROUTE_PROVIDER_SEEDED` 的 `OnceLock::get_or_init` 改 `if get().is_none() { seed_route_provider(&service).await; set(()) }`（新 async helper 三步 CAS 串行）。**门禁实测**：gate#1 七类符号 0 命中且 `async_rt.rs` 不存在 ✅；gate#2 `OnceLock<…Runtime|LazyLock<…Runtime`（排除 `qaqh-client/src/discovery.rs`、`qaqh-ffi`）**生产面 0**，字面量仍在 `crates/qaqh-gate/tests/{gate_test,response_stream_limits}.rs` 命中 2 处 v4.10 P5-4 起既有的 test-only `static TEST_RT`（测试二进制内桥接、非库内私建，不在本切片白名单，未动）⚠️如实登记；gate#3 `qaqh-core-vocab`/`qaqh-ringing-v3` 对 main 零 diff ✅；gate#4 `service.rs` 1283 ≤ 1320 ✅ 且无新增生产文件 ✅；gate#5 全套绿：`-D warnings --workspace --lib --bins` 0 告警、`--workspace --all-targets` 0 error（仅余 3 个 crate 既有 test-only 未用告警：subagent 2 / workspace 2 / process-tools 1）、tool-core lib 59、qaqh-session 25 + `owner_thread_budget` 4 + `schema_v11_to_v12` 1 + `todos_atomicity` 2、mcp lib 17 + `prompts` 2、agent-runtime lib 103、subagent lib 29、runtime lib 49 + 8 个集成 target（`config_single_writer` 1 / `cross_root_isolation` 1 / `list_sessions_lock_boundary` 1 / `provider_catalog_cas` 4 / `provider_revision_zero` 1 / `remote_fs_allowlist` 6 / `tool_surface_freeze_rpc` 1 / `tool_surface_schema_shape` 3）、daemon bin 70 + `v3_bridge` 18；`shell_lock_tests --test-threads=1` 1 passed；`cross_root_isolation` 1 passed（整用例 0.32s，含 `HOLD_MS = 300` 真实停摆窗口，三探针各 < 20ms 断言通过——上一轮改写曾把 `HOLD_MS` 变成 dead const，本次恢复为 spec §4.1 的 300ms 持锁窗口）；gate#6 主仓 `--untracked-files=no` 为空 ✅。**未验范围**：`qaqh-ffi`/`qaqh-harmony-napi` 未编译（spec 豁免、`--workspace` 不构建）；Windows/跨平台路径未验证；`guard_02_backpressure_isolation_with_quantified_latency_iroh` 的 PTY 回显抖动风险仍在（本轮 daemon 70/70 未复现）。 |
| | `P6-4` `v4.12` 收官与 `4.12.0` 合入 | ✅ 完成（已合入 `main`） | `b1480a25`（版本递增）+ `40839b0d`（测试面补漏）+ `5fc5154b` / `821a3b04` / `705a14d1`（台账、订正与终审整改）+ `c91dc98a`（`--no-ff` 合入 main） | **版本位**：根 `Cargo.toml` `[workspace.package] version 4.11.0 → 4.12.0`，`cargo update --workspace` 实测 **31 成员 version 字段成对刷新**（31 insertions / 31 deletions）、零第三方依赖漂移；`cargo metadata --locked` 绿灯（证明全仓 `--locked` 不再 stale）。**协议不变量**：`crates/qaqh-core-vocab` / `crates/qaqh-ringing-v3` 对 `main` **零 diff**，`protocol_rev.txt` 仍为 `2`，`4.12.0` 构建期由 `build.rs` 生成的 `contract.rs` 实测 `PROTOCOL_REV = 2` + `PROTOCOL_FINGERPRINT = 345f5823e3e63ab1a5180ff89b44839247845c4e271e0da337e39a489b59128d`（与 `v4.11` 封板指纹逐字节一致）。**终极验收（spec §2 六道门）**：gate#1 14 个物理删除路径 `test -e` 全部不存在；gate#2 订正正则（`qaqh[-_]ringing(?![-_a-zA-Z0-9/])` + `qaqh-ringing-v3/Cargo.toml` 单文件豁免）**0 命中**；gate#3 v3-ci 两道源码红线 + `qaqh-core-vocab`/`qaqh-ringing-v3`/`qaqh-v3-transport` 依赖树（无 `serde_json`/`iroh`）+ `qaqh-daemon` 无 `iroh` **全 0 命中**；gate#4 无新增 `#[ignore]`/`#[allow(dead_code)]`，上帝文件 `service.rs` **1455 → 1283**（生产行 `1235 → 1129`）、`qaqh-mcp/src/connection.rs` 生产行 `1040 → 1039`，13 个新增生产 `.rs` 全部 `< 600`（最大 `service/session_ops.rs` 349）；gate#5 `RUSTFLAGS="-D warnings" check --locked -j2 --workspace --lib --bins` **0 告警**、`check --locked -j2 --workspace --all-targets` **0 error**（余 `qaqh-subagent` 2 / `qaqh-workspace` 2 / `qaqh-process-tools` 1 条既有 test-only 告警）、七 crate 全量套件 **27 target / 329 passed / 0 failed**（`qaqh-runtime` lib 49/49）、daemon bin **70/70**、`shell_lock_tests` 1/1、`cross_root_isolation` 1/1（0.32s 含 300ms 持锁窗）；gate#6 `rg '^version = "4\.12\.0"' Cargo.toml` 命中 + 主仓 `--untracked-files=no` 干净。**封板门禁暴露并根治 3 处 `P6-3` 测试面红灯**（`40839b0d`，零生产改动）：`concurrent_tool_ports_p0_2` / `todo_host_isolation` 裸线程 `get_or_create` 触发 `SessionOwner::new` 的 `Handle::current()` 无 reactor panic（测试内显式 multi-thread runtime + 各 worker `enter()`）、`wait_agent_does_not_settle_while_child_turn_is_inflight` 在等待面改 `tokio::time::sleep` 后与 1s 观察窗赛跑（首次 500 响应推迟 1.5s 使「在飞」确定化，连跑 5 次全绿）。**诚实未验**：Windows **只到交叉 `check`**——宿主机确有 `x86_64-pc-windows-msvc` target，`cargo check --target x86_64-pc-windows-msvc -p qaqh-process-tools -p qaqh-tool-core --locked -j2` **exit 0**，但未在 Windows 上跑测试/实机（PTY、Job Object 护栏、真窗口未验），且该 target 下 `qaqh-process-tools` 有 2 条 `v4.11` `5738e310` 既有的 windows-only 未用告警（`resource_guard.rs:19` / `manager.rs:250`，两文件 v4.12 零改动，不在 `-D warnings` 原生门禁内）；**订正**：`P6-2` 台账里「本机无 `x86_64-pc-windows-msvc` target」的登记**有误**（该 target 一直存在，`P6-4` 实测 `rustup target list --installed` 含它；`P6-3` 行只写「Windows/跨平台路径未验证」，本身真实、无需订正），本行已按实回写；`qaqh-ffi` / `qaqh-harmony-napi` 按 `exclude` 未编译；GPUI 仅核 `Cargo.lock` + `qaqh-gpui-wire` `--locked`，未做实机窗口联调 |
| **v4.13** | `P7-0` 物理删 `projector.rs`（250ms 轮询）与事件单总线 | ✅ 完成 | `2bcc4229` | `v3_bridge/projector.rs` 物理删除；`RealBackend` 的 `ProjectorTasks`/`ensure_projector`/`ensure_projector_ready` 全删（`rg 'ensure_projector\|ProjectorTasks\|notify_removed' crates/` = 0）；`delete_session_tree` 删行后逐 owner `publish_now(SessionEvent::SessionRemoved)`；`serve_session_events` 直连 `SessionOwner::attach_after/replay_after/current_seq` + 复用 `DeltaCoalescer`；新增反证 `deleted_session_delivers_session_removed_under_50ms_without_polling` 绿 |
| | `P7-1` 清生产 `thread::sleep` 轮询与 3s 僵尸巡检 | ✅ 完成 | `4e7686a0` | `server.rs` 3s `warn_stale_running` 巡检与 `pending_store::{warn_stale_running,StaleRunningReceipt,warn_state}` 物理删除（TTL 摘除收口 `reserve` 写口）；`oauth-core/loopback.rs` 忙等 → `mio` 事件多路复用；**20 处** OS 级必然等待登记 `// ALLOW-POLL: <原因>`（订正：原写 22 有误，机器实测 20 且全在生产段，明细见 ADR-0056 §五.1）；生产未登记 `thread::sleep` = 0 |
| | `P7-2` 多胞胎 DTO 归一 + 处置 `ModelToolPlan` | ✅ 完成 | `95fd02d9` | `qaqh-core-vocab` 4 个零调用残壳删除；`InterAgentDelivery` 提级 `qaqh-core-vocab`；`ManagedWorktreeRecord`/`ProviderUsage`/`WorkspaceToolError`/`ToolPayloadError` 更名；`model_tool_plan.rs` 与 `native-tool-plan` feature 物理删除；`protocol_rev.txt` 2 → 3；11 个核心 DTO `count == 1` 闸 PASS |
| | `P7-3` Loop 轻量化树干剥权（`RetryLayer` / `InteractionBroker` / 去特权硬编码 / `turn_engine <= 1500`） | ✅ 完成 | `3b1c19d8` → `f2631ae5`（S1a/S1b/S2/S3/S4/S5/S6）+ 审查修正 `14efd91e`/`3ba6c4be`/`20105171`（①重试完全上提 ②handoff/压力出树干 ③PauseForInteraction 真接线，见 ADR-0056 §五.2） | `turn_engine/` 非测试终值 **941 行**（封板时点 1,070；单文件最大 `reducer.rs` 374 < 450）、`TurnEngine` **6 字段**（`runtime` 迁出至 `turn_runtime.rs`）、`LoopEffect` **9 变体**（含 `RequestInteraction`）、树干业务词 0；`is_control_plane_tool` 全仓 0（改 `control_plane.rs` 唯一声明表 + `ControlPlaneCapabilities` + `TurnDirective`）；`InteractionBroker` 按 `SessionId` 键控三槽（3 个对称性单测）；`ContextManager` 承接历史/折叠/提示词/widget-state/压力策略；`RetryLayer`/`ContinuationLayer` 上提（5 单测 + 429 端到端重发红→绿）；`SuccessorHook` 外置（e2e 1 测）；`qaqh-agent-runtime` **120 绿**（原 103 未弱化 + P7-3 新增 12 + WIP 合并 2 + 修正② 1 + 修正③树干反证 2） |
| | `P7-4` `v4.13` 收官与 `4.13.0` 合入 | ✅ 完成（已合入 main） | `e1fffc3a`（封板）+ `a0bdf6b5`（merge main：`84430361` v4.13.1 docs + `cf853877` OpenRouter/Qwen WIP，opaque 装配移植 `context_manager`/`turn_host`）+ `7316d95c`（`protocol_rev` 3→4）+ 台账订正/留痕提交 + `61d0e565`（`--no-ff` 合入 main，101 文件 +3664/−3898） | 根 `Cargo.toml` `4.12.0 → 4.13.0` + `cargo update --workspace`（零第三方漂移）；ADR-0056 状态改 `已采纳并实施` 并回填 §五.1 实测表 + §五.2 审查修正补记；ADR-0055 增补豁免 C（`ALLOW-POLL` 第 3 类）；`docs/adr/README.md` 同步；**协议指纹**：rev 3 封板源 `53472e3d…112c49` → rev 4 `2c6efa06…84fc61`（全值见 ADR-0056 §五.1，WIP `provider_routing` 线缆变更触发递增）；P7-4 终极脚本 gate#1–#7 复跑（修正后终值 `turn_engine` 941 行 / agent-runtime 120 绿×8 轮）；**唯一红项负载抖动豁免（所有者批准）**：daemon bin 71/72，`guard_02…_iroh` PTY P99 六连红 17.9–19.9ms 超 16.6ms 红线（宿主常驻用户实时桌面 ~5.5/8 核负载；本分支传输/PTY 零功能 diff；local_ipc/yamux 变体全绿；与 M-08/P6-1/P6-2 已知抖动同型），留痕与裁决见 ADR-0056 §五.3；**未验**：Windows 实机运行（交叉 `check` 因宿主缺 MSVC C 工具链无法完成 `aws-lc-sys`）、`guard_02_iroh` 空载复跑（后续抽验项）、gpui 真窗口握手运行比对（宿主常驻旧版 daemon/GPUI 未重启联调）。**gpui 同窗同步已完成（`e4939ff`）**：`cargo update --workspace` 7 个 path 依赖 4.12.0→4.13.0 零第三方漂移；`check-capabilities.py` PASS（`protocol_rev=4, domains=12`）；`cargo check --locked -j2 -p qaqh-gpui-wire -p qaqh-gpui-session` exit 0（5m42s，含 gpui 侧用户 WIP 工作区） |
| **v4.14** | `P8-0` 外围合并（`qaqh-auth` / `qaqh-sandbox` / `qaqh-daemon`） | ✅ 完成（已合入 `main`） | `a88caeef` | 活跃 crate 34 → **29**；`qaqh-auth` **163**、`qaqh-session` **35**、`qaqh-sandbox` **19**、`qaqh-daemon` **105**（`--test-threads=1`）测试零丢失；`--workspace --lib --bins` 零告警 + `--all-targets` 绿；Windows 交叉 `check`（`win-helper` / `host`+`sbx-cli`）双绿；规格偏离 1 处（`#[cfg(any(windows, test))] pub mod win;`）已获所有者批准，明细见 `V4_14_EXECUTION_PLAN.md` §七 |
| | `P8-1` 内核合并（`qaqh-engine` / `qaqh-config`） | ✅ 完成（已合入 `main`） | `a27f86f4` | 29 → **25**；`turn_engine/` 非测试 **952** 行（≤1500）、`LoopEffect` **9** 变体（≤9）、`TurnEngine` **6** 字段（≤8）、内层 `forbid(unsafe_code)` 在位；`qaqh-engine` lib **177**、`qaqh-config` lib **49**，10 个集成 target 全随迁；`config --no-default-features` 依赖树零 `reqwest/tokio/regex/base64/windows` |
| | `P8-2` 工具域合并（`qaqh-tools` + 纯契约 `qaqh-tool-core`） | ✅ 完成（已合入 `main`） | `a728b70d` | 25 → **21**；测试零丢失对账 **567**；`qaqh-tool-core` / `qaqh-sandbox` / `qaqh-config` 三条 dev-dep 环物理拆除；`qaqh-tools` lib **479**（477 绿 / 1 环境红 / 1 ignored）+ 20 个集成 target 全绿；`>1,000` 行文件零净增 |
| | `P8-3` 协议去黑话改名（`qaqh-protocol` / `qaqh-transport` + 同步 GPUI） | ✅ 完成（已合入 `main`） | `3e0bf268` | 21 → **20**；`#![deny(missing_docs)]` 补写 **336** 处；`SubagentTerminalKind` 单源 4 变体；`protocol_rev 4 → 5`；ALPN `b"qaqh-ringing/3"` 逐字未动并由单测守护；协议/传输零 `serde_json`/`iroh` |
| | `P8-4` 合并 `mutil-ai` + `qaqh-gate` → `qaqh-llm` + 拆空并物理删除 `qaqh-types` | ✅ 完成（`Message`/`ContentBlock` 另立 `v4.15`） | `c4bf546c` + `cec14cc9` + `3b0a69e5` | 20 → **18**；三目录物理消失、`qaqh-llm` 由二者整目录 `git mv` 合成；`qaqh-llm` **414** 测（411 绿 + 3 既有 ignored，相对 `422 - 10 = 412` 零丢失净增 2）；死 `ts-rs` 全仓 0；`ProviderUsage` 落 `qaqh-config/src/provider.rs` 经所有者批准；`Message`/`ContentBlock` 双词汇合并另立 `v4.15` 切片（ADR-0058 §六.4） |
| | `P8-5` `v4.14` 收官与 `4.14.0` 后端合入 | ✅ 完成（后端已 `--no-ff` 合入 `main`，GPUI 另行同步） | `69cffb6f` + `b6c3c83a` + `868a1cd9` + `e7323bdb` + 三审整改封板 | 根 `Cargo.toml` `4.13.0 → 4.14.0` + `cargo update --workspace`；**协议指纹** `PROTOCOL_REV = 5` / `PROTOCOL_FINGERPRINT = e635ee738aa2f29af17ae826d5c3a3c1aef4ee7b9a8e7ab0f9c7c3b9f059cb4d`；§2 权威脚本静态门禁全绿 + `-D warnings` 0 告警；**三审整改转 `GO`（ADR-0058 §九）**：删除 7 文件 31 行非豁免注释、`AGENTS.md` 第 6/7 条经所有者终审签批、批准 `cfg(any(windows, test))` 与 `ProviderUsage` 落点、spec `-ge 426` 保持原样并记为已知红（实际零丢失基准 412）、`idle_with_turns` 谓词已修复（`868a1cd9`）；整改后复验 `-p qaqh-tools` **552/0/1**、`-p qaqh-engine` **201/0/0**、`shell_lock_tests` **1/0/0**；**未验**：Windows 实机运行与真窗口联调、GPUI 正式目录合并后 `--locked` 闭环复跑（由所有者另行安排处理） |
| **v4.15** | `M0`–`M1`（原 `v4.13.1` 并入 Phase A：后端内存 P0 止血 + `mimalloc`/线程/SQLite） | ✅ 完成（仍未合入 `main`） | `2265347a`（`M0`）、`0a915be2`（`M1`） | 红→绿 4 项全绿：PTY 终态 `/dev/ptmx` 增量 `40 → 0`、`replay_ring` 200×32 KiB 驻留 `<= 2 MiB`、空树根 actor 摘除 + 订阅者 owner 保留、内容寻址 `DiskArtifactBlobStore`（`resident_bytes() == 0`、blob `<= 16 MiB`）；`mimalloc 0.1.52` 生产全局注册（`nm` 命中 `mi_malloc`）、daemon `worker_threads clamp(2..=4)`/16 blocking、client `2/4`、SQLite `READ_POOL_CAPACITY = 2` + `cache_size = -1024`。偏离：`#[global_allocator]` 对 `cfg(test)` 关闭（默认 purge 把 `guard_02` PTY P99 抬到 `17.7–25.1ms` 超 `16.6ms` 红线）。端到端硬证据：`HS-03` ③ 1,000 次 exec 后 `/dev/ptmx` 净增 `0`。详见 [V4_13_1](V4_13_1_MEMORY_AND_RENDER_PLAN.md) §五 与 [V4_15](V4_15_EXECUTION_PLAN.md) §五 |
| | `L0`（`v4.14` 延后收口：`qaqh-llm` 单消息模型，先冻 ADR-0060） | ✅ 完成（ADR-0058 §六.4 已收口） | `3c3de8b6`（冻结 ADR-0060）、`062a3882`（落刀） | 新增 `qaqh-llm/src/model.rs`（375 行，`Message`/`ContentPart` 单点权威），物理删除 `message.rs` 与 `types.rs` 双套词汇（`types.rs` 1181 → 747 行，crate 净减约 660 行）；`rg '^pub struct Message\b' crates/qaqh-llm/src/` = **1**；`SCHEMA_VERSION 20 → 21` 纯血新格式（旧库 `UnsupportedSchema` Fail-Closed）；零 `#[serde(alias)]`/双写/`migrate-on-read`；`cargo test -p qaqh-llm -- --list` = **413**（`>= 412`）；四端点改就地投影 `ContentPart::ToolResult`。偏差与未验见 [ADR-0060](adr/0060-qaqh-llm-unified-message-model.md) §八 |
| | `M2`–`M3`（原 `v4.13.1` 并入 Phase A 前端并行线：`../qaqh-gpui` 内存硬化 + 视图解耦） | ✅ 已实施（分支待合入 `main`） | `1f42e72`（基线 `b11c4d8` = 用户 6 个 WIP 归档） | 红→绿：`output_tail` 残留 100→0、滑窗 5000→≤700、`BlobCache` 40 MiB→≤16 MiB（`Arc::ptr_eq`）、grammar 预载 7→1 套、流式 delta 连坐 500/500→**0/500**、底部滚动 100 帧→0 次 overlay 变更、markdown 切分 10 查询→1 次；`timeline.rs` −84 / `store.rs` −130（相对变基后基线）。`HS-05` 四道门禁由后端签发会话复跑 **4/4 全绿**（39 单测 + 前端 workspace `-D warnings` 零告警 + 跨进程握手与优雅停机）。**未验/未达成**：无窗口级实测 RSS 曲线、无真窗口目视；粘贴附件仍写脏 `SessionStore`、侧栏 `uniform_list` 未做。见 [M2](specs/v4.13.1/M2-gpui-memory-bounds-and-global-blob-lru.spec.md) / [M3](specs/v4.13.1/M3-gpui-view-decoupling-and-render-budget.spec.md)；`M4 Part B/C` 仍延至 `27.0` |
| | `P9-0` `HS-01` 反腐结构、树干防膨胀、`ADR-0055` 注释与内存静态闸入 CI | ✅ 完成（10 门全绿） | `d66a72a7` | `scripts/hard-standard-static.sh` 10 道铁闸；本棒复跑 **失败门数 = 0**（活跃 crate `18`、`turn_engine` 非测试 `960` 行/单文件 `385`/`LoopEffect` 9 变体、13 个核心 DTO `count == 1`、`qaqh-llm` 唯一 `Message`、7 处 `forbid(unsafe_code)`、上帝文件零净增、新文件 `< 600` 行）；`.github/workflows/v3-ci.yml` 升级为 `ci.yml`（零 `continue-on-error`、零 `paths-ignore`）。负向注入 3/3 当场红 |
| | `P9-1` `HS-02`（E2E 保真与流式真增量）+ `HS-04`（故障注入） | ✅ 完成（4 + 5 例绿） | `bf33a6b3`（`HS-02`）、`f3591ba4`（`HS-04`） | 本棒复跑：`hard_standard::e2e::` **4 passed / 2.00s**、`hard_standard::faults::` **5 passed / 3.19s**；全部经真实 `QaqhService → V3Server → UDS → V3Client` 全链路。偏离：`SessionEvent::BlockFinal` 真实热路径未接线（改以 `TimelineAppended` + SQLite 双重逐字校验）；MCP `with_cause` 端到端未验 |
| | `P9-2` `HS-03`（并发/32 MiB 泄洪 + `M4 Part A` 100h 老化）+ `HS-06`（PTC/Teammate 准入） | ✅ 完成（13 例绿；② 的不稳已由 `B2` 切片收口） | `f214d583`、`75e6b41e`、`ee1cfdf5`；`B2` 收口 `155964e1` | `hard_standard::` 全集 **13/13（44.91s）**：`L-01` list 最差 `4.33ms`/Health `2.28ms`（红线 `< 20ms`）；32 MiB 泄洪模型面 `1568 B` + 外置日志 `33554432 B` 逐字节相等；100h 老化峰值 `60.2 MiB`、斜率 `0.71–0.77 MiB`、`/dev/ptmx` 净增 `0`；工具波次读并行 `978.9 → 858.2ms`、写串行 `420.4 → 734.5ms`；`HS-06` **2/2**。另修复 `M0` 引入的 `Capture::release_after_finalize` 真缺陷（红→绿）。**`B2` 收口**：`/proc` 插桩定因为测试装置自身保留 `32.0 MiB` 帧文本（保留态峰值 `109.4`/净增 `103.8 MiB` vs 边收边弃 `65.6`/`60.1 MiB`），gate 改边收边弃 + 聚合计数，红线 `128 MiB` 未动，整包同进程连跑 **3 次 `120/120` 绿**；`cfg(test)` 对齐 `mimalloc` 与 `mallinfo2` FFI 均经评估否决并留痕（见签发报告 §二.3 ②-b / §十.1） |
| | `P9-3` `HS-05`（GPUI 联动）+ 签发 `PRE_27_0_0_SIGN_OFF.md` 与 `4.15.0` 封板 | 🟡 验收面已全绿；**`GO` 待 Reviewer 签署** | `2c32efcd`（脚本）、`11e27a69`（版本位）、`b74d94e6`（台账）、`3a914d94`/`fbde93e2`（签发报告与裁定）、`155964e1`（`B2` 收口）、`1f42e72`（前端 `M2`/`M3`） | `HS-05` 四道：能力闸 PASS / 前端 workspace `-D warnings` 零告警 / **39 单测全绿**（session 33 + wire 3 + render 3）/ 跨进程握手 `running uptime_ms=86 peers=1` → 优雅停机零残留；`HS-01` 10 门全绿；`HS-02` 4/4、`HS-04` 5/5、`HS-06` 2/2、`HS-03` 13/13；`qaqh-daemon` 整包同进程 `--test-threads=1` 连跑 3 次 `120/120`；17-crate 矩阵 1776 passed / 1 环境红；`PROTOCOL_REV = 5` / 指纹 `e635ee73…f059cb4d` / `SCHEMA_VERSION = 21` / `4.15.0`。**两项硬阻断均已收口**（`B2` 见 `155964e1`，`B1` 见 `1f42e72`）。**未执行**：双仓 `--no-ff` 合入、合入后前端 `Cargo.lock` 重生成与正式目录 `HS-05` 闭环、临时 worktree 清理——全部待 Reviewer 签 `GO` 后按签发报告 §十.3 执行 |
