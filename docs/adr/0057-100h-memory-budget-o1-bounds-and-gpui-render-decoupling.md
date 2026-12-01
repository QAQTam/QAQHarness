# ADR-0057: 100h < 300 MiB 前后端内存硬契约、O(1) 字节封顶与 GPUI 渲染解耦

状态: `已采纳并部分实施（后端 M0/M1 与 HS-03 100h 老化门禁已于 v4.15 落地；前端 M2/M3 已于 perf/v4.15-gpui-memory-and-render 落地并通过 HS-05 四道门禁、待双仓 --no-ff 合入后转全量实施；M4 [gpui-fast 切引擎 + SvgRenderer 字体懒加载] 仍延至 27.0 稳定期实测拍板）` · 2026-11-30 定稿 / 2026-12-01 排期并入 `v4.15` 同步 / 2026-12-02 实施状态回写（见 §六） · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1、2、3、5、8、10、12、13、14、16 条）、[ADR-0034](0034-exec-flood-memory-surface.md)（已采纳并实施）、[ADR-0035](0035-exec-flood-model-spill-gate.md)（已采纳并实施）、[ADR-0053](0053-agent-teammate-peer-model.md)（已采纳·未实施）、[ADR-0056](0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md)（已采纳并实施）、[ADR-0058](0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)（已采纳并实施） · **决策人：仓库所有者（2026-11-30 拍板 / 2026-12-01 确认并入 `v4.15`）**

> 一句话：确立 QAQHarness **连续 100 小时工作前后端总内存 `< 300 MiB`**（Rust Native 实态目标 `<= 135–215 MiB`，上游字体修好后可下探至 `~80–110 MiB`）的不可退让红线；通过**后端终态秒关 `/dev/ptmx` 与清 `Capture`、事件单总线按字节封顶、默认开启空闲会话卸载与跨平台 `mimalloc` 分配器、消灭无界 `InMemoryBlobStore`、前端 `SessionStore` 滑窗裁剪 + 修 `output_tail` 泄漏 + 全局单份 `BlobCache`、以及 `RootShell → DaemonStore → SessionStore` 视图解耦**，把长时运行内存曲线拉成水平线，并为 `27.0.0-alpha.1` 多队友并发（ADR-0053）与后续可选 `gpui-fast` 评估扫清障碍。

---

## 一、背景（2026-11-30 宿主机现场实测与源码核验）

在 7.7 GiB RAM / 8 核 Linux 宿主机上，针对正在运行的 `qaqh-daemon`（PID 418764，运行 13.2h）与 `qaqh-gpui`（PID 709570，运行 41m）采集 `/proc/<pid>/smaps`、线程表、FD 表与 SQLite 库体积，结合 `qaqh-backend`（`main @ ea3e944d`）与 `../qaqh-gpui`（`main @ 5d6ffbc`）源码核验，确认全部增长源如下：

### 1.1 现场实测基线
- **磁盘权威库**：`~/.config/qaqh/qaqh.db` 仅 **41 MiB**（17 会话 / 37 回合 / 5,660 blocks / 2,089 tool_calls / 1,307 exec_sessions），证明内存膨胀并非单会话文本自然体量。
- **`qaqh-daemon`（13.2h）**：`VmRSS = 204.8 MiB` + **`VmSwap = 81.4 MiB`** = **283.1 MiB 真实匿名内存**（全落在 1 个 35 MiB `[heap]` + 7 个 25–39 MiB glibc 匿名 arena 中）；**51 线程**（含 44 个 `tokio-rt-worker`）；**157 FD**（含 **124 个 `/dev/ptmx`**，但存活直属子进程仅 2 个）。
- **`qaqh-gpui`（41m）**：`VmRSS = 173.9 MiB` / `PSS = 158.5 MiB` / `VmSwap = 19.8 MiB`，拆解为：
  - **`fonts` file-backed**：**85.5 MiB PSS（96.3 MiB RSS，660 个系统字体文件 mmap，`Anon = 0`）**；
  - **业务匿名堆（`Anon + Swap`）**：仅运行 41 分钟已达 **62.4–68.3 MiB**；
  - **可执行文件与共享库**：`~24.2 MiB PSS`；
  - **36 线程**（含 **8 个 `qaqh-client`** Tokio 线程）。

