# ADR-0107: Composer 直接渲染 TextareaState 与自适应无障碍文本预算

- **状态**: `Accepted`（Composer 输入表面重构与自适应 a11y 预算已实现；check-desktop、test-desktop、能力闸与仓内红→绿均已通过；hs05 第 4 步因后端数据根目录策略与临时目录脚本冲突未通过；真机 GUI 微软拼音体感、真实读屏器目视未执行）
- **日期**: 2026-12-31
- **关联**: ADR-0042（RingingV3 前后端边界）、ADR-0096（桌面无头 UI 交互测试）；上游 `longbridge/gpui-kit` issue #4791 / PR #4793 / 未合并 PR #3636

## 背景
用户反馈在 `Composer`（草稿态 `startup_composer` 与会话态 `session_composer` 共用）中输入或粘贴超长多行文本（如 API 文档）后输入框卡顿，中文输入法打拼音时字母逐个冒出，而其它页面响应正常。

锁定依赖（`desktop/Cargo.lock`，且为 crates.io 当前最新）：`gpui-kit = 1.2.0`（默认 `gpui-pre` + `component`），`gpui-component = 1.2.0`，`gpui-base = 1.2.0`，官方 `gpui = 0.3.0`（非 `gpui-fast`）。

### 根因 1（决定性主因）：`gpui_component::Textarea` 包装层 + `auto_grow` + `soft_wrap` 每帧全量重排全文
- 原 `composer/view.rs` 使用 `Textarea::new(&composer.input).appearance(false).bordered(false)`，内部经 `into_input()` 转为 `gpui_component::input::Input` 包装层（`BaseInput` -> `v_flex` -> `flex_1().min_h_0()` -> state 根 `h_full`）。
- 在该包装结构与 `TextareaState` `auto_grow(1, 8)` 组合下，measure 与 prepaint 之间反复发生宽度测量变化：
  - `element.rs` `request_measured_layout`（L4476–4500，auto_grow 专属）与 `wrap_for_frame` auto_grow 分支（L339–353）不走普通模式的 deadline 分批预算 wrap（L358–420）。
  - 宽度变化触发 `TextWrapper::set_wrap_width`（`text_wrapper.rs` L978–984）执行 `wrap_stale_rows(0..self.lines_count(), None, cx)`，其中 `deadline: None` 表示无时间预算同步 wrap 全部行。
- 后果：**零编辑的纯重绘（如光标闪烁）也以 O(总行数) 成本每帧全量重排 5,000–10,000 行**。打字/IME preedit 时每次按键叠加 dirty draw、IME 候选框更新、光标坐标失效（`element.rs:5418`）多次重绘，单键总耗时达百毫秒级，输入法按键队列积压，表现为“拼音字母一个一个蹦”；其它页面不渲染该 `Textarea` 故不受影响。固定外层宽度或高度（如 `.w(px(600.))`）无法消除该全量 wrap。

### 根因 2（放大器）：`Input` 强制暴露全文 value 与逐行 AccessKit TextRun，叠加 UIA 同步建树/COM 事件
- `gpui_component::input::Input::render`（`input.rs` L898–906）每次渲染强制写入 `.with_value_exposed(exposes_accessibility_value(content_type))`（非 Password 一律 `true`），外部无法通过 `Textarea` 参数关闭。
- 当窗口 AccessKit 被激活（Windows 上收到 `WM_GETOBJECT`/`OBJID_CLIENT`；本机常驻微软拼音 `ChsIME`、`TextInputHost` 与 WebView2 进程，具备激活条件）且文本 < 1 MiB 时，`InputBaseState::render`（`state.rs` L6529–6540）每帧 `self.text.to_string()` 复制全文并构建 `A11yTextRuns`：**每个文本行创建一个 `accesskit::Role::TextRun` 子节点**（无 bounds/字符位置，位置查询线性扫 runs）。
- `gpui` 0.3.0 `window/a11y.rs` `finalize()` 每帧携带全窗口节点 `TreeUpdate`，`A11yDebug::capture` 每帧深拷贝整个 `TreeUpdate`；Windows 端 `gpui_platform_windows` `a11y_tree_update` 在 UI 线程同步执行 `accesskit_windows` consumer 全量 diff（持写锁）并同步 `events.raise()` 触发跨进程 UIA COM 事件（可能重入 `WM_GETOBJECT`）。
- 上游官方证据：issue **#4791**（辅助功能客户端激活时编辑器打字随文档大小变慢）及已合并 PR **#4793**（已含于 1.2.0，行级 run 缓存）。维护者 huacnlee 明确确认剩余开销未解决：“The remaining growth is the per-frame copy/compare of the text and pushing one AccessKit node per line into the tree; that would need visible-range runs or tree-level diffing and is out of scope here.”

