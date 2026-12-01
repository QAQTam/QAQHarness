# SPEC: M4 — 延后评估项（`gpui-fast` A/B 实测 + 上游 `SvgRenderer` 85.5 MiB 字体懒加载）与 `v4.15 HS-03` 100h 老化门禁规格

> **所属阶段**：
> - **Part A（100h 加速老化门禁）**：直接并入 **`v4.15` `P9-2` / `HS-03`（见 [P9-2-hs03-concurrency-aging-and-hs06-extensibility.spec.md](../v4.15/P9-2-hs03-concurrency-aging-and-hs06-extensibility.spec.md)）**，作为 `27.0.0` 准入硬闸门；
> - **Part B（`gpui-fast 0.1.19` A/B 实测）与 Part C（上游 `SvgRenderer` 85.5 MiB 字体懒加载）**：**延后至 `v4.15` 收官后 / `27.0` 稳定期**独立评估拍板，不阻塞 `v4.15` 与 `27.0.0-alpha.1`。
> **`v4.15` 总控蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **专题蓝图**：[V4_13_1_MEMORY_AND_RENDER_PLAN.md](../../V4_13_1_MEMORY_AND_RENDER_PLAN.md) · **架构 ADR**：[ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md) §2.4

---

## Part A：并入 `v4.15 HS-03` 的 100h 等效加速老化门禁（必做 · 排期 `v4.15 P9-2`）

### A.1 验收目标
将 `ADR-0057` 确立的 **100h 连续工作前后端总内存 `< 300 MiB` 且增长斜率 `≈ 0`** 固化进 `v4.15` 机器硬标准测试套件（`crates/qaqh-daemon/src/hard_standard/concurrency.rs`——因 `qaqh-daemon` 无 `lib.rs`，挂在 bin 的 `#[cfg(test)] mod hard_standard;` 下——及 `../qaqh-gpui` 对应 reducer 老化单测），防止 `27.0` 新特性引入隐蔽 O(n) 泄漏。

### A.2 后端加速老化测试规格（`hs03_100h_aging_memory_and_fd_plateau`）
在单次 ~10–20s 测试内模拟高强度 100h 工作负载：
1. 轮转 20 个会话（按 4 组并发模拟多队友工作态），累计执行：
   - 1,000 次短命 PTY/Pipe `exec` 命令（覆盖终态正常退出、超时、取消）；
   - 50,000 帧流式事件（含 `AnswerDelta`、`ToolCallUpdated`、`TimelineAppended`、`ExecSessionUpdated`）；
   - 64 次 512 KiB MCP 大载荷外置。
2. **硬断言（全部 Fail-Closed）**：
   - **FD 零泄漏**：全部 exec 终态完成后，进程 `/proc/self/fd` 中 `/dev/ptmx` 增量 **`== 0`**（Linux）；
   - **空闲卸载零残留**：将 20 个会话置空闲并触发 `unload_idle_sessions(1)` 后，活跃 `RootDirectory` 根数 **`== 0`**、无订阅者 `SessionOwner` 数 **`== 0`**、`ExecSessionManager` 终态 `Capture` 残余字节 **`== 0`**；
   - **稳态平台斜率**：分别在第 200 轮与第 1,000 轮采样 `VmRSS + VmSwap`（Linux `/proc/self/status`），断言：
     - 峰值总匿名内存（`RssAnon + VmSwap`）**`< 90 MiB`**；
     - 后 800 轮净增量 **`< 12 MiB`**（证明为水平平台而非 O(n) 线性爬升）。

---

## Part B：`gpui-fast 0.1.19` A/B 实测拍板规格（延后 · 前提是 `M3` 已落地）

