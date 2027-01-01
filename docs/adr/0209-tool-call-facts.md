# ADR-0209：工具调用只保留请求、准备、执行事实与结算

状态：`提议中（未实施）` · 2027-01-01 · 基线 `53c84d93` · [实施索引](0200-core-refactor-roadmap.md)

## 问题

`qaqh-engine/src/loop_provider.rs:403` 从 `Message.parts` 复制出 `DeclaredToolUse`。`turn_host.rs:193–250` 改写参数、另行声明、组装批次；`tool_dispatch.rs:190` 再编码成 `ToolRequest`。返回时 `tool_execute.rs:251–325` 把终态和文本分开交出，批次又组装模型消息。搬运一次不等于发生了一次领域状态转移。

沿用 [0049](0049-v4-9-tool-architecture-and-codemode-v2.md)（已采纳并实施）的 `AsyncTool`、`ToolArtifact`、结构化失败与审计。以下是四个问题的答案，不要求新增四个结构体，尤其不恢复旧的通用 ToolResult 信封。

## 决策

1. **模型请求了什么**：原始 `ContentPart::ToolCall` 属于 Assistant。按 [0201](0201-ordered-assistant-content.md) 绑定身份，按 [0202](0202-ordered-timeline-commit.md) 一次提交消息、位置和声明。预览不可执行；提交成功才交给执行 Effect。以已验证的消息位置引用原请求，保留供应商私有字段。无效身份、重复冲突或不能配对时整次拒绝派发，不靠空 ID、名称、完成顺序补配。
2. **准备执行什么**：普通调用只有一份不可变的 `PreparedCall`。关联原请求、执行身份、已解析工具、有效参数、资源范围及策略依据。Hook 改写不覆盖原消息；未改写时不为审计再复制整份参数。准备失败直接产生拒绝或失败事实。准备成功也不是授权；批准绑定有效参数和工作区，执行前仍须验证当前条件，见 [0210](0210-tool-preparation-and-scheduling.md)。
3. **实际发生了什么**：已运行的 Handler 返回 `ToolArtifact` 或 `ToolFailure`。未运行的拒绝、短路、取消保留阶段与原因；越过副作用边界后证据不足是 `Indeterminate`，不是普通失败。`Yielded` 表示本次调用已返回，会话进程仍可运行。不得从模型文本、退出卡片颜色或 `ok` 反推执行事实。
4. **最终向模型交付什么**：由执行事实生成有预算的模型输出，经一次适用的后置 Hook 定稿。Owner 按 [0211](0211-tool-result-commit.md) 确认结算。`ContentPart::ToolResult` 是模型配对消息，`ToolCallView` 是展示投影，审计保留执行事实；三者不相互反序列化。Turn 只消费推进所需的指令、交互身份、上下文压力与基础设施错误。

`BlockId` 定位时间线，`call_id` 关联请求和结果，`execution_id` 约束一次执行及授权，`exec_session_id` 定位可继续的进程。挂起恢复不换执行身份；重放历史不重新授权、不重跑 Handler。执行期新建的 PTC 子调用保留父子因果，不冒充 Assistant 新声明，不为子调用多发模型结果。

## 删除边界

- 0202 接管声明后，删原生调用的二次 `declare_tool_calls` 和重新分配块 ID 的路径。先核对合成调用、无效参数与远端入口；不能用删除整个声明能力代替去重。
- 按 [0205 §D](0205-retire-state-detours.md) 先删 Reducer 不读的 `results` 及本地构造。`qaqh-core/src/mesh/remote_tool.rs` 仍消费的类型和顺序单独验证。逐个检查 `DeclaredToolUse`、`ToolRequest` 的消费者，仅搬运同一参数的副本改为引用或所有权移动；保留真实跨边界的校验与授权证明。
- 0210 接管调度后退役平行 Hook 表和重复批次进度；0211 接管提交后退役 `ToolExecOutput` 及反复拆装的 `(ok, text, images)`。不把它们合成一个到处可写的大对象，不新增工作区、全局服务或兼容层。

## 验收

- [ ] 合成响应 `Text A、X、Text B、Y`，两次调用同名同参但 ID 不同。检查重放保留 A/X/B/Y，只有两个位置、两次配对；只改写 X 时，原始消息不变，授权和 Handler 只看到 X 的有效参数。
- [ ] 对照声明提交失败、缺 ID、审批拒绝、PTC 子调用、远端有序结果与 `Yielded` 后进程退出。分别断言执行次数、父子身份、模型结果数及视图位置。
- [ ] 按 0200 分窗口记录行为基线、删除后引用与定向测试；不以类型数或删行数验收。本篇不改变线缆与磁盘格式。