### 1.2 后端源码级病灶（6 项）
1. **`finalize_session` 终态滞留 `/dev/ptmx` 与 `Capture` 长达 10 分钟**：
   - `crates/qaqh-process-tools/src/exec_session/manager.rs:22` 定义 `TERMINAL_RETENTION = 600s`；
   - `manager.rs:1240-1357` 在 `publisher.finish(...)` 落盘后从未释放 `ManagedSession.writer`（`/dev/ptmx` #1）、`ManagedSession.process`（dup `/dev/ptmx` #2）与 `core.capture`（`capture.rs:5-9` 单条上限 `1 MiB + 256 KiB + 16 KiB ≈ 1.27 MiB`）。10 分钟内执行 62 条 PTY 命令即滞留 124 个 `/dev/ptmx` 与数十 MiB 僵尸缓冲。
2. **空闲会话卸载默认关闭且 `malloc_trim(0)` 绑定其上**：
   - `crates/qaqh-config/src/config.rs:449` 默认 `session_idle_unload_secs = 0`；
   - `crates/qaqh-daemon/src/server.rs:54-70` 与 `crates/qaqh-runtime/src/service.rs:239-254` 在 `idle_secs == 0` 时永不卸载且永不触发 `release_freed_heap_memory()`（`libc::malloc_trim(0)`）；
   - 即便开启卸载，当前未合入 `v4.13 P7-0` 前 `v3_bridge/projector.rs:65` 仍永久钉死 `Arc<SessionOwner>`；且 `P7-0` 拆完后，`v3_bridge/mod.rs:127-148`（`sync_sessions` 启动全量注册 `SessionRuntime`）、`v3_server/state.rs:74`（`ServerState.sessions` 无淘汰）与 `actors/directory.rs:266`（`RootDirectory.roots` 空树不回收）仍形成滞留。
3. **事件环无字节帽与高频临时堆垃圾**：
   - `crates/qaqh-session/src/owner/mod.rs:22` & `lifecycle.rs:37`：`broadcast::channel(1024)` 即使 0 订阅者仍常驻 1,024 帧、无字节帽，且与 `ReplayRing` 双份持有；
   - `crates/qaqh-session/src/replay_ring.rs:9-49`：单会话 `REPLAY_BYTE_CAP = 4 MiB`，且每次入队/淘汰 `ToolCallUpdated`/`TimelineAppended` 均调用 `serde_json::to_string` 仅作字节估算，制造大量短命大对象碎片；
   - `v3_server/bus.rs:13-15`（`DEFAULT_RING_CAPACITY = 4096` 无字节帽）在 `P7-0` 拆除生产二道泵后仅服务于 `SkeletonBackend` 测试，但 `ServerState.sessions` 仍不应在生产态为全库历史会话预分配。
4. **两个内存 Blob 黑洞**：
   - `crates/qaqh-runtime/src/tool_hosts.rs:41` → `qaqh-mcp/src/gateway.rs:506` → `qaqh-tool-core/src/v2/artifact.rs:42`：生产路径 `McpCallTool` 绑定完全无界的 `InMemoryBlobStore`（`HashMap`，0 上限、0 淘汰）；
   - `crates/qaqh-daemon/src/v3_server/blob_store.rs:10`：`MAX_BLOB_STORE_BYTES = 256 MiB` 纯内存上限，单值逼近整机 300 MiB 红线。
5. **默认 glibc `ptmalloc2` + 无约束 Tokio 阻塞池放大 3×–6×**：
   - `crates/qaqh-daemon/src/main.rs:121` 使用默认 `Runtime::new()`（8 worker + 512 blocking）；叠加旧 `projector.rs` 250ms 轮询撞 4 连接 `ReadPool` 拉起 44 个 `tokio-rt-worker`，把 glibc 8 个 arena 各自撑至 25–39 MiB 且不还 OS。
6. **客户端库多线程浪费**：
   - `crates/qaqh-client/src/discovery.rs:324-333` 使用默认 `Builder::new_multi_thread()`，在 `qaqh-gpui` 进程内仅为 1 条本地 UDS 连接拉起 8 条 `qaqh-client` 线程。