### B.1 为什么延后而非立即硬切
1. `gpui-kit 0.11.0/Cargo.toml:275-290` 中 `gpui = { package = "gpui-pre" }` 非 optional，开启 `features = ["gpui-fast"]` 会在 Cargo 构建图中**同时编译两套 GPUI 引擎**，7.7 GiB 宿主机首次编译极易卡死/OOM（必须 **`-j1`** 或交 CI）；
2. `gpui-fast` 当前为 `0.1.19` 早期分支，引入 `TILE_BUDGET_BYTES = 64 MiB` 滚动瓦片层与 `LIST_ROW_NODE_LINGER_MAX = 8192` Taffy 保留节点（均为 O(1) 有界，无 100h 泄漏，但在 AMD 统一内存/GTT 核显上会增加滚动期整机显存占用）；
3. Retained Subtree + 瓦片合成在弹簧动画（`motion.rs`）、悬浮层（`HoverCard`/`Tooltip`/`AskDock`）与跨段选区存在潜在 UI 残影风险，必须先做完 `M3` 视图解耦再做严格 A/B 实测。

### B.2 实测对比矩阵（独立 worktree `../qaqh-gpui-wt-fast-ab`）
仅改一行 `../qaqh-gpui/Cargo.toml`：
```toml
gpui-kit = { version = "=0.11.0", features = ["gpui-fast"] }
```
使用 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target cargo build --release -j1`（或 CI 产物）对比 3 组基线：
- **基线 1**：`gpui-pre`（`M3` 解耦后）
- **基线 2**：`gpui-fast` 默认全开（`GPUI_SCROLL_LAYERS=1`）
- **基线 3**：`gpui-fast` 关瓦片层（`GPUI_SCROLL_LAYERS=0`，仅留子树保留 + Taffy 保留 + 文本整形复用）

| 验收指标 | 放行 `GO` 门禁 | 否决 `NO-GO` 条件 |
|---|---|---|
| 流式吐字期 CPU% / 帧耗 P95 | 相比基线 1 有可观测下降（`>= 15%`） | 收益 `< 10%` 或无体感差异 |
| 600 块长对话高速滚轮帧耗 P99 | 稳定 `< 8.3ms`（120Hz）或 `< 16.6ms`（60Hz） | 出现明显掉帧或频繁 demote 抖动 |
| 进程 `RssAnon + Swap` + 核显 GTT 增量 | 100h 等效压测总内存仍稳守 `< 220 MiB` | 开启瓦片层导致 7.7 GiB 宿主机 Swap 激增（此时可评估仅启用基线 3 或退回 `gpui-pre`） |
| 交互与渲染零回归 | 飞箱动画 / 侧栏与右侧抽屉弹簧 / `HoverCard` / `AskDock` / 跨段 Markdown 拖选 / 窗口缩放均无残影、无命中偏移 | 出现任意 1 项可视化残影或交互错位且上游无修复 |

---

## Part C：突破 Rust Native 极限下限 —— 上游 `SvgRenderer` 85.5 MiB 字体 mmap 治理（独立可选）

### C.1 根因锚点
- `gpui-pre-0.3.14/src/svg_renderer.rs:141-145` 与 `gpui-fast-0.1.19/src/svg_renderer.rs:141-145` 均在 `SvgRenderer::new()` 定义：
  ```rust
  static SYSTEM_FONT_DB: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
      let mut db = usvg::fontdb::Database::new();
      db.load_system_fonts();
      Arc::new(db)
  });
  ```
- 实测在安装 `noto-fonts-cjk` 的 Linux 桌面上直接映射 **660 个字体文件 = 85.5 MiB PSS / 96.3 MiB RSS**，而 `qaqh-gpui` 的全部品牌与 Lucide 图标均为纯 `<path>` SVG，零 `<text>` 节点。

### C.2 治本方案（推荐上游 PR；次选 workspace `[patch.crates-io]`）
1. 仅在 `usvg::Options.font_resolver` 真正被 `<text>` 节点调用时才懒初始化 `SYSTEM_FONT_DB`（或提供 `SvgRenderer` 构建选项允许跳过系统字体扫描、仅载入应用内嵌字体）；
2. 同步优化 `qaqh-gpui-kit/src/fonts.rs:60`（避免启动全量扫描 `all_font_names()`，改为按候选 CJK 名称定向探测）；
3. **预期收益**：`qaqh-gpui` 冷启动及稳态 PSS/RSS 立降 **~80 MiB**，前后端 100h 总内存从 `~180–215 MiB` 直接压进 **`~85–110 MiB`**，逼近 Rust Native 理论下限。
