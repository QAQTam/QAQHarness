# A2UI v1.0 原生接入实施蓝图（Worktree: `../qaqh-wt-a2ui` · Branch: `feat/a2ui-v1`）

> **日期**：2026-12-16
> **状态**：`规划待确认（不启用 plan mode，审阅压缩后即可按阶段执行）`
> **依据**：`AGENTS.md`（宪法第 1/2/3/5/6/8/10/12/14/15 条）、Google A2UI v1.0 规范（`a2ui-project/a2ui`）、`Liangdi/a2ui`（MIT 思路借鉴，不直接引依赖）

---

## 0. 宿主机与并发基线（开工前实测）

- **宿主机资源**：7.7 GiB RAM（当前可用 ~3.3 GiB），36 GiB 磁盘可用，8 CPU 核。
- **并发构建铁律**：所有 `cargo check` / `cargo test` 严格限制 `-j2`（重包必要时 `-j1`），优先精准 `-p <crate>` 验证，禁止全仓频繁 `--release`。
- **并发协作隔离**：主仓 `../QAQHarness` 当前有子代理在 `main` 上推进 ACP 接入与后端改动；本切片全程在独立工作树 **`/home/qaqtam/Projects/qaqh-wt-a2ui`**（分支 **`feat/a2ui-v1`**，基于 `8a1d624f`）开展，先跑「零公共协议碰撞」的 Stage A，待 `main` 合并 ACP 后再 rebase 进入 Stage B 协议与工具接线。

---

## 1. 核心架构定案（不 Fork · 不修宪 · 纯血原生）

1. **拒绝外部 Fork，拒绝修改 `AGENTS.md` 第 6 条**：
   - **不引 `a2ui-gpui`**：上游绑死 `gpui ^0.2.2 + gpui-component ^0.5.1`，与 `desktop/Cargo.toml` 锁死的 `gpui-kit = "=0.11.0"`（`gpui-pre = 0.3.14 + gpui-component = 0.11.0`）完全不兼容。
   - **不引 `a2ui-base` 进 `qaqh-protocol`**：严格守住 `qaqh-protocol` **零 `serde_json`** 红线，线缆 DTO 全部用强类型 Rust `enum`/`struct` + `postcard`。
   - **只借设计思路（MIT）**：借鉴 `Liangdi/a2ui` 中 GPUI 按 `(SurfaceId, ComponentId)` 跨帧缓存 `Entity<State>` 的做法，以及 TUI 组件映射结构。
2. **协议分层（RingingV3 开箱即渲染）**：
   - **LLM / ACP 入口层（`qaqh-tools`，允许 `serde_json`）**：接收标准 Google A2UI v1.0 JSON/JSONL（`createSurface` / `updateComponents` / `updateDataModel` / `deleteSurface` + 双向函数声明），做 **Fail-Closed Catalog 校验**（结构/组件/尺寸/引用合法性；不合法直接返回可重试校验错，不到前端），编译降维为 `qaqh-protocol` 强类型 DTO。
   - **RingingV3 线缆层（`qaqh-protocol`，纯 `postcard`）**：强类型 `A2uiSurfaceState` / `A2uiSurfaceDelta` / `A2uiComponent` / `A2uiValue` / `A2uiFunctionDef` / `A2uiAction`。
   - **双端薄投影（`desktop/` + `tui/`）**：`qaqh-gpui`（`gpui-kit 0.11` + `cx.colors()`）与 `qaqh-tui`（`ratatui 0.30`）消费同一份强类型 Surface 视图，彻底替代当前 GPUI 下只能外链打开 `.html` 的 `visualize` 碎片链路（宪法第 2 条：替换即物理清零旧链，不留兼容壳）。

---

## 2. A2UI v1.0 强类型子集契约（首期 14 个核心组件 + 双向 RPC）

