# `27.0.0-alpha.2` 执行蓝图：`ToolMode::Ptc`（Code Mode v2）正式启用与工具 `brief` 折叠直显

> **状态**：`已完成（已实测收口 · 基线为 6b1682a4）` · 2026-12-05 · 依据 [AGENTS.md](../../AGENTS.md)、[ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md)、[ADR-0055](../adr/0055-rust-comment-purge-zero-exception.md)、[ADR-0064](../adr/0064-ptc-tool-mode-and-tool-brief-collapsed-view.md)
> **开发工作树**：`../QAQHarness-wt-27.0-alpha.2`（分支 `feat/27.0-alpha.2-ptc-and-brief`），共享 `CARGO_TARGET_DIR`，`-j2` 构建验证
> **路线衔接**：原 Plugin / MCP / Skills 工作台蓝图顺延至 [V27_0_ALPHA_3_PLUGIN_MCP_SKILLS_PLAN.md](V27_0_ALPHA_3_PLUGIN_MCP_SKILLS_PLAN.md)（`27.0.0-alpha.3`）。

---

## 一、目标与冻结设计

1. **`ToolMode` 对齐「标准模式 / PTC 模式」及会话开始即锁死**：
   - `qaqh-protocol::ToolMode` 保留 `Core` / `Standard` / `Custom` 向后兼容测试，新增 `ToolMode::Ptc`（线缆名 `"ptc"`，`ToolsSettingPatch::Ptc`）；默认 / 未选择为 `Standard`。
   - **桌面端交互**：欢迎页新建会话（`pages.rs`）、会话输入栏（`composer.rs`）与会话设置页（`settings_ui.rs`）统一提供 **「标准模式 / PTC 模式」** 切换；**会话一旦开始**（已有回合 / 已有时间线条目 / 非 `Idle` 活动态），前端直接将切换按钮置为不可点击（`disabled`，不弹出 Popover、不向前端写入任何多余提示文本）。后端 `ensure_tool_surface_mutable` 在 `frozen_in_loop || has_turns || active` 时继续 Fail-Closed 拒绝中途切换。
2. **工具调用 `brief` 语义摘要 + 桌面端折叠期间直显**：
   - 对外 `ToolDef`（含 `run_code` 与 `tool_search` 命中）统一注入可选 `brief` 字符串字段（保留 `additionalProperties: false`）；在参数解码前从 JSON 剥离 `brief`，各工具 `#[serde(deny_unknown_fields)]` 零改动。PTC 内部 TS SDK（`tools.*`）剔除 `brief`。
   - `qaqh-protocol` 递增 `PROTOCOL_REV 5 -> 6`：`ToolCallView` 新增 `pub brief: Option<String>`；`qaqh-session` 递增 `SCHEMA_VERSION 21 -> 22`（`tool_calls.brief TEXT`）。
   - 桌面端 `ArgStream` 流式生成期提前抽取 `brief`，工具运行与完成后经 `ToolCallView.brief` 接棒：在 `work_trace_card`（进行中/已完成折叠头栏）及折叠单条 `tool_card` 行优先渲染 `brief`，无 `brief` 时平滑回退旧逻辑；`qaqh-tui` 同步消费 `call.brief`。
3. **PTC Mode（`oxc 0.160.0 + rquickjs 0.15.0` `run_code`）正式上线**：
   - **守住 `<= 18` crate 与 Android 隔离**：PTC 引擎作为 `qaqh-tools::ptc` 子模块（受 `ptc` Cargo feature 门控，`qaqharness-core/desktop` 开启，移动端 `qaqh-ffi` 默认关闭不引入 C 依赖 `quickjs-ng`）。
   - **折入核心工具子集（10 个）**：`read`、`edit`、`write`、`apply_patch`、`exec_command`、`write_stdin`、`glob`、`grep`、`copy_range`、`read_image`。`ToolMode::Ptc` 下顶层隐藏上述 10 个直调工具，暴露 `run_code` + 控制面/元工具，并在系统提示词动态注入精简 TS SDK。
   - **主引擎生产接缝**：新增独立模块（不膨胀 `tool_batch.rs` / `session_loop.rs`，`turn_engine/` 零改动），支持审批挂起时暂停看门狗计时、`<parent>:ptc:<seq>` 审计血缘、以及 `read_image` 产出的 `ImageRefView` 回流至模型上下文。

---

## 二、实施切片与门禁

| 切片 | 职责 | 核心验收 |
|---|---|---|
| `P2-0` | ADR-0064 + 协议/配置/数据库 (`ToolMode::Ptc`, `ToolCallView.brief`, `PROTOCOL_REV=6`, `SCHEMA_VERSION=22`) | `qaqh-protocol` / `qaqh-session` 单测全绿，无 `serde_json` 泄漏 |
| `P2-1` | `qaqh-tools::ptc` 引擎 + `brief` Schema 注入/剥离 + `run_code` 工具与红→绿测试 | TS 剥除、32 MiB OOM 不可捕获、400ms 死循环中断、审批暂停计时、`brief` 剥离 |
| `P2-2` | `qaqh-engine` + `qaqharness-core` 接线（`ToolMode::Ptc` 路由、提示词 SDK、审批挂起看门狗暂停、`ImageRefView` 回流、`qaqh-ffi` 编译验证） | `qaqh-engine` 冻结测试 + PTC 集成测试绿、`qaqh-ffi` 无告警编译 |
| `P2-3` | 桌面端 `ToolMode` 切换（「标准 / PTC」+ 开局静默禁用）+ 折叠期 `brief` 直显 + TUI 同步 | `qaqh-gpui-session` 单测 + `just check` + `just hs05` |
| `P2-4` | 版本位递增 `27.0.0-alpha.2` + `HS-01` 全绿 + 复核封板 | `HS-01` 0 失败、双端零告警、工作树合入校验 |
