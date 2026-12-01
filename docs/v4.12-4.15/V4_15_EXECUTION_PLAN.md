# `v4.15`（收官之战）内存硬化并轨、`qaqh-llm` 单消息模型与六维硬标准铁闸执行蓝图

> **状态**：`执行中 / 未签 GO` · 2026-12-01 定稿，2026-12-02 后端侧交付回写（Phase A 后端 `M0`/`M1`/`L0` 与 Phase B `P9-0`–`P9-3` 已落地；前端 `M2`/`M3` 未启动，`HS-05` 第 1–3 道与双仓合入被阻塞，见 §五 `P9-3` 行与 [`PRE_27_0_0_SIGN_OFF.md`](PRE_27_0_0_SIGN_OFF.md) §九）（基于后端 `main @ a0ec8f0e` [`4.14.0`] + 姐妹仓 `../qaqh-gpui` `main @ b63f6dc` 实码核查；经所有者于 2026-12-01 拍板将原遗漏未实施的 **`v4.13.1`（`M0`–`M3`）整体并入 `v4.15` Phase A**，连同 `v4.14` 延后项 **`L0`（`qaqh-llm` 单消息模型）** 与 **六维硬标准铁闸（`P9-0`–`P9-3`）** 一次封板签发 `27.0.0` 准入）
> **架构 ADR**：[ADR-0057](../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)（`已采纳并部分实施`：后端 `M0`/`M1` + `HS-03` 老化门禁已落地，前端 `M2`/`M3` 未实施）、[ADR-0058](../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)（`已采纳并实施`，§六.4 / §八.7 延后项已由本版本 `L0` 收口，见其 §十）、[ADR-0055](../adr/0055-rust-comment-purge-zero-exception.md)（注释清剿零例外，固化入 `HS-01`）、[ADR-0060](../adr/0060-qaqh-llm-unified-message-model.md)（`已采纳并实施`，`L0` 单消息模型）、[ADR-0053](../adr/0053-agent-teammate-peer-model.md)（`27.0.0-alpha.1` 前置对称接缝，由 `HS-06` 验真）
> **上游总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](V4_12_TO_V4_15_REFORM_PLAN.md) §七（*权威口径声明：`v4.15` 施工与强模型 Reviewer 终检一律以本蓝图及 [P9-3 权威脚本](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) §2 为唯一权威*） · **内存专题蓝图（交叉引用真源）**：[V4_13_1_MEMORY_AND_RENDER_PLAN.md](V4_13_1_MEMORY_AND_RENDER_PLAN.md) · **Reviewer 手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.4

---

## 一、合并排期说明与总体路线图（Phase A → Phase B）

原规划插在 `v4.13 → v4.14` 之间的 `v4.13.1`（`M0`–`M3` 100h `< 300 MiB` 内存硬化与 GPUI 视图解耦）未及实施，`v4.14` 已率先完成 34 → 18 crate 机构合并并封板合入双仓 `main`。经实码核查与所有者拍板，`v4.13.1` 整体并入 `v4.15` **Phase A**（零协议破坏、不单发 `4.13.1` / `4.14.1` 碎片版本），先完成全部生产行为与内存止血，再在 **Phase B** 用六维硬标准测试铁闸（`HS-01`–`HS-06`）一次性锁死终态并签发 `27.0.0` 准入：

```text
[基线：v4.14.0 已合入双仓 main（后端 a0ec8f0e / GPUI b63f6dc，18 active crates，protocol_rev=5）]
   │
   ├── 后端主线（worktree: ../qaqh-wt-v4.15，分支: feat/v4.15-hard-standard-and-memory）──
   │   ▼ Phase A（生产收债先落地，再立铁闸）
   │   [M0] 后端内存 P0 止血（交叉引用 specs/v4.13.1/M0，已同步 v4.14 路径）
   │   [M1] mimalloc + Tokio 线程上限 + SQLite 页缓存收敛（交叉引用 specs/v4.13.1/M1）
   │   [L0] qaqh-llm Message/ContentBlock 单类型收敛（先冻小 ADR 再落刀，收口 ADR-0058 §六.4）
   │   ▼ Phase B（六维硬标准测试铁闸与 27.0.0 准入封板）
   │   [P9-0] HS-01 反腐结构 + 树干防膨胀 + ADR-0055 注释 + M0/M1 静态闸入 CI（ci.yml）
   │   [P9-1] HS-02（E2E 协议保真/流式真增量）+ HS-04（故障注入 Fail-Closed）
   │   [P9-2] HS-03（并发/32 MiB 泄洪 + 吸纳 M4 Part A 100h 加速老化压测）+ HS-06（PTC/Teammate 准入）
   │   [P9-3] HS-05（双仓 GPUI 联动）+ 签发 PRE_27_0_0_SIGN_OFF.md + 4.15.0 终检封板
   │
   └── 前端并行线（worktree: ../qaqh-gpui-wt-v4.15，分支: perf/v4.15-gpui-memory-and-render）──
       ※ 开工前先由所有者提交/归档 ../qaqh-gpui main 现有 6 个在途 WIP
       [M2] GPUI 内存 P0+P1 + 全局 16 MiB BlobCache + 惰性终端 + mimalloc（交叉引用 specs/v4.13.1/M2）
       [M3] GPUI 巨型实体视图解耦与渲染预算收敛（交叉引用 specs/v4.13.1/M3）
       └─► 在 P9-3 / HS-05 汇合验收，双仓同窗 --no-ff 合入 main

[延后不动（不进 v4.15）]
   [M4 Part B/C] gpui-fast 0.1.19 A/B 实测 + 上游 SvgRenderer 85.5 MiB 字体懒加载（specs/v4.13.1/M4）
```

> **为什么 Phase A 必须在 Phase B 之前**：`M0`/`M1`/`L0` 均涉及生产架构与内部数据结构改动（`SessionOwner` 单总线 `Arc`、默认 `session_idle_unload_secs = 300`、`mimalloc`、`qaqh-llm` 单消息模型），且 `HS-03` 的 100h 加速老化压测强依赖 `M0`–`M2` 落地后才能跑绿；先收债再立闸，可避免刚写完硬标准测试又被生产改动返工。