## 决定
1. **不换组件库，绕过 `Textarea`/`Input` 包装层直接渲染 `Entity<TextareaState>`**：新增 `composer/input_surface.rs`，由 `view.rs` 外层卡片（边框/圆角/阴影/背景本来即由 Composer 自绘，`appearance(false).bordered(false)`）内的普通 `div` 承载。
   - 保留 `TextareaState` 原生全部能力：`auto_grow(1, 8)`、`submit_on_enter(true)`、`soft_wrap`（默认开启不变）、IME preedit/光标绘制、内部滚动、全部键盘 action 与焦点处理。公开 API `Composer::input()`/`set_text`/`focus`/`handle_paste` 不变。
   - 手工投影原 `Input` 对纯文本多行输入非侵入的配置：
     - 样式：`InputEditorStyle`（foreground/muted/background/selection/caret/diagnostics/highlight_theme，`fold_icon_renderer: None`）；外层 `line_height(rems(1.25))`、`text_sm()`、`text_color(theme.foreground)`，padding `top/bottom 8px, left/right 10px`（等于 `Size::Medium` 的 `input_py/input_px`）。0/3/20/5,000 行实测 `input_bounds()` 尺寸与 y 原点逐像素一致（20/80/160/160px 封顶内部滚动）。
     - 右键菜单与 Shift+F10：`on_context_menu` 使用 `spelling_context_menu` + `default_context_menu`（携带 `context_menu_misspelling`）；外层 `div` 挂 `ShowContextMenu` action 处理（未处理时 `cx.propagate()`）。
     - 粘贴拦截：在 `.id("composer-input-frame")`（stateful）外层 `div` 上用 `capture_action` 拦截 `Paste`，复刻 `input.rs` L1059–1070 语义：仅当输入框聚焦且 `is_editable()` 时读取剪贴板调用 `composer.handle_paste`，返回 `true` 时 `cx.stop_propagation()`；纯文本返回 `false` 放行给默认文本粘贴。
2. **自适应 a11y 全文预算**：投影 `InputAccessibility` 时固定保留 `Role::MultilineTextInput`、label `"消息输入框"`、placeholder 与 `accessibility_id = "composer-input"`；仅对 `value_exposed` 按纯函数阈值 `should_expose_full_a11y_text` 控制：
   - 开启完整逐行 `TextRun` 与全文 `aria_value`：文本字节数 ≤ 32 KiB **且** 行数 ≤ 128 行（按换行符计数 < 128）。
   - 超出任一阈值：`value_exposed = false`，不再为每一行生成 AccessKit 节点、不再每帧复制全文作为 `aria_value`，也不再向上游 1 MiB 全量重排/a11y 叠加路径放大。
   - 本调整不依赖“本机是否有读屏器”猜测，直接在源状态投影处截断 O(行数) 节点生成；普通提示词（≤128 行且 ≤32 KiB）读屏体验 100% 不变。

## 实测基准（隔离 crate `D:\qaqh-a11y-bench`，精确锁定 `gpui = 0.3.0` / `gpui-base = 1.2.0` / `gpui-component = 1.2.0`，dev 依赖 `opt-level = 1`）
模拟拼音 preedit `n -> ni -> nih -> niha -> nihao` 再提交 `你好`（20 轮取均值，`edit + draw` 每键耗时）与纯 idle `window.draw`（8 次均值）：

