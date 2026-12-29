# ADR-0097 `tool_load` 延迟工具加载与 `provider ∩ model` 双挂能力契约

状态: `已采纳（Phase 1 与 Phase 2 代码/测试已实施，待实机抓包启用原生 preset；Phase 3 预留）` · 2026-12-29 · 所有者 / Gemini Antigravity · **部分取代 [ADR-0062](0062-tool-search-proxy-and-prompt-slimming.md)**（废止 `tool_search` 命名、Route B 绝对冻结 `body["tools"]` 与「在工具返回里塞 schema 指望模型直呼未声明工具」三项决策；保留 `ADR-0062` 的 `Standard` 14 工具直连白名单、工具短述瘦身与懒加载 Skills）

## 背景

1. **当前代码事实（已核验）**：
   - commit `1bccbe28` 退役 `tool_call` 代理后，[ADR-0062](0062-tool-search-proxy-and-prompt-slimming.md) 采用「`body["tools"]` 全程冻结 + `tool_search` 返回 JSON Schema + 内核记 `discovered_tools`」。
   - `SessionLoop::discovered_tools` 目前是 `Mutex<BTreeSet<String>>`（`core/crates/qaqh-engine/src/session_loop.rs:52`），只在 `authorize_discovered_call`（`core/crates/qaqh-engine/src/tool_batch.rs:444-486`）做直连准入校验，**从未把已揭示工具的 `ToolDef` 下发进后续请求的顶层 `tools[]`**。
   - 该方案依赖 `workbuddy/hy4.1-flash`、`workbuddy/deepseek-v4.1-flash` 的非标准行为（看到 `tool` 文本里的 schema 后输出不在 `tools[]` 内的函数名）。
2. **实测故障**：在严格遵循 function calling 契约 / 语法约束的模型（如 Grok）上，未声明于 `tools[]` 的工具名无法被输出，导致模型反复调用 `tool_search` 形成「鬼打墙」。
3. **外部协议与命名冲突现状（2026-12 官方文档核验）**：
   - **OpenAI `/v1/responses`（`gpt-5.4+`）**：原生 `{"type":"tool_search","execution":"client"}` + `defer_loading: true` + `tool_search_call` / `tool_search_output`。
   - **xAI Grok `/v1/responses`**：原生 `tool_search` + `defer_loading: true`，且**保留自定义函数名 `tool_search`**（撞名返回 HTTP 400：`"The function name tool_search is reserved for the tool_search tool"`）；Chat Completions 无延迟加载。
   - **Anthropic `/v1/messages`**：原生 `defer_loading: true` + `tool_reference`（及 beta `mid-conversation-tool-changes` 的 `tool_addition` / `tool_removal`）。
   - **DeepSeek**（`api-docs.deepseek.com/zh-cn/guides/tool_calls/#deferred-tool-loading`）：Anthropic `/v1/messages` 支持 `defer_loading`/`tool_addition`/`tool_reference`；Responses `/v1/responses` 支持 `tool_search_call`/`tool_search_output`；Chat Completions 不支持。且**同一家厂商按模型分化**：`deepseek-flash` 支持，`deepseek-v4-pro` 忽略上述字段。
   - **Kimi (Moonshot)**：Chat `messages[]` 尾部插入 `{"role":"system","tools":[...]}`，保持前缀缓存。
   - **火山方舟（豆包）**：兼容升级开始接受 `namespace`、`defer_loading` 字段（防 400），具体尾注入缓存行为待实测。
   - **MiniMax**：API 无统一服务端延迟加载规范；官方 Agent（MiniMax Code）在 >64 个工具时做客户端 BM25 `tool_search` → PTC。
   - **GLM（智谱）、Qwen（百炼 DashScope）、小米 MiMo、Google Gemini**：公开文档暂无服务端原生延迟加载协议。
4. **第三方中转站风险**：即使模型名与官方一致（如 `deepseek-flash`、`claude-sonnet-4-5`、`gpt-5.5`），第三方中转站 / 兼容代理仍可能不支持原生延迟加载字段并返回 400/422。因此**能力不能只挂 `model`，也不能只看 `wire` 或 `base_url`**。

## 决策

1. **工具改名为 `tool_load`（一次性替换，零兼容别名）**：
   - 废止 `tool_search` 命名，避开 xAI 保留名冲突及与厂商未来服务端内置工具名的碰撞。
   - 单工具完成「检索 + 激活加载」（支持 `query` 关键词 / `"*"` 轻量目录、或 `names` 精确激活），不拆成 search + load 两轮 RTT；同步更新 prompt、`qaqh-tool-search` skill（改名 `qaqh-tool-load`）、UI 文案与测试，不留 `legacy` 别名。
