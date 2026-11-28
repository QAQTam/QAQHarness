# ADR-0049 `v4.9` 工具侧重构：单源强类型产出、准确错误契约、可审计因果链、冻结 Native 工具面与 Code Mode v2 接缝

状态: `已采纳并实施` · 2026-11-28 · 决策人：仓库所有者 · 起草：Gemini Antigravity · 依据：《项目宪法 v2》第 1 / 2 / 3 / 5 / 6 / 8 / 10 / 12 条 · [ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（状态：`已采纳 · 未实施`，骨架已落地）· [ADR-0045](0045-core-vocab-tool-mode-and-catalog.md)（状态：`已采纳并实施`）· [ADR-0046](0046-native-structured-visualization-no-webview.md)（状态：`已采纳 · 未实施`）· [ADR-0047](0047-audit-and-journal-consolidation.md)（状态：`已实施`）

> 一句话：`v4.9` 以纯血 Rust Native 方式重塑工具侧——用 `AsyncTool` + 封闭强类型事实枚举 `ToolArtifact` + 三端纯投影物理消灭 v1 `ToolResult` 七层信封；用 `ToolFailure(ErrorStage + ErrorDetail)` 终结模糊报错；用三态 `ResourceScope` 与 `audit v2` 因果头闭合审计追溯；**首回合冻结 100% Native 工具面、MCP 收口为动态双网关（`mcp_list` + `mcp_call`）**；以确定性波次调度承接直接批量调用，并为基于 `oxc + rquickjs` 的 **Code Mode v2（PTC）** 冻结零返工异步接缝。

---

## 背景（已被代码验证的现状事实）

1. **输出与信封多头拷贝，前后端与模型漂移**：
   - 工具当前经 `TypedTool::Output` → `ToolProjection` → `ToolOutcome`（`crates/qaqh-tool-core/src/tool_api/output.rs:149-250`，829 行）→ 兼容容器 `qaqh_types::ToolResult`（`crates/qaqh-types/src/tool_result.rs:1-1008`，1,008 行，承载 `data`/`display`/`model`/`diff`/`summary`/`error`/`metrics` 七层信封）→ V3 `ToolCallView`（`crates/qaqh-ringing-v3/src/stream.rs:205-236`）多次拷贝与序列化；大输出依赖 `crates/qaqh-workspace/src/tool_side_fold.rs:66-76` 按工具名字面量 `match` 截断，无视 `ToolDescriptor.output_budget`。
2. **`ToolManager` 上帝对象职责缠绕且存在 Fail-Open 缺陷**：
   - `crates/qaqh-workspace/src/manager.rs:77-103`（1,838 行）把内置/动态注册表、白名单过滤、取消追踪、遥测统计、展示投影旁表与 `Arc<FileRuntime>` 六重职责全塞进同一把 `Mutex`；`tool_search` 硬编码在 `prepare_req_with_cancel` 内部拦截（`manager.rs:557`）。
   - `set_allowed`（`manager.rs:423-450`）遇到全未知工具名时**静默回退为 `None`（放行全部工具）**，与相邻字段 `global_allowed` 的 `Some(vec![])` 全拒语义相反，违反宪法 #3（Fail-Closed）。
   - 单工具元数据撕裂在 5 处：`ToolMeta`、`crates/qaqh-tool-core/src/tool_capabilities.rs:111-137`（225 行硬编码 20 行表，注册时覆盖工具自带能力且遗漏 `worktree_*`/`subagent`/`task_*`/`goal_*`）、`display_projectors` 旁表、`tool_side_fold.rs` 与 `finalize_req`（`manager.rs:688-707`，至今仍含已退役的 `"todo"` 匹配）。
   - 安全围栏、冲突检测与审计靠 `extract_files_affected` / `is_path_in_workspace`（`manager.rs:763-833`）从裸 `serde_json::Value` 里猜 `"path"` / `"file_path"` / `"dest"` 键名，看不到 `copy_range` 双路径与 `apply_patch` 多文件目标。
3. **动态 MCP 完整 Schema 混挂顶层导致上下文污染与状态机复杂化**：
   - 任意单个 MCP Server 发生 `tools/list_changed` 或重连时，`crates/qaqh-agent-runtime/src/tool_job.rs:443-452` 被迫调用 `clear_dynamic()` 全清空再重灌，并依赖补丁字段 `allowed_raw` + `reapply_allowed_after_dynamic_change()` 兜底；大量外部第三方 JSON Schema 直接进入模型顶层工具列表，既稀释注意力又击穿 KV Cache。
4. **报错模糊、阶段不清、底层诊断丢失**：
   - `crates/qaqh-tool-core/src/tool_api/error.rs:151-166`（412 行）中 `ToolError` 无法区分失败发生在注册表、策略、参数解码、人工拒批、OS 沙箱还是执行期；`details` 使用裸 `serde_json::Value`（无法直通 V3 零 `serde_json` 线缆）；`source: Option<anyhow::Error>` 在序列化时彻底丢弃，连审计账本也看不到底层根因链。
5. **审计账本缺少端到端因果快照**：
   - `ADR-0047`（`已实施`）已定案 `audit v2`（`crates/qaqh-workspace/src/audit/v2.rs:1-140`）保持独立 append-only 哈希链文件；但当前记录缺少 `parent_session_id`、`turn_id`、`parent_call_id`（PTC 子调用血缘）、`frozen_surface_hash`、`policy_hash` 与产物 `Blob` 引用，也尚未与 V3 `ToolCallStatus::Indeterminate` 对齐。
6. **提示词与工具 Schema 漂移腐烂、KV Cache 在顶部击穿**：
   - `crates/qaqh-agent-runtime/src/session_agent/prompt.rs:13-117`（287 行）仅 3 行核心工程指令，但 `crates/qaqh-skills/src/lib.rs:460-521` 每回合无条件灌入全部 11 个 bundled skills（530 行 / 24,692 字节），包含已退役工具名（`skill_activate`/`exec`/`process`/`journal`/`spy`/`board_*`）与 3 重重复的 `apply_patch` 规则；含 `session_id` 的 `[Environment]` 排在第 27 行，在静态内容之前击穿跨会话/父子前缀缓存；`OS_INFO`/`TOOLS_INFO` 已探测但未接入。
   - `schemars` 将 `///` 开发注释直接投影为 JSON Schema `description`，导致 `apply_patch.rs:34-36`、`task_tools.rs:27`、`qaqh-subagent/src/lib.rs:81,191,227,290` 向模型泄漏 `ADR-0014`/`ADR-0033`/`dsh 同律`/`legacy in-repo` 与已退役 `journal` 引用；且 `ReadArgs`/`EditArgs`/`TodoWriteArgs`/`TodoUpdateArgs` 因 struct 级 `///` 导致 `description` 重复序列化两遍。
7. **同步 `TypedTool::run` 阻塞异步与 PTC 落地**：
   - `crates/qaqh-tool-core/src/tool_api/typed.rs:41-45` 为同步签名，迫使 `crates/qaqh-workspace/src/web.rs:135-165` 手写 `block_in_place` 与临时 tokio runtime；现有 `crates/qaqh-ptc-bun`（未接线生产）强依赖用户本机安装 `bun`、每轮起子进程且绑定串行，迟迟未能正式上线。

---

## 决策（逐条冻结，一句一个可验收动作）

### 一、单源强类型产出与大载荷 Blob 边界
1. **建立封闭强类型事实枚举 `ToolArtifact` 作为工具产出的唯一事实源，物理消灭 v1 `ToolResult` 七层信封**：
   - 所有内置工具返回强类型 `ToolArtifact` 变体（`FileRead` / `FileMutation` / `SearchHits` / `ExecOutput` / `SubagentOp` / `TaskBoardOp` / `WorktreeOp` / `GoalState` / `TodoSnapshot` / `AskCard` / `WebDocument` / `ImageArtifact` / `McpCatalog` / `ControlAck` 等）；
   - 动态外部结果（`mcp_call` 等）统一落入 `ToolArtifact::External { server, tool, payload: ContentRef, preview: String }`，全链路禁止 `serde_json::Value` 穿过 V3 边界。
2. **三端投影统一由 3 个无副作用纯函数从同一 `ToolArtifact` 派生**：
   - `project_model(&ToolArtifact, &OutputBudget, &FoldPolicy) -> ModelToolOutput`（模型消费面）；
   - `project_v3_view(&ToolArtifact) -> V3ToolView`（V3 前端消费面，强类型 `postcard` 直出）；
   - `project_audit(&ToolArtifact) -> AuditArtifactFacts`（审计消费面）。
3. **大输出与图片无损外置内容寻址 Blob，模型投影按预算二次裁剪**：
   - 超过内联阈值的大文本/大 diff（默认 `16 KiB`）与**全部图片原始字节**在工具产出阶段统一落入内容寻址 Blob 存储，`ToolArtifact` 仅持 `ContentRef { content_hash, len, media_type }` + 轻量预览；
   - 前端经 V3 `BlobTransfer` 按需拉取无损原文/原图，审计记录 `content_hash + len` 零拷贝存证，模型投影层按 `OutputBudget` 与折叠策略裁剪并强制附带**精确续读指引**（行号区间、字节偏移或检索参数）。

### 二、准确、强类型、三面分级的错误契约
4. **用强类型 `ToolFailure` 替代模糊错误字符串与裸 `details: Value`**：
   - `ToolFailure` 必须包含显式阶段归属 **`ErrorStage`**（`Registry` / `Policy` / `ArgsDecode` / `Permission` / `Sandbox` / `Scheduler` / `Execution` / `Timeout` / `Cancelled` / `Transport`）、稳定机器码 `ToolErrorCode`、`retryable: bool`、封闭强类型 **`ErrorDetail`** 枚举（如 `FieldViolation` / `TextMismatch` / `PathOutsideWorkspace` / `SandboxBlocked` / `PolicyDenied` / `ProcessExited` / `SkippedAfterFailure` / `McpFault`）、以及面向恢复的 `recovery_hint: Option<String>`。
   - **三面分级可见性**：
     - **模型面**：脱敏后的 `stage + code + 结构化 ErrorDetail + recovery_hint`（严禁泄漏凭据、宿主机敏感路径或内部栈）；
     - **前端面**：强类型错误卡片直接投影，前端零正则/零字符串猜错误；
     - **审计面**：额外持久化 `internal_cause_chain`（底层 `Error` 链与 OS `errno`）供事后深度排障。

### 三、可审计、可追溯与隐私边界（衔接 `ADR-0047`）
5. **恪守 `ADR-0047`（`已实施`）独立 append-only 单写者账本定位，补齐 `audit v2` 端到端因果链**：
   - `audit v2` 每条事件强制补齐因果头：`session_id` / `parent_session_id` / `turn_id` / `call_id` / `parent_call_id`（PTC 子调用 `<parent>:ptc:<seq>` 串链）/ `tool_origin`（Native 或 `Mcp { server, tool }`）/ `frozen_surface_hash` / `policy_hash`。
   - 写与 `Opaque` 工具执行前必落 `AuditKind::ToolIntent` 持久化屏障；终态严格区分 `Rejected`（未执行）/ `Skipped`（波次短路）/ `Succeeded` / `Failed(stage, code)` / `Cancelled` / **`Indeterminate`**（已越过 Intent 屏障但因崩溃、强杀或超取消宽限导致副作用未知）。
   - **隐私红线**：原始参数**永不落明文**（仅记 `args_sha256 + args_bytes`，按需以哈希反查 session 存储）；账本直接记录强类型 `ResourceAccess`（路径 + 前后内容哈希 + 产物 Blob 哈希），`exec_command` 仅记脱敏可执行名与 `workdir`。

### 四、纯血 `AsyncTool` Trait 与三态 `ResourceScope`
6. **引入 `AsyncTool` Trait，工具自声明全部元数据并物理删除 5 张分散旁表**：
   - 每个工具经 `fn spec(&self) -> ToolSpec` 一处声明名称、领域分组 `ToolDomain`、电报体描述（≤220 字符）、`routing_hint`（1 行“痛点→工具”提示，直供系统提示词自动生成）、权限类别、风险档、并发与能力位 `ToolCapabilities`、`OutputBudget` 与超时；
   - 物理删除 `tool_capabilities.rs` 硬编码表、`display_projectors` 旁表、`tool_side_fold.rs` 硬编码名匹配与 `finalize_req` 硬编码统计分支。
7. **强制工具从强类型 `Self::Args` 声明三态 `ResourceScope`，物理消灭裸 JSON 路径猜测**：
   - `ResourceScope::None`（纯内存/只读元工具）；
   - `ResourceScope::Declared(Vec<ResourceAccess>)`（静态精确可知：`ReadPath` / `WritePath` / `DeletePath` / `NetworkHost`，统一驱动安全围栏、审批卡、写冲突检测与审计前后哈希）；
   - `ResourceScope::Opaque(OpaqueBoundary)`（`WorkspaceExec(workdir)` / `ExternalMcp(server)` / `ProgrammaticSubcalls`）：类型系统强制升级为**独占调度 + OS 沙箱/审批围栏 + 审计显式标 `Opaque`**，编译期杜绝将未知副作用误当无副作用。

### 五、首回合冻结 100% Native 工具面 + 动态 MCP 双网关
8. **顶层工具面永久保持 100% Native、强类型、首回合发出即冻结**：
   - 后端维护权威 Native 工具列表（供前端 V3 `ToolCatalog` 在会话首条消息发出前展示与勾选）；
   - **会话首条消息发出后，本会话的 Native 工具面与 Schema 永久冻结、不再变更**（`frozen_surface_hash` 入审计与快照），彻底保证 KV Cache 前缀稳定并消灭运行期工具面漂移；
   - 策略求值严格 **Fail-Closed**：自定义白名单中出现未匹配/旧工具名绝不回退全放行，而是严格不放行并产出结构化 `PolicyDiagnostic`；物理删除 `allowed_raw` 与 `reapply_allowed_after_dynamic_change()`。
9. **外部 MCP 收口为动态双 Native 网关工具（`mcp_list` + `mcp_call`）+ Server 级授权**：
   - 外部 MCP Server 的完整第三方 JSON Schema **不再混挂进模型顶层工具组**，顶层仅冻结 `mcp_list` 与 `mcp_call` 两个干净稳定的 Native 工具；
   - `mcp_list(server?, query?)` 每次调用实时刷新各已授权 Server 的最新工具清单与调用规则；
   - `mcp_call(server, tool, args)` 调用前 Fail-Closed 校验 `(server, tool)` 是否在最新已授权清单内并过参数与权限闸门，审计精确记录 `(server, tool, args_sha256)` 且资源边界固定为 `ResourceScope::Opaque(ExternalMcp(server))`；
   - 物理删除旧 `ToolManager` 中的 `clear_dynamic()` / `register_dynamic()` / `dynamic_dispatches` 整套动态 Schema 挂载状态机。

### 六、确定性波次调度与 Code Mode v2（`oxc + rquickjs`）接缝
10. **在独立 `ToolDispatcher` 中落地确定性波次并发调度**：
    - 同一回合 Direct Native 批量调用按声明顺序切分波次：相邻 `Parallel` 只读合并并发（单条失败不中断同波只读）；写工具与 `Opaque`/`Exclusive` 按声明序收敛（`Opaque` 始终独占）；
    - **写/独占失败短路**：一旦某次写或独占调用失败/拒批/取消，同批排在其后的写与 `Opaque` 工具自动短路，返回 `ToolFailure { stage: Scheduler, code: skipped_after_prior_failure, detail: SkippedAfterFailure { cause_call_id } }` 并入审计。
11. **为 Code Mode v2（PTC）冻结 `oxc + rquickjs` 架构接缝（供并行专题设计与后续落地）**：
    - 默认内嵌引擎定调为 **`oxc`（纯 Rust 剥除/转译标准 TS，语法错直接映射 `ArgsDecode` 行列号 `ToolFailure`）+ `rquickjs`（内嵌 `quickjs-ng` `AsyncRuntime`，完整 ES2023 零伤模型先验，零外部 Node/Bun 依赖）**；
    - 沙箱硬约束：默认零环境权限（无 `fs`/`net`/`env`/`process`），启用 `set_memory_limit`（**禁开 `rust-alloc` feature**）+ `set_max_stack_size` + `set_interrupt_handler`（死循环不可捕获硬终止），采用 **`FunctionBody` + 显式跨轮 `state` 槽**（避免纯 REPL `const` 撞名坑，支持 `reset: true` 与 `handoff`/OOM 自动清空）；
    - **错误与自主规划接缝**：脚本内 `await tools.xxx(args)` 经 `ToolDispatcher` 异步桥接（支持 `Promise.all`/`Promise.allSettled` 并发与审批挂起），子调用 id `<parent_call_id>:ptc:<seq>` 入 `audit v2`；失败抛出携带完整强类型 `ToolFailure`（`stage`/`code`/`retryable`/`detail`/`hint`）的 `ToolCallError`，由模型在脚本中用 `try/catch` + `if` 分支自主决定“立即中止”还是“无关错误捕获后继续落盘”。

### 七、提示词与 Schema 单源防腐守卫
12. **系统提示词与工具 Schema 纳入机器守卫，消除幽灵工具与注释泄漏**：
    - `session_agent/prompt.rs` 静态前缀与动态尾缀物理分离（`[Environment]`、`OS_INFO`/`TOOLS_INFO`、`cwd`、`widgets_dir`、`AGENTS.md` 统一下沉至静态缓存边界之后）；
    - 清理 11 个 bundled skills 中的已退役工具名与重复段，`qaqh-host-env`/`qaqh-mcp` 回归按需目录懒加载；工具“痛点→工具”路由表直接由冻结工具面的 `ToolSpec.routing_hint` 自动生成；
    - CI 强制守卫：① `Args` struct 与内嵌 enum 禁止 `///`（杜绝双份 `description` 与内部 `ADR-`/`dsh`/`legacy` 注释泄漏）；② 系统提示词提及的每个工具名必在冻结注册表内；③ 单工具 `description` 控在电报体长度红线（≤280 字符）内。

---

## 被否选项（防止反复重提）

1. **继续在旧 `ToolManager` 上打补丁（保留 `Mutex<ToolManager>` + `ToolResult` v1 + `allowed_raw`）**：职责已严重缠绕且含 Fail-Open 缺陷，无法支撑 `AsyncTool` 并发调度与 V3 单源零 `Value` 契约，违背宪法 #1/#2。
2. **各工具保持开放自由 `Output` struct，继续由工具各自手拼模型文本与前端展示**：无法从类型系统保证三端语义一致，且每次改 UI 卡片都要改 20+ 工具实现，无法直通 V3 `postcard`。
3. **继续将外部 MCP Server 的全部第三方 JSON Schema 混挂进模型顶层工具列表**：会造成工具数轻易突破 30–50 的选型退化悬崖、中途刷新击穿 KV Cache、且迫使后端维护复杂的动态卸载/重放白名单状态机。
4. **在 `audit v2` 账本中直接落盘参数明文（哪怕带正则脱敏）**：正则脱敏永远存在漏网凭据风险；坚守“结构化 `ResourceAccess` + `args_sha256` 关联 session 存储”才能兼顾隐私底线与完整可追溯。
5. **对 `exec_command` 做静态 shell AST 路径解析以伪装成 `ResourceScope::Declared`**：面对变量展开、管道、子脚本必然不完备，会产生虚假安全感；必须诚实标为 `ResourceScope::Opaque`。
6. **Code Mode 押宝不成熟的纯 Rust 受限 TS/Python 子集解释器（如正则为 no-op 的 `zapcode` 或 Python 子集 `monty`）或重型 `deno_core`（V8）**：受限语言子集严重折磨大模型先验，V8 则使二进制膨胀 30–50 MB 且拖垮 8 GiB 宿主机编译；`oxc + rquickjs` 是体积、性能、完整 ES2023 先验与沙箱可控性的最优均衡解。
7. **允许会话发出首条消息后再中途修改 Native 工具勾选面**：中途增删顶层工具声明会击穿前缀 KV Cache、制造历史轨迹与工具面错位，收益为负；需换工具面应新开或 `handoff` 会话。
8. **Code Mode 采用无作用域隔离的裸顶层 `REPL`**：多轮 `const`/`let` 重声明频发 `SyntaxError`，远不如 `FunctionBody` + 显式跨轮 `state` 槽干净可靠。

---

## 后果

- **正面收益**：
  - 前后端、模型、审计四端围绕同一份 `ToolArtifact` / `ToolFailure` / `FrozenToolSurface` 运转，结构性消除漂移与模糊报错；
  - 顶层工具面永久 100% Native 且首回合冻结，叠加静态前缀重排后，跨回合/父子/handoff KV Cache 命中率与中弱模型工具遵循率同步大幅提升；
  - 彻底清除 `manager.rs`（1,838 行）与 v1 `tool_result.rs`（1,008 行）历史包袱，且不增加 `session_loop.rs`（2,773 行）行数（宪法 #8）。
- **代价与约束**：
  - 新增 `ToolArtifact` / `ErrorDetail` 封闭枚举后，未来新增全新内置展示卡片形态需在 `qaqh-tool-core` + `qaqh-ringing-v3` 同步加变体（换取编译期全覆盖 `match` 校验）；
  - 消费端（`../qaqh-gpui`）需同步消费 V3 升级后的强类型 `ToolCallView` 与首回合冻结提示（伴随 `PROTOCOL_FINGERPRINT` 自动递增，严格同版 Fail-Closed）；
  - `rquickjs`（`quickjs-ng`）引入 C 编译单元，需在桌面三端 CI 验证（本仓已有 `aws-lc-rs` C 工具链经验，`qaqh-ffi`/`qaqh-harmony-napi` 用 feature 门控）。

---

## 落地清单（对应 `docs/v4.9-4.11/V4_9_EXECUTION_PLAN.md`）

- [x] `P4-0`：提示词清腐、KV Cache 静态/动态边界重排、`OS_INFO`/`TOOLS_INFO` 接入、Schema 注释泄漏清理 + 3 条机器防腐守卫
- [x] `P4-1`：`qaqh-tool-core` 冻结 `AsyncTool` / `ToolArtifact` / `ToolFailure` / `ResourceScope` / `FrozenToolSurface` 与策略格（全内存单测 + 红→绿反证）
- [x] `P4-2`：动态 MCP 双 Native 网关（`mcp_list` + `mcp_call`）+ `audit v2` 因果头/`Indeterminate`/`ResourceAccess` 升级（P4-4 补齐 `tool_hosts::v2_tools` 生产接线缺口）
- [x] `P4-3`：全量内置工具迁入 `AsyncTool` + 独立 `ToolDispatcher` 波次并发调度 + V3 视图/错误卡片对接
- [x] `P4-4`：物理处决旧 `ToolManager`、v1 `ToolResult` 工具侧引用、5 张硬编码旁表与动态 Schema 挂载状态机（`rg == 0` 门禁通过；`qaqh-mcp` projection/resources/call_path 整文件删除，bridge 收口三入口，投影代数游标全链删除）
- [x] `P4-C`（并行专题）：小模型完成 Code Mode v2（`oxc + rquickjs`）细化设计与最小 PoC（含 OOM/死循环中断/`ToolCallError` `if` 线/审批挂起验证）

### 未验范围与收口边界（如实登记，P4-4 整备验收时点）

1. **P4-4 二次整备已补齐并实测通过项**：
   - `SubagentSpawned` effect（`SubagentOp::task_text` → `ToolEffect::SubagentSpawned`）、`ExecOutput.yielded` → `ToolCallOutcome::Yielded`、`FileMutation`（非 `Preview`）→ `CodeDeltaRecord`；
   - `project_model` 对 `SearchHits` / `WebDocument` / `McpCatalog` / `SkillListing` / `TodoSnapshot` 的高保真模型消费输出与 `&spec.output_budget` 接通、`todo_host_isolation` 恢复任务标题断言；
   - `ModelToolFailure::model_text()` 物理剔除 `internal_cause_chain`（审计面仍保留 `audit_text()`）、`ToolResult::error_with` 保留真实 `failure_v2.code`、`CausalMeta`（`turn_id`/`frozen_surface_hash`/`policy_hash`/`ToolOrigin::Mcp`/`artifact_blobs`/`resources`/`TerminalState::Skipped`）；
   - 同步重操作工具（`file-tools`/`process-tools`/`gitx`/`subagent`/`workspace::v2`/`WebFetchTool`）通过 `spawn_blocking_tool` / `spawn_blocking` 隔离出 Tokio worker，`web.rs` 物理删除 `block_in_place`；
   - `ToolManager::set_allowed` 对非空全未知名列表 Fail-Closed 收敛为 `Some(vec![])`、`mcp_list` 触发 `refresh_tools_cache().await` + `compact_param_rules`；
   - `qaqh-agent-runtime` 拆分 `tool_exec_host.rs` + `tool_surface.rs`（`tool_job.rs` 非测试代码 `< 1,000` 行，`effective_allowlist` 交集 Fail-Closed）与 `tool_batch.rs`（连续只读 `JoinSet` 真并发波次 + 写/独占失败短路并记录 `Skipped`，`session_loop.rs` 净行数为负）；
   - 控制面 `set_tool_mode` 与 `patch_session_settings(tools)` 在 `turn_count > 0` 或已冻结时于写库前 Fail-Closed 拒绝；Guard ③ 收编 `qaqh-gitx` worktree 5 工具。
2. **明确推迟至 `v4.10` 的边界**（与用户确认一致，避免提前耦合行将拆除的旧契约层）：
   - `V3ToolView` / `ToolFailureView` 尚未接入 `qaqh-ringing-v3` 线缆与 `v3_bridge/projection`；将在 `v4.10` 物理删除 `qaqh-ringing-contract`、`v3_bridge/projection` 与 `qaqh-types/src/tool_result.rs` 时一次接通 V3。
3. `apply_patch_engine_scenarios::015_failure_after_partial_success_leaves_changes` 在 Linux 先在失败：引擎/夹具/harness 自 main 零改动，属 Windows-only 历史覆盖在 Linux 暴露，非 P4-4 引入。
4. `qaqh-process-tools` tty stdout ANSI 断言按 pty 设计注释修正：原断言与 pty stdout（原始 ANSI 直通）的实现互斥，Windows `cfg(unix)` 跳过从未暴露该矛盾；Linux 首跑按设计语义改写。
5. v2 调度下 `exec_session` 实时 `exec_progress` 不再经 v1 的 `progress_tx` 注入，改走 `exec_host` 直传（tool_job 内 `exec_progress: None`）；桌面端 live-progress UI 消费方将在 `v4.11` 端到端桌面联调验证。
6. `qaqh-runtime` authorization 3 个 exec 分类测试平台中立化（硬编码 WindowsToken → `platform_enforcing_backend()`），会话历史门禁断言按 2026-10 门禁收窄更新。
7. `qaqh-types/src/tool_result.rs` 保留为只读壳（session_loop/store/owner/v3_bridge/gate 仍消费）；`v4.10` 清零清单已登记（执行链绝不回流）。
8. `qaqh-daemon::v3_server::guard_02` PTY 回显 P99 延迟红线（16.6ms）在本 Linux 环境先在时序敏感失败：`v3_server` 自 main 零改动，非 P4-4 引入。
9. `qaqh-file-tools` test_wire 桥（`wire_of_with_display`）保留为测试替身语义；v2 生产模型面走 artifact 投影。
10. `../qaqh-gpui` 桌面端对新 `ToolCallView` 与首回合工具面板锁定的 UI 联调将在 `v4.10` / `v4.11` 完成。