| 文档行数 | 旧 `Textarea` key_total (a11y off / on) | 新直接组装 key_total (a11y off / on) | 旧 idle draw (off / on) | 新 idle draw (off / on) |
| --- | --- | --- | --- | --- |
| 50 | 1.15 / 1.23 ms | 0.56 / 0.69 ms | 1.10 / 1.20 ms | 0.52 / 0.62 ms |
| 500 | 7.24 / 8.40 ms | 0.38 / 0.41 ms | 6.87 / 7.82 ms | 0.36 / 0.37 ms |
| 2,000 | 28.36 / 33.27 ms | 0.39 / 0.40 ms | 27.42 / 31.34 ms | 0.36 / 0.36 ms |
| 5,000 | 70.77 / 84.00 ms | 0.39 / 0.43 ms | 72.05 / 83.42 ms | 0.41 / 0.41 ms |
| 10,000 | 138.94 / 132.32 ms | 0.43 / 0.41 ms | 139.93 / 133.44 ms | 0.37 / 0.36 ms |

- 结论：旧实现耗时与全文行数严格线性（O(N)）；新直接组装在所有规模下恒定约 **0.4 ms/键**，5,000–10,000 行下每键提升约 **180–340 倍**，且与 a11y 开关无关。
- 旧代码 `a11y=true` 时 5,000 行实测推送 **5,001 个 `TextRun` 节点**（新方案同文本为 **0** 个，label 保留）；纯 `accesskit_consumer` 层 5,000/10,000 行额外 diff 分别为 3.59/8.30 ms/键、UIA 文本范围查询 3.09/6.18 ms/键（尚不含 GPUI 建树、TreeUpdate clone 与 UIA COM 跨进程开销）。
- 对上述生产文件 `input_surface.rs` 原样经 `#[path]` 编入完整 Windows 平台特性（`gpui_platform_windows` + `gpui_renderer_d3d11`）环境复测：2,000 行旧 `Textarea` 2,000 个 `TextRun` vs 新表面 0 个（label 保留）；128 行 128 个 run、129 行 0 个 run、单行 >32 KiB 0 个 run；Enter 恰好 1 次 `PressEnter` 与 1 次 deferred 提交、不插换行，`shift-enter` 插入换行；纯文本粘贴放行、图片/路径粘贴拦截均通过。

## 上游 AI 输入框与组件选型评估
1. **不换库**：`longbridge/gpui-component` 已整体更名迁至 `longbridge/gpui-kit`（GitHub 301，同一 repo id 814684486）。本仓 `gpui-kit = "=1.2.0"` 就是该统一伞包且已是 crates.io 最新（1.2.0 发布于 2026-12-28；`gpui` 最新 crates.io 为 0.3.0）。换到其它 GPUI 聊天输入组件同样跑在这套 `gpui-base` 编辑引擎上，治不了根因。
2. **上游 AI elements 套装（含 `PromptInput`）未被合并，且换它无用**：PR **#3636**（`ai: Add AI elements for agent and chat interfaces`，约 4.1k 行、19 个 opinionated 组件，含 `PromptInput`/`ModelSelector`/`Tool`/`Plan` 等，及配套示例 PR #3637）状态为 **closed, unmerged**。维护者 huacnlee 拒绝理由是核心库一旦发布就要为应用级组合方式背长期兼容包袱，应由应用自行组合基础组件。其中 `PromptInput` 本身只是基于现有 `Textarea` + `submit_on_enter` 的薄壳，底层仍是同一编辑路径。
3. **当前已依赖的 1.2.0 内可直接复用的上游积木（后续产品演进候选，非本次改动）**：
   - `attachment`：`AttachmentStatus::{Pending, Uploading, Processing, Failed, Complete}` 上传生命周期组件，可收敛手写附件 chip 状态。
   - `message`（`Message`/`MessageGroup`）、`bubble`（`Bubble`/`BubbleVariant`）：消息流容器。
   - `message_scroller`（`MessageScroller`/`MessageScrollerState`/`FollowMode`）：基于虚拟列表的流式消息尾部跟随与跳到底部。
   - `shimmer`（`ShimmerText`）：思考态扫光（需遵守 DESIGN-LAW 克制使用，避免每屏多重点缀）。
   - `speech`（需给 `gpui-kit` 额外开启 `speech` feature）：含 Windows WinRT 语音识别（`system/winrt.rs`）与波形/按钮组件。
   - 输入引擎内建扩展点：`InlineToken` 原子内联标签（可将 `@文件`/`#符号`/skill 变成不可拆碎的原子 chip 及点击/hover 回调）与 `CompletionProvider` 补全弹窗（注意 `TextareaMode` 的 LSP/补全 hook 多为默认 no-op，启用前需核实模式支持范围）。