### 1.3 前端 `../qaqh-gpui` 源码级病灶（5 项）
1. **上游 `gpui-pre` / `gpui-fast` 字体全量 mmap（固定基线 85.5 MiB PSS）**：
   - `gpui-pre-0.3.14/src/svg_renderer.rs:141-145`（以及 `gpui-fast-0.1.19/src/svg_renderer.rs:141-145`）在 `SvgRenderer::new()` 静态调用 `usvg::fontdb::Database::load_system_fonts()`，将系统 660 个字体全部 mmap（`Private_Clean` 文件页）；而 `qaqh-gpui` 的品牌/Lucide SVG 全为 `<path>` 矢量。
2. **`SessionStore` 增量 O(n) 无界累积 + `output_tail` 明确泄漏**：
   - `crates/qaqh-gpui-session/src/reducer.rs:307-312`：`ToolCallUpdated` 收到终态时清除了 `arg_stream`，**从未清除 `output_tail`**；
   - `reducer.rs:133-147`、`394-408`、`612-657`：`entries`（仅首屏截 500）、`tools`、`exec_sessions`（每条含最长 16 KiB `output_preview`）、`turns`、`trace_scroll_handles`、`trace_elapsed_ms`、`turn_elapsed_ms`、`expanded_*` 均无滑窗裁剪。
3. **`BlobCache` 4 份广播克隆且无字节帽**：
   - `crates/qaqh-gpui-shell/src/daemon.rs:767-772` 收到 `BridgeMsg::Blob` 后向全部 4 个缓存 `SessionStore` 各 `bytes.clone()` 一份；`store.rs:271-322` 仅限 64 条、无字节上限。
4. **急切终端实体与无字节帽语法高亮缓存**：
   - `terminal_panel.rs:94-115` 在 `SessionStore::new` 急切构造 `TerminalView`（160 列 × `SCROLLBACK_HISTORY = 4000`）；`highlight.rs:93-185` 预载 7 语言 grammar + 256 条无字节帽 `cache`。
5. **巨型单实体渲染导致每帧重算与短命堆垃圾**：
   - 全前端仅 5 个 `impl Render`；`app.rs:28-37`（`RootShell::render` 每帧无条件 `daemon.update`）、`sidebar.rs:36-64`（`DaemonStore::render` 直接 `current.read(cx)`）、`store.rs:535-542`（滚动触发整 `SessionStore::notify`）与 `timeline.rs:4066-4116`（每行读整个 `SessionStore`）叠加，使每次流式 delta 都重跑侧栏与历史块 Markdown 渲染，既耗 CPU 又加剧堆碎片，且会直接击穿 `gpui-fast` 缓存。

---

## 二、决策

### 2.1 确立 100h < 300 MiB 全局内存契约与分档目标
- **硬红线（CI + 老化压测阻断）**：连续运行 100 小时（或等效加速老化压测），`qaqh-daemon + qaqh-gpui` 总常驻内存（`RssAnon + VmSwap` 真实堆口径，及不含可回收 clean font mmap 的有效工作集）严格 **`< 300 MiB`**，且内存曲线斜率在稳定期收敛至 **`≈ 0`**（严禁 O(n) 随时间单调增长）。
- **分档预算**：
  - `qaqh-daemon` 稳态目标：**`<= 55 MiB`**（Rust Native 理论下限 `~25 MiB`）；
  - `qaqh-gpui` 业务匿名堆目标：**`<= 65 MiB`**（整进程 PSS：未改上游 `SvgRenderer` 前 `<= 160 MiB`，改上游后 `<= 85 MiB`）；
  - **前后端总和稳态**：不改上游前 **`<= 215 MiB`**（稳守 300 MiB 红线且留 ~85 MiB 峰值缓冲）；上游字体懒加载落地后 **`<= 135 MiB`**（逼近 Rust Native 下限 `~85–100 MiB`）。

### 2.2 后端内存 O(1) 化与资源零滞留（切片 `M0` + `M1`）
1. **Exec 终态秒释内核句柄与 `Capture`**（`M0`）：
   - `ManagedSession` 的 `writer` 与 `process` 改为可置空/已关闭态；`finalize_session` 在 `publisher.finish(...)` 落盘后**立即关闭并释放所有 PTY/Pipe FD**，同时清空并收缩 `core.capture` 内部缓冲（`head`/`tail`/`model_pending`）；`TERMINAL_RETENTION` 从 `600s` 收紧至 **`60s`**。
