# `v4.13.1` 前后端 100h < 300 MiB 内存硬化与 GPUI 视图解耦执行蓝图

> **状态**：`已拍板并入 v4.15 Phase A（未实施 · 原规划插槽 v4.13→v4.14 遗漏未做，经所有者于 2026-12-01 确认整体并入 v4.15 与六维硬标准铁闸一并收口）` · 2026-11-30 初稿 / 2026-12-01 并入 `v4.15` 路径同步 · 架构决策见 [ADR-0057](../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)（`已采纳（未实施）`） · **`v4.15` 总执行蓝图**：[V4_15_EXECUTION_PLAN.md](V4_15_EXECUTION_PLAN.md) · 上游主蓝图见 [V4_12_TO_V4_15_REFORM_PLAN.md](V4_12_TO_V4_15_REFORM_PLAN.md)
>
> **跨仓托管与 `v4.14` 路径映射说明**：
> 1. 本专题蓝图与 `specs/v4.13.1/M0..M4` 继续作为 `M0`–`M4` 的唯一规格真源，由 [V4_15_EXECUTION_PLAN.md](V4_15_EXECUTION_PLAN.md) 直接交叉引用（不重复复制规格文件）；
> 2. 因 `v4.14`（[ADR-0058](../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)）已先于本专题合入 `main @ a0ec8f0e`，`M0`/`M1` 规格中的后端 crate 路径已同步更新为合并后真路径（`qaqh-process-tools → qaqh-tools/src/process`、`qaqh-runtime → qaqh-engine`、`qaqh-profile → qaqh-config/src/profile`、`qaqh-ringing-v3 → qaqh-protocol`），且不再单独发 `4.13.1` 版本位，统一随 `v4.15 P9-3` 封板递增至 `4.15.0`；
> 3. 针对前端仓 `../qaqh-gpui` 的规格（`M2` / `M3` / `M4`）仍统一托管于本仓，执行前端切片时工作树指向 `../qaqh-gpui-wt-v4.15`（分支 `perf/v4.15-gpui-memory-and-render`）。

---

## 一、排期论证：插在 `v4.13 → v4.14` 之间 vs 等 `27.0-alpha` 稳定再改

### 结论：**核心内存止血与视图解耦（`M0`–`M3`）强烈建议插在 `v4.13` 结束后、`v4.14` 开始前作为 `v4.13.1` 完成；仅将 `gpui-fast` 切引擎与上游 `SvgRenderer` 字体 patch（`M4`）延至 `27.0` 稳定期实测拍板；100h 老化门禁直接并入 `v4.15 HS-03`。**

| 评估维度 | 插槽 A：`v4.13 → [v4.13.1] → v4.14`（推荐） | 插槽 B：等 `27.0-alpha` 稳定后再改 |
|---|---|---|
| **与 `v4.13 P7-0` 衔接** | `P7-0` 刚拆完 `projector.rs` 建立 `SessionOwner` 单总线，此时落 `M0`（单总线字节帽 + 秒关 `/dev/ptmx` + 默认 `idle_unload`）代码路径零冲突、最省力 | 拖过 `v4.14` 机构合并与 `27.0-alpha.1`，整个过程在 283 MiB + 124 ptmx 病态下带病开发 |
| **与 `v4.14` 机构合并冲突** | `v4.14` 只是物理 `git mv` 合并 crate，不推翻业务逻辑；先改正确逻辑再搬家零返工；且不增新 crate、不改 V3 线缆协议（零 `protocol_rev` 变动），不突破「四版本止损线」 | `v4.14` 自身并不解决 O(n) 内存泄漏 |
| **对 `27.0.0-alpha.1` 的致命影响** | `27.0.0-alpha.1`（[ADR-0053](../adr/0053-agent-teammate-peer-model.md)）同时跑 3–6 个平等队友会话；先封顶单会话内存与 PTY，7.7 GiB 宿主机才能流畅自举多队友联调 | **高危**：单会话已吃 283 MiB + 81 MiB Swap，跑 4 队友联调会直接把 7.7 GiB 宿主机拖进 Swap 颠簸/OOM |
| **与 `v4.15 HS-03` 协同** | `v4.15` `HS-03` 原本就是「并发、背压与 8 GiB 资源红线」，把 100h 加速老化压测直接挂入 `HS-03` 浑然一体 | `v4.15` 签发 `27.0.0` 准入绿灯时缺少长时内存不变量守卫 |
| **`gpui-fast` 与上游字体 patch** | **不急着塞进 `v4.13.1`**——仅先做零风险的 `M3` 视图解耦；把 `gpui-fast 0.1.19` 切引擎和上游 `SvgRenderer` patch 放到 `M4`（延后至 `v4.15` 后 / `27.0` 稳定期 A/B 实测拍板） | 同左，避免 `0.1.19` 早期引擎风险干扰 `v4.14`/`27.0-alpha.1` 主线 |