### 2.1 消息原语（对齐 A2UI v1.0）
- `CreateSurface { surface_id, catalog_id, root_id, components, data_model, functions }`（支持 v1.0 单帧实例化，拒绝携带硬编码 theme/brand payload）
- `UpdateComponents { surface_id, components }`
- `UpdateDataModel { surface_id, path (JSON Pointer), value }`
- `DeleteSurface { surface_id }`
- **双向 RPC**：
  - `CallRendererFunction` / `RendererFunctionResult`（`allowedCallers` 含 `RendererOnly` / `RendererOrAgent`：如 `open_file`、`jump_to_line`、`copy_text`、`set_local_data`）
  - `CallAgentFunction` / `AgentFunctionResult`（`allowedCallers` 含 `AgentOnly` / `RendererOrAgent`：UI 交互经 RingingV3 投递为结构化输入给 `SessionOwner` / 活跃代理）

### 2.2 首期强类型 Component Catalog（覆盖 95% Agent 交互 UI）
1. 布局与容器：`Column`、`Row`、`Card`、`List`、`Tabs`、`Divider`
2. 展示组件：`Text`（Plain / Heading / Caption / Code）、`Badge`、`Progress`、`Table`（列定义 + 行数据绑定）
3. 交互输入组件（带 `Entity<State>` 跨帧保活 + DataModel 指针双向绑定）：`Button`、`TextField`、`CheckBox`、`ChoicePicker`

*(安全预算硬限：单 Surface 最大组件数 256、最大嵌套深度 16、DataModel 最大序列化体积 256 KiB、单文本最大长度 32 KiB，防止恶意或幻觉膨胀打爆 8 GiB 宿主机内存。)*

---

## 3. 分阶段实施路线（严格错峰避开 `main` ACP 子代理）

### 阶段 A：零冲突独立子系统开发（立即可在 `../qaqh-wt-a2ui` 并行执行）
> **原则**：阶段 A **不改动** `core/crates/qaqh-protocol`、`core/crates/qaqh-session`、`core/crates/qaqh-core`、`core/crates/qaqh-engine`，与 `main` 上子代理零文件重叠。

- **Step A1 — 决策留痕 (`ADR`)**
  - 先起草 `docs/adr/0070-a2ui-v1-native-surface-and-zero-serde-json.md`（合入前按 `main` 最新序号最终对齐），明确不 Fork、不放开 `serde_json` 的架构论证与被否决方案。
- **Step A2 — 纯 Rust A2UI v1.0 核心模型与 DataModel 引擎（无 `gpui`/`ratatui` 耦合）**
  - 落在独立新 crate `desktop/crates/qaqh-a2ui-core`（或放进 `core`？注意：`core/` 受 `HS-01 <= 18` active crates 限制，若放前端可独立成共享轻包，或者等阶段 B 合入 `qaqh-protocol` + `qaqh-tools` 子模块后直接以 `qaqh-protocol` 为唯一真源——**为避免阶段 B 拆搬，建议阶段 A 直接先在 `desktop/crates/qaqh-gpui-session/src/a2ui/` 写纯状态机与 DataModel 解析/JSON Pointer 求值器 + 渲染器，且独立模块化为清晰 traits/struct，阶段 B 将 DTO 部分直接上移对接 `qaqh-protocol`**）。
  - 实现：RFC-6901 JSON Pointer 读/写/删除、环路检测（防 `Column -> child -> Column` 死递归渲染）、预算裁剪、A2UI v1.0 帧状态机（`SurfaceDocument`）与完备单元测试。
- **Step A3 — GPUI 原生渲染器（`desktop/crates/qaqh-gpui-session/src/a2ui/`）**
  - 基于 `gpui-kit = "=0.11.0"`（`gpui-component 0.11.0` + `cx.colors()`）渲染全部 14 个组件。
  - 实现 `SurfaceEntityCache`：按 `(surface_id, component_id)` 跨帧复用 `Entity<InputState>` / `Tabs` 选中态 / 滚动状态；支持 `deleteSurface` 自动 GC 清理状态防止内存泄漏。
  - 编写 GPUI 无头状态测试 & 本地 Demo/Fixture Surface 验证，不触碰 `daemon.rs` / `pages.rs` 等受控大文件。