2. **确立 `DeferredToolsMode` 枚举（单一兜底 + 按需快路径）**：
   - `AppendTools`（**默认兜底**）：固定前缀放初始 Direct 工具，新激活的 Deferred 工具按首次发现顺序**单调尾追加**到顶层 `tools[]`（永不重排、永不删除）。
   - `ResponsesToolSearch`：OpenAI / xAI / DeepSeek `/v1/responses` 原生 `tool_search_call` + `tool_search_output`。
   - `MessagesToolReference`：Anthropic / DeepSeek `/v1/messages` 原生 `defer_loading: true` + `tool_reference` / `tool_addition`。
   - `SystemMessageTools`（**二期预留，首期不强制实现**）：Kimi Chat `messages[]` 尾部插入 `{"role":"system","tools":[...]}`。
3. **确立 `provider ∩ model` 双挂能力求交（配置期确定性决策，禁止猜测）**：
   - **Provider / Endpoint 侧**（端点配置 / `EndpointCompat`）：声明单值 `deferred_tools: DeferredToolsMode`，默认 `AppendTools`（保守 fail-closed；**严禁按 `base_url` 或模型名字符串推断原生支持**）。表达「该端点/中转站实际接受哪种 wire 格式」。
   - **Model 侧**（`ModelCapabilities`，参见 `core/crates/qaqh-engine/src/service/providers/dsaccount.rs:387`）：声明该模型支持的原生模式集合（默认空 = 仅支持 `AppendTools`）。使用集合而非单值，是因为同一模型可能同时支持多种 wire 的原生延迟加载（如 `deepseek-flash` 同时支持 Messages 与 Responses）。
   - **生效判定**（请求构建期纯函数计算）：
     - `provider == AppendTools` → `AppendTools`；
     - `provider == NativeMode(X)` 且 `model` 集合包含 `X` → `X`；
     - `provider == NativeMode(X)` 且 `model` 集合不包含 `X` → `AppendTools`（如 DeepSeek 官方端点配 `deepseek-v4-pro`）。
4. **Fail-Closed 运行时纪律**：
   - 一旦双挂求交选定原生模式 `X`，若上游返回 HTTP 400/422，**必须直接报错暴露**，严禁捕获 400 后静默退回 `AppendTools` 重试（避免错误配置被长期掩盖）。
5. **内核层单一契约与保序状态**：
   - `FrozenToolSurface` 继续冻结会话**最大权限天花板**（与 `global_allowed_tools` 双重校验不变）；请求层 `tools[]` 是已激活投影，二者职责分离。
   - 将 `SessionLoop::discovered_tools` 从 `BTreeSet<String>` 改为**严格保序去重列表**（如 `Vec<String>` + 去重检查），避免字母序靠前的新工具插入已解锁工具之前破坏更多前缀缓存。
   - `discovered_order` 须可从会话持久化记录（如 `tool_load` 返回回执）在 resume 时重建，禁止重启后丢失已加载工具。
   - `query = "*"` 只返回延迟工具名 + 一行短述的轻量目录，**不得**因浏览目录而把全部 20+ 延迟工具一次性追加进 `tools[]`。
   - 新逻辑收敛于独立小模块（如 `tool_discovery.rs`），`session_loop.rs` / `tool_batch.rs` 仅留 ≤10 行薄接线。

## 被否选项

- **继续冻结 `tools[]` 并要求模型直呼未声明工具（原 ADR-0062 2026-12-06 修订）**：违反主流 function calling 契约，导致 Grok 等严格解码/约束模型必然鬼打墙。
- **恢复 `tool_call(name, arguments)` 元工具代理作为默认路线**：多一层包装、内层 `arguments` 失去原生 JSON Schema 校验、增加 UI/日志解包负担；仅在用户明确要求「无原生 `defer_loading` 的 Chat 端点必须严格零 cache miss」时另行评估。
- **仅在 `model` 侧挂能力开关（不挂 `provider`）**：第三方中转站挂载同名模型（如 `deepseek-flash`、`claude-sonnet-4-5`）时不支持扩展字段，会直接触发 400/422。
- **仅在 `wire` 或 `provider` 侧挂能力开关（不挂 `model`）**：同一厂商下不同模型能力不同（如 `deepseek-flash` vs `deepseek-v4-pro`）。
- **捕获上游 400 后自动静默降级到 `AppendTools` 重试**：违反 fail-closed 原则，掩盖配置错误并产生额外失败 RTT。
- **按模型名白名单分支切换直呼 / 代理两套工具表面**：违背零兼容层与单一契约原则。
- **继续使用 `tool_search` 作为自定义函数名**：与 xAI 保留名直接冲突（HTTP 400）。
- **首期同时移除 `Wire::Chat`**：`Chat` 移除属独立协议收敛议题（涉及豆包 Ark、WorkBuddy、本地 `llama.cpp` 等存量兼容渠道），不与本次延迟加载修复捆绑。

## 后果

