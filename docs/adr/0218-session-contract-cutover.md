# ADR-0218：会话事件退役证据与 RingingV3 切换门禁

状态：`提议中（未实施）` · 2027-01-01 · 基线 `53c84d93` · [0203](0203-live-order-contract.md) 尚未冻结线缆

## 候选，不是删除授权

- `BlockFinal`：`qaqh-core/src/v3_server/facade/session.rs:447–454` 在测试后端追加答案后发送；`qaqh-session/src/owner/context.rs:55–100` 在事务提交后发送 `TimelineAppended`。Desktop `reducer.rs:335–347,413–420` 两处都结束流式槽位，前者只在已有正式行时替换内容。不能由此认定生产端必然双发。逐项核对 CLI、SDK、FFI 和测试后端是否依赖独立封口；若封口可先于提交并改变可观察行为，保留其语义但不另建行，否则由提交覆盖并退役旧事件。
- `AnswerDelta` / `ReasoningDelta`：仅在块种类可从可靠开始或快照恢复、隐藏推理与授权边界不变时共用追加形式。不能通过读取首段文本推断类型。
- `ToolArgumentsDelta` / `ToolOutputDelta`：保留参数与输出两个通道，分别证明预览合并、闭合与输出预算。`ToolCallUpdated` 仍是执行视图，不能用参数闭合代替执行授权，不能用执行成功代替 [0211](0211-tool-result-commit.md) 的结算成功。

## 切换顺序

1. **先证伪**：按 [0200](0200-core-refactor-roadmap.md) 记录基线失败输入、命令和断言。追踪真实 Owner、bridge 与测试后端，以及 Desktop、TUI、Pets、CLI、SDK、FFI 中实际消费点。每个候选记录生产者、消费者、保留行为、替代事实和删除条件；纯删除不伪造失败。
2. **冻结一次**：把 [0213](0213-session-contract-boundaries.md) 至 [0216](0216-delta-continuity.md) 纳入 0203 同一份契约。先裁决并发插入、独立封口、恢复游标及字节预算，再定 DTO、版本和指纹。执行 exporter `check --against`，按机器分类处理，仅用 exporter 或 `--rebaseline` 更新基线。
3. **先证明再接线**：用 `tokio::io::duplex` 验证实时、合帧、断连、快照接尾、撤销与重放等价；验证错误 ALPN、版本、指纹拒连，四流隔离、权限、多客户端、幂等回执和断连不杀进程。真实后端与测试后端分别跑同一脚本，不能互相替代。
4. **同窗切换**：通过协议门禁后切换生产者、[0217](0217-client-session-projection.md) 和实际消费者，按 [0204](0204-desktop-timeline-order.md) 验证桌面。删除被替代的分支与拼序逻辑并检查零引用。禁止新旧帧双读、双写、别名及旁路；SQLite 迁移另案处理。
5. **发布裁决**：记录红绿证据、预算实测、各端构建和真实 GUI/平台未验项。任一必要消费者未切换、恢复反例未通过或冻结证据缺失，不发布半套契约。失败时保留上一套完整可发布版本，不靠运行时降级。

## 当前记录

- [ ] 退役清单与影响面已逐项确认。
- [ ] 冻结分类、协议测试、真实链路和消费端验收已归档。
- [ ] 各篇分别回填状态。本文不代表任何事件已经删除或任何门禁已经通过。