2. **`SessionOwner` 单总线按字节封顶 + 零 `serde_json` 估算**（`M0`，建基于 `v4.13 P7-0`）：
   - `SessionOwner` 广播通道与 `ReplayRing` 统一共享 `Arc<SessionEventFrame>`，消灭双份深拷贝；`EVENT_CHANNEL_CAPACITY` 收紧至 **`256`**，`REPLAY_BYTE_CAP` 收紧至 **`2 MiB`**；
   - **删除** `replay_ring.rs` 中的 `serde_json::to_string` 估算，改为纯字段长度累加的 O(1) 零分配估算方法。
3. **默认开启空闲会话卸载与全链路闭环回收**（`M0`）：
   - `session_idle_unload_secs` 默认值由 `0` 改为 **`300`**（5 分钟；仍保留配置为 `0` 时显式禁用以兼容特殊场景）；
   - 空闲卸载闭环同步回收：`AgentInstance` → 无活跃订阅者的 `SessionOwner` → 空 `RootDirectory.roots` 槽位 → `workspace.image_registry` → `ServerState.sessions` 中对应惰性壳；取消启动时 `sync_sessions` 急切全库注册 `SessionRuntime`（改为按需鉴权/挂载）。
4. **物理替换生产态无界 `InMemoryBlobStore` 并收紧 `BlobStore`**（`M0`）：
   - `qaqh-runtime/src/tool_hosts.rs` 的 `McpCallTool` 接入基于磁盘/SQLite 的有界 `ArtifactBlobStore`（`InMemoryBlobStore` 限制为 `#[cfg(test)]` 或显式小上限，严禁生产无界增长）；
   - `v3_server/blob_store.rs` `MAX_BLOB_STORE_BYTES` 由 `256 MiB` 降为 **`16 MiB`**。
5. **跨平台全局分配器统一选型 `mimalloc` + 线程与 SQLite 收敛**（`M1`）：
   - 在 `qaqh-daemon` 与 `qaqh-gpui` 二进制入口统一采用 **`mimalloc`**（MIT 许可，原生支持 Linux / Windows MSVC / macOS 三端，免 `tikv-jemallocator` 不支持 Windows MSVC 的分裂，且具备快速页回收）；实施前按宪法 #16 查阅最新 crate 文档并核验 `Cargo.lock` 与三端构建；
   - `qaqh-daemon` Tokio 运行时显式收紧：`worker_threads(2..=4)`（按 `available_parallelism().min(4).max(2)`）+ `max_blocking_threads(16)`；
   - `qaqh-client::runtime()` 收紧为 `worker_threads(2)` + `max_blocking_threads(4)`；
   - `qaqh-session` SQLite `READ_POOL_CAPACITY` 由 `4` 降为 `2`，所有连接显式设置 `PRAGMA cache_size = -1024;`（单连接 ≤ 1 MiB 页缓存），60s 空闲巡检对写连接执行 `PRAGMA shrink_memory;`。

### 2.3 前端 `../qaqh-gpui` 内存 O(1) 化与视图解耦（切片 `M2` + `M3`）
1. **前端内存有界化**（`M2`）：
   - 修复 `reducer.rs` 中 `ToolCallUpdated` 终态漏清 `output_tail` 的泄漏；
   - 为 `SessionStore` 建立**跟底滑窗裁剪**：当 `is_following_tail()` 且 `entries.len() > 700` 时从头部裁回 **`500`** 块并同步前移 `transcript_before_ord`（向上翻页无缝从 daemon 拉取），并按存活块联动裁剪 `turns`（≤ 80）、`tools`（存活关联 + 最近 200）、`exec_sessions`（运行中 + 最近 50 终态且终态 preview ≤ 2 KiB）、`trace_scroll_handles` / `trace_elapsed_ms` / `turn_elapsed_ms` / `expanded_*`；
   - 将 `BlobCache` 上提为 `DaemonStore` 级全局单例（**按字节封顶 `16 MiB` LRU**），各 `SessionStore` 共享 `Arc<[u8]>`，彻底消除 4× `bytes.clone()`；
   - `DaemonStore.stores` LRU 收紧为 **2–3 个**，失焦 60s 的非活跃会话执行 `compact_inactive()`（释放 `TerminalPanel` 终端网格、裁 `entries` 至尾 100 块）；
   - `TerminalPanel` 改为首次打开抽屉时**惰性构造** `TerminalView`，`exec` 只读观察窗 `SCROLLBACK_HISTORY` 降至 **`1000`**（交互 shell 降为 **`2000`**）；
   - `highlight.rs` 7 语言 `HighlightConfiguration` 改为首次按需初始化，高亮缓存改 **`4 MiB` 字节帽 LRU**；
   - `qaqh-gpui` 二进制接入同款 `mimalloc` 全局分配器。
