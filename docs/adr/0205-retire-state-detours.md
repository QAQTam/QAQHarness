# ADR-0205：移除会话状态中转和未接线的引擎分支

状态：`提议中（未实施）` · 2027-01-01 · [实施索引](0200-core-refactor-roadmap.md)

## 删除单元

下面的引用范围来自基线仓库 Rust 源码，不保证仓外公开 API 无消费者。每项独立核对 feature、导出面、脚本和冻结测试，确认后同窗口删除旧代码与转发，禁止保留空壳、别名或兼容读法。

### A. 会话列表的五态中转

`qaqh-engine/src/service.rs:541–599` 从同一不可变 map 调用 `contains_key` 和 `get`。未加载直接返回；已加载必有值，`or_else` 内的数据库读取与 `.ok()` 不可达。`qaqh-core/src/v3_bridge/session/mappings.rs:51–54` 又把 `NotRunning` 和 `Idle` 投影为 Idle。

建议删除 `session_run_status()` 和 `SessionRunStatus`，列表只做一次快照查找。明确按列表契约将不在已加载集合的会话展示为 Idle；读取失败不属于未加载。若消费者需要驻留信息，独立表达，不改 RingingV3 四态。另两处直接引用为 `qaqh-session/src/{meta,lib}.rs`。先核对 `SessionListEntry` 序列化测试与真实对外承诺，若涉及冻结面先分类，不直接删测试。

**不删** `OwnerDirectory::session_run_state` 和 `SessionRunState`：未加载队友仍需区分从未启动、已空闲和数据库记录的活动。

### B. 旧批量查询和恒等映射

`registry/queries.rs:226–279` 的 Registry 批量 `activities`、`run_state_snapshot` 未发现独立调用方；生产列表走 `actors/directory.rs`。删除前检查公开面。`actors/root_actor.rs:32–43` 的 `map_activity_state` 为同类型恒等函数，直接赋值。

`host_impl.rs:255–269` 仍调用单会话 `activity`，必须先按 [0206](0206-agent-activity-authority.md) 迁移。`is_running` 实际检查 `instances.contains_key`，改为一次驻留查询，不得解释为正在执行。

### C. 空转的流式状态

`turn_engine/{input,reducer,state}.rs` 的 `LoopInput::ProviderDelta` 仅见匹配、`observe_streaming` 仅见定义，`LoopPhase::Streaming` 仅见这两处赋值。核对外部构造与旧规格后一起删除这条链和 `on_provider_delta`。保留真实 `qaqh_llm::StreamEvent`、进度流和 [0201](0201-ordered-assistant-content.md) 的内容块边界。拒绝把每个 token 送入生命周期 reducer 来证明分支有用。

### D. 未消费的工具结果载荷

`turn_suspend.rs:28–51` 将 results 交给 `LoopInput::ToolBatchSettled`，`turn_engine/reducer.rs:26` 用 `..` 忽略。先删该事件字段与无效测试构造，再追踪 `ports.rs`、`tool_batch.rs` 的上游分配。`qaqh-core/src/mesh/remote_tool.rs` 仍使用 `SettledToolOutcome`，不能全局删类型。保留真实模型消息、失败持久化、工具结算、交互与 directive。

## 通过条件

- [ ] A：覆盖未加载、已加载四态、数据库错误、列表锁边界。比较改前改后 V3 列表，确认不是把读取错误变为 Idle。
- [ ] B：测试单会话中断、跨 Root 隔离、已卸载实例；删除项做全仓引用及公开面检查。
- [ ] C：模型增量、取消、终态、重试仍可回放；不删除外部 `TurnPhase`。
- [ ] D：工具成功、失败、暂停恢复、远端工具有序结果与模型重放保持一致。分别定向验证 `qaqh-engine`、`qaqh-session` 和 `qaqh-core`；无协议或数据库改版计划。