4. **大文本粘贴为附件的产品层观察（本次不改默认行为）**：附件按钮 tooltip（`view.rs`）写有“支持……粘贴”，但 `Composer::handle_paste` 仅拦截 `Image` 与 `ExternalPaths`，纯文本始终放行直插正文。保留纯文本默认直插以符合用户“粘贴后可查看/编辑文本”的预期；后续如需超长大文档零负担输入，可提供显式“粘贴为文本附件”可选动作，复用既有 `stage_local_bytes` UTF-8 文本附件管线，而非强制改写剪贴板文本语义。

## 权衡与拒绝的方案
- **拒绝更换组件库 / 引入第三方 AI 输入框 crate**：上游同源 `gpui-kit` 1.2.0 已是最新，根因在包装层组装而非主题或某个聊天预设样式，换库不治本。
- **拒绝引入未合并 PR #3636 `PromptInput`**：未合入上游核心库且底层仍是 `Textarea`。
- **拒绝 vendor patch 上游 `gpui-base` / `gpui-component`**：可避免绕开 `Input` 后需要手工同步少量投影配置的成本（约百余行），但会引入长期维护分叉、阻塞正常 `jumpversion` 升级；上游把 `gpui-base` 编辑核心与 `gpui-component` 样式壳分层本就支持直接渲染 `TextareaState`。
- **拒绝用 `soft_wrap(false)` 或取消 `auto_grow` 规避**：虽然关掉 `soft_wrap` 也能把 `Textarea` 降到约 1.4 ms/帧，但牺牲了聊天输入框的软换行体验；且无法解决 `Input` 强制 `value_exposed=true` 带来的 a11y 放大器。
- **拒绝全局关闭无障碍（如 `Application::new_inaccessible`）**：会损害所有控件的读屏支持；仅对超长文本关闭全文 `value` 与逐行 `TextRun` 是更小范围的取舍。代价是**超大文档（>128 行或 >32 KiB）下读屏器不再逐行朗读全文或读取完整 `ValuePattern` 字符串，但仍能识别带 label/placeholder 的可聚焦多行输入框**（真实读屏器下的具体朗读行为需后续实测）。
- **接受的手工同步成本**：绕开 `Input` 后，`InputEditorStyle`/padding/context menu/Shift+F10/Paste/a11y 配置在 `input_surface.rs` 显式投影；未来升级 `gpui-kit` 版本时需对照上游 `Input::render` 复核这几项投影（已由像素级几何、Enter/Paste/a11y 测试兜底）。