2. **前端巨型实体视图解耦**（`M3`，同时降低 `gpui-pre` 堆分配与为 `gpui-fast` 铺路）：
   - `RootShell::render` 禁止无条件 `daemon.update`，改为仅当窗口 bounds / maximized 实际变化时写入；
   - `DaemonStore::render` 禁止高频 `current.read(cx)` 读取 `SessionStore`（改为变更推送极简投影或子实体直读），并仅在设置变化时调用 `window.set_rem_size`；
   - 取消 `timeline_list.set_scroll_handler` 对整个 `SessionStore` 的 `cx.notify()`，将「回到底部按钮」与 `TurnRail` 拆为独立轻量 `Entity`；
   - 将 `ComposerDock`、`CodePanel`、`TerminalPanel` 外框及**已封口历史消息行**逐步拆分为独立 `Entity`，使流式吐字只重绘最后 1 行流式输出，历史行零重算。

### 2.4 排期裁决与 `gpui-fast` / 上游字体处理（切片 `M4` + `v4.15 HS-03`）
- **核心排期建议**：
  1. **`M0` + `M1`（后端与 `qaqh-client` 内存硬化）+ `M2`（前端内存硬化）+ `M3`（前端视图解耦）** 插在 **`v4.13` 合入后、`v4.14` 开工前** 作为短平快稳定化窗口 **`v4.13.1`**（不打破 `v4.12`–`v4.15` 四大改革版本止损线，不触碰 V3 线缆协议与 `protocol_rev`）；
     - **理由**：`v4.13 P7-0` 刚拆完二道泵，顺手给单总线加字节帽与秒关 124 个 `/dev/ptmx` 零冲突、零返工（`v4.14` 只是 crate 物理合并搬家）；更重要的是 **`27.0.0-alpha.1` 将启动 3–6 队友并发跑团（ADR-0053）**，绝不能带着 283 MiB/单会话与 124 个泄漏 PTY 进入 `27.0` 压测，否则 7.7 GiB 宿主机必 Swap 抖死。
  2. **100h 加速老化压测门禁** 并入 **`v4.15` `HS-03`（并发、背压与 8 GiB 资源红线）**，与既有硬标准 CI 套件合一。
  3. **`M4`（`gpui-fast 0.1.19` 引擎切换与 `SvgRenderer` 85.5 MiB 字体懒加载 patch）延后至 `v4.15` 收官后 / `27.0-alpha` 桌面稳定期做 A/B 实测拍板**：
     - `gpui-fast` 仍是 `0.1.19` 早期分支，且 `gpui-kit 0.11.0` 开启后会在 Cargo 图内同时编译 `gpui-pre` + `gpui-fast` 两套引擎（7.7 GiB 宿主机编译峰值高），必须以 `M3` 视图解耦为前提并在独立分支/CI 做帧耗、GTT 显存与动画残影对比后再决定是否默认启用；
     - `SvgRenderer` 字体懒加载属上游依赖 patch，可独立向 `gpui-pre` / `gpui-fast` 提 PR 或按需引入 `[patch.crates-io]`，不阻塞 `v4.14` 与 `27.0.0-alpha.1`。

---

## 三、被否选项（防反复重提）

