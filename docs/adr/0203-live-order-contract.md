# ADR-0203：RingingV3 流式位置、定稿与重连契约

状态：`提议中（未实施）` · 2027-01-01 · **尚未冻结线缆** · [实施索引](0200-core-refactor-roadmap.md)

## 缺口

`qaqh-protocol/src/stream.rs:654–725` 中 Answer/Reasoning delta 按 BlockId，工具参数按 ToolCallId；三者为 Replaceable。`BlockFinal` 给出内容引用，`TimelineAppended` 表示已落库且带权威 ord。仅凭第一条可合并增量的接收时刻无法重建跨类型位置，尤其是订阅者中途加入时。

## 拟冻结的行为

- [0201](0201-ordered-assistant-content.md) 在首次观察时确定相对顺序。服务端为当前 epoch 中的活动响应维护有界、有序的临时块集合。开始、工具身份绑定、撤销、正式提交均须可靠可恢复；内容增量可合并，但不得跨身份、代际或生命周期边界。
- 开始信息至少能确定 session、turn、attempt、块身份、类型及相对位置，可由外层作用域提供。工具 ID 晚到时可先占不可执行的位置，绑定后才发按调用 ID 寻址的预览。若协议原生顺序有缺口，只发布可证明的有序前缀。
- 同一位置从临时转正式沿用 BlockId。以 [0202](0202-ordered-timeline-commit.md) 提交后的 ord 为准；工具状态更新、`BlockFinal` 不另开位置。按序提交前缀时，未提交后缀仍可见。活动块相对于其他已提交事件的锚点必须与 Owner 提交策略一致；并发插入用户输入或系统块时用夹具明确验证。
- 取消、重试、截断和失败必须使未提交位置有明确归宿。迟到 delta 不得复活旧块。相同身份重复事实幂等，不同身份争用同一位置或重放缺口触发显式重同步，不在客户端猜测。
- 快照携带恢复当前尾窗所需的活动顺序、身份绑定和有界内容基线，配合同水位原子订阅与 replay tail。不能只在广播里发一次开始事件。大内容按引用，慢客户端不得阻塞控制、PTY、Blob；可靠队列溢出不得静默丢帧。

## 冻结前的选择

先逐项核对现有事件、快照与重放是否能表达上述事实。若不能，提议用强类型可靠生命周期事件和对应快照字段补齐；具体名称、字段、限制值、指纹和版本号由冻结变更给出。禁止把未提交占位伪装为 `TimelineAppended`，禁止 JSON 旁路、客户端时间戳补序和新旧帧双读。不会为保留旧版本号而削弱恢复要求。

影响：`qaqh-protocol`、`qaqh-session` 的 pump/replay、`qaqh-core` 的真实 bridge 与 server、`qaqh-client` 及所有穷举事件的消费者。先盘点 Desktop、TUI、Pets、FFI 等实际调用点。遵守 [ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（已采纳、部分实施）。

## 切换门禁

- [ ] 在 `tokio::io::duplex` 上先证明现状反例，再冻结事件、快照和预算；对相同输入断言实时、在每个边界断连重订、从快照接尾三者结果相同。
- [ ] 强制合帧、迟到绑定、终态前积压、同一提交重复投递、epoch 截断和 replay 缺口。检查可靠边界、四流隔离、取消、幂等回执、权限与多客户端。
- [ ] 分别覆盖真实后端和协议测试后端。若改 wire，执行 exporter `check --against`、按分类再冻结、验证 ALPN/版本/指纹不匹配拒绝连接。不得与 SQLite 迁移合并。
- [ ] 上述验证通过后才切换 [Desktop](0204-desktop-timeline-order.md) 和其他消费者。按 [0200](0200-core-refactor-roadmap.md) 记录未验平台。