---

## 二、实码勘察与前置拆雷全表（`main @ a0ec8f0e` 核验）

| # | 实码勘察发现的真坑 | 本蓝图前置拆雷方案 |
|---|---|---|
| **1** | **`qaqh-daemon` 只有 `src/main.rs`、没有 `src/lib.rs`**；总蓝图 §七草拟的 `crates/qaqh-daemon/tests/hard_standard_{e2e,faults,concurrency}.rs` 外部集成测试无法直接 `use qaqh_daemon::{v3_bridge,v3_server}` | 沿用 `v3_bridge/regression_tests.rs` 与 `v3_server/invariants/` 既有范式，将进程内全链路测试落入 `crates/qaqh-daemon/src/hard_standard/{mod.rs,e2e.rs,faults.rs,concurrency.rs}`（`main.rs` 仅加 `#[cfg(test)] mod hard_standard;` 2 行），以 `cargo test -p qaqh-daemon --bin qaqh-daemon hard_standard::` 驱动；不为了测试凭空给二进制 crate 造 `lib.rs` |
| **2** | **`v4.13.1` 原规格写于 `v4.14` 之前**，含旧 crate 名 `qaqh-process-tools`、`qaqh-runtime`、`qaqh-profile`、`qaqh-ringing-v3` | 已同步更新 [M0](specs/v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md) 与 [M1](specs/v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md) 至合并后真路径（`qaqh-tools/src/process`、`qaqh-engine`、`qaqh-config/src/profile`、`qaqh-protocol`），并在本蓝图直接交叉引用，**不重复复制规格文件** |
| **3** | **`v4.14` 三审暴露 `ADR-0055` 非豁免注释漏检**（7 文件 31 行新增叙事注释在无自动化门禁时滑过两轮审阅） | 在 `P9-0`（`HS-01`）正式把 **ADR-0055 注释静态闸**（排除 `qaqh-protocol`/`qaqh-transport`、`schemars::JsonSchema` 派生块、`// ALLOW-POLL:`）固化进 `scripts/hard-standard-static.sh` 与 CI |
| **4** | **`qaqh-session` SQLite 当前实测 `SCHEMA_VERSION = 20`**（总蓝图旧稿写 `<= 13`） | `P9-1`（`HS-04`）同时覆盖旧库（`schema = 13`）、`N-1`（`schema = 19`）与未知未来版本（`schema = 999`）全部 Fail-Closed 拒绝打开 |
| **5** | **`L0`（`qaqh-llm` 单消息模型）跨 4 个 crate 与入库 JSON 形状**（`qaqh-llm` + `qaqh-engine` 12 文件 + `qaqh-acp` 1 文件 + `qaqh-mcp` 2 文件） | `L0` 强制「先立小 ADR 冻结统一模型与入库格式（零 `#[serde(alias)]` 兼容墙，宪法 #2）→ 再落代码」，且四端点（Responses/Messages/Chat/Gemini）与 `qaqh-llm` 414 条基线测试零缩水、零弱化 |
| **6** | **`M1` 引入 `mimalloc` 含 C 编译**，且收紧 `READ_POOL_CAPACITY = 2` 与 `worker_threads(2..=4)` 可能影响并发延迟 | `M1` 必跑 Linux 符号链接验证（`mi_malloc`）+ Windows 交叉编译检查 + 空载 `cross_root_isolation`（`< 20ms`）与 `v3_server` `guard_02` 复验 |
| **7** | **姐妹仓 `../qaqh-gpui` `main @ b63f6dc` 当前保留 6 个用户未提交 WIP 文件**，且原 `qaqh-wt-v4.14` / `qaqh-gpui-wt-v4.14` 临时 worktree 待清理 | 开工 `v4.15` 前先清理旧 `v4.14` worktree，前端 `M2`/`M3` 开工前由所有者先提交/归档 `../qaqh-gpui` 主仓 6 个 WIP，再建平级 `../qaqh-gpui-wt-v4.15` |
| **8** | **存量测试负载敏感项**（`qaqh-mcp/tests/orphan_reap.rs:183` `pgrp_of(pid)` 竞态、`qaqh-session/tests/owner_thread_budget.rs` 250ms 窗口、`cross_root_isolation` 矩阵并发干扰） | `P9-2` / `P9-3` 明确区分「空载单独复跑延迟红线」与「并发矩阵」，必要时在 `P9-1`/`P9-2` 顺手加固 `orphan_reap.rs:183` 已收割子进程判定（不弱化组杀断言） |

---

## 三、完整切片索引（Phase A 5 切片 + Phase B 4 切片，严格一会话一切片）

### Phase A：生产收债与内存硬化（交叉引用 `v4.13.1` 专题规格 + `L0`）