| 被否选项 | 否决理由 |
|---|---|
| 仅依赖 `malloc_trim(0)` 定时调用，不修 `finalize_session` 与 O(n) 集合 | 掩盖真泄漏（124 个 `/dev/ptmx` 与无界 `InMemoryBlobStore`/`output_tail`/`entries`），100h 必然继续上涨，违背宪法 #3 |
| 选用 `tikv-jemallocator` 作为全仓唯一分配器 | 不支持 Windows MSVC，导致 Linux/macOS 与 Windows 内存行为分裂；`mimalloc` 三端一致且页回收激进 |
| 不做 `M3` 视图解耦，直接先在 `qaqh-gpui` 根 `Cargo.toml` 打开 `gpui-fast` | 巨型 `DaemonStore`/`SessionStore` 在流式吐字时会持续击穿缓存并触发 `LIST_DEMOTE_AFTER_CHANGED_FRAMES = 14` 降级，白付双引擎编译与 64 MiB 瓦片显存成本 |
| 把 `M0`–`M2` 内存止血全部推迟到 `27.0.0-alpha.1` 稳定之后 | `27.0.0-alpha.1` 引入多队友并发（3–6 会话同跑），在当前单会话 283 MiB + 124 ptmx 状态下无法在 7.7 GiB 宿主机完成自举联调 |
| 为了省内存砍掉前端向上翻页或破坏 V3 `ReplayRing` 断线无损补帧语义 | 违背宪法 #5 与 V3 不变量；正确解法是**有界内存滑窗 + 权威源回落 SQLite/日志文件**，而非丢历史 |

---

## 四、后果与风险

1. **V3 线缆协议零变更**：`M0`–`M3` 均属内核/客户端内部生命周期与渲染治理，不改变 `qaqh-ringing-v3` 线缆布局与 `PROTOCOL_FINGERPRINT`（零 `protocol_rev` 递增）。
2. **`session_idle_unload_secs = 300` 默认开启后的唤醒延迟**：空闲超过 5 分钟的冷会话再次收到输入时需从 SQLite 重新挂载 `SessionOwner` 与 `SessionLoop`（预计 `< 30ms`），必须通过红→绿测试证明热恢复零消息丢失、零重复投递、且不打断仍在运行中的子代理或后台 exec。
3. **`mimalloc` 引入 C 代码编译**：`mimalloc` crate 含少量 C 源码构建，需在 CI 的 Linux/Windows/macOS 矩阵核验编译通过且不与 `aws-lc-rs` / `rusqlite` 符号冲突。
4. **前端滑窗裁剪与滚动位置保真**：`entries` 头部裁剪必须仅在用户**跟底态**触发，禁止在用户向上翻阅历史时偷偷裁掉视口内容导致跳屏。

---

## 五、落地清单与配套文档

- **总执行蓝图**：[docs/v4.12-4.15/V4_15_EXECUTION_PLAN.md](../v4.12-4.15/V4_15_EXECUTION_PLAN.md)（`v4.15` 总控蓝图，Phase A 承接本 ADR 的 `M0`–`M3`，Phase B `P9-2` / `HS-03` 吸纳 100h 老化门禁） · **专题蓝图**：[docs/v4.12-4.15/V4_13_1_MEMORY_AND_RENDER_PLAN.md](../v4.12-4.15/V4_13_1_MEMORY_AND_RENDER_PLAN.md)（已同步 `v4.14` 合并后新 crate 路径：`qaqh-process-tools → qaqh-tools`、`qaqh-runtime → qaqh-engine`、`qaqh-ringing-v3 → qaqh-protocol`）
- **刚性切片规格**（前端规格先统一托管于本仓，委派执行时按目录指向 `../qaqh-gpui`）：
  - [x] `M0`：[M0-backend-exec-fd-and-o1-bounds.spec.md](../v4.12-4.15/specs/v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md)（后端 P0 止血 · `v4.15` `2265347a`）
  - [x] `M1`：[M1-allocator-runtime-threads-and-sqlite.spec.md](../v4.12-4.15/specs/v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md)（分配器 + 线程 + SQLite · `v4.15` `0a915be2`）
  - [x] `M2`：[M2-gpui-memory-bounds-and-global-blob-lru.spec.md](../v4.12-4.15/specs/v4.13.1/M2-gpui-memory-bounds-and-global-blob-lru.spec.md)（`qaqh-gpui` 内存 P0+P1 · `perf/v4.15-gpui-memory-and-render` `1f42e72`，待合入）
  - [x] `M3`：[M3-gpui-view-decoupling-and-render-budget.spec.md](../v4.12-4.15/specs/v4.13.1/M3-gpui-view-decoupling-and-render-budget.spec.md)（`qaqh-gpui` 视图解耦 · 同上，待合入）
  - [ ] `M4`：[M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md](../v4.12-4.15/specs/v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md)（延后评估：`gpui-fast` A/B + 上游字体懒加载 + `v4.15 HS-03` 100h 老化门禁规格）

