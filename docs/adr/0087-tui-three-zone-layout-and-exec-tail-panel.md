# ADR-0087 TUI 三区布局与运行中 Shell 尾窗面板（阶段一）

- **状态**: 已实施（阶段一；`cargo test --bin qaqh-tui` 387/387 全绿，未验范围见 §验证状态）· 2026-12-24
- **决策日期**: 2026-12-24
- **决策人**: 仓库所有者
- **关联**: [ADR-0035](0035-exec-flood-model-spill-gate.md)（泄洪闸）、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（RingingV3 四流 / 原始 PTY 字节直喂终端模拟器）、[ADR-0046](0046-native-structured-visualization-no-webview.md)（工具富卡片 display 契约）、`desktop/docs/DESIGN-LAW.md`（前端视觉立法，TUI 密度法则对齐）

## 背景

所有者计划把 TUI 收敛为**三区域**布局：左侧会话栏（已有）、右侧上半 chat、下半当前运行的 shell（看最新输出）。现状两点：

1. 运行中 bash 的输出以 progress tail 形式**内嵌在每个工具卡里**（8 KiB 截断 + `\r` 折叠，`apply_bash_progress`）——同一份输出无处集中观察，多卡滚动时"现在跑到哪了"要满屏找；
2. 嵌套终端的整套基础设施在 RingingV3 已就绪且桌面端（`qaqh-gpui-wire` + `alacritty_terminal 0.26`）已消费：`ShellRequest::Open/Write/Resize/Close/List`（PTY 生命周期，[control.rs](../../core/crates/qaqh-protocol/src/control.rs)）、`ShellOutputFrame`（原始字节 + offset 水位续传 + gap 统计）、`client::attach_shell`。TUI 是纯数据消费方，阶段一不需要模拟器。

## 决策

1. **分两阶段**：
   - **阶段一（本 ADR，只读）**：底部「运行中 shell」尾窗面板，数据源为会话流上的 `ExecSessionUpdated`（快照含 `command`/`state`/`exit_code`/≤16 KiB `output_preview`）+ `ExecOutputDelta`（offset 增量 + `spilled`）。纯 ratatui 文本渲染，**零终端模拟器**。面板仅在有未结束 exec 时存在（高度 0 = 不分割），终态收敛到工具卡的既有终态渲染（退出码徽标 + 权威输出）。
   - **阶段二（交互 dock，另行立项）**：接 `ShellRequest` 全套 + 与桌面端同族的 `alacritty_terminal` 网格渲染 + 按键编码上传 + Resize 去抖，交互模式显式 opt-in。全屏 TUI 程序（vim/htop）兼容性逐项验，不承诺开箱全兼容。
2. **铁律：PTY 永远在 daemon 侧，前端只做模拟器**。严禁把内层 PTY 直连本地 tty（外层 alternate screen 会被撕碎，且 daemon 远端化后不成立）。这与宪法第 5 条"原始 PTY 字节直喂终端模拟器"同源。
3. **工具卡指针化（简化红利）**：运行中且 exec 支撑的工具卡（`ToolState::Running` + `exec_session_id` 非空）抑制 progress/output/streams/diff 全部正文段，收敛为**单行指针卡**（spinner + 动词 + 命令）；同一份输出只画在面板一处。终态卡渲染不回归（`BlockFinal`/终态 artifact 照旧）。非 exec 支撑的运行中卡（MCP / 子代理）不变。
4. **布局接线单点**：面板高度在有活跃会话头之后一次性从 `area` 底部扣除（`draw_fullscreen_agent_inner` 单点 rebind），下游滚动钳制 / 命中登记 / 滚动条 / composer 光标全部以收缩后的 area 为准，不出现第二处几何计算。
5. **面板语义**：跟随尾窗（永远显示最后 N 行），阶段一不提供面板内滚动；offset 断流（`start_offset != expected` 且非首帧）显式标记 gap，不静默拼接；`spilled`（ADR-0035 泄洪）显式标注"输出已泄洪"，不做静默截断假象。
6. **宽度门槛**：面板对任意宽度可用（它替换的是正文区域，不是新增一栏）；完整三栏（左右分列）属于阶段二之后的布局演进，另行决策。

## 后果

- 运行中 bash 的可见性从"逐卡滚动找"收敛为"固定一处看尾窗"；长输出不再把 transcript 顶走。
- `TimelineTool` 新增 `exec_session_id` 映射（`ToolCallView` 已有字段，TUI 此前未投影）。
- 阶段一的尾窗与 ADR-0035 泄洪闸天然兼容：`spilled = true` 后增量停发，面板显示泄洪标注；权威全文仍以终态工具卡 / blob 为准。

## 验证状态

- 阶段一红→绿收口（`cargo test --bin qaqh-tui` 387/387）：
  - 面板模型 6 项：快照播种/增量续写、尾窗 16 KiB 有界、offset 断流标注、泄洪标注、活跃选择（最新未结束 → 全部结束隐藏）、终态退出码；
  - 布局 3 项：高度规则（≥10 行才划、clamp 4..=10）、单点分割（无运行中 exec 几何零回归 / composer 区不动）、面板行装配（头部命令 + 断流/泄洪标注 + ANSI 剥离 + 跟随尾窗只留最后 N 行）；
  - 指针卡 1 项：运行中 exec 卡收敛单行（反证 3 行 → 1 行），终态卡输出正文不回归。
- 未验范围：真实长时命令下的跟随手感（`\r` 高频覆写、多字节切帧边界、极窄终端）待真机联调；阶段二（交互 PTY dock）未实施，不在此 ADR 验收范围内。
