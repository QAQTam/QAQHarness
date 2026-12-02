# ADR-0062: Route B `tool_search` + `tool_call` 代理执行与首轮上下文瘦身

状态: `已采纳并实施` · 2026-12-02 · 依据 [AGENTS.md](../../AGENTS.md)（第 1、2、3、5、8、10、12、13 条）、[ADR-0045](0045-core-vocab-tool-mode-and-catalog.md)、[ADR-0055](0055-rust-comment-purge-zero-exception.md) · **决策人：仓库所有者**

> 一句话：为消除新建会话首轮底噪膨胀（`~9,008 tokens` / `37.1 KB`），在 `Standard` 模式下采用 **Route B（固定 `body["tools"]` + `tool_search` 按需检索 Schema + `tool_call` 统一代理调用）**，并将所有工具描述改写为精简短述、字段描述仅留必要调用提示、教学型长规则迁入按需 `skills`（取消 `qaqh-ask`/`qaqh-exec` 全文内联，去掉冗余 `[Tool routing]` / `[Apply patch]` / `[Environment].tools`），在不破坏 KV Prompt Cache 前缀命中的前提下将首轮开销压低 ~70%。

---

## 一、背景（2026-12-02 实测）

空工作区新建会话（`ses_01M8VB9NV9D2D497EP6CK1YMC8`，无 `AGENTS.md`、首轮仅发 `"nihao"`）实测上游 `input_tokens = 9,008`：
1. **37 个工具全量 Schema（`26,446 B`，占发送字节 71.3%）**：`Standard` 模式下 `defer_tools` 从未在生产路径启用；`subagent`/`goal`（8 个 `5,320 B`）、`gitx worktree`（5 个 `2,792 B`）、`mcp` 网关（2 个 `1,068 B`）及低频文件/Web/交互工具全部在首轮下发完整 JSON Schema，且 `exec_command`（`2,211 B`）、`handoff`（`1,847 B`）等携带冗长说明。
2. **`system_prompt` 重复膨胀（`10,624 B`，占 28.7%）**：`[Tool routing]`（`2,490 B`）复述全 37 个工具、`[Apply patch]`（`1,237 B`）整段硬塞、`qaqh-ask`/`qaqh-exec` 以 MicroBlock 整篇全文内联（`2,212 B`）、`[Environment].tools` 再列一次全量工具名，与 `tools[]` 高度重叠。
3. **既有 `tool_search` 的架构断点**：原实现仅修改 `ToolManager.exposure = Direct`，但 `SessionLoop` 在 spawn 时已把 `spec.tools` 固定且 `WorkspaceToolPort::tool_surface()` 冻结了允许集合，`promote_tools` 从未传达到请求层。

---

## 二、决策

1. **采用 Route B 延迟调用模型（零 KV Cache 抖动）**：
   - `body["tools"]` 在整个会话生命周期内保持**完全固定不变**；
   - `tool_search` 不再修改 `ToolExposure`，而是根据 `query`（含本地 `search_tags` 关键词，不随 `tools[]` 下发）与 `"*"` 目录模式返回匹配工具的**名称、短述及 `parameters` JSON Schema**；
   - 新增直连代理工具 **`tool_call(name, arguments)`**：在 `tool_batch` / `tool_dispatch` 内将调用解包路由到已授权的目标工具（含 `ask` 等控制面工具、`gitx`、`subagent`、`mcp_*` 等），完整复用既有权限审批、生命周期钩子、并行读波次、沙箱与审计结算，同时外层 DB `ToolCallView.tool_name` 保持 `"tool_call"` 以确保多轮历史回放与 `body["tools"]` 严格对齐。
2. **`Standard` 模式直连工具白名单（15 个）**：
   - 文件与搜索：`read`、`write`、`edit`、`apply_patch`、`grep`、`glob`
   - 命令执行：`exec_command`、`write_stdin`
   - 规划与控制面：`todo_write`、`todo_update`、`handoff`、`set_title`（未人工命名时声明）、`skill_list`、`tool_search`、`tool_call`
   - 其余内置/扩展工具（`ask`、`confirm_apply`、`copy_range`、`delete`、`read_image`、`search`、`visualize`、`web_fetch`、`mcp_*`、`worktree_*`、`spawn_subagent`/`send_message`/`wait_agent`/`list_agents`/`interrupt_agent`、`create_goal`/`update_goal`/`get_goal`、`task_*`）在 `Standard` 模式下标记为 `ToolExposure::Deferred`，通过 `tool_search` + `tool_call` 按需使用。
   - `Minimal` / `Custom` 模式继续遵循其显式白名单不变。
3. **工具描述、参数字段与 System Prompt 统一瘦身**：
   - 全部工具重写为精准短述，仅在 `schemars` 字段保留调用所需的简明字段说明；
   - 移除 `qaqh-ask` / `qaqh-exec` 全文内联（转为懒加载 Skill），新增 `qaqh-apply-patch` 与 `qaqh-tool-search` 内置懒加载 Skill；
   - 移除 `system_prompt` 中冗余的 `[Tool routing]`、`[Apply patch]` 长规则及 `[Environment].tools` 行，并精简 `handoff` 工具侧冗余说明（规则收口于简洁 `[Context handoff]` 提示与 Skill）。

---

## 三、被否选项

| 方案 | 为什么不选 |
|---|---|
| **Route A（每次 `tool_search` 动态改 `body["tools"]`）** | 每次解锁新工具都会修改前缀里的 `tools` 数组，直接打断上游 KV Prompt Cache 命中。 |
| **将 `write` 或 `set_title` 一并延迟或异步拆出** | `write` 高频；`set_title` 拆成独立旁路请求会额外消耗一次非缓存上下文且失去完整意图上下文。 |

---

## 四、验收判据

- `Standard` 新会话首轮 `system_prompt` + `tools` JSON 体积显著低于重构前（目标 `-65%` 以上）；
- `tool_search` 支持关键词/`search_tags`/`*` 返回参数 schema，`tool_call` 可经完整权限/钩子/结算链执行全部 `Deferred` 工具（含控制面 `ask`）并阻止自递归及越权调用；
- `just check` 与相关 crate 定向测试零告警通过。
