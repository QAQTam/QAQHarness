# ADR 草案:控制面热路径性能分级提案(基于 2026-12-06 审计残留项)

- 状态:**Proposed(草案,未实施部分见 §4)**
- 关联:2026-12-06 后端安全与性能审计 §2.2;ADR-0042(RingingV3)

## 1. 背景

审计 2.2 的四项建议中,两项已在 v27.x 落地(只读请求零 SQLite、回执落盘改 postcard 字节 + `accepted_at_ms` 索引)。残留两项构成当前控制面写命令热路径的主要成本:

1. **每个写命令 2 次 fsync**:`admit`(查旧+占位+COMMIT)与 `mark_terminal_reply`(终态+COMMIT)各一次事务,`synchronous=FULL` 下每次事务一次 fsync。
2. **`Shell::Write` 等流式写命令全量落盘回执**:桌面端每个按键一条 `Shell::Write`(无合并、`unbounded_send`),10 键/秒 = 20 次 fsync/秒,回执 TTL 300s 内最多 4096 条。

## 2. 选项

### A. 回执持久化分类(审计建议 1)
- `ControlRequest` 增加分级:流式/高频写命令(`Shell::Write/Resize/Close`)只走内存 `ReceiptTable`,不进 `PendingCommandStore` SQLite 表。
- 权衡:daemon 重启后这些回执丢失。但流式 shell 写本身无跨重启重放意义(shell 会话随连接断开即关),幂等窗口 300s 内内存表已覆盖重连重放。**断联重连(不重启)场景全覆盖**。
- 兼容性:纯服务端行为收窄,协议线缆不变。`receipts` 表仍保留给有持久副作用的命令(Shipment/Config/Mcp/Workspace 等)。

### B. `synchronous=FULL` → `NORMAL`(仅限回执库)
- WAL 模式下 `NORMAL` 只在 checkpoint 时 fsync,写延迟降一个数量级;代价是**进程崩溃**(非断电)可能丢最后几条已提交事务。
- 风险:回执表语义是"断联重放保护",daemon 崩溃后客户端重发同 command_id,若占位行丢失会重新执行副作用 → 违背幂等语义。**除非配合选项 A 把回执表行数压到极低,否则不建议**。
- 结论:仅作为选项 A 落地后的后续评估项,单独不做。

### C. 桌面端 Shell::Write 合并
- `shell_panel.rs` 的逐键 `unbounded_send` 改为 ~10ms 合并窗口(批量拼接)。
- 属桌面端(`desktop/`)范畴,按宪法属前端投影层优化;与选项 A 正交,建议在 desktop 侧另行立项。

## 3. 决议(拟)

采纳 **选项 A**:在 `PendingCommandStore::admit` 入口前按 `ControlRequest` 分类,流式写命令短路直达内存 `ReceiptTable`。协议零改动,fail-closed 语义不变(有持久副作用的命令仍走完整 SQLite 准入)。

## 4. 已实施(同窗口落地)

以下不属于本 ADR 决议范围,是审计残留项的直接修复:

| 修复 | 位置 |
|---|---|
| `request_fingerprint` Debug 字符串(≈4× 膨胀)→ postcard 字节哈希 | `v3_server/connection.rs` |
| hooks 子进程 `kill_on_drop` + 超时回收 + 有界输出读取 + HTTP Client 进程级复用 | `qaqh-config/src/hooks/runner.rs` |
| v3 accept 循环:瞬时错误退避重试(不再整机停机)+ `MAX_PEERS=64` | `core/src/server.rs` |

## 5. 被否决的选项

- **回执表整体内存化**:违背"断联重放保护"的持久语义(ADB 审计确认 SQLite 权威),否决。
- **`synchronous=NORMAL` 单独启用**:见 §2-B,幂等语义风险,否决。
