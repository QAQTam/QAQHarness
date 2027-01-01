# ADR-0206：Agent 活动查询只读同一份已发布快照

状态：`提议中（未实施）` · 2027-01-01 · [实施索引](0200-core-refactor-roadmap.md)

## 证据与风险

`turn_engine/engine.rs:69` 只按 active turn 返回 Running 或 Idle。`registry/queries.rs:239` 额外查询 broker 推断 WaitingUser，`actors/directory.rs:311` 优先读带 seq 的 cell、缺失时再推断；`host_impl.rs:255` 的中断前状态却走 Registry。取消已发布但 active turn 仍在时，同一会话可能一边显示 Cancelling，另一边报告 Running。

`registry/queries.rs:80` 的模型队友列表还读最近终态；`qaqh-core/src/v3_bridge/session/team.rs:93` 读持久化运行状态。两个输出契约不同，不能以枚举名称相似为由直接合并。

## 决策：四个问题分别回答

- **是否加载**：Registry/Root 管理驻留。审计 `instances` 和 `residency` 在加载中、卸载、handoff、队友重建时是否严格等价；未证明前保留索引。
- **当前在做什么**：保留协议 `ActivityState` 四态。由 Turn 的状态转移发布唯一活动快照，包含实例代际、turn、活动、单调版本与更新时间。`SessionActivityCell` 可承载该投影，不另造状态机。
- **下一步怎么执行**：由 [0207](0207-turn-and-suspension.md) 的 reducer 裁决。队列、draining 和审批资源不能由 UI 活动值倒推。
- **上次结果是什么**：由已提交的 TurnTerminal 与数据库回答。Idle 不代表成功，Unloaded 不代表从未启动。模型可见结果与前端摘要分别投影；例如目标契约缺少 Cancelling 时显式测试映射，不改 wire。

## 发布和读取规则

1. 实例对外可见前登记初始快照；转移时按实例代际及版本发布完整值。等待交互、应答、取消、终态均走同一发布点。取消已接受后，迟到等待通知不能覆盖 Cancelling；终态提交或明确的失败处置完成才释放当前 turn。
2. 单查、批查、`has_active_work`、列表和中断前状态读同一快照，不多次读取独立锁拼装，不用当前时间或 `seq=0` 伪造历史更新。已加载却缺投影视为不一致，显式失败或重同步。卸载清理快照，旧实例迟到事件不能写到新实例。
3. 未加载队友按需读持久化状态、最近终态及结果；错误向上传递。业务控制仍由所属 Actor 在命令执行时校验，不以已发布快照代替授权或并发保护。
4. 保留 per-root 隔离和已有异步门面。避免持 Registry 锁访问数据库、等待回调或跨 Root 锁；不引入全局锁。V3 `SessionRuntime` 是视图和订阅资源的持有者，不另行裁决真实 Agent 的运行状态。

## 改动面与红绿验收

主要涉及 `qaqh-engine/src/{actors,registry,session_loop,session_sink,turn_host,service,host_impl}` 和 `qaqh-core/src/v3_bridge/session/team.rs`。不替换全仓 `ActivityState`，不合并驻留、上一轮结果和运行阶段为一个巨型枚举。

- [ ] 用屏障停在取消已发布但 turn 未释放的时刻，比较同一版本的 Registry 单查、Root 列表、Service 和中断前状态；先证明差异，再要求一致。不要拿不同版本比较。
- [ ] 覆盖加载未启动、等待审批、取消抢答、失败后 Idle、卸载重载、handoff、数据库读取失败及旧实例回调。
- [ ] 运行 `qaqh-engine` 的 registry 测试及 `tests/integration/` 下的 `teammate_lifecycle_invariants.rs`、`list_sessions_lock_boundary.rs`、`cross_root_isolation.rs` 相关用例。验证慢 Root 不阻塞其他 Root 的快照与控制。
