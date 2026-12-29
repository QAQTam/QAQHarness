# ADR-0064：`ToolMode::Ptc`（Code Mode v2）与工具调用 `brief` 折叠直显

- **状态**：`已采纳并完成实施（27.0.0-alpha.2 已实测收口 · 2026-12-05）`；**§2.3 已部分取代 by [ADR-0098](0098-tool-call-view-single-source-and-search-contract.md)**（§2.1–2.2 `ToolMode::Ptc` 决策保持有效；§2.3 流式/运行期意图与目标抽取改由后端 `ToolArgumentsDelta` / `ToolCallView` 单源下发）
- **适用版本**：`27.0.0-alpha.2`
- **上游依据**：[AGENTS.md](../../AGENTS.md)《项目宪法 v2》第 1/2/5/6/8/12 条、[ADR-0049](0049-v4-9-tool-architecture-and-codemode-v2.md)、[ADR-0055](0055-rust-comment-purge-zero-exception.md)、[CODEMODE_V2_DESIGN.md](../v4.9-4.11/CODEMODE_V2_DESIGN.md)

## 1. 背景

1. 桌面端默认折叠工作轨迹（`collapse_work_trace = true`），折叠头栏仅能显示统计桶计数（如 `查阅 ×2 · 改写 ×1`）或静态动词（`"已编辑文件"`），用户无法在折叠期间直观了解模型每一步的真实意图。
2. `D:\local-gemini-mcp` 已实测验证两项高价值能力：`brief`（Schema 外围注入可选短摘要、入口剥离以零侵扰 `deny_unknown_fields`）与基于 `oxc 0.160.0 + rquickjs 0.15.0` 的 `run_code` PTC 沙箱。
3. 本仓既有 `ToolMode`（`Standard` / `Core` / `Custom`）与首回合冻结机制天然适合将「标准模式 / PTC 模式」直接收敛为会话启动前的一次性选择。

## 2. 决策

### 2.1 `ToolMode::Ptc` 与会话开始即锁死
- `qaqh-protocol::ToolMode` 新增 `Ptc`（线缆名 `"ptc"`），`ToolsSettingPatch` 新增 `Ptc`；未指定时默认 `ToolMode::Standard`。
- 桌面端统一展示 **「标准模式 / PTC 模式」** 两档切换；一旦会话已有回合、时间线条目或非 `Idle` 状态，前端直接置灰禁用切换控件（`disabled`，不弹出面板、不写额外提示文案）；后端 `ensure_tool_surface_mutable` 继续 Fail-Closed 拒绝中途变更。

### 2.2 内嵌 `qaqh-tools::ptc`（守 `<= 18` crate 与 Android 隔离）
- 将 `oxc 0.160.0 + rquickjs 0.15.0` 内嵌为 `core/crates/qaqh-tools/src/ptc/` 子模块（`ptc` Cargo feature 门控），**不恢复独立 `qaqh-ptc-qjs` crate**，维持活跃 crate 总数 `<= 18`；`qaqharness-core/desktop` 开启 `ptc`，`qaqh-ffi`（移动端）保持关闭。
- 第一版折入 PTC `tools.*` 的工作区核心工具子集为 10 个：`read`、`edit`、`write`、`apply_patch`、`exec_command`、`write_stdin`、`glob`、`grep`、`copy_range`、`read_image`。`ToolMode::Ptc` 下顶层仅暴露 `run_code` 与控制面/元工具（`ask`、`confirm_apply`、`visualize`、`todo_*`、`skill_list`、`tool_search` 等），由系统提示词动态注入精简 TS SDK。
- 主引擎接缝独立成子模块（不膨胀 `tool_batch.rs` / `session_loop.rs`，零改动 `turn_engine/`）：支持审批挂起时暂停看门狗计时（不因人类审批超时误杀脚本）、`<parent_call_id>:ptc:<seq>` 审计血缘，以及 `read_image` 产出的 `ImageRefView` 回流模型上下文。

### 2.3 工具调用 `brief` 与折叠期直显
- 对外 `ToolDef` 参数 Schema 统一注入可选 `brief` 字段，执行入口解码前剥离 `brief`；PTC 内部 `tools.*` TS 声明剔除 `brief`。
- `qaqh-protocol` 递增 `PROTOCOL_REV 5 -> 6`：`ToolCallView` 新增 `pub brief: Option<String>`；`qaqh-session` 递增 `SCHEMA_VERSION 21 -> 22`（`tool_calls.brief TEXT`）。
- 桌面端在 `ToolArgumentsDelta` 流式期从 `ArgStream` 提前抽取 `brief`，并在 `ToolCallUpdated` 后由 `ToolCallView.brief` 接棒，于 `work_trace_card` 折叠头栏与单条折叠 `tool_card` 优先渲染（`qaqh-tui` 同步消费）；无 `brief` 时平滑回退原有摘要。

## 3. 被否决方案
- 将全部 21+ 个内置工具与控制面工具全部折入 PTC：会引入过长 TS 声明并导致 `ask`/`visualize`/`tool_search` 等在脚本循环内误用。
- 恢复独立 `crates/qaqh-ptc-qjs` crate：会突破 `HS-01 gate-1 <= 18` 红线。
- 仅在前端从 `ToolCallView.args` JSON 中猜测解析 `brief`：违背宪法 #5/#6 RingingV3「前端零 JSON 猜测、开箱即渲染」原则。