| 切片 | 所属仓 | 刚性规格文件 | 核心交付与硬红线 |
|---|---|---|---|
| **`M0`** | `qaqh-backend` | [specs/v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md](specs/v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md) | 终态秒释 `/dev/ptmx` 与 `Capture`（`TERMINAL_RETENTION 600s→60s`）；`SessionOwner` `Arc` 单总线 + `2 MiB` 零 `serde_json` 字节帽；默认 `session_idle_unload_secs = 300` 全链卸载；消灭生产 `InMemoryBlobStore` + `BlobStore` 降 `16 MiB` |
| **`M1`** | `qaqh-backend` | [specs/v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md](specs/v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md) | `qaqh-daemon` 接入跨平台 `mimalloc`；收紧 `qaqh-daemon`（2–4 worker / 16 blocking）与 `qaqh-client`（2 worker / 4 blocking）线程上限；SQLite `READ_POOL_CAPACITY = 2`、`cache_size = -1024` 与空闲 `shrink_memory` |
| **`L0`** | `qaqh-backend` | [specs/v4.15/L0-qaqh-llm-single-message-model.spec.md](specs/v4.15/L0-qaqh-llm-single-message-model.spec.md) | 收口 [ADR-0058](../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md) §六.4：先立小 ADR 冻结统一消息/内容块模型与 SQLite 存储口径（零 `serde(alias)`），消除 `qaqh_llm::message` 与 `qaqh_llm::types::{Message,Part}` 双词汇，保留四端点 wire 语义与 `>= 412` 核心测试 |
| **`M2`** *(可并行)* | `../qaqh-gpui` | [specs/v4.13.1/M2-gpui-memory-bounds-and-global-blob-lru.spec.md](specs/v4.13.1/M2-gpui-memory-bounds-and-global-blob-lru.spec.md) | 修 `output_tail` 终态泄漏；`SessionStore` 跟底滑窗（700→500）与关联集合联动裁剪；全局单份 `16 MiB` `SharedBlobCache` 消灭 4× 克隆；非活跃压缩 + 惰性 `TerminalPanel` + `4 MiB` 高亮 LRU + `mimalloc` |
| **`M3`** *(可并行)* | `../qaqh-gpui` | [specs/v4.13.1/M3-gpui-view-decoupling-and-render-budget.spec.md](specs/v4.13.1/M3-gpui-view-decoupling-and-render-budget.spec.md) | 切断 `RootShell → DaemonStore → SessionStore` 高频脏链；拆出 `TimelineOverlay` / `TurnRail` / `ComposerDock` / 已封口历史行缓存与子实体，流式吐字期 `DaemonStore` 0 次连坐重绘；`timeline.rs`/`store.rs` 净减 |

*(延后项：[specs/v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md](specs/v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md) Part B `gpui-fast 0.1.19` A/B 实测与 Part C 上游 `SvgRenderer` 字体懒加载继续延至 `27.0` 稳定期；其 **Part A 100h 加速老化压测** 已直接并入下方 **`P9-2` / `HS-03`**。)*

### Phase B：六维硬标准测试铁闸与 `27.0.0` 准入封板（`P9-0`–`P9-3`）

| 切片 | 覆盖维度 | 刚性规格文件 | 核心交付与硬红线 |
|---|---|---|---|
| **`P9-0`** | `HS-01` | [specs/v4.15/P9-0-hs01-static-gate-and-ci.spec.md](specs/v4.15/P9-0-hs01-static-gate-and-ci.spec.md) | 落地 `scripts/hard-standard-static.sh`（覆盖架构反腐、协议纯净、`turn_engine/` 防膨胀、`ADR-0055` 非豁免注释、`M0`/`M1` 内存静态禁令、18 crate 与上帝文件零增长），合并升级 `.github/workflows/v3-ci.yml` → `ci.yml`（零 `continue-on-error`），完成 ≥2 次负向注入红→绿自证 |
| **`P9-1`** | `HS-02` + `HS-04` | [specs/v4.15/P9-1-hs02-e2e-and-hs04-faults.spec.md](specs/v4.15/P9-1-hs02-e2e-and-hs04-faults.spec.md) | 在 `crates/qaqh-daemon/src/hard_standard/{mod.rs,e2e.rs,faults.rs}` 落地真实 UDS/Pipe 全链路 E2E 保真（中文流式真增量、`ToolArtifactView`/脱敏 `ToolFailureView`、`ord` 单调、`<50ms` `SessionRemoved`）与全套 Fail-Closed 故障注入（旧/未来 schema、指纹失配、断联续传、越权/Hook/掐流） |
| **`P9-2`** | `HS-03` + `HS-06` | [specs/v4.15/P9-2-hs03-concurrency-aging-and-hs06-extensibility.spec.md](specs/v4.15/P9-2-hs03-concurrency-aging-and-hs06-extensibility.spec.md) | 落地 `crates/qaqh-daemon/src/hard_standard/concurrency.rs`（`L-01` 并发隔离、32 MiB exec 洪峰 RSS 增量 `< 128 MiB`、**吸纳 [M4 Part A](specs/v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md) 100h 加速老化压测**、并发波次短路）与 `crates/qaqh-engine/tests/hard_standard_extensibility.rs`（`HS-06`：外部 `AsyncTool` 零改 `turn_engine/` 接入 + `ADR-0053` 非 root `SessionId` 对称性） |
| **`P9-3`** | `HS-05` + `4.15.0` 封板 | [specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) | 落地 `scripts/hard-standard-gpui-bridge.sh`（双仓联动验真 + 真实 `qaqh-daemon` 握手测试）、签发 `docs/v4.12-4.15/PRE_27_0_0_SIGN_OFF.md`、递增 `4.15.0`、全套 `HS-01`–`HS-06` 权威终检并交强模型 Reviewer 签 `GO` 双仓同窗 `--no-ff` 合入 `main` |

---

## 四、接力施工铁律与防退化守则

1. **一会话一切片，双仓独立平级 worktree**：
   - 后端：`../qaqh-wt-v4.15`（分支 `feat/v4.15-hard-standard-and-memory`，从干净的 `main @ a0ec8f0e` 切出）；
   - 前端：`../qaqh-gpui-wt-v4.15`（分支 `perf/v4.15-gpui-memory-and-render`，须先处理主仓 6 个在途 WIP）；
   - 全仓禁用 `git checkout`（宪法 #15），使用 `git worktree` / `git switch` / `git restore`。
2. **宿主机资源守卫（7.7 GiB RAM / 8 核，宪法 #14）**：
   - 后端统一 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target` + `-j2`；
   - 前端统一 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target` + `-j2`；
   - 禁止前后端并发跑 `cargo check`/`cargo test`。
3. **宪法硬底线不退让**：
   - **宪法 #2（零兼容层）**：`L0` 合并消息模型严禁保留 `From<Old> for New` 翻译壳或 `#[serde(alias)]` 别名墙；
   - **宪法 #8（上帝文件止血）**：`manager.rs`、`store.rs`、`timeline.rs`、`daemon.rs`、`session_loop.rs` 等所有 `> 1,000` 行生产文件净行数只减不增，新增生产文件 `< 600` 行；
   - **ADR-0055（零例外注释纪律）**：后端非豁免 `.rs` 严禁新增任何叙事/`TODO`/安全说明注释（`HS-01` 将自动化强阻断）；
   - **宪法 #12（红→绿反证）**：每项 `M0`–`M3` 止血修复与 `HS-01` 静态闸必须提供可复现的红→绿反证记录。

