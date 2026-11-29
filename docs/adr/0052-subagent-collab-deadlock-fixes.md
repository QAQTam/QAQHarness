# ADR-0052: 子代理协作链路死点修复（投递语义 / outcome 结果面 / 取消回传 / 权限自批）

- **状态**：已采纳（已实施 · 2026-11-29）
- **关联**：ADR-0014（outcome 面退役——本 ADR 修正其"工具面切片 D 未实施"遗留）、ADR-0018（子代理=会话）、ADR-0033（wait 单语义）
- **反证测试**：见文末清单（全部先证旧实现必红，再证新实现绿）

## 1. 背景与病灶（2026-11-29 全链路排查）

主代理与子代理协作呈现「要么收不到结果、要么调用后必须再发一条消息才开始干活」。逐点核实为四处相互矛盾的系统性缺陷：

1. **`send_message` 默认 `queue` + 排水弹回死锁**：工具层省略 `mode` 时默认 `InterAgentDelivery::Queue`（与词表 `Default = Trigger` 相悖），空闲子代理收到后只入队不发效果（reducer 契约语义）；而驱动器排水点（`ScheduleNextQueuedTurn` / `drain_next`）把队首 `QueueOnly` 交给状态机后被弹回队列，遗留悬空 `TurnRuntime`，回合永不发生且阻塞队内后继输入。
2. **listing/wait 的 outcome 面缺失**：`listed_agent_status` 对 loaded 会话恒返回 `Running`、`outcome` 恒 `None`（ADR-0014 退役 outcome 后"改读会话投影"的切片 D 从未实施），`wait_agent` 收工后仍返回 `running + 无答案`。
3. **`wait_agent` 落库空窗竞态**：`send_input` 同步置内存活动槽、`PersistStartTurn` 经驱动器异步落库——已有回合史的子代理刚被触发时 DB 呈 `Idle`，旧 settled 判据单看 DB 即假醒 `Settled`。
4. **取消终态空文本仍 `TriggerTurn` 回传**：`route_turn_terminal` 对 Cancelled 置空正文却照发 `TriggerTurn`——空闲父会话被唤醒开出无输入悬空回合（空 user 块被组装器跳过，请求尾部悬空），违背其自身 T-1-2 注释不变量。
5. **协作工具权限矛盾**：spawn/send/interrupt/task_* 声明为 `Exec + Administrative`——主代理在 WorkspaceWrite 档每步弹审批；子代理沙箱无审批通道直接硬拒，与 `tool_hosts` 向子代理注入这些工具的设计直接矛盾。

## 2. 决策

- **协作原语自批（宪法第 4 号自批先例的扩展）**：`spawn_subagent` / `send_message` / `interrupt_agent` / `task_create` / `task_claim` / `task_update` / `task_close` 在 `needs_permission` 顶部 `AutoApprove`——它们只操作本进程会话注册表与任务板 SQLite，不碰工作区文件、不执行命令、不访问外部资源；子代理沙箱无审批通道，不自批即硬拒。`wait_agent` / `list_agents` / `task_list` / `get_goal` 本就是 Read 自由。
- **投递语义归位**：`send_message` 省略 `mode` 默认 `Trigger`（词表 `InterAgentDelivery::Default = Trigger` 本就是权威口径）；显式 `queue` 保留「投递但不唤醒」语义。**排水点升格**：队首 `QueueOnly` 出队时由驱动器升格为 `TriggerTurn`（排水即回合边界；`QueueOnly` 只相对「运行中回合」有意义）。**不动 reducer 的空闲分支**——`handoff_seal_drops_queued_inputs_instead_of_spawning_ghost_turns` 反证依赖「空闲态 QueueOnly 只入队」确定性窗口，该不变量原样保留（封箱后 `is_closed` 拒绝一切输入）。
- **outcome 结果面回归（修正 ADR-0014 切片 D）**：`last_turn_terminal` 返回 `(turn_id, terminal)`；`listed_agent_status` 统一以业务库最近回合终态为权威——Completed→`Completed`+终答（exit 0）、Failed→`Errored`+文案（exit 1）、Cancelled/Interrupted→`Interrupted` 无答案（取消没有结论）；loaded 空闲与卸载路径同源，不另立内存口径。
- **settled 判据叠加内存面**：`AgentRegistry::session_inflight`（活动回合或待处理输入任一存在即在飞）与 DB `Idle` 取合取；无树 = 无在驻 loop = 无在飞。
- **取消终态早退**：Cancelled 一律不回传父会话；取消事实由 `list_agents` / `wait_agent` 状态面承载（查询式，不推送），终答仍可从子会话 DB 回读。Completed/Failed 照旧回传（spawn 自动回调支柱不破，对照用例钉住）。
- **默认命名去重**：省略 `agent_name` 时在既有兄弟代理中取第一个空闲默认名（`sub` / `sub_2` / …；`validate_agent_name` 只收 `[a-z0-9_]`，后缀用下划线）；显式名字原样透传，显式重名仍由 spawn 侧 Fail-Closed 拒绝。

## 3. 被否决方案

- **reducer 空闲分支升级 QueueOnly**：会破坏封箱幽灵回合反证所依赖的确定性窗口（封箱前入队 vs 触发输入的顺序构造），且「仅入队」是契约语义。排水点升格即可闭合死锁。
- **取消终态带正文回传唤醒父会话**：违背 T-1-2「防复活已取消的父会话」不变量；父会话对取消的感知走查询面。
- **wait_agent 改事件推送**：ADR-0033 已裁「wait 单语义 = 只等目标终态」，事件面属协议层职责，不在本刀范围。