---

## 二、100h < 300 MiB 全局内存预算矩阵（含 Rust Native 极限测算）

| 模块 / 内存面 | 2026-11-30 现场实测（13.2h / 41m） | `v4.13.1`（`M0`–`M3`）稳态目标 | `M4` 后 Rust Native 理论下限 |
|---|---:|---:|---:|
| `qaqh-daemon` 二进制 + SQLite（1W+2R） | ~12 MiB | `<= 15 MiB` | `~10 MiB` |
| `qaqh-daemon` 活跃会话单总线 + 运行态 | ~100+ MiB（三环无字节帽） | `<= 12 MiB`（2 MiB 字节帽 + 5m 空闲卸载） | `~4 MiB` |
| `qaqh-daemon` Exec/PTY + Blob 缓存 | ~80+ MiB + **124 `/dev/ptmx`** | `<= 16 MiB` + **0 终态滞留 FD** | `~4 MiB` |
| `qaqh-daemon` 分配器碎片冗余 | ~90+ MiB（glibc 8 arena） | `<= 8 MiB`（`mimalloc` + 2–4 worker） | `~4 MiB` |
| **后端 `qaqh-daemon` 小计** | **~283 MiB（205 RSS + 81 Swap）** | **`<= 45–55 MiB`** | **`~22–28 MiB`** |
| `qaqh-gpui` 二进制 + Vulkan/Wayland | ~29 MiB | `<= 30 MiB` | `~22 MiB` |
| `qaqh-gpui` 系统字体 mmap（`SvgRenderer`） | **85.5 MiB PSS（96.3 RSS）** | 85.5 MiB（未动上游） | **`~6 MiB`**（`M4` 懒加载后） |
| `qaqh-gpui` 业务匿名堆（滑窗/Blob/终端/高亮） | ~62–68 MiB（仅 41m！） | `<= 45 MiB`（滑窗 500–700 + 全局 16 MiB Blob） | `~25 MiB` |
| **前端 `qaqh-gpui` 小计** | **~162–180 MiB** | **`<= 160 MiB`（未动上游）** | **`~55–65 MiB`** |
| **前后端 100h 总和** | **~361 MiB RSS（~450 MiB 含 Swap）** | **`<= 215 MiB`（稳守 `< 300 MiB` 红线）** | **`~80–95 MiB`** |

---

## 三、切片总览地图（4 个必做切片 + 1 个延后评估切片）

