# SPEC: M2 — 前端 `qaqh-gpui` 内存 P0+P1：修 `output_tail` 泄漏、`SessionStore` 滑窗、全局 `16 MiB BlobCache`、惰性终端与 `mimalloc`

> **所属阶段**：原 `v4.13.1` 第 3 棒，**经所有者于 2026-12-01 拍板并入 `v4.15` Phase A 前端线第 1 棒（前端仓 `../qaqh-gpui`，本规格统一托管于 `qaqh-backend`）** · **目标仓库与工作树**：先由所有者妥善提交/归档 `../qaqh-gpui` `main`（`b63f6dc`）在途 WIP，再新建平级 worktree `../qaqh-gpui-wt-v4.15`（分支 `perf/v4.15-gpui-memory-and-render`） · **前置要求**：`v4.14` 双仓契约已同步（`b63f6dc`），并与 [M1](M1-allocator-runtime-threads-and-sqlite.spec.md) 同步 `qaqh-client` 2 线程收敛 · **下游交付**：[M3](M3-gpui-view-decoupling-and-render-budget.spec.md) → [P9-3 / HS-05](../v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md)
> **`v4.15` 总控蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **专题蓝图**：[V4_13_1_MEMORY_AND_RENDER_PLAN.md](../../V4_13_1_MEMORY_AND_RENDER_PLAN.md) · **架构 ADR**：[ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md) §2.3

---

## 1. 勘察基线（`../qaqh-gpui @ 5d6ffbc` 源码核验）

1. **`output_tail` 明确泄漏**：
   - `crates/qaqh-gpui-session/src/reducer.rs:307-322`：`ToolOutputDelta` 向 `store.output_tail` 追加文本，而 `ToolCallUpdated` 收到终态时仅清理了 `store.arg_stream`，**从未从 `store.output_tail` 移除已结束的工具**，直至 resync 才清空。
2. **`SessionStore` 增量 O(n) 无界累积**：
   - `crates/qaqh-gpui-session/src/reducer.rs:133-147`、`394-408`、`612-657`：首屏快照截尾 500 块，但后续每次 `TimelineAppended`、`LoadTranscript`、`ToolCallUpdated`、`ExecSessionUpdated`、`TurnStarted` 只增不剪：
     - `store.entries`（无上限）；
     - `store.tools`（无上限，每条含 `args`/`output`/`code_delta`）；
     - `store.exec_sessions`（无上限，每条含最长 16 KiB `output_preview`）；
     - `store.turns`、`store.trace_scroll_handles`、`store.trace_elapsed_ms`、`store.turn_elapsed_ms`、`store.expanded_tools`、`store.expanded_thinking`、`store.expanded_traces`、`store.collapsed_traces`、`store.handoff_ritual_done`（全无上限）。
3. **`BlobCache` 4 份广播克隆且无字节帽**：
   - `crates/qaqh-gpui-shell/src/daemon.rs:767-772`：收到 `BridgeMsg::Blob { hash, bytes }` 后遍历全部缓存 `self.stores`（最多 4 个）各 `bytes.clone()` 一份；
   - `crates/qaqh-gpui-session/src/store.rs:271-322`：`BlobCache` 只限 `BLOB_CACHE_LIMIT = 64` 条，**无字节数上限**（大图片/大输出可吃数十至上百 MiB）。
4. **急切终端网格 + 高 scrollback + 语法高亮缓存无字节帽**：
   - `crates/qaqh-gpui-session/src/terminal_panel.rs:94-115`：`SessionStore::new` 急切构造 `TerminalView`（160 列 × `SCROLLBACK_HISTORY = 4000`，见 `terminal.rs:29`），即使抽屉从未打开；
   - `crates/qaqh-gpui-render/src/highlight.rs:93-185`：启动即预加载 7 套 tree-sitter `HighlightConfiguration`，`cache` 仅限 256 条无字节帽且满时整表 `clear()`。
5. **默认 glibc `ptmalloc2` 碎片滞留**：运行仅 41 分钟匿名内存（`RssAnon + VmSwap`）已达 `62.4–68.3 MiB`。

---

## 2. 冻结目标架构

### 2.1 修复 `output_tail` 终态泄漏
- 在 `crates/qaqh-gpui-session/src/reducer.rs` 的 `SessionEvent::ToolCallUpdated { call, .. }` 分支中：
  - 当 `call.status` 为终态（`ToolCallStatus::Succeeded | ToolCallStatus::Failed | ToolCallStatus::Cancelled`）时，立即执行 `store.output_tail.retain(|slot| slot.0 != call.tool_call_id);`。