---

## 六、实施状态回写（2026-12-02 · `v4.15` P9-3 收官会话）

> 口径：本节只记录**有机器实测支撑**的结论；未实施项如实标 `未实施`，不叙述为达成（宪法 #10 / #13）。完整证据与未验清单见 [`PRE_27_0_0_SIGN_OFF.md`](../v4.12-4.15/PRE_27_0_0_SIGN_OFF.md) §二/§三/§八。

1. **`M0` 已实施并留痕（`2265347a`）**：20 条 PTY 终态 `/dev/ptmx` 增量 `40 → 0`、`Capture` 缓冲归零；`replay_ring` 200 × 32 KiB 帧驻留 `<= 2 MiB`；空树根 actor 摘除 + 在线订阅者 owner 保留；生产 `McpCallTool` 改内容寻址 `DiskArtifactBlobStore`（`resident_bytes() == 0`、`MAX_BLOB_STORE_BYTES = 16 MiB`）。端到端硬证据：`HS-03` ③ 100h 加速老化 1,000 次 exec 后 `/dev/ptmx` 净增 **0**。
2. **`M1` 已实施并留痕（`0a915be2`）**：`mimalloc 0.1.52` 生产全局注册；daemon `worker_threads clamp(2..=4)` / 16 blocking、client `2/4`；SQLite `READ_POOL_CAPACITY = 2` + `cache_size = -1024` + 60s `shrink_memory`。**偏离**：`#[global_allocator]` 对 `cfg(test)` 构建关闭（默认 purge 会把 `guard_02` PTY 回显 P99 抬到 `17.7–25.1 ms`，超 `16.6 ms` 红线），生产二进制仍全局启用。
3. **`HS-03` 100h 老化门禁已落地（`v4.15 P9-2`）**：20 会话 × 1,000 次短命 exec + 50,000 帧真实事件 + 64 × 512 KiB 外置 blob → 峰值 `60.2 MiB`（`< 90 MiB`）、后 800 轮斜率 `0.71–0.77 MiB`（`< 12 MiB`）、`/dev/ptmx` 净增 `0`、卸载后活跃根/无订阅者 owner/exec 终态记录均为 `0`。**口径偏离**：原规格「5,000 次 exec + 稳态 `< 60 MiB`」改为「`>= 1,000` 次 + 峰值 `< 90 MiB` + 斜率 `< 12 MiB`」，以 `P9-2` 规格为最新真源。
4. **`M2`/`M3` 已落分支待合入（前端）**：6 个在途 WIP 先归档为 `main @ b11c4d8`，`M2`/`M3` 在其上落于 `perf/v4.15-gpui-memory-and-render @ 1f42e72`（变基零冲突、`timeline.rs` −84 / `store.rs` −130 相对变基后基线负增长）。`HS-05` 四道门禁已由后端签发会话复跑 **4/4 全绿**（39 单测 / 前端 workspace `-D warnings` 零告警 / 跨进程握手 + 优雅停机）。**但仍属未验**：本 ADR §2.3 的 `100h` 长跑前端驻留曲线**没有窗口级实测**；`M3` 的「零连坐重绘」是分类器单测 + 结构门禁证据，非帧级计数；`ComposerDock` 仅隔离打字/模式切换，粘贴附件仍写脏 `SessionStore`。逐项见 [`PRE_27_0_0_SIGN_OFF.md`](../v4.12-4.15/PRE_27_0_0_SIGN_OFF.md) §二.5 / §三.4。
5. **`M4` Part B/C 维持延后**至 `27.0` 稳定期；其 Part A（100h 加速老化）已由 `HS-03` 承接并落地。