```text
[v4.14 封板合入 main（4.14.0，后端 a0ec8f0e / GPUI b63f6dc，18 active crates）]
   │
   ▼  ── v4.15 Phase A：吸收原 v4.13.1 内存硬化与渲染解耦（零 protocol_rev 变更）──
[M0] 后端 P0 止血：finalize_session 秒关 ptmx/Capture + 单总线字节帽 + 默认 idle_unload + 清 InMemoryBlobStore
   │   worktree: ../qaqh-wt-v4.15  (分支: feat/v4.15-hard-standard-and-memory)
   ▼
[M1] 跨平台 mimalloc + daemon/client Tokio 线程收敛 + SQLite 连接池/页缓存收敛
   │   worktree: ../qaqh-wt-v4.15  (同分支接力 → 后续衔接 L0 与 P9-0..P9-3 统一封板 4.15.0)
   │
   ├── (前端并行线，先归档 ../qaqh-gpui main 现有 6 个 WIP) ──┐
   │   [M2] 前端 ../qaqh-gpui 内存 P0+P1 + mimalloc            │
   │   [M3] 前端 ../qaqh-gpui 巨型实体视图解耦                  │
   │   worktree: ../qaqh-gpui-wt-v4.15 (分支: perf/v4.15-gpui-memory-and-render)
   ▼                                                           ▼
[v4.15 Phase B：P9-0..P9-3 六维硬标准铁闸（HS-03 吸纳 M4 Part A 100h 老化压测，HS-05 汇合 GPUI）→ 4.15.0 封板] → [27.0.0-alpha.1]
   │
   ▼  ── 27.0 稳定期独立可选评估切片 ──
[M4 Part B/C] gpui-fast 0.1.19 A/B 实测拍板 + 上游 SvgRenderer 85.5 MiB 字体懒加载 PR/patch
```

| 切片 | 所属仓 | 核心职责 | 刚性规格文件 |
|---|---|---|---|
| **M0** | `qaqh-backend` | Exec 终态秒关 `/dev/ptmx` & 清 `Capture`；`SessionOwner` 单总线 `Arc` 共享 + `2 MiB` 零分配字节帽；默认 `session_idle_unload_secs = 300` 全链回收；消灭生产 `InMemoryBlobStore` + `BlobStore` 降 16 MiB | [M0-backend-exec-fd-and-o1-bounds.spec.md](specs/v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md) |
| **M1** | `qaqh-backend` | `qaqh-daemon` 接入 `mimalloc`；收紧 `qaqh-daemon` 与 `qaqh-client` Tokio 线程上限；SQLite `READ_POOL_CAPACITY=2`、`cache_size=-1024` 与空闲 `shrink_memory`；`4.13.1` 后端封板 | [M1-allocator-runtime-threads-and-sqlite.spec.md](specs/v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md) |
| **M2** | `../qaqh-gpui` | 修 `output_tail` 终态泄漏；`SessionStore` 跟底滑窗裁剪与关联集合联动清理；`DaemonStore` 全局 `16 MiB BlobCache` 消灭 4× 克隆；非活跃会话压缩 + 惰性 `TerminalPanel` + 降 scrollback；`highlight.rs` 惰性加载/字节帽；前端接入 `mimalloc` | [M2-gpui-memory-bounds-and-global-blob-lru.spec.md](specs/v4.13.1/M2-gpui-memory-bounds-and-global-blob-lru.spec.md) |
| **M3** | `../qaqh-gpui` | 切断 `RootShell → DaemonStore → SessionStore` 高频脏链；拆出滚动覆盖层 / `TurnRail` / `ComposerDock` / `CodePanel` / 已封口历史行 `Entity`，在 `gpui-pre` 下即刻降 CPU 与堆分配，并为 `gpui-fast` 铺路 | [M3-gpui-view-decoupling-and-render-budget.spec.md](specs/v4.13.1/M3-gpui-view-decoupling-and-render-budget.spec.md) |
| **M4** | `../qaqh-gpui` + `qaqh-backend`(`v4.15`) | **延后评估**：`gpui-fast 0.1.19` A/B 压测门禁与上游 `SvgRenderer` 85.5 MiB 字体懒加载；**同步定义**并入 `v4.15 HS-03` 的 100h 加速老化压测规格 | [M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md](specs/v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md) |

---

## 四、接力施工铁律与给委派模型的起跑指令

