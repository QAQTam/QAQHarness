# QAQHarness `v4.9`（`P4-0` ~ `P4-4` + `P4-C`）执行方案：纯血 `AsyncTool` 工具架构重构与 Code Mode v2 接缝

> **基线时间**：2026-11-28 · **代码基线**：`main @ f2d94487`（`version = 4.8.0`，`v4.8` 已物理清零 RingingV2 旧栈）  
> **最高约束**：[AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）· [ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md)（状态：`已采纳（未实施）`）· [ADR-0045](../adr/0045-core-vocab-tool-mode-and-catalog.md)（状态：`已采纳并实施`）· [ADR-0047](../adr/0047-audit-and-journal-consolidation.md)（状态：`已实施`）· [ADR-0046](../adr/0046-native-structured-visualization-no-webview.md)（状态：`已采纳 · 未实施`，排期 `v4.10`）  
> **定位**：12 月前桌面封板冲刺第二刀（紧承 `v4.8` 清场，先于 `v4.10` `SessionLoop` 状态机拆解与新 SQLite）——彻底完成工具侧 Trait 化、单源强类型产出、准确错误契约、可审计因果链、首回合冻结 Native 工具面与动态 MCP 双网关，并为小模型并行设计 **Code Mode v2（`oxc + rquickjs`）** 冻结零漂移接口。

---

## 一、明确范围边界（做与不做）

- **本版本必做**：
  1. **提示词与 Schema 止血防腐（`P4-0`）**：清剿 11 个 bundled skills 中的已退役工具名与 3 重重复，重排 `prompt.rs` 静态/动态边界修复跨会话 KV Cache 击穿，接通 `OS_INFO`/`TOOLS_INFO`，清零 `schemars` 泄漏的内部 `///` 开发注释与双份 `description`，立 3 条 CI 机器守卫；
  2. **新工具核心契约冻结（`P4-1`）**：在 `qaqh-tool-core` 冻结 `AsyncTool`、`ToolSpec`（含 `routing_hint`/`capabilities`/`output_budget`）、封闭强类型 `ToolArtifact` + Blob 外置边界 + 三端纯投影、`ToolFailure(ErrorStage + ErrorDetail)`、三态 `ResourceScope` 与首回合冻结 `FrozenToolSurface` + 严格 Fail-Closed 策略格；
  3. **动态 MCP 双 Native 网关 + `audit v2` 因果链升级（`P4-2`）**：用 `mcp_list` + `mcp_call` + Server 级授权取代外部 MCP 完整 Schema 混挂顶层；按 `ADR-0047` 保持 `audit v2` 独立单写者文件账本，补齐端到端因果头、`ToolIntent`→`Indeterminate` 闭环与强类型 `ResourceAccess`（参数坚守只记 `sha256` 不落明文）；
  4. **全量内置工具 `AsyncTool` 化 + 确定性波次调度器 + V3 投影对接（`P4-3`）**：全部内置工具迁入 `AsyncTool`（自声明 `spec()` 与 `resources()`），上线独立 `ToolDispatcher` 波次并发调度（只读并发、写/`Opaque` 收敛、写/独占失败短路后续副作用），接入 V3 `ToolCallView` 强类型视图/错误卡与首回合冻结面；
  5. **物理处决旧 `ToolManager` 与 v1 `ToolResult` 工具侧七层信封（`P4-4`）**：同窗删除 `manager.rs`（1,838 行）、`tool_capabilities.rs`（225 行硬编码表）、`display_projectors`、`allowed_raw`、裸 JSON 路径猜测函数与动态 Schema 挂载状态机；
  6. **并行专题包（`P4-C` · 小模型可独立领跑）**：基于 `ADR-0049` 冻结的 `ToolArtifact` / `ToolFailure` / `ToolDispatcher` 契约，设计并 PoC 验证基于 **`oxc + rquickjs`** 的 **Code Mode v2**（含 `ToolCallError` `if` 线错误编排、跨轮 `state` 槽与并发审批时序）。

- **本版本明确不做（锁定 `v4.10` / `27.0.0`）**：
  - 不重写 `session_loop.rs`（现 2,773 行，本版本严格执行宪法 #8 **净行数 `≤ 0`**，只允许薄调用接线）、`store.rs`、`owner.rs` 与 SQLite 存储格式（锁定 `v4.10`）；
  - 不在 `v4.9` 提前物理删除被 `SessionLoop`/`SessionOwner`/`v3_bridge` 消费的 `qaqh-ringing-contract`（锁定 `v4.10`）；
  - 不实施 `ADR-0046` 原生结构化可视化渲染器（锁定 `v4.10`；`visualize` 仅按既有工具语义迁入 `AsyncTool`）；
  - 不动 `qaqh-ffi` / `qaqh-harmony-napi`（保持在根 `Cargo.toml` `exclude`，锁定 `27.0.0`）；
  - 不收编 `audit v2` / `JOURNAL_IO` 进 SQLite（`ADR-0047` 已永久定案不做）。

---

## 二、执行顺序与宿主机资源纪律（Strict Sequential DAG）

- **宿主机资源红线（宪法 #14）**：坚持**单活跃平级 worktree**（`../qaqh-wt-v4.9-*`），共享 `CARGO_TARGET_DIR`，精准 `cargo test -j2 -p <涉及 crate>` 验证，严禁在 8 GiB 宿主机频繁全仓 `--release`；全仓禁 `git checkout`，统一用 `git worktree` / `git switch` / `git restore`（宪法 #15）。
- **主线切片严格串行（`P4-0` → `P4-1` → `P4-2` → `P4-3` → `P4-4`）**；**`P4-C`（小模型 Code Mode v2 设计与独立 PoC）** 可在 `P4-1` 契约冻结后即刻并行推进，互不撞车。

```mermaid
flowchart TD
    S0["基线: main @ f2d94487 (v4.8.0 · 纯V3单栈)"] --> P40["P4-0: 提示词清腐 + KV Cache边界 + Schema洁癖守卫"]
    P40 --> P41["P4-1: qaqh-tool-core v4.9 契约冻结\n(AsyncTool / ToolArtifact / ToolFailure / ResourceScope / FrozenSurface)"]
    P41 --> P42["P4-2: 动态 MCP 双网关 (mcp_list/mcp_call) + audit v2 因果链升级"]
    P42 --> P43["P4-3: 全量内置工具 AsyncTool 化 + 波次调度器 ToolDispatcher + V3 对接"]
    P43 --> P44["P4-4: 物理处决旧 ToolManager / v1 ToolResult 信封 / 5张旁表 (rg==0)"]
    P41 -.->|"契约冻结后可由小模型并行推进"| P4C["P4-C (小模型专题): Code Mode v2 (oxc + rquickjs)\n设计与独立 PoC (if线容错 / state槽 / OOM+中断反证)"]
```

---

## 三、主线切片精确施工卡

### 0. `P4-0` — 提示词清腐、KV Cache 边界重排与 Schema 洁癖守卫
- **Worktree & 分支**：`../qaqh-wt-v4.9-p4-0` · `refactor/v4.9-p4-0-prompt-and-schema-hygiene`
- **宪法与 ADR 依据**：宪法 #1、#2、#12 · [ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md) §决策七。
- **改动目标**：
  1. **清理 `crates/qaqh-skills/assets/bundled/` 腐烂与重复**：
     - 物理删除过时/全重复的 6 个 bundled skills（`qaqh-core`/`qaqh-tools`/`qaqh-recovery`/`qaqh-manual`/`qaqh-subagent`/`qaqh-apply-patch`），彻底清零 `skill_activate`/`skill_resource`/`skill_release`/`exec`/`process`/`journal`/`spy`/`board_*` 幽灵引用；
     - 将 `qaqh-host-env`、`qaqh-mcp` 改为仅在 `<available_skills>` 暴露一行元数据的**真按需懒加载**（不再启动灌入全文）；`qaqh-ask`/`qaqh-exec` 精简为门控微块；`qaqh-visualize` 仅在 `visualize` 在场时保留目录项。
  2. **重塑 `crates/qaqh-agent-runtime/src/session_agent/prompt.rs`（287 行）**：
     - 结构重排为：**Layer 0 静态核心前缀**（代码风格 4 铁律 + 思考执行 5 步闭环 + 统一精炼英文输出规范）→ **Layer 1 模型分层增量槽（`PromptTier`: `Frontier`/`Balanced`/`Guided`）** → **Layer 2 工具门控路由表**（仅列 `spec.tools` 真实在场工具的“痛点→工具”一行映射，覆盖 `copy_range`/`read` 8 路批量/`worktree_*`/`todo_write`/`ask`/`handoff`）→ **KV Cache 静态/动态硬边界** → **Layer 3 动态会话尾缀**（`OS_INFO`/`TOOLS_INFO` 正式接通、`workspace`、`widgets_dir`、`AGENTS.md`）。
  3. **清理工具 Schema 内部注释泄漏与双份 `description`**：
     - 将 `apply_patch.rs:34-36,50`、`task_tools.rs:27`、`qaqh-subagent/src/lib.rs:81,191,227,290`、`grep_tool.rs:43` 等处的内部开发备注由 `///` 改为 `//`，清除 `ADR-`/`dsh`/`同律`/`legacy`/`journal` 泄漏；
     - 去掉 `ReadArgs`/`EditArgs`/`TodoWriteArgs`/`TodoUpdateArgs` 等 struct 级 `///`，消除 `parameters.description` 与外层 `function.description` 重复；
     - 优化 `copy_range`、`confirm_apply`、`read`、`glob` 的电报体描述，压薄 `exec_command`/`write_stdin`/`handoff`/`update_goal` 散文复述。
- **红→绿反证与硬验收门禁**：
  - 守卫 ① **零幽灵工具**：扫描 `system_prompt(...)` 提及的工具名全部存在于 `spec.tools`；
  - 守卫 ② **KV Cache 静态前缀一致**：不同 `session_id` + 不同 `cwd` 生成的提示词在 `[Environment]` 之前**逐字节相等**；
  - 守卫 ③ **Schema 洁癖闸**（加进 `crates/qaqh-runtime/tests/tool_surface_schema_shape.rs`）：全部注册工具 `description` + `parameters` 不含 `ADR-|dsh|同律|legacy|in-repo|serde|journal|\[\`.*\`\]`；全部 `parameters.get("description").is_none()`；单工具 `description` ≤ 280 字符（显式豁免表须标注理由）；
  - `cargo test -j2 -p qaqh-skills -p qaqh-file-tools -p qaqh-process-tools -p qaqh-subagent -p qaqh-workspace -p qaqh-agent-runtime -p qaqh-runtime` 全绿。

---

### 1. `P4-1` — `qaqh-tool-core` `v4.9` 契约冻结（纯内核与内存自闭环）
- **Worktree & 分支**：`../qaqh-wt-v4.9-p4-1` · `feat/v4.9-p4-1-tool-core-v2-contracts`
- **宪法与 ADR 依据**：宪法 #1、#3、#6 · [ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md) §决策一至五。
- **改动目标**（新增模块落独立文件，不膨胀旧文件）：
  1. 定义 **`AsyncTool`** 与类型擦除接口 **`ErasedAsyncTool`**（原生 `Pin<Box<dyn Future + Send>>`），配合 **`ToolSpec`**（含 `ToolDomain`、`routing_hint`、`capabilities`、`output_budget`、`default_timeout`）；
  2. 定义封闭强类型事实枚举 **`ToolArtifact`**（覆盖全部内置工具域 + `External { server, tool, payload: ContentRef, preview }`）与大载荷 **Blob 外置边界抽象**（`ArtifactBlobStore` trait，超 `16 KiB` 文本/diff 与全量图片转 `ContentRef`）+ 3 个纯投影函数 `project_model` / `project_v3_view` / `project_audit`；
  3. 定义准确错误契约 **`ToolFailure`**（`ErrorStage` 10 阶段闭集 + `ToolErrorCode` + `retryable` + 封闭强类型 **`ErrorDetail`** + `recovery_hint` + 仅审计可见的 `internal_cause_chain`）与三面分级投影；
  4. 定义三态 **`ResourceScope`**（`None` / `Declared(Vec<ResourceAccess>)` / `Opaque(OpaqueBoundary)`）；
  5. 定义 **`NativeToolRegistry`**（不可变 `Arc<RegistrySnapshot>`）与 **`EffectiveToolPolicy` → `FrozenToolSurface`** 纯函数求解器：
     - 支持前端首回合前按权威 Native 列表勾选；
     - `freeze()` 一旦执行产出不可变 `FrozenToolSurface`（带 `frozen_surface_hash: [u8; 32]` 与 `policy_hash: [u8; 32]`），后续不可原地修改；
     - 严格 Fail-Closed：自定义白名单全未匹配返回空工具集 + `Vec<PolicyDiagnostic>`，绝不回退全放行。
- **红→绿反证与硬验收门禁**：
  - 全部 5 组不变量单测：大载荷自动落 Blob 且模型侧截断附续读指引而前端/审计持完整 `ContentRef`；`ToolFailure` 脱敏投影不泄漏 `internal_cause_chain`；`ResourceScope::Opaque` 强制判定独占；`Custom` 白名单含未知旧名严格 Fail-Closed 产出诊断；`ToolArtifact` 与 `ToolFailure` 投影结果 0 `serde_json::Value`；
  - `cargo test -j2 -p qaqh-tool-core -p qaqh-core-vocab` + `clippy` 全绿。

---

### 2. `P4-2` — 动态 MCP 双 Native 网关（`mcp_list` + `mcp_call`）+ `audit v2` 因果链升级
- **Worktree & 分支**：`../qaqh-wt-v4.9-p4-2` · `feat/v4.9-p4-2-mcp-gateway-and-audit-trace`
- **宪法与 ADR 依据**：[ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md) §决策三、§决策五 · [ADR-0047](../adr/0047-audit-and-journal-consolidation.md)（`已实施`）。
- **改动目标**：
  1. 实现两个纯血 Native `AsyncTool`：
     - **`mcp_list`**：`ResourceScope::None`、`Concurrency::Parallel`；每次调用实时拉取/刷新已授权 MCP Server 的最新工具清单与紧凑参数规则，产出 `ToolArtifact::McpCatalog`；
     - **`mcp_call`**：`ResourceScope::Opaque(OpaqueBoundary::ExternalMcp { server })`、`Concurrency::Exclusive`；调用前 Fail-Closed 校验 `(server, tool)` 是否在已授权且存在的最新清单内，走权限审批与超时取消，产出 `ToolArtifact::External` 或精确 `ToolFailure { stage: Transport | Execution | Policy, detail: McpFault { .. } }`；
  2. 升级 `crates/qaqh-workspace/src/audit/v2.rs`（坚守独立 append-only 单写者哈希链，不进 SQLite）：
     - 补齐因果头：`parent_session_id`、`turn_id`、`parent_call_id`、`tool_origin`、`frozen_surface_hash`、`policy_hash`、`artifact_blobs`；
     - 写/`Opaque` 工具执行前写 `ToolIntent` 屏障，终态完整落账 `Rejected`/`Skipped`/`Succeeded`/`Failed(stage, code, cause_chain)`/`Cancelled`/`Indeterminate`；
     - 持久化强类型 `ResourceAccess`（路径 + 前后内容哈希）与脱敏 `exec` 命令名/`workdir`，**严格断言原始参数明文 0 落盘**；
     - 保持 `verify_ledger` 哈希链校验全绿（兼容老记录读或按新 schema 字段显式演进）。
- **红→绿反证与硬验收门禁**：
  - 未授权 Server / 不存在的上游工具名调 `mcp_call` 必返精确 `PolicyDenied` / `McpFault` 且记 `ToolRejected`；
  - 模拟崩溃/超时超宽限验证 `ToolIntent` → `Indeterminate` 落账，且构造含 `sk-secret-token` 参数的调用断言 `v2.jsonl` 原文扫描 0 命中；
  - `cargo test -j2 -p qaqh-mcp -p qaqh-workspace -p qaqh-tool-core` 全绿。

---

### 3. `P4-3` — 全量内置工具 `AsyncTool` 化 + 波次并发调度器 + V3 冻结面/视图对接
- **Worktree & 分支**：`../qaqh-wt-v4.9-p4-3` · `feat/v4.9-p4-3-async-tools-and-wave-dispatcher`
- **宪法与 ADR 依据**：宪法 #5、#8 · [ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md) §决策四至六。
- **改动目标**：
  1. 逐域将全部内置工具迁至 `AsyncTool`（各工具自带 `spec()` + `resources()`）：
     - `qaqh-file-tools`：`read` / `glob` / `grep` / `edit` / `write` / `apply_patch` / `copy_range` / `delete` / `confirm_apply` / `read_image`；
     - `qaqh-process-tools`：`exec_command` / `write_stdin`（`ResourceScope::Opaque(WorkspaceExec)`）；
     - `qaqh-gitx`：`worktree_{list,create,bind,unbind,remove}`；
     - `qaqh-subagent`：`spawn_subagent` / `send_message` / `wait_agent` / `list_agents` / `interrupt_agent` / `task_*` / `create_goal` / `update_goal` / `get_goal`；
     - `qaqh-workspace`：`web_fetch` / `search`（**物理删掉 `web.rs` 的 `block_in_place` 与手写临时 tokio runtime**）、`ask`、`todo_write` / `todo_update`、`skill_list`、`visualize`、`mcp_list`、`mcp_call`；
     - 控制面工具：`handoff`、`session_title` 统一纳入 `ToolDomain::ControlPlane`。
  2. 实现独立并发调度器 **`ToolDispatcher`**（替代 `prepare_req` / `finalize_req`）：
     - 按模型声明序切分确定性波次：相邻 `Parallel` 只读真异步并发执行（单条失败不中断同波只读）；写工具与 `Opaque`/`Exclusive` 按序收敛（`Opaque` 独占）；
     - **写/独占失败短路**：前序写或独占工具失败/拒批/取消时，同批后续写与 `Opaque` 工具立即短路返回 `ToolFailure { stage: Scheduler, code: skipped_after_prior_failure, detail: SkippedAfterFailure { cause_call_id } }` 并写审计 `Skipped`；
     - 取消令牌统一使用 `tokio_util::sync::CancellationToken`。
  3. **对接会话冻结面、提示词与 V3 线缆**：
     - 会话发出首条消息时冻结 `FrozenToolSurface`（前端首回合前按 V3 `ToolCatalog` 勾选，首回合后锁只读）；
     - `prompt.rs` Layer 2 路由表直接消费 `FrozenToolSurface::prompt_routing_entries()`；
     - `qaqh-ringing-v3` 的 `ToolCallView` 补入强类型 `V3ToolView` 与 `ToolFailureView`（纯 `postcard`，0 `serde_json`），`session_loop.rs` 仅做薄调用替换且**净行数 `≤ 0`**。
- **红→绿反证与硬验收门禁**：
  - 真并发反证：同批 4 个 `Parallel` 异步读工具（各 `sleep 100ms`）总耗时显著 `< 250ms`；
  - 短路反证：同批 `[read(ok), read(missing), edit(bad_match), edit(b), exec_command("cargo test")]` → 两条 `read` 均独立完成、`edit(bad_match)` 报精确 `TextMismatch`、后续 `edit(b)` 与 `exec_command` 全部短路报 `skipped_after_prior_failure` 且携带 `edit(bad_match)` 的 `call_id`；
  - 首回合冻结反证：发出首条消息后再调用修改工具勾选的 RPC 必被 Fail-Closed 拒绝；
  - `git diff --numstat origin/main -- crates/qaqh-agent-runtime/src/session_loop.rs` 净行数 `≤ 0`；
  - `cargo test -j2 -p qaqh-tool-core -p qaqh-file-tools -p qaqh-process-tools -p qaqh-gitx -p qaqh-subagent -p qaqh-workspace -p qaqh-ringing-v3 -p qaqh-agent-runtime -p qaqh-runtime` 全绿。

---

### 4. `P4-4` — 物理处决旧 `ToolManager`、5 张硬编码旁表与 v1 `ToolResult` 工具侧遗留
- **Worktree & 分支**：`../qaqh-wt-v4.9-p4-4` · `refactor/v4.9-p4-4-demolish-legacy-tool-manager`
- **宪法与 ADR 依据**：宪法 #2（零兼容层一次性清剿）、#8 · [ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md)。
- **物理删除清单（`git rm` / 删净不留空壳）**：
  1. 删除旧 `crates/qaqh-workspace/src/manager.rs`（1,838 行）中的上帝 `ToolManager`、`clear_dynamic`、`register_dynamic`、`dynamic_dispatches`、`allowed_raw`、`reapply_allowed_after_dynamic_change`、`display_projectors`、`extract_files_affected`、`is_path_in_workspace` 与旧 `prepare_req`/`finalize_req`；
  2. 删除 `crates/qaqh-tool-core/src/tool_capabilities.rs`（225 行硬编码表）；
  3. 删除 `crates/qaqh-tool-core/src/tool_api/typed.rs` 旧同步 `TypedTool` / `TypedToolAdapter` 与 `ToolOutcome::to_tool_result()` 兼容出口；
  4. 删除 `crates/qaqh-workspace/src/tool_side_fold.rs` 硬编码工具名 `match`；
  5. 若 `qaqh-types/src/tool_result.rs` 已无任何 `v4.10` 遗留调用方则同窗物理删除；若尚有 `qaqh-session`/`v3_bridge` 历史回放引用，则强制隔离至只读兼容壳并登记 `v4.10` 清零清单（绝不回流工具执行链）；
  6. 推进根 `Cargo.toml` 版本至 `4.9.0`，同步更新 `ADR-0049` 与 `docs/adr/README.md` 状态为 `已采纳并实施`。
- **硬验收门禁**：
  ```bash
  ! rg -n 'reapply_allowed_after_dynamic_change|clear_dynamic|register_dynamic|builtin_capabilities|TypedToolAdapter|display_projectors' \
    crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
  ```
  - `cargo check -j2 --workspace --all-targets` 0 错；
  - `cargo tree -p qaqh-core-vocab -p qaqh-ringing-v3 -e normal,build -i serde_json` 输出为空；
  - 受影响全链 crate 定向测试 + `v3_server` / `v3_bridge` 集成测试全绿。

---

## 四、并行专题包：`P4-C` — 给小模型的 Code Mode v2（`oxc + rquickjs`）设计与 PoC 任务卡

> **触发时机**：`P4-1` 契约冻结即可并行启动，**不阻塞 `P4-2`~`P4-4`**。  
> **设计输入唯一真相源**：[ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md) §决策六 + 现有 [qaqh-ptc-core](../../crates/qaqh-ptc-core/src/lib.rs) + [qaqh-ptc-sdk](../../crates/qaqh-ptc-sdk/src/lib.rs) + [qaqh-ptc-tools](../../crates/qaqh-ptc-tools/src/lib.rs)。

### 4.1 必须交付的 5 项设计/PoC 工件（全部落 `docs/v4.9-4.11/CODEMODE_V2_DESIGN.md` + 独立实验 crate `crates/qaqh-ptc-qjs`）

1. **TS 前置解析与擦除流水线（`oxc`）**：
   - 将模型提交的 `code` 自动包裹为 `async function __qaq_main__(tools, state, console) { ... }`；
   - 使用 `oxc_parser` + `oxc_transformer` + `oxc_codegen` 剥除 TS 类型（并评估开启 `enum` 降级），语法错误必须换算回用户代码原始行号（减去包装头偏移）并映射为 `ToolFailure { stage: ArgsDecode, detail: FieldViolation }`。
2. **`rquickjs`（`quickjs-ng`）异步沙箱与三道硬闸**：
   - 使用 `AsyncRuntime` + `AsyncContext` 在专用单线程 Tokio `LocalSet` 上运行，宿主 `AsyncTool` 经 channel 在主 Tokio 池执行，零 `unsafe`；
   - 严禁开启 `rust-alloc` feature，实测并给出 **3 条红→绿反证单测**：
     - ① 分配 64 MiB 数组必触发 32 MiB 内存硬顶不可捕获终止；
     - ② `try { while(true){} } catch(e) {}` 必被 `set_interrupt_handler` 超时/取消不可捕获终止；
     - ③ 尝试访问 `process`/`require`/`fetch`/`Bun` 均报未定义（零环境权限）。
3. **面向 `if` 线自主规划的强类型 `ToolCallError` 契约**：
   - 规定 `await tools.xxx(args)` 失败时抛出的 JS `ToolCallError` 必须携带以下只读字段（直接投影自 `v4.9` `ToolFailure`）：
     `tool: string` / `stage: ErrorStage` / `code: string` / `retryable: boolean` / `detail: Record<string, JsonValue>` / `hint?: string`；
   - 给出至少 3 组典型 **`if` 线编排范式与提示词微示例**（写进 `qaqh-ptc-sdk`）：
     - ① 依赖前置失败 → 不 `catch` 立即抛错中止；
     - ② 批量改多个独立文件 → `try/catch` 判断 `err.code === "text_mismatch"` 后记录失败项、其余无关文件继续落盘并汇总返回；
     - ③ 并发读/搜 → `Promise.allSettled` 过滤成功项并本地聚合裁剪输出。
4. **跨轮 `state` 槽生命周期与审计闭环**：
   - `FunctionBody` 每轮独立局部变量作用域 + 会话级持久对象 `state`（带独立内存水位、支持 `reset: true`、`handoff`/OOM/异常后自动清空并在返回值显式提示 `state_reset: true`）；
   - 每次子调用分配 `<parent_call_id>:ptc:<seq>`，经 `ToolDispatcher` 完整落账 `audit v2`（含 `parent_call_id`）；明确“程序内部分写入已提交后中途异常/超时”时的终态报告格式（明确列出已成功子调用与失败点，绝不自动重放已提交副作用）。
5. **脚本内并发与人工审批挂起时序**：
   - 设计脚本执行 `Promise.all([tools.read(...), tools.edit(...)])` 时，若 `tools.edit` 触发前端人工审批卡：只读 `Promise` 可先行完成，需审批的 `Promise` 挂起等待前端回执，期间 `timeout_ms` 与用户取消如何交互（给出明确时序图与超时口径）。

### 4.2 可直接复制给小模型的派工 Prompt 模板（`P4-C`）

```markdown
请在 `/home/qaqtam/项目/qaqh-backend` 基于已冻结的 `docs/adr/0049-v4-9-tool-architecture-and-codemode-v2.md`
和 `docs/v4.9-4.11/V4_9_EXECUTION_PLAN.md` §四，完成 **Code Mode v2（`oxc + rquickjs`）细化设计与最小 PoC**。

硬约束（必须逐条遵守）：
1. 严禁修改 `session_loop.rs`、`manager.rs`、`qaqh-ringing-v3` 或任何现有生产接线；只输出设计文档
   `docs/v4.9-4.11/CODEMODE_V2_DESIGN.md` 与独立实验验证 crate `crates/qaqh-ptc-qjs`（在独立 worktree
   `../qaqh-wt-v4.9-p4-c-codemode-v2` 中工作，禁止 `git checkout`）。
2. 先查阅 `oxc_parser` / `oxc_transformer` / `oxc_codegen` 与 `rquickjs` 最新官方稳定版 API，严禁编造过时 API；
   `rquickjs` **禁止开启 `rust-alloc` feature**，确保 `set_memory_limit` 真生效。
3. 必须重点设计并验证“模型基于强类型 `ToolCallError`（stage/code/retryable/detail/hint）写 `if` 线与 `try/catch`
   自主决定立即中止还是放行无关落盘”的编排契约，以及 `FunctionBody + 显式 state 槽` 生命周期。
4. 必须提供 4 条实测红→绿反证单测（TS 语法错行号还原、OOM 不可捕获终止、死循环 `try/catch` 不可捕获中断、
   `Promise.allSettled` + `ToolCallError` `if` 线分支），并用 `cargo test -j2 -p qaqh-ptc-qjs` 实测跑绿，
   同时如实记录编译耗时与 release/debug 体积增量（未验项须诚实登记）。
```

---

## 五、给主线执行 Agent 的标准派工 Prompt 模板（`P4-0` ~ `P4-4`）

每次只派 **1 个 Agent** 按序执行 **1 张主线切片**：

```markdown
请在 `/home/qaqtam/项目/qaqh-backend` 推进 `v4.9` 路线图的 **`<SLICE_ID>`** 切片。
施工前必须先完整阅读：
1. `AGENTS.md`（《项目宪法 v2》）
2. `docs/adr/0049-v4-9-tool-architecture-and-codemode-v2.md`
3. `docs/v4.9-4.11/V4_9_EXECUTION_PLAN.md` 中 `<SLICE_ID>` 的施工卡与红→绿反证门禁

硬要求：
- 开工前采集宿主机资源并同步 todo 步骤；仅在单平级 worktree `../qaqh-wt-v4.9-<slice>` 操作，严禁 `git checkout`；
- 严守 `session_loop.rs` 净行数 `≤ 0`、V3 crate 零 `serde_json`、策略严格 Fail-Closed、参数永不落 `audit v2` 明文；
- 必须使用 `cargo test -j2 -p <涉及 crate>` 跑通所有红→绿反证与门禁扫描后才可回报完工，未实测路径须如实登记。
```
