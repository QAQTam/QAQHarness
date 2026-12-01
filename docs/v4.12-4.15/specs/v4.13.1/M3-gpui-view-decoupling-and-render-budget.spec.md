# SPEC: M3 — 前端 `qaqh-gpui` 巨型实体视图解耦与渲染预算收敛（`gpui-pre` 立即减负 + 为 `gpui-fast` 铺路）

> **所属阶段**：原 `v4.13.1` 第 4 棒，**经所有者于 2026-12-01 拍板并入 `v4.15` Phase A 前端线第 2 棒（前端仓 `../qaqh-gpui`，本规格统一托管于 `qaqh-backend`）** · **目标仓库与工作树**：延续 `../qaqh-gpui-wt-v4.15`（分支 `perf/v4.15-gpui-memory-and-render`） · **前置要求**：[M2](M2-gpui-memory-bounds-and-global-blob-lru.spec.md) 已通过并提交 · **下游交付**：与 `v4.15` [P9-3 / HS-05](../v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) 联动验收并合入 `qaqh-gpui` `main`；为 [M4](M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md)（`gpui-fast` A/B 评估）提供必要结构前提
> **`v4.15` 总控蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **专题蓝图**：[V4_13_1_MEMORY_AND_RENDER_PLAN.md](../../V4_13_1_MEMORY_AND_RENDER_PLAN.md) · **架构 ADR**：[ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md) §2.3

---

## 1. 勘察基线（`../qaqh-gpui` 巨型单实体瓶颈）

全前端当前仅 5 个 `impl Render`（`RootShell`、`DaemonStore`、`SessionStore`、`TerminalView`、`WrappingTooltip`），存在三条级联全树失效链：
1. **`RootShell::render` 无条件写脏 `DaemonStore`**（`crates/qaqh-gpui/src/app.rs:28-37`）：每次重绘都调用 `self.daemon.update(cx, ...)` 写 `workbench.window` 与 `maximized`。
2. **`DaemonStore::render` 直接高频读取 `SessionStore`**（`crates/qaqh-gpui-shell/src/sidebar.rs:36-64, 648-660`）：每帧 `current.read(cx)` 读取当前会话状态（`session_id`、`last_turn_tone()`、`terminal_panel.is_expanded()`）并无条件调用 `window.set_rem_size(...)`。结果每次流式吐字通知 `SessionStore`，都会连带让整个侧栏、标题栏和主壳层全树重跑 `render`。
3. **`SessionStore::render` 与 `timeline_list` 高度耦合**：
   - `crates/qaqh-gpui-session/src/store.rs:535-542`：`timeline_list.set_scroll_handler` 每次滚动都 `cx.defer` 通知整个 `SessionStore`；
   - `crates/qaqh-gpui-session/src/timeline.rs:4066-4116`：`timeline_list` 每一行回调都 `entity.read(cx)` 读取整个 `SessionStore`，且历史已封口 Markdown 块反复执行 `split_markdown_tables(source)` + `TextView::markdown`；
   - `crates/qaqh-gpui-session/src/timeline.rs:4339-4361`：鼠标靠近左侧触发 `turn_rail_near_left` 改变并 `cx.notify()` 整个 `SessionStore`。

---

## 2. 冻结目标架构（按收益从高到低拆解，零引入 `gpui-fast` 依赖）

### 2.1 斩断 `RootShell → DaemonStore` 无条件更新
- 在 `crates/qaqh-gpui/src/app.rs` 中：
  - `RootShell` 缓存上一次记录的 `(Bounds, bool /* maximized */)`；仅当实际发生变化时才调用 `self.daemon.update(cx, ...)`（或改为 `window.observe_window_bounds`），消除每帧无意义写脏。
- 在 `crates/qaqh-gpui-shell/src/sidebar.rs` 中：
  - `DaemonStore` 缓存上次应用的 `rem_size`，仅在字号设置变更时调用 `window.set_rem_size(...)`。

### 2.2 斩断 `DaemonStore::render` 对 `SessionStore` 的高频 `.read(cx)`
- 在 `DaemonStore` 新增极简投影字段（仅含 `active_session_id: Option<SessionId>`、`active_turn_tone: TurnTone`、`terminal_modal_expanded: bool` 等标量/枚举）；
- 仅在 `SessionStore` 的这些低频标量**真正发生状态跳变**时（如回合开始/终态、打开/关闭全屏终端弹窗、切换会话），通过现有 `EventEmitter<SessionNavEvent>` 通知 `DaemonStore` 更新投影并 `cx.notify()`；
- 由此，流式吐字（`AnswerDelta` / `ReasoningDelta` / `ToolOutputDelta` / `ExecOutputDelta`）期间 `DaemonStore` **0 次重绘**，侧栏和标题栏完全静止。