1. **严格一会话一切片**（`M0` → `M1` → `M2` → `M3`），每切片先立红灯反证测试再改生产代码，跑通本切片机器验收脚本且 `0 warnings` 后 commit + 输出标准 `handoff`。
2. **宿主机资源守卫（宪法 #14）**：
   - 后端编译统一 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target` + `-j2`；
   - 前端 `qaqh-gpui` 编译统一 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target` + **`-j2`**（若在 `M4` 开启 `gpui-fast` 双编，必须降为 **`-j1`** 或交 CI）；
   - 全仓严禁 `git checkout`，统一使用 `git worktree` / `git switch` / `git restore`。
3. **上帝文件止血（宪法 #8）**：触及 `manager.rs`、`store.rs`、`timeline.rs`、`daemon.rs` 等 `> 1,000` 行生产文件时，新增辅助状态机/滑窗裁剪器/子实体必须独立成子模块，原大文件净行数**只减不增**或仅允许 `<= 10` 行薄接线。
4. **注释纪律（ADR-0055）**：后端 `.rs` 遵循全仓注释清剿规则（禁止新增随笔/`TODO`/ADR 叙事注释，仅保留 `#![deny(missing_docs)]` 与 `schemars::JsonSchema` 及 `// ALLOW-POLL:` 机器豁免）。

### 可直接复制给委派模型的起跑指令

```text
请先阅读 `AGENTS.md`（项目宪法 v2）、`docs/adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md`、总蓝图 `docs/v4.12-4.15/V4_13_1_MEMORY_AND_RENDER_PLAN.md` 以及本次分配的切片规格 `docs/v4.12-4.15/specs/v4.13.1/<SLICE_SPEC>`。
确认工作目录位于对应平级 worktree（严禁误改主仓 `main`，严禁使用 `git checkout`），显式设置共享 `CARGO_TARGET_DIR` 并限制 `-j2`（`M4` 开 `gpui-fast` 时限 `-j1`）。
严格按「先立红灯反证测试 → 仅修改规格白名单文件 → 遵守上帝文件只减不增与零兼容层铁律 → 跑通本切片机器验收脚本并逐条粘贴结果 → 确认主仓干净 → commit + 输出 handoff」执行；触发任意越界停机条件立即停机汇报。
```

---

## 五、实施进度台账（每切片按实回写）

