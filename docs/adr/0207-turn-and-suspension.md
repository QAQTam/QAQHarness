# ADR-0207：Turn 生命周期裁决与挂起资源所有权

状态：`提议中（未实施）` · 2027-01-01 · 前置：[0206](0206-agent-activity-authority.md) · [实施索引](0200-core-refactor-roadmap.md)

## 为什么不直接合并所有状态

`turn_engine/state.rs` 的 `phase`、`active_turn`、`cancel_requested`、`finishing` 可独立变化。`reducer.rs` 在开始持久化前已设 active，`seal_closed` 关闭入口时也可保留待清理的 active。这些过渡不能粗暴删除。`turn_runtime.rs` 持有消息、重试、取消和工具资源，不是逻辑状态的副本。

`session_loop.rs:50–54` 分锁持有 `suspended_batch` 与 `suspend_answer`；`turn_suspend.rs:62–87` 先取答案再检查挂起批次。应让批次和答案只能按同一身份配对，避免依赖多把锁间的时序。

## 切片一：挂起资源

- 用一个有所有者的挂起槽表示空、等待中、已有答案。等待中持有原批次；已有答案同时持有该批次和唯一答案。由同一临界区验证 turn、interaction、call 身份并转移所有权，取出后释放锁再执行异步工作。
- `InteractionBroker` 继续负责对外注册、路由和授权；资源槽不接受未经校验的答案。重复应答、错误 ID、旧 turn 应答不能取走正确批次。取消与应答以状态机接受次序裁决，最多恢复一次；取消赢时清理 waiter 和资源。
- 同一窗口删 `suspend_answer`、`suspended_batch` 的分离读写。主要检查 `session_loop.rs`、`tool_batch.rs`、`turn_host.rs`、`turn_suspend.rs`，以及 broker、回调和测试。

## 切片二：状态转移

1. 保留 Reducer/Effect/Driver。先枚举每条可写入口与合法前置条件，包括 `clear_active`、`abort_pending_start`、`seal_closed`、`abandon` 和出队。生命周期转移统一交给 reducer；不把每个文本 delta、锁或句柄移入 reducer。
2. 显式表达启动待提交、正常运行、等待交互、终态待提交及关闭中清理。轮次内部保留 provider、工具、压缩所需的阶段。关闭接收与活动资源清理可同时存在，不把 Closed 等同于已经释放所有资源。
3. 对异步完成事件核对 turn 和适用的 round/attempt 身份。检查 `on_provider_failed`、`on_tool_batch_settled` 当前未消费的 `_round`，不能仅凭轮号跨 turn 识别请求。迟到响应不推进新轮、不重复计费、不重复提交。
4. 终态只有一个提交者；提交失败显式报告，不能宣称成功或启动依赖尚未提交事实的后续工作。保留 QueueOnly、Steer、Interject、handoff 与 draining 的既有语义。

## 切片三：SessionLoop 边界

按实际生命周期拆分稳定服务（Owner、工具、Hooks）、可变配置、逐轮运行资源、纯状态机。只有生命周期和锁边界同步改变才搬字段，不做纯分组包装，不引入通用服务定位器。超千行文件只接薄线，删除被替换路径。

## 验收

- [ ] reducer 表驱动测试：启动写失败、等待时取消、终态写失败、关闭时仍有 active、队列推进、旧轮迟到。每个前缀最多一个活动 turn，每个 turn 最多一次终态提交成功。
- [ ] 用可控屏障依次验证应答先、取消先、重复应答、错误身份后正确应答、恢复期间关闭。检查执行计数、持久化记录、挂起资源释放与对外活动一致，不靠 sleep 复现。
- [ ] 分切片运行 `qaqh-engine` 的 `turn_engine`、`session_loop_tests` 和跨 Root 测试。涉及行为变化先记录反例，不能用仅修改结构体断言的测试代替。无协议或存储迁移计划。
