# ADR-0201：Assistant 内容在首次解码时确定身份与相对顺序

状态：`提议中（未实施）` · 2027-01-01 · [实施索引](0200-core-refactor-roadmap.md)

## 反例与取证点

同一响应依次出现 `Reasoning R → Text A → Tool X → Text B → Tool Y`。现有 `qaqh-engine/src/progress.rs:61` 每个 attempt 预分配一个 reasoning 和一个 answer ID；`provider_stream.rs:89–198` 按类型累积；`provider_display.rs:52–71` 在发布工具前按推理、正文顺序补发。`A` 和 `B` 会丢失各自位置。`qaqh-llm/src/gateway.rs:558` 的文字事件没有可跨块追踪的身份，不能假定 SDK 之前一定保序。

## 决策

角色回答“谁发的”，内容块回答“发了什么”。不添加 thinking 或 toolcall 角色。保留模型 `Message.parts` 及供应商专有状态；仅展示允许显示的部分。顺序针对逻辑块，不是为每个 token 建一行。

1. 在各协议解码处识别块边界，进入公共合并、40 ms 节流或任何按类型缓存前登记。协议明确给出**跨类型逻辑顺序**时遵守该顺序，缺口暂存且有界；否则在同一 attempt 串行按首次观察分配位置。只有工具内部的 index 不是全局排序键。
2. 每个新块分配稳定 `BlockId`。顺序用有序序列保存，身份索引仅用于找回槽位。再次收到同一原生块的 delta 只更新原块。无原生身份时，连续同类文本合并，跨类型切换后再来的文本新开块。传输分片、空心跳、usage 不创建内容。
3. 工具首次只有 index 时保留内部位置，不因 `id` 为空直接丢弃。补齐 `call_id` 后绑定一次；名字、参数、预览更新不换位置。相同身份冲突、终态仍缺必要身份、超预算或无法消解的顺序缺口应明确失败，不派发工具。
4. `Done` 只校验、补全或封口，不能以按类型拼接的最终消息覆盖已观察顺序。非流式或仅在终态出现的块按可证明的协议顺序纳入；若协议本身没有跨字段顺序，不声称恢复了服务器内部生成时序。冲突不静默猜测。
5. 重试隔离 attempt；旧 attempt 的迟到 delta 不得命中新块。沿用文本、参数和大输出预算，限制单次块数及待绑定条目，冻结具体上限并测边界后切换。不要复制一份完整响应作为事件日志。

## 协议样例

- Messages：同一 `content_block` 的 start、delta、stop 归一，验证 index 跨 text/tool_use 的顺序。
- Responses：区分 output item 与 item 内 content，验证多个 item 都从 content index 0 开始；不可只用 content index。
- Chat：验证连续正文、工具 index 交错和晚到 ID。单帧并列字段无协议先后保证时，记录可复现的解码规则，不依赖 JSON 对象键遍历。
- Gemini：在选定 candidate 内验证 part 与增量/快照语义，不能假设每帧的局部下标全局唯一。各路径以实际支持的原始帧夹具核实。

## 切换与验收

退役 `AttemptBlocks` 固定双槽、`flush_text_before_tool` 固定分类顺序和依赖 HashMap 遍历的失败收尾。可留按 ID 的累积器；不接受时间戳排序、每帧建块或取消节流。改动集中在 `qaqh-llm` 的解码和 `qaqh-engine` 的 progress/provider 路径，不混入 SDK 目录迁移。

- [ ] 在原始帧→`StreamEvent`、事件→收集器两层分别回放反例，断言五个独立位置，正文分别为 A、B。改变网络分片及节流时钟，结果不变。
- [ ] 覆盖 `Text → Reasoning → Text`、工具先到、X/Y 参数交错、X 晚绑定、Y 先完成、重复终态、失败重试及不可展示推理。
- [ ] 向 [0202](0202-ordered-timeline-commit.md) 和 [0203](0203-live-order-contract.md) 传递同一份块身份和相对顺序；工具首次出现不构成执行授权。