## 4. 红→绿反证清单（宪法第 12 条）

| 反证用例 | 旧实现症状（红） | 新实现（绿） |
| --- | --- | --- |
| `session_loop_tests::drained_queue_only_head_opens_the_next_turn` | 排水弹回队列，第二回合永不发生（请求数恒 1） | 队首 QueueOnly 升格开第二回合 |
| `lib_tests::send_message_defaults_to_trigger_delivery` | 省略 mode 得 `queue`（沉睡） | `trigger`；显式 queue 保持（对照用例） |
| `lib_tests::default_spawn_name_skips_taken_siblings` | 第二次无名 spawn 撞 `/root/sub` 被拒 | `sub_2` → `sub_3` 顺延 |
| `registry::tests::listed_agents_project_last_terminal_and_answer` | loaded 恒 Running、outcome 恒 None | Completed/Errored/Interrupted + 终答/exit 权威 |
| `registry::tests::wait_agent_does_not_settle_while_child_turn_is_inflight` | 落库空窗内假醒 `Settled` | 在飞等待超时，收口后才 Settled |
| `registry::tests::cancelled_child_terminal_does_not_retrigger_parent` | 空正文 TriggerTurn 唤醒父会话 | 取消早退不唤醒；Completed 照旧回传（对照） |
| `permission_collab_tests::collaboration_tools_auto_approve_without_prompting` | `AskUser { Exec, risk: High }` | 自批；既有 exec/net 审批断言不受影响 |

回归守卫：`handoff_seal_drops_queued_inputs_instead_of_spawning_ghost_turns`（封箱幽灵回合）与 `v2::tests::all_thirteen_specs_are_declared_with_pinned_metadata`（280 字符描述闸门，send_message 新描述已缩至 235 字符）保持绿。

## 5. 宪法第 8 条同窗整改

`qaqh-subagent/src/lib.rs`（1068→686）与 `qaqh-permission/src/permission.rs`（1247→1060）均超 1000 行受管制：本次修复的同提交将内联测试模块整体迁出为 `lib_tests.rs` / `permission_collab_tests.rs` / `permission_w3_w7_tests.rs`（断言语义与归属不变），两文件净行数大幅下降。

## 6. 追加修复（2026-11-30 · 合并后复审收官）

主提交合入后的全链路复审发现以下边缘缺陷，同窗修复（每项给出反证或机制级证据）：

1. **收口→排水衔接窗口假醒（`draining`）**：`finish_turn_phase` 清活动槽到驱动器排水出队之间存在无回合空窗，`wait_agent` 在跨回合边界假醒。新增 `SessionLoop::draining`（AtomicBool：收口时队非空置位；出队为空 / `abandon` 清位），`turn_inflight()` = 活动回合 ∥ draining；空闲态显式 `QueueOnly` 只入队，不再被 `pending_inputs` 误判在飞。反证：`registry::tests::wait_agent_settles_when_idle_child_has_only_explicit_queue_input`（旧实现死等超时必红）+ `session_loop_tests` 空闲 QueueOnly 不分配悬空 `TurnRuntime` 断言。
2. **空闲 QueueOnly 悬空运行时槽**：空闲态 `QueueOnly` 经 `send_input` 步进后效果为空，旧实现仍分配 `TurnRuntime`（悬空取消通道 + 刷新活动时钟）。现效果为空即早退。反证：`handoff_tests` 断言 runtime 槽保持 `None` 且 `turn_inflight() == false`。
3. **取消请求后 provider 完成的竞态收口**：`on_provider_completed` 在 `cancel_requested` 置位时提前 `finish_cancelled`，杜绝取消竞态下 `Completed` 抢跑。反证：`loop_sm::tests::sm_cancel_requested_then_provider_stop_settles_cancelled`（旧实现走 `finish_completed` 必红）。
4. **取消信号 watch 零接收者丢失**：tokio `watch::Sender::send` 在 `receiver_count == 0` 时返回 `Err` 且**不存值**（源码级核实），provider phase 尚未 subscribe 前的 `cancel.send(true)` 被静默丢弃。`TurnRuntime` 增持 `_cancel_rx` 保活 receiver（机制级证据：tokio `watch.rs:1082-1090`），取消语义由既有取消套件回归覆盖。
5. **`route_turn_terminal` 取消/中断早退前移**：Cancelled/Interrupted 在读取子会话 DB 终答前直接返回（同语义、省 IO；取消事实本就不回传），行为由 `cancelled_child_terminal_does_not_retrigger_parent` 回归覆盖。
6. **非 root 命名空间默认名顺延**：`list_agents` 快照与默认命名去重在调用方位于 `/morpheus` 等非 root 命名空间时回退查询调用方命名空间（旧实现 `/root` 越界拒绝 → 花名册空 → 重名 `sub`）。反证：`subagent::lib_tests::default_spawn_name_falls_back_to_morpheus_namespace`。
7. **同二进制测试环境共享锁**：`qaqh-runtime` lib 测试进程级 `QAQH_DATA_DIR`/`HOME` 并发 `set_var` 数据竞争与 tempdir 互踩，统一收口 `test_env::ENV_LOCK` + `isolated_service`；`listed_agents_project_last_terminal_and_answer` 扩展 loaded/unloaded 双驻留对偶断言。
