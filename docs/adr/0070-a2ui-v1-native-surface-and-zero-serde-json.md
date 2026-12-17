# ADR-0070：A2UI v1.0 原生 Surface 体系与零 `serde_json` 契约定案

- **状态**：`已采纳并实施（阶段 A/B 均落地；真机 GUI 与 ACP 全链路实测待验）`
- **适用版本**：`27.0.0`（工作树 `../qaqh-wt-a2ui` · 分支 `feat/a2ui-v1`）
- **上游依据**：[AGENTS.md](../../AGENTS.md)《项目宪法 v2》第 1/2/3/5/6/8/10/12/14/15 条、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0046](0046-native-structured-visualization-no-webview.md)、[A2UI_V1_IMPLEMENTATION_PLAN.md](../v27.0/A2UI_V1_IMPLEMENTATION_PLAN.md)

## 1. 背景（只写已被代码验证的事实）

1. 当前桌面端对 Agent 交互式可视化仍依赖 `visualize` 工具（`core/crates/qaqh-tools/src/workspace/visualize.rs`）写入 `.html` fragment，再经 `desktop/crates/qaqh-gpui-session/src/markdown.rs` 的 `WidgetBlockPlugin` 解析 `U+E200 visualize U+E202 {json} U+E201` 并外链打开，无 GPUI/TUI 原生内联交互组件树与双向 RPC 回流。
2. 上游社区项目 `a2ui-gpui` 绑定 `gpui ^0.2.2 + gpui-component ^0.5.1`，而本仓 `desktop/Cargo.toml` 锁死 `gpui-kit = "=0.11.0"`（内部锚定 `gpui-pre = 0.3.14 + gpui-component = 0.11.0 + gpui-base = 0.11.0`），二者 API 与依赖图完全不兼容。
3. 宪法第 6 条与 `scripts/hard-standard-static.sh`（HS-01 gate-2）强制 `qaqh-protocol` 与 `qaqh-transport` 的依赖树中 `serde_json` 恒为 0；直接引入上游 `a2ui-base` 会把 `serde_json::Value` 带入线缆契约，直接触发 HS-01 红线。
4. 主仓 `main` 当前由并发协作方推进 ACP 接入；阶段 A 必须严格与 `core/crates/{qaqh-protocol,qaqh-session,qaqh-core,qaqh-engine}` 零文件重叠，先在前端侧构建零 UI 耦合的纯 Rust 状态机与双端渲染器，待 `main` ACP 合入后再进入阶段 B 协议上移与旧链清剿。

## 2. 决策

1. **纯血自研，零外部 Fork**：不引入 `a2ui-gpui` 与 `a2ui-base` 依赖，仅借鉴按 `(SurfaceId, ComponentId)` 跨帧缓存交互实体状态与组件树映射思路。
2. **契约零 `serde_json` 分层**：
   - **纯 Rust 线缆/核心层**（阶段 A 暂驻独立纯 Rust crate `desktop/crates/qaqh-gpui-a2ui`，零 `gpui-kit`/`ratatui`/`serde_json` 依赖，由桌面与 TUI 共用，杜绝双份模型重复；阶段 B 上移至 `core/crates/qaqh-protocol/src/surface.rs` 并物理删除过渡 crate）：使用纯 Rust 强类型 `A2uiSurfaceOp` / `A2uiSurfaceDocument` / `A2uiComponent`（14 类核心组件）/ `A2uiValue`（基于 `BTreeMap` 与原语枚举）/ `A2uiAction` / `A2uiFunctionDecl`，线缆仅走 `postcard`。
   - **LLM / ACP 入口校验层（阶段 B · `qaqh-tools`）**：在允许 `serde_json` 的工具层解析 Google A2UI v1.0 JSON/JSONL，执行 Fail-Closed Catalog/指针/循环/预算校验，通过后降维为强类型协议 DTO；不合法直接返回可重试校验错误，绝不把畸形数据送达前端。
3. **安全与内存预算硬限（8 GiB 宿主机保护）**：
   - 单 Surface 最大组件数 `256`；
   - 组件树最大嵌套深度 `16`，且每次构树/更新必须执行 DFS 环路检测（Fail-Closed）；
   - DataModel 估算序列化体积上限 `256 KiB`；
   - 单文本字段长度上限 `32 KiB`。
