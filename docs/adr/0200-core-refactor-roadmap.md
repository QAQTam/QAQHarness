# ADR-0200：先恢复消息顺序，再收敛 Agent 状态

状态：`提议中（未实施）` · 2027-01-01 · 取证基线 `53c84d93`

## 决策范围

把两个可分别验证的问题拆开：同一轮内容在转发、落盘和重连后是否保持顺序；同一时刻不同入口看到的 Agent 状态是否一致。不以删行数为验收标准，不重写 Agent、不新增工作区。本组只记录方案，未采纳前不覆盖已有 ADR。

已确认固定双槽、分类投影、前端分组遍历会丢失交错信息。尚未拿到用户现场的原始供应商流、V3 事件和 GUI 录像，不能把每次错序都归为同一原因。路径行号以取证基线为准。

## 实施顺序（按工作窗口，不承诺一天完成一个窗口）

1. [0201 供应商输入与内容身份](0201-ordered-assistant-content.md)：先固定反例，找到解码后首次丢序的位置。只动模型事件与引擎收集器，不同时合并 SDK。
2. [0202 持久化](0202-ordered-timeline-commit.md) 与 [0203 RingingV3](0203-live-order-contract.md)：共用同一组身份样例，分别证明事务与传输。冻结前合审 [0213 边界](0213-session-contract-boundaries.md)、[0214 生命周期](0214-block-lifecycle.md)、[0215 快照恢复](0215-session-recovery.md) 与 [0216 合帧](0216-delta-continuity.md)。先冻结协议、跑 duplex，再切生产者和消费者；存储迁移不得混入协议变更。
3. [0217 客户端投影](0217-client-session-projection.md) 与 [0204 Desktop](0204-desktop-timeline-order.md)：先裁决唯一归约器归属，同一脚本跑实时、重连、重启和分页；按 [0218 退役门禁](0218-session-contract-cutover.md) 确认所有 V3 消费者完成切换才允许发布。0213–0218 均为提议中、未实施，纳入本次协议设计，不另排第二次硬切。
4. [0205 退役清单](0205-retire-state-detours.md)：按可独立编译的删除单元提交。与 0201 都涉及流式命名，先证明实际事件路径再删旧分支。
5. [0206 活动投影](0206-agent-activity-authority.md) → [0207 Turn 与挂起](0207-turn-and-suspension.md)：先固定对外行为，再改变内部所有权。状态组不依赖新线缆。
6. [0208 外围去重](0208-backend-dedup-boundaries.md)：单独排期，任何一项都不阻塞错序修复。
7. 工具调用专题（0209–0212 均为提议中、未实施）：[0209 请求与执行事实](0209-tool-call-facts.md) 以 0202 的声明提交和 0205 的删除边界为准。[0210 准备与调度](0210-tool-preparation-and-scheduling.md) 接续 0207 的挂起资源；[0211 结果提交](0211-tool-result-commit.md) 先独立验证 Owner 事务，再切换调度者的提交确认。两者分别验证，不把执行成功等同于入库成功。
8. [0212 注册与宿主边界](0212-tool-registry-boundary.md)：接续 0208 暂缓项，以 `exec_command` 为第一条取证路径，不授权全局删除 ToolManager，不阻塞顺序与状态组。

不选一次性跨层重写：同一差异可能来自解码、事务、合帧或展示，必须能在每个边界单独回放。也不选先改 Desktop 排序：已合并的正文无法从 `ord` 反推。

## 共用验收记录

- [ ] 每个修复在基线记录失败命令、断言和最小输入，再记录同一用例通过的提交与日志。纯删除项记录调用图、行为基线及删除后零引用，不伪造失败。
- [ ] 样例用本地合成或脱敏数据。记录 provider、turn、attempt、逻辑序号、内容类型、块与调用的关联、事件 seq、epoch、提交 ord；不记录密钥、真实参数或不可展示的推理内容。
- [ ] 在 `core/` 定向运行相关 crate 测试；每次 Cargo 前从仓库根执行 `scripts/cargo-guard.ps1`（其他平台 `.sh`），失败即停。重负载前检查资源，不并发启动 Cargo。
- [ ] 涉及冻结面执行仓库 exporter 的 `check --against`，记录机器分类。仅由 exporter 或 `--rebaseline` 生成基线。未运行的平台、真实模型和 GUI 单列，不能以单测代替。
- [ ] 每篇分别回填采纳、实现、验证结果。若中途停止，不发布半套协议；未验证的删除候选留在原实现，不加兼容分支。

## 已有约束（按各篇正文核对）

- [0042](0042-ringing-v3-rust-native-ipc-and-quic.md) 已采纳、部分实施：四流隔离、原子订阅与严格同版继续有效。
- [0049](0049-v4-9-tool-architecture-and-codemode-v2.md) 已采纳并实施：保留原生工具、强类型产物、审计与确定性调度。0210 对写失败后剩余只读项的短路范围提出细化，采纳前不覆盖原决策。
- [0050](0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)、[0056](0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md) 已采纳并实施：保留 per-root Actor、Reducer/Effect 和单事件总线。
- [0053](0053-agent-teammate-peer-model.md) 主决策已采纳并实施，附录分项状态不同；不恢复旧队友模型。
- [0098](0098-tool-call-view-single-source-and-search-contract.md) 正文标记已采纳、未实施；[0105](0105-qaqh-llm-collapse-sdk-adapter-split.md) 提议中、未实施；[0108](0108-desktop-smooth-stream-cursor.md) Proposed，A 已实现、B 未实现，GUI 未验。源码现有字段不等于整篇已交付。