- **正面**：
  - `AppendTools` 作为通用兜底一次性解决 Grok、Gemini、GLM、Qwen、MiMo 等全部模型鬼打墙，恢复原生工具调用与完整参数 schema 校验；
  - `tool_load` 返回值无需再携带大段完整 JSON Schema（由各模式负责合法入请求），降低历史上下文 token 占用；
  - `provider ∩ model` 双挂显式声明彻底避免第三方中转站误发原生扩展字段报错；
  - 经过实测确认的官方端点 + 支持模型可通过 `MessagesToolReference` / `ResponsesToolSearch` 获得零 cache miss。
- **代价与限制**：
  - 在 `AppendTools` 模式下，每次首次解锁新工具会触发一次从 `tools[]` 变动点开始的前缀 cache miss（紧接着下一轮重新命中）；长会话中段解锁多个工具时成本高于原生模式；
  - 需修订 `ADR-0062` 中「`body["tools"]` 全程绝对冻结」的旧前提；
  - 首期落地仍不解决原生 `defer_loading` 在各家兼容层的差异，需靠双挂配置显式收口。
- **待验项**：实测确认各官方端点（OpenAI / xAI / Anthropic / DeepSeek `flash` / 火山方舟）与常用中转站的真实线缆行为后，再逐项填入预设能力表；默认一律保持 `AppendTools`。
- **实测记录（2026-12-29，本地 Magpie `http://127.0.0.1:3425/v1`，模型 `grok/grok-4.7-build-fast@500k`）**：
  - `/v1/responses` + `tool_load` + `AppendTools`（3 轮，带 `prompt_cache_key`）：R1 `200`（`in=1462`, `cached=1152`）调用 `tool_load({"names":["worktree_list"]})` → R2 尾追加 `worktree_list` 后 `200`（`in=1683`, `cached=1152`）直接调用 `worktree_list({})` → R3 `200`（`in=1746`, `cached=1152`）正常收口，无鬼打墙；
  - `/v1/chat/completions` + `tool_load` + `AppendTools`（2 轮）：R1 `200`（`1462`, `cached=1152`）调用 `tool_load({"names":["worktree_list"]})` → R2 `200`（`1686`, `cached=1152`）直接调用 `worktree_list({})`；
  - `/v1/responses` + `tool_load({"query":"*"})`：`200`，模型正确发起轻量目录查询；
  - `/v1/responses` + `ResponsesToolSearch`（`{"type":"tool_search","execution":"client"}` + `defer_loading: true`）：**HTTP 400**（上游 xAI HTTP 403：`The tool_search tool and defer_loading are only available for alpha users`），直接验证默认全保持 `AppendTools` 与 `provider ∩ model` 双挂的必要性；
  - 对照：该非 alpha 账号端点上自定义函数名 `tool_search` 返回 `200`（保留名冲突仅在启用原生 `tool_search` 的账号/端点触发）。
  - 结论：`grok/grok-4.7-build-fast@500k`（非 alpha xAI 账号）维持 `AppendTools`。

## 落地清单

- [x] **Phase 1（止血：改名 + `AppendTools`）**
  - [x] 新增 `DeferredToolsMode` 枚举及双挂纯函数判定（`provider ∩ model`），默认全为 `AppendTools`；
  - [x] `SessionLoop::discovered_tools` 从 `BTreeSet<String>` 改为严格保序 `discovered_order`，在请求组装处将已激活 `ToolDef` 按顺序尾追加至 `tools[]`，并补 resume 重建逻辑；
  - [x] 物理改名 `tool_search` → `tool_load`（含 `qaqh-tools`、`qaqh-engine`、prompt、`qaqh-tool-load` skill、桌面/移动端文案与测试），零别名；
  - [x] 精简 `tool_load` 返回值（`query="*"` 返回轻量目录且不批量激活）；
  - [x] 红→绿测试：未加载工具仍 fail-closed 拒绝；已加载工具出现在后续请求 `tools[]` 末尾且不重排旧前缀；`BTreeSet` 乱序反证；resume 后 `discovered_order` 恢复。
- [ ] **Phase 2（零破缓存快路径）**
  - [x] `qaqh-llm` 实现 `ResponsesToolSearch` adapter 投影及单测；
  - [x] `qaqh-llm` 实现 `MessagesToolReference` adapter 投影及单测；
  - [x] 在双挂判定中补充反证测试：官方端点 + 不支持模型 → `AppendTools`；中转站（`AppendTools`）+ 支持模型 → `AppendTools`；原生模式收到 400/422 → 直接报错不重试；
  - [ ] 按真实上游抓包结果，仅对已验证的官方 preset + 模型开启对应原生模式。
- [ ] **Phase 3（可选预留）**
  - [ ] 仅在真实需要 Kimi 动态加载时实现 `SystemMessageTools` 投影与单测。