### 2.2 独立子模块实现 `SessionStore` 跟底滑窗与关联集合联动裁剪
- **上帝文件纪律**：`store.rs`（2,124 行）和 `reducer.rs`（870 行）不再堆砌大块裁剪逻辑；新建独立子模块 `crates/qaqh-gpui-session/src/window_budget.rs`（`< 350` 行）承接全部裁剪策略，在 `reducer.rs` / `store.rs` 中仅做 `<= 10` 行薄调用：
  - **常量冻结**：
    - `ENTRIES_HIGH_WATER: usize = 700;`、`ENTRIES_TARGET: usize = 500;`
    - `MAX_TURNS: usize = 80;`
    - `MAX_TOOLS_EXTRA: usize = 200;`
    - `MAX_FINISHED_EXEC_SESSIONS: usize = 50;`、`FINISHED_EXEC_PREVIEW_MAX_BYTES: usize = 2048;`
  - **跟底才裁头部（零跳屏不变量）**：
    - 仅当 `store.timeline_list.is_following_tail()`（或在无界面纯 reducer 测试中传 `allow_head_trim = true`）且 `store.entries.len() > ENTRIES_HIGH_WATER` 时，从头部 `drain(..excess)` 裁回 `ENTRIES_TARGET`（500）块，并更新 `store.transcript_before_ord = store.entries.first().map(|b| b.ord)`，同步 `store.timeline_list.reset(store.entries.len() + 1)`；
    - 用户向上翻阅历史时**绝不自动裁头部**，只在重新回底后自然回收到目标窗口。
  - **联动裁剪关联集合**：
    - 构造当前存活 `block_id` / `turn_id` / `tool_call_id` 集合，裁剪 `turns`、`tools`（保留所有被存活 `entries` 引用的工具 + 最近 `MAX_TOOLS_EXTRA` 条）、`expanded_tools`、`expanded_thinking`、`toggled_todo_cards`、`turn_started_at`、`turn_elapsed_ms`、`trace_scroll_handles`、`trace_started_at`、`trace_elapsed_ms`、`expanded_traces`、`collapsed_traces`；
    - `exec_sessions`：保留所有未结束的运行态 exec + 最近 `MAX_FINISHED_EXEC_SESSIONS`（50）条终态 exec；对终态条目若 `output_preview.len() > FINISHED_EXEC_PREVIEW_MAX_BYTES` 则原地截尾保留末尾 `2 KiB`（完整日志仍由后端 `exec_session.output` 区间读提供）。
  - **非活跃缓存会话压缩（`compact_inactive`）**：
    - `DaemonStore.stores` LRU 上限由 `4` 调整为 **`3`**（活跃 1 + 最近切换 2）；
    - 当会话离开前台超过 `60s`（复用 `app.rs` 现有 2s 周期循环记账，不新增定时器）时调用 `store.compact_inactive()`：释放 `terminal_panel` 懒终端实体、将 `entries` 裁回最近 100 块（更新 `transcript_before_ord`，切回时无缝按需补帧/翻页）。

### 2.3 全局单份 `16 MiB` 字节帽 `BlobCache`（消灭 4× `bytes.clone()`）
- 将 `BlobCache` 升级为按字节与条目双封顶的共享缓存（`Arc<Mutex<BlobCache>>` 或 GPUI Global `SharedBlobCache`）：
  - `MAX_BLOB_CACHE_BYTES: usize = 16 * 1024 * 1024;`（16 MiB）
  - `MAX_BLOB_CACHE_ENTRIES: usize = 128;`
  - 淘汰策略：LRU（命中时更新访问序，超字节或超条数时逐出最旧项，保证任何单条超过 16 MiB 的大 Blob 不把缓存撑爆）。
- `DaemonStore` 仅持有一份全局 `SharedBlobCache`，所有 `SessionStore` 共享其句柄；`DaemonStore::handle(BridgeMsg::Blob { hash, bytes })` 仅写入一次（`Arc::from(bytes.into_boxed_slice())`），**彻底删除 `for store in &self.stores { ... bytes.clone() }` 的 4× 复制循环**，仅通知关注该 hash 的会话 `cx.notify()`。

### 2.4 惰性 `TerminalPanel`、合理 scrollback 与惰性字节帽语法高亮
- `crates/qaqh-gpui-session/src/terminal_panel.rs`：
  - 将 `TerminalPanel.view` 改为 **`Option<Entity<TerminalView>>`**，在 `TerminalPanel::new` 时为 `None`；仅在用户实际打开终端抽屉时惰性构造，并在关闭抽屉或 `compact_inactive()` 时置 `None` 释放 `alacritty_terminal::Term` 网格；
  - `crates/qaqh-gpui-session/src/terminal.rs`：区分只读 exec 观察窗 scrollback = **`1000`** 行与交互 shell scrollback = **`2000`** 行（原统一 `4000`）。