- **Step A4 — TUI 原生渲染器（`tui/src/ui/a2ui/`）**
  - 基于 `ratatui = "0.30"` 实现对应组件树渲染 + 键盘焦点切换（`Tab` / 方向键 / `Enter` 触发 Action）+ 本地快照渲染测试。

### 阶段 B：待 `main` ACP 合入后的全链路接线与旧链清剿
> **前置条件**：确认 `main` 上子代理已完成 ACP 接入且编译通过，执行 `git merge main`（或 rebase）同步最新 `PROTOCOL_REV` 与 `SCHEMA_VERSION`。

- **Step B1 — `qaqh-protocol` 强类型扩展（零 `serde_json`）**
  - 新增 `core/crates/qaqh-protocol/src/surface.rs`（`A2uiSurfaceView`、`A2uiSurfaceOp`、`A2uiComponent`、`A2uiValue`、`A2uiAction`、`A2uiFunctionDecl`）；
  - 在 `ToolArtifactView` / `SessionSnapshot` / `SessionEvent` / `SessionRequest` 中接入实时 Surface 视图与 `InvokeSurfaceAction` 请求；
  - 递增 `protocol_rev.txt`（重算 `PROTOCOL_FINGERPRINT`）。
- **Step B2 — `qaqh-tools` 校验工具与清理旧 `.html` `visualize`**
  - 在 `core/crates/qaqh-tools/src/workspace/`（独立模块 `a2ui/`）实现 A2UI v1.0 JSON/JSONL 入口校验器（Fail-Closed Catalog + 循环检测 + 预算校验 + 失败可读纠错提示），并取代旧 `visualize.rs`（及过时的 `.html` fragment 契约、`markdown.rs` 中的 `WidgetBlockPlugin` 仅保留强类型 Surface 渲染或按新契约重建）；
  - 同步在 `ToolMode::Ptc`（`qaqh-tools::ptc`）决定是否暴露为控制面元工具（替代 `visualize`）。
- **Step B3 — `qaqh-session` / `qaqh-engine` 持久化与双向 RPC 回流**
  - `qaqh-session` 递增 `SCHEMA_VERSION` 持久化 active surfaces（零 `migrate-on-read`）；
  - `qaqh-engine` 处理前端发来的 `InvokeSurfaceAction`：按 `allowedCallers` 分派为本地回执或投递为 `SessionOwner` 的交互输入/Agent 函数响应。
- **Step B4 — 全端真接线与 Hard Standard 验收**
  - 将 `desktop/` 与 `tui/` 在 Stage A 完成的渲染器直接挂到 `qaqh-protocol` 权威 Surface 视图上；
  - 跑通门禁验证：`just hs01`（确认 `qaqh-protocol` 零 `serde_json`、`core/` crate 数 `<= 18`）、`cargo test --manifest-path core/Cargo.toml --locked -j2 -p qaqh-protocol -p qaqh-tools -p qaqh-session`、`just check`、`just test-desktop`、TUI 单元测试、`just hs05`。

---

## 4. 待你拍板的小细节（可在压缩后开干时顺带答复，或按推荐默认值执行）

1. **旧 `visualize`（写 `.html`）是否直接随阶段 B 物理删除？**
   *(推荐：是，严格按宪法第 2/5 条“零兼容层 + 原生组件替代 HTML”，阶段 B 直接以新 A2UI 工具替代 `visualize`。)*
2. **首期组件清单（14 个）是否需要立刻增减特定组件？**
   *(推荐：先锁定上述 14 个，把闭环和双向 RPC 跑通再按需加表项。)*