4. **RFC-6901 JSON Pointer 引擎与双端薄投影**：
   - 实现完整 RFC-6901（`~1` / `~0` 严格转义序、数组索引与 `-` 追加语义、禁止删根、`Fail-Closed` 越界拒绝）与双向数据指针解析；
   - GPUI（`desktop/crates/qaqh-gpui-session/src/a2ui/`）全部使用 `gpui-kit 0.11` 与 `*cx.colors()` 语义色槽，配合 `SurfaceEntityCache` 跨帧保活 `InputState`/`TextareaState` 与 Tab 态，并在 `DeleteSurface` 时精确 GC；
   - TUI（`tui/src/ui/v2/a2ui/`）全部使用 `ratatui 0.30` 与 `&Theme` token，支持 DFS 焦点链与键盘操作（`Tab`/`BackTab`/`Enter`/`Space`/文本输入）。
5. **旧链处理（阶段 B 执行）**：阶段 B 接线完成时，按宪法第 2/5 条物理删除旧 `.html` fragment `visualize` 工具及 `WidgetBlockPlugin` 过时契约，不留兼容层。

## 3. 被否选项

| 选项 | 为什么不做 |
|---|---|
| **Fork / 引入 `a2ui-gpui`** | 上游锁死 `gpui ^0.2.2 + gpui-component ^0.5.1`，与本仓 `gpui-kit = "=0.11.0"`（`gpui-pre 0.3.14`）不兼容且引入独立维护负担。 |
| **把 `a2ui-base` 引入 `qaqh-protocol`** | 携带 `serde_json::Value`，直接违反宪法第 6 条与 HS-01 `cargo tree` 零 `serde_json` 红线。 |
| **修改宪法第 6 条放开 `serde_json`** | 重新打开动态 JSON 逃生口会导致契约失控与内存膨胀；工具层入口校验 + 协议层强类型 `postcard` 已能完整表达 A2UI v1.0 语义。 |
| **在 `desktop` 与 `tui` 各自手写一份 A2UI 状态机** | 违反零重复逻辑原则；阶段 A 通过零 UI 依赖的纯 Rust `qaqh-gpui-a2ui` 单真源共享，阶段 B 直接收口入 `qaqh-protocol` 并删除过渡 crate。 |
| **保留 HTML `visualize` 兼容层** | 违反宪法第 2 条与第 5 条（原生组件替代 HTML/WebView 碎片），阶段 B 直接物理替换。 |

## 4. 后果与状态台账

- **收益**：阶段 A 与 `main` ACP 并发工作完全隔离（0 文件冲突）；桌面与 TUI 共用同一套 Fail-Closed 状态机与 RFC-6901 JSON Pointer 引擎；全面遵循 `cx.colors()` 与 `Theme` 语义色槽及 8 GiB 内存预算。
- **阶段划分**：
  - [x] **Step A1**：ADR-0070 决策留痕（本文档）
  - [x] **Step A2**：纯 Rust A2UI v1.0 核心模型、RFC-6901 JSON Pointer、环路/预算守卫与单元测试（`desktop/crates/qaqh-gpui-a2ui`）
  - [x] **Step A3**：GPUI 原生 14 组件渲染器、`SurfaceEntityCache` GC 与无头测试（`desktop/crates/qaqh-gpui-session/src/a2ui/`）
  - [x] **Step A4**：TUI 原生 14 组件渲染器、键盘焦点链与 `TestBackend` 快照测试（`tui/src/ui/v2/a2ui/`）
  - [x] **Step B1-B4**：`qaqh-protocol::a2ui`（零 `serde_json`，`protocol_rev 8→9`）、`qaqh-tools::workspace::a2ui`（Fail-Closed 校验，物理删除 HTML `visualize` 与 `WidgetBlockPlugin`）、`qaqh-session`（`SCHEMA_VERSION 24→25`，`surfaces` 表）、`qaqh-core` 双向 RPC 回流与双端渲染器切真源、物理删除 `qaqh-gpui-a2ui` 已完成。
