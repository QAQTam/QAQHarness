# ADR-0062: Route B `tool_search` 延迟工具发现与首轮上下文瘦身

状态: `部分已取代 by ADR-0097`（原 `已采纳并实施 · 2026-12-02 · 修订 2026-12-06`；**`tool_search` 命名、Route B 绝对冻结 `body["tools"]` 与「直呼未声明工具」三项决策已由 [ADR-0097](0097-tool-load-and-dual-gated-deferred-tools.md) 废止并替代；Prompt 瘦身、`Standard` 14 工具直连白名单与懒加载 Skills 保留**） · 依据 [AGENTS.md](../../AGENTS.md)（第 1、2、3、5、8、10、12、13 条）、[ADR-0045](0045-core-vocab-tool-mode-and-catalog.md)、[ADR-0055](0055-rust-comment-purge-zero-exception.md) · **决策人：仓库所有者**

> 一句话：为消除新建会话首轮底噪膨胀（`~9,008 tokens` / `37.1 KB`），在 `Standard` 模式下采用 **Route B（固定 `body["tools"]` + `tool_search` 按需检索 Schema + 模型直呼已揭示工具）**，并将所有工具描述改写为精简短述、字段描述仅留必要调用提示、教学型长规则迁入按需 `skills`（取消 `qaqh-ask`/`qaqh-exec` 全文内联，去掉冗余 `[Tool routing]` / `[Apply patch]` / `[Environment].tools`），在不破坏 KV Prompt Cache 前缀命中的前提下将首轮开销压低 ~70%。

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
   - `tool_search` 不修改 `ToolExposure`，而是根据 `query`（含本地 `search_tags` 关键词，不随 `tools[]` 下发）与 `"*"` 目录模式返回匹配工具的**名称、短述及 `parameters` JSON Schema**；
   - `tool_search` 的返回同时指引模型**按返回的精确工具名直接发起原生 tool call**，不再经由 `tool_call(name, arguments)` 代理壳；会话内核用同一批 `tool_search` hits 维护「已揭示延迟工具」集合，`tool_batch` 直连入口按 `Direct ∪ 已揭示Deferred` fail-closed 放行，其余一律 `tool_not_discovered`；外层 `ToolCallView.tool_name` 回归真实工具名。
2. **`Standard` 模式直连工具白名单（14 个）**：
   - 文件与搜索：`read`、`write`、`edit`、`apply_patch`、`grep`、`glob`
   - 命令执行：`exec_command`、`write_stdin`
   - 规划与控制面：`todo_write`、`todo_update`、`handoff`、`set_title`（未人工命名时声明）、`skill_list`、`tool_search`
   - 其余内置/扩展工具（`ask`、`confirm_apply`、`copy_range`、`delete`、`read_image`、`search`、`visualize`、`web_fetch`、`mcp_*`、`worktree_*`、`spawn_subagent`/`send_message`/`wait_agent`/`list_agents`/`interrupt_agent`、`create_goal`/`update_goal`/`get_goal`、`task_*`）在 `Standard` 模式下标记为 `ToolExposure::Deferred`，通过 `tool_search` 揭示 schema 后按精确名称直接调用。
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
| **`tool_call(name, arguments)` 元工具代理（2026-12-02 原案，2026-12-06 退役）** | 上游实测（`workbuddy/hy4.1-flash`、`workbuddy/deepseek-v4.1-flash`）证明 `tools[]` 全程冻结时，模型在 `tool_search` 结果里看到 schema 后可直接吐出原生 `tool_calls`，回传未声明工具历史 HTTP 200 且命中 KV Cache（`cached_tokens: 384/524`）；代理壳增加一次包装与历史失真，已物理删除。 |

---

## 四、验收判据

- `Standard` 新会话首轮 `system_prompt` + `tools` JSON 体积显著低于重构前（目标 `-65%` 以上）；
- `tool_search` 支持关键词/`search_tags`/`*` 返回参数 schema，`tool_search` 命中后的 `Deferred` 工具可经完整权限/钩子/结算链直接调用；未命中或 `Hidden`/`Internal`/超出全局天花板的工具 fail-closed；
- `just check` 与相关 crate 定向测试零告警通过。

---

## 五、修订记录

- **2026-12-06**：依据上述实测证据退役 `tool_call` 代理工具，`tool_search` 改指引模型直呼目标工具；直连入口新增会话级已揭示集合与全局天花板校验。