- `crates/qaqh-gpui-render/src/highlight.rs`：
  - 7 种语言的 `HighlightConfiguration` 改为首次命中对应语言时惰性初始化（未看过的语言零初始化内存）；
  - `cache` 改为按字节上限 **`4 * 1024 * 1024`（4 MiB）** 的简易 LRU，淘汰最旧条目而非满 256 条全清空。

### 2.5 前端 `qaqh-gpui` 接入 `mimalloc` 全局分配器
- 在 `../qaqh-gpui/Cargo.toml` 与 `crates/qaqh-gpui/Cargo.toml` 引入与后端一致的 `mimalloc`，仅在二进制入口 `crates/qaqh-gpui/src/main.rs` 注册 `#[global_allocator]`；同步更新 `../qaqh-gpui/Cargo.lock` 以拉入 `M1` 收紧后的 `qaqh-client`（2 线程）。

---

## 3. 先立红灯反证测试（宪法 #12）

在修改生产代码前，先在 `../qaqh-gpui` 编写以下 4 项红灯测试并观察失败：
1. **`tool_call_terminal_clears_output_tail`**（`qaqh-gpui-session` 单测）：
   - 对 100 个工具依次喂入 `ToolOutputDelta` + `ToolCallUpdated(Succeeded)`；
   - 断言 `store.output_tail.is_empty()`（旧实现残留 100 条，必红）。
2. **`long_running_session_enforces_o1_sliding_window`**（`qaqh-gpui-session` 单测）：
   - 模拟跟底态连续喂入 5,000 个 `TimelineAppended`、2,000 个 `ToolCallUpdated`、1,000 个 `ExecSessionUpdated(finished)`（每条 16 KiB preview）；
   - 断言：`entries.len() <= 700`、`exec_sessions.len() <= 50`、终态 `output_preview.len() <= 2048`、`turns.len() <= 80`、`transcript_before_ord == entries.first().map(|b| b.ord)`（旧实现全线性增长，必红）。
3. **`shared_blob_cache_enforces_16mib_byte_cap_without_cloning_per_store`**（`qaqh-gpui-session` 单测）：
   - 连续写入 20 个 2 MiB blob；断言总驻留字节 `<= 16 MiB` 且多次 `get` 返回同一 `Arc::ptr_eq`。
4. **`highlight_cache_caps_bytes_and_lazy_loads_grammars`**（`qaqh-gpui-render` 单测）：
   - 仅高亮 Rust 代码后断言其它 6 种语言配置尚未初始化；写入超过 4 MiB 高亮条目后断言总缓存字节 `<= 4 MiB`。

---

## 4. 允许修改白名单（位于 `../qaqh-gpui`）

- 根 `Cargo.toml`、`Cargo.lock`
- `crates/qaqh-gpui/{Cargo.toml, src/main.rs, src/app.rs}`
- `crates/qaqh-gpui-session/src/{lib.rs, store.rs, reducer.rs, window_budget.rs(新增), terminal.rs, terminal_panel.rs, terminal_view.rs}`
- `crates/qaqh-gpui-shell/src/daemon.rs`
- `crates/qaqh-gpui-render/src/highlight.rs`
- 后端仓 `docs/v4.12-4.15/V4_13_1_MEMORY_AND_RENDER_PLAN.md`（仅回填 §五 `M2` 台账行）

---

## 5. 越界停机条件

1. 滑窗裁剪破坏向上翻页（`LoadTranscript` 拉取 `before_ord` 出现缺块或乱序）→ **立即停机**并补齐翻页回归测试。
2. `mimalloc` 与 `gpui-pre` / `wgpu` / Vulkan 驱动在 Linux 上出现启动崩溃 → **立即停机汇报**（记录完整 backtrace，禁止静默绕过）。
3. `store.rs` / `daemon.rs` / `timeline.rs` 任一 `> 1,000` 行文件净行数暴涨 `> 20` 行 → 必须抽子模块消化。

---

## 6. 机器验收脚本（在 `../qaqh-gpui-wt-mem` 中执行，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target

# 1. 静态核验：全局分配器仅在 bin；不再按 store 循环 bytes.clone()
rg -n '#\[global_allocator\]' crates/qaqh-gpui/src/main.rs
! rg -n 'store\.blobs\.put\(hash, bytes\.clone\(\)\)' crates/qaqh-gpui-shell/src/daemon.rs

# 2. 编译与单测（受限内存 -j2）
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo test --locked -j2 -p qaqh-gpui-render -p qaqh-gpui-session -p qaqh-gpui-wire
python3 scripts/check-capabilities.py

# 3. 确认 qaqh-gpui 主仓工作树干净
test -z "$(git -C /home/qaqtam/项目/qaqh-gpui status --porcelain --untracked-files=no)"
```
