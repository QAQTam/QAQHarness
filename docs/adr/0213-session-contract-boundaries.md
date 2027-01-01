# ADR-0213：RingingV3 会话契约与状态所有权

状态：`提议中（未实施）` · 2027-01-01 · 基线 `53c84d93` · [实施索引](0200-core-refactor-roadmap.md)

## 问题

`qaqh-protocol/src/session.rs:261–385` 能表示有 `ord` 的历史块和工具视图，却没有有序活动块窗口。`stream.rs:654–735` 分别按块和调用发送预览。Desktop 在 `qaqh-gpui-session/src/reducer.rs:287–420` 更新多个集合，再在 `timeline.rs:1694–1745` 按集合展开。增加一个消费者，就可能多出一种交错顺序解释。

本组细化 [0203](0203-live-order-contract.md) 的同一次冻结和 [0204](0204-desktop-timeline-order.md) 的消费边界，不安排第二次协议切换。两篇均为提议中、未实施。沿用 [0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（已采纳、部分实施）的本地 IPC、远程 QUIC、四流隔离、Rust 强类型、严格同版及命令幂等；不预定 V4，不改控制面或移动端本机自治路径。

## 决策

1. 引擎按 [0201](0201-ordered-assistant-content.md) 提供可展示内容原序；Owner 按 [0202](0202-ordered-timeline-commit.md) 串行裁决位置、事务与发布。只有持久化提交能产生正式 `ord`。
2. `qaqh-protocol` 表达获准展示的状态、身份和变化。活动四态沿用 [0206](0206-agent-activity-authority.md)；不把驻留、挂起资源、Hook、调度波次或模型私有内容复制到线缆。工具卡、审批和进程各有自己的事实来源。
3. `qaqh-client` 对同一会话窗口只维护一份逻辑行序及恢复游标。前端决定折叠、隐藏、滚动和动画，不能从缓存顺序补造行。只消费事件的程序不必实例化时间线。

借鉴 Codex 的 thread/turn/item 分层来区分回合和内容；不直接照搬通知序列，因为这里还要恢复活动尾窗、跨页定位工具并支持多端接入。相比全量快照逐帧替换，增量节省带宽但要求验证合帧与重放等价；相比各端自行拼装，集中归约增加客户端职责，但只需维护一套恢复规则。

## 采纳条件

- [ ] 用同一条 `R,A,X,B,Y` 脚本和并发用户输入核对 [0214 生命周期](0214-block-lifecycle.md)、[0215 恢复](0215-session-recovery.md)、[0216 合帧](0216-delta-continuity.md)，冻结前解决位置冲突和预算上限。
- [ ] [0217 共享投影](0217-client-session-projection.md) 与 [0204](0204-desktop-timeline-order.md) 明确同一归约器的归属；按 [0218](0218-session-contract-cutover.md) 一次切换。本文不授权删事件或改存储。