### 2.3 拆分 `SessionStore` 高频副组件与滚动覆盖层为独立 `Entity`
按宪法 #8，新建独立小文件（每个 `< 450` 行）承接子视图，`timeline.rs`（4,513 行）实现**大幅净减**：
1. **`TimelineOverlay`（回到底部浮标 + `TurnRail` 独立 `Entity`）**：
   - 将 `timeline_list.set_scroll_handler` 的通知目标从 `SessionStore` 改为轻量 `TimelineOverlay`（仅在「是否远离底部」布尔态或当前可见轮次索引真正改变时 `cx.notify()`）；
   - 将 `turn_rail_near_left` / `turn_rail_hovered` / `turn_rail_hovered_idx` 迁入 `TurnRail` 独立 `Entity`，鼠标靠近左缘不再触发 `SessionStore` 与整个时间线重绘。
2. **`ComposerDock` 独立 `Entity`**：
   - 将底部输入框外框、附件条、模式切换器与待发态抽离为独立子视图，打字输入与粘贴附件不再触发上方时间线重算。
3. **已封口历史消息块与活跃流式尾行分离**：
   - 为已封口的历史展示项（`User` / `Answer` / `Reasoning` / 已收口 `ToolBurst`）建立轻量只读行实体或按 `(block_id, content_hash, theme_epoch, width_bucket)` 缓存的已切分 Markdown 段（避免流式帧反复 `split_markdown_tables`），使流式输出时**仅尾行重渲染**；
   - 历史行渲染闭包尽量消费该行自有不可变快照（`Arc<SealedRowData>`），减少对 `SessionStore` 整实体的直接 `.read(cx)` 依赖（为 `M4` 激活 `gpui-fast` 的 `held_row_view` 与 `splice` 做好 100% 准备）。

### 2.4 侧栏列表按需优化（低风险可选）
- 若侧栏会话列表行数较多（`> 30`），可将展开后的平铺行模型切换为 `uniform_list`（对齐固定行高），否则保留现状避免过度设计。

---

## 3. 先立红灯反证测试 / 诊断计数（宪法 #12）

1. **流式期间零连坐重绘计数器验证**（单测或 `#[cfg(test)]` 计数探针）：
   - 构造 `DaemonStore` + 活跃 `SessionStore` 投影同步测试：向 `SessionStore` 连续喂入 500 帧 `AnswerDelta` 与 `ReasoningDelta`（回合态保持 `Running` 不变）；
   - 断言发往 `DaemonStore` 的 `SessionNavEvent` 变更通知次数 **`== 0`**（旧架构在 `DaemonStore::render` 里每帧 `current.read(cx)`，500 帧全连坐）。
2. **滚动处理器去抖与标量跳变验证**：
   - 连续触发 100 次滚动回调且均停留在底部区间，断言 `TimelineOverlay` 状态变更次数 **`== 0`**；
   - `SessionStore` 的 `scroll_handler` 中不再存在 `entity.update(cx, |_, cx| cx.notify())`。
3. **Markdown 段拆分缓存命中验证**（`qaqh-gpui-session` 单测）：
   - 对同一已封口长 Markdown 文档（含表格与代码块）连续渲染/查询 10 次，验证 `split_markdown_tables` 仅执行 **1 次**。

---

## 4. 允许修改白名单（位于 `../qaqh-gpui`）

- `crates/qaqh-gpui/src/app.rs`
- `crates/qaqh-gpui-shell/src/{daemon.rs, sidebar.rs}`
- `crates/qaqh-gpui-session/src/{lib.rs, store.rs, timeline.rs, markdown.rs, composer.rs, turn_rail.rs}` + 新增拆分子视图模块（如 `timeline_overlay.rs`、`composer_dock.rs`、`sealed_row.rs`，单文件 `< 450` 行）
- 后端仓 `docs/v4.12-4.15/V4_13_1_MEMORY_AND_RENDER_PLAN.md`（仅回填 §五 `M3` 台账行）

---

## 5. 越界停机条件

1. 本切片**禁止**在 `Cargo.toml` 开启 `gpui-fast`（留待 `M4` 独立 A/B 验证，避免把结构解耦与引擎替换混在一个 diff 里导致问题无法归因）。
2. 解耦后出现任何交互回归（跨区飞箱锚点错位、`AskDock` 键盘导航失效、展开/折叠思考链或工具卡不同步、顶部返回最新按钮失灵）→ **立即停机修复，不得放行**。
3. `timeline.rs` / `store.rs` / `sidebar.rs` 任一 `> 1,000` 行文件净行数必须**负增长**（拆出独立子模块）。

---

## 6. 机器验收脚本（在 `../qaqh-gpui-wt-mem` 中执行，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target

# 1. 确认未提前混入 gpui-fast
! rg -n 'features = \[.*"gpui-fast"' Cargo.toml

# 2. 确认 RootShell 不再无条件 update、timeline_list 滚动回调不再整 store notify
! rg -n 'set_scroll_handler[\s\S]{0,200}cx\.notify\(\)' crates/qaqh-gpui-session/src/store.rs

# 3. 编译与单测（受限内存 -j2）
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo test --locked -j2 -p qaqh-gpui-render -p qaqh-gpui-session -p qaqh-gpui-wire
python3 scripts/check-capabilities.py

# 4. 确认主仓工作树干净
test -z "$(git -C /home/qaqtam/项目/qaqh-gpui status --porcelain --untracked-files=no)"
```