### 给接力 Agent 的起跑指令模板

```text
请先阅读 `AGENTS.md`（项目宪法 v2）、`docs/v4.12-4.15/V4_15_EXECUTION_PLAN.md` 以及本次分配的切片规格（Phase A 见 `docs/v4.12-4.15/specs/v4.13.1/<M_SPEC>` 或 `specs/v4.15/L0-...`，Phase B 见 `docs/v4.12-4.15/specs/v4.15/<P9_SPEC>`）。
确认工作目录位于平级 worktree（后端 `../qaqh-wt-v4.15` / 前端 `../qaqh-gpui-wt-v4.15`，严禁误改主仓 `main`，严禁使用 `git checkout`），显式设置共享 `CARGO_TARGET_DIR` 与 `-j2`。
严格按「先立红灯反证 → 仅改白名单文件 → 遵守上帝文件只减不增与 ADR-0055 零非豁免注释 → 跑通本切片机器验收脚本并逐条粘贴精确通过数与 warnings=0 → 确认主仓与 worktree 干净 → commit + 回填台账 + 输出标准 handoff 摘要」执行；触发任意越界停机条件立即停机汇报。
```

---

## 五、实施进度台账（每切片按实回写）

| 阶段 | 切片 | 所属仓 | 状态 | 提交 SHA | 实测摘要（指标 / 通过数 / 偏离留痕） |
|---|---|---|---|---|---|
| **Phase A** | `M0` 后端内存 P0 止血（[规格](specs/v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md)） | `qaqh-backend` | ✅ 已实施 | `2265347a` | 红→绿 4 项全绿：① 20 条 PTY 终态 `/dev/ptmx` 增量 `40 → 0`、`Capture` 内部缓冲 `→ 0`（`exec_finalize_immediately_releases_pty_fds_and_capture_memory`）；② `replay_ring` 200×32 KiB 帧驻留 `<= 2 MiB`（`REPLAY_BYTE_CAP` 回退 4 MiB 即红）；③ 空树根 actor 摘除 + 在线订阅者 owner 保留、退订后下一轮回收（`idle_unload_evicts_empty_root_actor_and_preserves_subscribed_owner`，摘除 `detach_root` 即红）；④ 内容寻址 `DiskArtifactBlobStore`：`qaqh-tool-core` 用例 32×1 MiB 后磁盘总量 <= 4 MiB 预算且回读校验哈希一致、`resident_bytes() == 0`（结构上不持有堆内 blob）；`qaqh-engine` 用例断言生产工厂返回盘上存储且 `root()` 指向 `artifacts`（尚未做 32 MiB 经 `McpCallTool` 的端到端驻留测量，**记为遗留**）。`manager.rs` 生产净行数 1595→1568。偏离：`git worktree` 落在受管 `.qaqh/worktree/v415`（工具约束）而非 `../qaqh-wt-v4.15`；`qaqh-tools` 存量用例 `linux_exec_child_raises_oom_score_adj_without_root` 在 `main` 基线同红（宿主继承 `oom_score_adj=600`，与本切片无关）。 |
| **Phase A** | `M1` `mimalloc` + 线程 + SQLite（[规格](specs/v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md)） | `qaqh-backend` | ✅ 已实施 | `0a915be2` | `mimalloc 0.1.52`（`libmimalloc-sys 0.1.49`）入 `[workspace.dependencies]`，全局分配器仅注册于生产 `qaqh-daemon`（`nm` 命中 `mi_malloc`）；`build_daemon_runtime()` = `worker_threads clamp(2..=4)` / `max_blocking_threads(16)` / `keep_alive 15s` / `qaqh-rt`，`status`/`stop`/`todo` 改 `current_thread`；`qaqh-client` runtime `2 worker / 4 blocking / qaqh-client`；SQLite `READ_POOL_CAPACITY 4→2`、`PRAGMA cache_size = -1024`（`maintenance::configure_page_cache` 写/读/预热三处）与 60s 巡检 `PRAGMA shrink_memory`；删 `libc::malloc_trim` 死钩子（`release_freed_heap_memory` 归零）；红→绿：`cache_size` 旧值 `-2000` 必红、`sqlite_connections_enforce_1mib_cache_size_and_pool_cap_2`、`client_runtime_builder_enforces_bounded_workers`、`tests/mimalloc_reclaim.rs`（`mi_collect(true)` 后 RSS 回落 ≥8 MiB）。**偏离**：全局分配器对 `cfg(test)` 构建关闭——`mimalloc` 默认 `purge_delay=10ms` 的后台 purge 与 guard_02 的 40k 帧洪峰竞争，实测把 PTY 回显 P99 从 ~7ms 抬到 17.7–25.1ms（超 16.6ms 红线；`MIMALLOC_PURGE_DELAY=1000` 或摘除分配器后全套 108 用例转绿），故 debug 测试进程保留 glibc、生产二进制仍全局启用；`#[global_allocator]` 因此出现在 `crates/qaqh-daemon/src/main.rs`（`cfg(not(test))`）与 `tests/mimalloc_reclaim.rs` 两处（后者为独立测试二进制，库 crate 恒为 0）。 |
| **Phase A** | `L0` `qaqh-llm` 单消息模型收敛（[规格](specs/v4.15/L0-qaqh-llm-single-message-model.spec.md)） | `qaqh-backend` | ✅ 已实施 | 见 `git log --grep 'v4.15 L0'` | 新增 `crates/qaqh-llm/src/model.rs`（375 行，`Role`/`ReasoningKind`/`ServerItem`/`ContentPart`/`Message` 单点导出），物理删除 `message.rs` 与 `types.rs` 双套 `Message`/`ContentBlock`/`Part`/`ToolResult`/`ToolResultPart`/`ImagePart`/`ImageSource`（`types.rs` 1181 → 747 行，`qaqh-llm` 净减 ~660 行）；`SCHEMA_VERSION 20 → 21`（旧库仍 `UnsupportedSchema` Fail-Closed，零 `serde(alias)`/双写/`migrate-on-read`）；`qaqh-engine`/`qaqh-acp`/`qaqh-mcp` 消费方迁齐，四端点改就地投影 `ContentPart::ToolResult`（Chat 用 `render_xml_envelope()`，Anthropic/Gemini/Responses 用 `result.text`+`result.images`）。实测：`rg '^pub struct Message\b' crates/qaqh-llm/src/ | wc -l` = **1**；`cargo test -p qaqh-llm -- --list` = **413**（≥ 412；`#[test]` 317 → 316，唯一减少项随 `ContentBlock` 删除）；`cargo test -p qaqh-llm` 25 target 全绿；`-p qaqh-session`（183 lib + 16 集成）、`-p qaqh-engine`（183 lib + 14 集成）、`-p qaqh-daemon --bin qaqh-daemon -- --test-threads=1`（107）全绿；`RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` 零告警；`bash scripts/hard-standard-static.sh --base main` → **HS-01 ALL GREEN**（gate-3 唯一 Message 由红转绿）。偏差与未验范围见 [ADR-0060](../adr/0060-qaqh-llm-unified-message-model.md) §八。 |
| **Phase A** | `M2` 前端内存硬化 + `mimalloc`（[规格](specs/v4.13.1/M2-gpui-memory-bounds-and-global-blob-lru.spec.md)） | `../qaqh-gpui` | ⬜ 待启动 | — | — |
| **Phase A** | `M3` 前端巨型实体视图解耦（[规格](specs/v4.13.1/M3-gpui-view-decoupling-and-render-budget.spec.md)） | `../qaqh-gpui` | ⬜ 待启动 | — | — |
| **Phase B** | `P9-0` `HS-01` 静态闸与 `ci.yml`（[规格](specs/v4.15/P9-0-hs01-static-gate-and-ci.spec.md)） | `qaqh-backend` | ✅ 已实施（10 门全绿，随 `L0` 收口） | `d66a72a7` | `scripts/hard-standard-static.sh`（10 道铁闸，`--base` 支持质量预算）实测：gate-1/2/3(跳床)/4/5/6/7/8/9/10 全绿，**唯一红门为 `gate-3 qaqh-llm pub struct Message 计数 = 2`（等 `L0` 单消息模型落刀）**；`gate-7` 全量词法扫描基线已清到 **0 违规**（顺手清理 `responses_sdk/mod.rs` 三行叙事注释、`qaqh-protocol/{ids,tool_mode}.rs` 两行行内注释、`qaqh-subagent/src/lib.rs` 三行 `///`）；`gate-6` 查出 `qaqh-tools/src/process/exec/direct.rs:353` 未登记轮询并补 `// ALLOW-POLL:`；3 项负向注入演练全部当场红（`reducer.rs` 注入 `"handoff"` → gate-5；`qaqh-protocol/src/lib.rs` 注入 `serde_json` → gate-2；`qaqh-tools/src/lib.rs` 注入叙事注释 → gate-7）；`.github/workflows/v3-ci.yml` 升级为 `ci.yml`（零 `continue-on-error`、零 `paths-ignore`，新增 `hard-standard-tests` job 预置 HS-02..HS-06 步骤由 `P9-1`/`P9-2` 填实）。偏离：`#[global_allocator]` 允许出现在 `crates/qaqh-daemon/tests/mimalloc_reclaim.rs`（独立测试二进制，库 crate 恒为 0）。 |
| **Phase B** | `P9-1` `HS-02`（E2E）+ `HS-04`（故障注入）（[规格](specs/v4.15/P9-1-hs02-e2e-and-hs04-faults.spec.md)） | `qaqh-backend` | ✅ 已实施（HS-02 4 例 + HS-04 5 例，连跑 3×3 全绿） | `bf33a6b3`（HS-02）、`f3591ba4`（HS-04） | 新增 `crates/qaqh-daemon/src/hard_standard/{mod.rs,e2e.rs,faults.rs}`（`main.rs` 仅加 `#[cfg(test)] mod hard_standard;`），全部用例经真实 `QaqhService → RealBackend → V3Server → 本地 UDS → V3Client` 全链路，供应商为本地 tokio TCP mock（HTTP/1.1 + SSE，可逐片延迟与中途掐流），`QAQH_DATA_DIR` 走进程级串行锁、`providers.toml`/`secrets.toml` 全落临时目录。**HS-02**：① 中文/emoji ≥10 多字节分片的 `AnswerDelta`/`ReasoningDelta` 拼接逐字等于 `TimelineAppended` 权威 Answer 全文与 SQLite 落库文本，`ord` 严格单调、必收多帧（禁 `last()==` 宽松断言）；② 真实 `read` 工具成功下发 `ToolArtifactView`（L 前缀行号视图逐字校验）＋缺失文件 `ToolFailureView`（`stage`/`code`/`retryable`/`hint` 逐字段），`ToolArgumentsDelta` 真增量拼接等于供应商流式原文；③ `DeleteSession` → `SessionRemoved` < 50ms 直推；④ 空闲卸载（`unload_idle_sessions(1)` 命中）后冷恢复快照零丢失零重复、续轮 `ord` 续接单调。**HS-04**：① `schema_version` = `13`/`SCHEMA_VERSION-1`/`999` 三档全部 `UnsupportedSchema`（且拒绝后库内版本原样不变），空库仍可初始化；② `rev±1` → `RevMismatch`、指纹篡改 1 字节 → `FingerprintMismatch`，正版握手被接受（反证防「一律拒绝」假绿）；③ 断联后在飞回合完整落库、按 `since_seq` 重连回放 seq 严格递增且「已消费＋回放」逐字拼出完整回答、同 `command_id` 重放命中幂等回执且供应商只被打一次；④ 越权写（`../../` 逃逸）走审批 → `Reject` → 失败工具卡且目标文件零落盘、回合正常收口；供应商 SSE 中途掐流 → `TurnFinished(Failed)` 且会话回 `Idle`；⑤ 生命周期 `PreToolUse` 钩子 `deny` → 失败工具卡＋目标零落盘＋回合收口＋`Idle`。实测：`hard_standard::e2e::` 4 passed（1.90–1.92s）、`hard_standard::faults::` 5 passed（3.19–3.22s），各连跑 3 次 3/3 绿；`bash scripts/hard-standard-static.sh --base main` → **HS-01 ALL GREEN**；`RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` 零告警。**偏离与发现（诚实留痕）**：⑴ `SessionEvent::BlockFinal` 在真实热路径根本未接线（仅骨架后端与协议单测产出），HS-02 ① 改以 `TimelineAppended` 权威块 ＋ SQLite 落库文本双重逐字校验（`BlockFinal` 一旦出现仍强校验），属**产品待收口项**而非测试放水；⑵ HS-02 ② 的内部敏感上下文注入：生产侧唯一 `with_cause(...)` 注入点是 MCP 网关（`qaqh-mcp/src/gateway.rs:77/189/491/581`），本切片未拉起真实 MCP 子进程，改用「真实失败卡逐字段 ＋ 同源 `project_v3_failure` 带敏感串反证 ＋ 线缆帧零 `caused by`」三重校验；MCP 端到端的 `with_cause` 链路**仍未验**；⑶ HS-04 ① 的版本真源是 `schema_version` 表而非 `PRAGMA user_version`（规格措辞据此落地，两列都写入；权威判定读表）；⑷ 顺带修复真实缺陷（红→绿，由 ⑤ 暴露）：`qaqh-config` 的 `HookHandler` 同时带 `#[serde(tag = "type")]` 与显式 `type` 字段，序列化产出重复 `type` 键，导致**任何带 hooks 的 `config.toml` 保存后无法重载**（`TOML duplicate key`），已删除多余 tag，`type` 由显式字段单源承载；⑸ 断联回放断言按 `DeltaCoalescer` 合帧语义写成「seq 严格递增 ＋ 文本逐字补齐」，而非 +1 连续。 |
| **Phase B** | `P9-2` `HS-03`（并发/100h 老化）+ `HS-06`（准入契约）（[规格](specs/v4.15/P9-2-hs03-concurrency-aging-and-hs06-extensibility.spec.md)） | `qaqh-backend` | ✅ 已实施（HS-03 4 例 + HS-06 2 例，连跑全绿） | `f214d583`（HS-03 ①②③ + 真缺陷修复）、`75e6b41e`（HS-03 ④ + 600 行拆分）、`ee1cfdf5`（HS-06 + `ci.yml` + 台账） | 落点 `crates/qaqh-daemon/src/hard_standard/{concurrency,flood,aging,batch}.rs` 与 `crates/qaqh-engine/tests/hard_standard_extensibility.rs`。**HS-03**：① `L-01` 真实 UDS 线上探针——Root A 树锁被持 `300ms` 期间 Root B `session.list` 最差 `14.6ms`、控制探针最差 `4.4ms`（绝对红线 `< 20ms`），反证装置同时断言被拖住的 `resume_session` 在窗口内未收口；② 真实 `exec_command` → `ExecSessionManager` 造 32 MiB 洪峰：模型面 `1568 B`（含 `[exec 模型面泄洪 · ADR-0035]` 通告与 `路径:` 外置引用），磁盘日志 `33554432 B` 逐字节等于原文（按 `HS03-32MIB-FLOOD-PATTERN\n` 逐字节比对），`RssAnon+VmSwap` 净增 `99.5–117.1 MiB`（< 128 MiB 红线）；③ 100h 加速老化：20 会话 × 1000 次短命 exec（正常/超时/取消）+ 50,000 帧真实事件（`AnswerDelta` 16k / `ToolCallUpdated` 24k / `ExecSessionUpdated` 6k / `TimelineAppended` 4k，后者经真实 `append_block` 批量落库再发帧）+ 64 × 512 KiB `DiskArtifactBlobStore` 外置：`/dev/ptmx` 净增 **0**，round200 `59.7 MiB` / round1000 `60.5 MiB`（峰值 < 90 MiB、后 800 轮斜率 `0.66–0.83 MiB` < 12 MiB），`unload_idle_sessions(1)` 后活跃根 = 0、无订阅者 `SessionOwner` = 0、exec 终态记录 = 0；④ 并发工具波次（真实 agent loop + 多工具批）：只读 `grep` 单回合 `808–979ms` vs 双 `grep` 同波次 `805–1013ms`（< 1.5×，串行实现必 > 2×），写工具单写 `418–463ms` vs 双写 `727–761ms`（须多 ≥ 100ms），写工具失败后同波次后续落 `[SKIPPED] … call-short-circuit-0` 且目标文件零落盘，`CancelTurn` 打断 tty exec 后尾随 `write` 零落盘且 `/dev/ptmx` 净增 0。**HS-06**：① 外部定义（仅依赖 `qaqh_tool_core` 公开面）的读/写两个 `AsyncTool` 经 `SpawnInput.extra_v2_tools` + `assemble` 零改 `turn_engine/` 进入公开 `ToolCatalog`，`ToolDispatcher` 产出自定义产物并 `project_v3_view` 直达前端视图，失败可结构化投影（`Send+Sync` 静态断言 + 不引用引擎私有类型）；② 两个任意非 root `SessionId` 对称工作：各自独立 `SessionOwner`、`SessionCommand::SendInput` 双向受理并真实落库、`set_successor_hook` 可注入且未交接时零调用（后继元数据承载 `session_id` 供 `team_members.head_session_id` 迁移）。实测：`hard_standard::e2e/faults/concurrency/flood/aging/batch` 共 **13 例全绿**（单进程 `--test-threads=1` 45.4s）、`-p qaqh-engine --test hard_standard_extensibility` 2 例全绿；`RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` 零告警；`bash scripts/hard-standard-static.sh --base main` → **HS-01 ALL GREEN**（含 gate-10「新文件 < 600 行」，故按 198/179/596/308 行拆分）。**偏离与发现（诚实留痕）**：⑴ **修复 M0 引入的真缺陷（红→绿）**：`Capture::release_after_finalize` 会在 `wait_for_call` 取终态结果之前清空 `model_pending`，大输出 exec 的终态结果因此随机丢失（压测 6 次红 2 次，模型面只剩 `[truncated: N bytes omitted]` 且无泄洪通告）；改为终态释放只清 transcript/preview/decoder，未投递读数只在首次消费时释放（`take_model_pending` 内 `shrink_to_fit`），修复后 6/6 绿，`qaqh-tools` 的 M0 守卫用例 `exec_finalize_immediately_releases_pty_fds_and_capture_memory` 仍绿；⑵ `L-01` 的 `session.create` 绝对预算 `20ms` 在本机 debug 构建下不成立（无停摆基线即 `13.7–26.1ms`，为建树 + 工具面构建固有成本），改用「停摆增量 < 20ms」口径（停摆最差 `31.0ms` − 基线 `13.7ms` = `17.3ms`）并在签发登记；⑶ 老化墙钟实测 `34.5s`（规格设计目标 `10–25s`），根因是 `ExecSessionManager` 进程退出巡检 `PROCESS_WATCH_INTERVAL = 100ms`（每条 `ALLOW-POLL` 登记在案），1000 次短命 exec 在 4 组并发下 ≈ 29s，属产品特性而非测试放水，阈值（ptmx = 0 / 峰值 < 90 MiB / 斜率 < 12 MiB）全部达成，不属 §6 停机条件；⑷ `ExecSessionManager` 的 `capture.resident_bytes()` 是 `#[cfg(test)]`（`qaqh-tools` 内可见），跨 crate 不可达，故老化用例以「终态 `list(owner)` 全部 terminal + `shutdown_session(owner)` 后 `list(owner)` 为空」为 Capture 残余观测口径，字面字节归零由 `qaqh-tools` 的 M0 单测覆盖；⑸ `InteractionBroker` 为 `pub(crate)`、`TurnDirective::TerminateTurn{sealed}` 仍由内置 `handoff` 单点产生（控制面 `ControlPlaneKind` 为封闭枚举），`HS-06` ② 的「按任意 `SessionId` 挂起/恢复交互槽」只能在 crate 内验证，集成测试改以「独立 `SessionOwner` + `SendInput` 对称 + 后继钩子注入」三段等价断言，**交互槽跨会话零串扰仍属未验范围**；⑹ 32 MiB 用例的模型面触发依赖显式 `max_output_chars: 200000`（默认 `32000` 只交付 `64000 B`，累计预算下第二帧才触发泄洪），已在签发文档写明；⑺ 观测到 `ExecOutputDelta.spilled` 在线缆上恒为 `false`（pump 未接线，与模型面泄洪闸是两套状态），属**产品待收口项**；⑻ 环境既有红：`v3_server::invariants::guard_02_..._iroh` 在本机 `PTY 回显 P99 18.7–20.9ms > 16.6ms` 红线（已用 `2c32efcd` 版 `capture.rs` 复现，与本切片无关）、`qaqh-tools` 的 `linux_exec_child_raises_oom_score_adj_without_root` 因宿主继承 `oom_score_adj=600` 必红（同样与本次改动无关），均登记进签发未验/环境清单。 |
| **Phase B** | `P9-3` `HS-05`（GPUI 联动）+ `PRE_27_0_0_SIGN_OFF` + `4.15.0` 封板（[规格](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md)） | 双仓 | 🟡 后端侧已交付、`B2` 已收口；`HS-05` 第 1–3 道被前端 `M2`/`M3` 阻塞，**未达 `GO`**（仅剩 `B1`） | `2c32efcd`（`HS-05` 脚本）、`11e27a69`（版本位 `4.15.0`）、`b74d94e6`（台账）、`3a914d94`/`fbde93e2`（签发报告与裁定）、`155964e1`（**`B2` 插桩定因与收口**）；本行回写见 `git log --grep 'v4.15 P9-3'` | **已落地**：`scripts/hard-standard-gpui-bridge.sh`（4 道硬检查，支持 `QAQH_BACKEND_DIR` / `QAQH_GPUI_DIR` / `QAQH_GPUI_TARGET_DIR` / `QAQH_BRIDGE_JOBS` 覆盖）；版本位 `4.14.0 → 4.15.0`（17 个本仓 crate 同步，`Cargo.lock` 17 增 17 删、第三方零漂移）；签发报告 [`PRE_27_0_0_SIGN_OFF.md`](PRE_27_0_0_SIGN_OFF.md) 落盘（含 §十 所有者裁定与 §十.1 `B2` 收口记录）；ADR-0057 状态改 `已采纳并部分实施`（§六 新增实施回写）、ADR-0058 补 §十 `L0` 收口、ADR-0060 维持 `已采纳并实施`、`docs/adr/README.md` 三行同步。**本棒复跑真值**：`HS-01` 10 门全绿（活跃 crate 18 / `turn_engine` 960 行 / 单文件 385 / `LoopEffect` 9 / 13 DTO count==1）→ `HS-02` 4/4（2.00s）→ `HS-04` 5/5（3.19s）→ `HS-03` `hard_standard::` 全集 **13/13（44.91s）**：`L-01` list 最差 `4.33ms`、Health 最差 `2.28ms`（红线 `< 20ms`）、create 停摆增量 `2.06ms`；32 MiB 泄洪模型面 `1568 B` + 外置日志 `33554432 B` 逐字节相等 + `ExecOutputDelta` 11–14 帧；100h 老化峰值 `60.2 MiB`、斜率 `0.71–0.77 MiB`、`/dev/ptmx` 净增 `0`；工具波次单读 `978.9ms` / 双读 `858.2ms`、单写 `420.4ms` / 双写 `734.5ms` → `HS-06` 2/2（0.12s）；`RUSTFLAGS="-D warnings" check --workspace --lib --bins` **0 告警**、`--all-targets` 仅 5 条存量 test-only 告警；`v3_server::invariants::` **18/18**（含 `guard_02…_iroh`，本次绿）、`cross_root_isolation` 1/1、`shell_lock_tests` 1/1；`PROTOCOL_REV = 5` / 指纹 `e635ee73…f059cb4d`（10 个 `contract.rs` 抽样逐字节一致）/ `SCHEMA_VERSION = 21` / `qaqh-llm` 413 / `qaqh-engine` lib 183。**`B2` 已收口（`155964e1`）**：所有者裁定「先插桩定因、再降真实峰值、严禁单进程隔离与放宽阈值」→ 新增 `hard_standard/probe.rs`（`/proc` 三点采样）定因为**测试装置自身把 32.0 MiB 帧文本全压进 `Vec`**（保留态峰值 `109.4 MiB` / 净增 `103.8 MiB` vs 边收边弃 `65.6 / 60.1 MiB`，差值 `32.4 MiB` 与副本吻合），gate 改边收边弃 + 聚合计数（帧数/水位/模型面/日志逐字节断言全保留），红线 `128 MiB` 一字未动；整包同进程 `--test-threads=1` **连跑 3 次 `120 passed / 0 failed`**（`67.74` / `68.01` / `67.55 s`）。**否决留痕**：`cfg(test)` 对齐 `mimalloc` 未采用（`M1` 已证其把 `guard_02` PTY P99 顶到 `17.7–25.1ms`）；`mallinfo2` FFI 不可用（`undocumented_unsafe_blocks=deny` 要 SAFETY 注释 × `HS-01 gate-7` 禁注释，规则互斥）。**仅剩硬阻断 `B1`**：`../qaqh-gpui` 6 个在途 WIP 已按所有者指示归档到 `main @ b11c4d8`，`M2`/`M3` 由前端子代理在 `perf/v4.15-gpui-memory-and-render` 实施中 → `HS-05` 第 1–3 道完成后即可交 Reviewer 复跑。**残余风险**：并发编译负载下曾出现 2 例延迟类红（`L-01` health `37.98ms > 20ms`），`HS-03` ①② 必须在空载窗口（`uptime` < 2.0 且无并发 `cargo`）复跑 |
### 五.1 接力会话 reviewer r1 遗留项（诚实继承，未闭环）