## 验证记录
全部 cargo 命令执行前均通过 `scripts/cargo-guard.ps1` 检查（空闲才运行），在最终落盘字节上实测通过：
- **隔离基准与功能验证**（`D:\qaqh-a11y-bench`）：`final_verify.rs` 2 个测试全过（GEOM 逐像素一致、Enter/Shift+Enter/Paste/a11y 自适应与上表线性扩展性能）；生产 `input_surface.rs` 原样经 `#[path]` 编入完整 Windows 平台特性环境跑通上述精确红→绿断言。
- **仓内红→绿与 parity 对照**（`desktop`）：
  - RED（`view.rs`/`mod.rs` 恢复 HEAD 旧 `Textarea` 实现、保留新增测试）：`ui_tests::composer_long_text_a11y_budget_red_green` 失败（129 行文本实测 `runs_129 = 129`，期望 0），既有 3 个 composer UI 测试通过。修正 deferred `Window::dispatch_action(Paste)` 测试时序后，新增 parity 测试 `composer_input_surface_enter_and_paste_parity` 在 HEAD 旧实现上也单独验证通过（1/1），证明其为不回归 parity 守护而非新行为特化。
  - GREEN（恢复本次修复后）：`qaqh-gpui-session --lib` **141 通过 / 0 失败**。
- **`check-desktop` 等价命令**：`cargo check --locked --workspace --lib --bins` 且 `CARGO_BUILD_WARNINGS=deny` 通过（0 warning、0 error）。
- **`test-desktop` 等价命令**：`cargo test --locked -p qaqh-gpui-wire -p qaqh-gpui-kit -p qaqh-gpui-render -p qaqh-gpui-session -p qaqh-gpui-shell` 通过，共 **223 个单测通过 / 0 失败**（kit 26、render 5、session 141、shell 47 含 `startup_composer` 测试、wire 4）。
- **能力闸**：`desktop/scripts/check-capabilities.py` 通过（`protocol_rev=32`、13 域、`bridge.rs` 529 行）。
- **`hs05`（如实记录未全通过）**：`justfile` 将 `hs05` 标记为 `[unix]`，Windows 上 `just hs05` 报 `recipe hs05 does not exist`。改为在 Git Bash 直接执行 `bash scripts/hard-standard-gpui-bridge.sh`（`QAQH_BRIDGE_JOBS=3`）：步骤 1/4（能力闸）、2/4（全 workspace `cargo check --locked` 全部 target）、3/4（223 个单测）均通过；步骤 4/4 成功编译出后端 `qaqh-core --bin qaqh`（3m17s），但守护进程启动即退出：`QAQ-Harness data root must be the current user's direct .qaqh directory`。根因是 `core/crates/qaqh-config-schema/src/platform.rs:182-189` 强制数据目录 canonical 父路径等于当前用户 home 下的直接 `.qaqh`，与脚本第 4 步用 `mktemp -d` 临时 `QAQH_DATA_DIR` 隔离启动的机制在 HEAD 上冲突；与本次纯前端改动无关，且为保护用户正在运行的正式 daemon 数据目录，未改用真实 `~/.qaqh` 绕过该策略。
- **未验证路径（如实声明）**：
  - 未在本机启动重新编译后的完整 GUI 二进制并用真实键盘 + 微软拼音（`ChsIME`）人工实测拼音上屏体感与候选框位置（本机正在运行的 `qaqh-gpui.exe` 仍是旧安装二进制；但已用精确版本 headless preedit 实测证明单键重绘从 ~70–139 ms 降到 ~0.4 ms，且仓内端到端 `window.input`/`press` 交互测试通过）。
  - 未用真实读屏器（NVDA / Windows 讲述人）验证 UIA 树朗读行为，尤其是超大文本关闭 `value_exposed` 后的具体体验。

## 兼容性影响
- **零线缆协议变更**：不修改 `qaqh-protocol`、`PROTOCOL_FINGERPRINT`、RingingV3 消息或握手；不触碰 `core/`、`v3_server/`、存储格式或磁盘迁移。
- **零依赖与清单变更**：`Cargo.toml` / `Cargo.lock` 不变，无新增 feature 或第三方 crate。
- `Composer` 组件对外契约（`Entity<TextareaState>`、事件、回调、提交语义）不变；视觉尺寸、内边距、行高、字号、颜色来源与旧 `Textarea`（`appearance(false)`）一致。