| 切片 | 所属仓 | 状态 | 提交 SHA | 关键实测指标（FD / RSS+Swap / 单测） |
|---|---|---|---|---|
| `M0` 后端 P0 止血 | `qaqh-backend` | ✅ 已实施（`v4.15 Phase A`，待 P9-3 封板） | 见 `V4_15_EXECUTION_PLAN.md` §五 `M0` 行 | 红→绿：旧实现 20 条 PTY 终态残留 `40` 个 `/dev/ptmx` FD 且 `Capture` 非零，新实现 `== 0`；`manager.rs` 生产净行数 1595→1568（-27，抽出 `input.rs`/`support.rs`）；`SessionOwner` 总线改 `Arc<SessionEventFrame>`、`EVENT_CHANNEL_CAPACITY 1024→256`、`REPLAY_BYTE_CAP 4→2 MiB` 且删 `serde_json` 估算；默认 `session_idle_unload_secs = 300`；空树/无订阅者 owner 两轮 sweep 回收；生产 `McpCallTool` 改内容寻址落盘 `DiskArtifactBlobStore`（`resident_bytes == 0`）、`MAX_BLOB_STORE_BYTES = 16 MiB` |
| `M1` 分配器/线程/SQLite | `qaqh-backend` | ✅ 已实施（`v4.15 Phase A`，待 P9-3 封板） | 见 `V4_15_EXECUTION_PLAN.md` §五 `M1` 行 | `mimalloc 0.1.52` 生产全局注册（`nm` 命中 `mi_malloc`）；daemon `worker_threads clamp(2..=4)`/16 blocking、client `2/4`、CLI `current_thread`；SQLite `READ_POOL_CAPACITY = 2` + `cache_size = -1024` + 60s `shrink_memory`；偏离：`cfg(test)` 构建不注册 mimalloc（默认 purge 会把 guard_02 PTY P99 抬到 17.7–25.1ms 超 16.6ms 红线），详见 §五 `M0`/`M1` 与 `V4_15_EXECUTION_PLAN.md` 台账 |
| `M2` 前端内存硬化 | `../qaqh-gpui` | ✅ 已实施（`perf/v4.15-gpui-memory-and-render`，待合入 `main`） | `1f42e72`（基线 `b11c4d8`） | `output_tail` 残留 **100 → 0**；滑窗 **5000 → ≤700**（实测 500）；全局 `BlobCache` **40 MiB → ≤16 MiB** 且跨 4 句柄 `Arc::ptr_eq`；高亮 grammar 预载 **7 → 1** 套、LRU ≤4 MiB；`mimalloc` 生效于 `crates/qaqh-gpui/src/main.rs`；`store.rs` 净 **−130** 行 |
| `M3` 前端视图解耦 | `../qaqh-gpui` | ✅ 已实施（同上，待合入 `main`） | `1f42e72` | 流式 delta **500/500 连坐 → 0/500**（并校验终态事件仍判真）；底部滚动 100 帧 → **0** 次 overlay 状态变更；markdown 切分 10 次查询 → **1** 次；`timeline.rs` 净 **−84** 行。**未达成**：粘贴附件仍写脏 `SessionStore`；侧栏 `uniform_list` 未做；非帧级计数 |
| `M4` `gpui-fast` & 上游字体 | `../qaqh-gpui` | ⏸ 延后至 `27.0` 稳定期评估 | — | 待填（A/B 帧耗、GTT/RSS 对比与 UI 交互零残影） |
| `HS-03` 100h 老化门禁 | `qaqh-backend` (`v4.15`) | ✅ 已实施（`v4.15 P9-2`，`f214d583`） | `crates/qaqh-daemon/src/hard_standard/aging.rs` | 20 会话 × **1,000 次**短命 exec（正常/超时/取消）+ 50,000 帧真实事件 + 64 × 512 KiB blob 外置；round200 `59.7 MiB` / round1000 `60.5 MiB`（**峰值 < 90 MiB**、后 800 轮斜率 `0.66–0.83 MiB` < 12 MiB）、`/dev/ptmx` 净增 0、卸载后活跃根/无订阅者 owner/exec 终态记录均为 0。**口径偏离**：本规格原写「5,000 次 exec + 稳态 `< 60 MiB`」，`P9-2` 规格改为「≥1,000 次 exec + 峰值 < 90 MiB + 斜率 < 12 MiB」（同一 100h 加速老化语义，阈值以 `P9-2` 为最新真源）；墙钟 `34.5s`（设计目标 `10–25s`，根因 `PROCESS_WATCH_INTERVAL = 100ms` 退出巡检） |

> **`v4.15` P9-3 终审收官回写（2026-12-02）**：后端侧 `M0`/`M1` + `HS-03` 100h 老化门禁（`/dev/ptmx` 净增 `0`、峰值 `60.3 MiB`、斜率 `0.79 MiB`）与前端侧 `M2`/`M3`（`1f42e72` + 复审整改 `c32c86c`，`HS-05` 4/4、单测 `43/43` 绿、`daemon.rs -134` / `store.rs -130` / `timeline.rs -84` / `terminal_panel.rs -64`）均已通过 Reviewer 独立复验并签发 `GO`。真窗口级长时 RSS 曲线与目视验收等未验项与完整机器证据见 [`PRE_27_0_0_SIGN_OFF.md`](PRE_27_0_0_SIGN_OFF.md) §八/§十一。