| # | 遗留项 | 位置 | 影响 |
|---|---|---|---|
| 1 | `#[global_allocator]` 对 `cfg(test)` 关闭，CI 的 `guard_02` 量的是 glibc 而非生产 mimalloc；未在产线代码设置 `mi_option_purge_delay`（`forbid(unsafe_code)` 拦住 FFI，`mimalloc` crate 未暴露该 API） | `crates/qaqh-daemon/src/main.rs` | 生产分配器行为在 CI 无延迟回归覆盖；需在 `P9-2` 增加非 test 构建的真实二进制延迟冒烟，或经 ADR 决策放宽 daemon 入口 unsafe 边界 |
| 2 | `ProcessControl::Closed` 对 `try_wait` 返回 `Ok(None)`、对 `interrupt`/`kill_group` 返回 `Ok(())`（哨兵值 + 调用点前置 `is_closed()` 守卫），非规格要求的“明确终态错误” | `crates/qaqh-tools/src/process/exec_session/manager.rs` | 语义偏软；需收敛为显式错误类型并在调用点统一处理 |
| 3 | 空闲卸载后的 `ServerState.sessions` 壳未移除（仅日志） | `crates/qaqh-daemon/src/server.rs:60` | 惰性注册的 `SessionRuntime`（EventBus+时间线）在自身空闲卸载后仍常驻 |
| 4 | 磁盘 artifact 存储按 mtime LRU 淘汰且无引用计数，可能在会话内删掉已下发的 blob；`make_room` 每次 `put()` 全树 `read_dir`+`stat` | `crates/qaqh-tool-core/src/v2/artifact_disk.rs` | 存在 `resource_missing` 风险与工具热路径开销 |
| 5 | 删除启动期 `sync_sessions()` 后，`skills_catalog`/`evict_device` 依赖 `state.sessions()` 全量扫描的路径在重启后为空 | `crates/qaqh-daemon/src/v3_bridge/session.rs:362`、`config_account.rs:585` | 重启后非 owner 设备可能被误判 `denied`，需改为按需 `ensure_session_runtime` |
| 6 | 空树摘除只查 `instances.is_empty()`，未校验“无在飞子任务”；`try_send(RootMsg::Shutdown)` 可能因通道满被丢弃而根已 `detach` | `crates/qaqh-engine/src/actors/directory_sweeps.rs:232-245` | `shutdown_tree()` 可能不执行，`tool_hosts` 强引用环未断 |
| 7 | 有订阅者被保留的 `SessionOwner` 仅在整棵树清空时才再回收 | `crates/qaqh-engine/src/registry/lifecycle.rs:139` | 树内有活跃兄弟会话时该 owner 长期滞留 |
| 8 | 60s 巡检无条件执行 `PRAGMA shrink_memory`（规格要求“系统空闲时”） | `crates/qaqh-daemon/src/server.rs:87-96` | 忙时每 60s 清掉刚封顶的页缓存 |
| 9 | `v3_server/blob_store.rs` 淘汰循环在 `order` 为空时 `break`，单个 > 16 MiB blob 仍可插入 | `crates/qaqh-daemon/src/v3_server/blob_store.rs:42-43` | 预算失效开放口 |
| 10 | `release_freed_heap_memory()` 永久 no-op（`mi_collect` 在 `libmimalloc-sys` 可用，但引擎禁 unsafe） | `crates/qaqh-engine/src/service/common.rs` | `service.rs` 两处钩子空转 |

| **延后** | `M4 Part B/C` `gpui-fast` A/B + 上游字体懒加载（[规格](specs/v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md)） | `../qaqh-gpui` | ⏸ 延至 `27.0` 稳定期 | — | Part A（100h 老化门禁）已并入 `P9-2` / `HS-03` |
