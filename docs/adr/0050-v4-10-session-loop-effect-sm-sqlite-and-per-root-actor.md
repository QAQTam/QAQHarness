# ADR-0050: v4.10 内核重构——`SessionLoop` Effect 状态机、纯血 SQLite、Per-Root Actor 与 `qaqh-ringing-contract` 清零

状态: `已采纳（未实施）` · 2026-11-28 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0045](0045-core-vocab-tool-mode-and-catalog.md)、[ADR-0046](0046-native-structured-visualization-no-webview.md)、[ADR-0047](0047-audit-and-journal-consolidation.md)、[ADR-0048](0048-permanently-abolish-session-driver-seat.md)、[ADR-0049](0049-v4-9-tool-architecture-and-codemode-v2.md)

---

## 背景（基于 `main` 当前代码事实）

`v4.8` 已物理清除 RingingV2 传输外皮，`v4.9` 已完成工具侧 Trait 化（`AsyncTool` / `ToolArtifact` / `ToolFailure` / 波次并发与短路 / 首回合冻结面）。内核层仍存在以下阻塞 `v4.11` 桌面封板的四大技术债：

1. **三层历史协议过渡债仍在内核热路径运转**：
   - `crates/qaqh-ringing-contract/`（1,456 行）仍被 `qaqh-daemon`、`qaqh-runtime`、`qaqh-agent-runtime`、`qaqh-session`、`qaqh-process-tools`、`qaqh-gitx`、`qaqh-subagent`、`qaqh-ringing`、`qaqh-ringing-runtime` 依赖；
   - `SessionOwner` 生产老词表事件，再经 `crates/qaqh-daemon/src/v3_bridge/projection.rs` 及 `projection/`（共 1,416 行）二次翻译为 `qaqh_ringing_v3::SessionEvent`；
   - [crates/qaqh-types/src/tool_result.rs](../../crates/qaqh-types/src/tool_result.rs)（1,008 行）保留只读兼容壳，`ToolCallView` 尚未在 `qaqh-ringing-v3` 中消费 `v4.9` 产出的强类型 `V3ToolView` 与脱敏 `ToolFailureView`。
2. **三大单体上帝文件违反宪法 #8（`> 1,000` 行管制）**：
   - `crates/qaqh-agent-runtime/src/session_loop.rs`：2,601 行，回合状态转移、Provider 流、工具派发、Hook、交互、SQLite 持久化全部耦合；
   - `crates/qaqh-session/src/db/store.rs`（2,462 行）与 `crates/qaqh-session/src/db/schema.rs`（1,577 行）：背负 `schema 5..13` 升级阶梯、`outcome_json` 与老 `ToolResult` JSON 糊；
   - `crates/qaqh-session/src/owner.rs`：2,205 行。
3. **中央 `AgentRegistry` 互斥锁（`L-01`）与全局静态信任集**：
   - [crates/qaqh-runtime/src/service.rs:15](../../crates/qaqh-runtime/src/service.rs#L15) 仍持 `Arc<Mutex<AgentRegistry>>`；
   - [crates/qaqh-workspace/src/authorization.rs:515](../../crates/qaqh-workspace/src/authorization.rs#L515) 仍存在全局静态 `static GLOBAL_TRUSTED`。
4. **单会话长跑导致小模型在强制压缩后失真**：
   - 仅依靠宏观 Plan、无切片刚性契约且靠长会话压缩续跑时，小模型在编译阻力下易退化为填 `Default::default()` / `None` 占位、留 compat 壳或改弱测试断言。

---

## 决策

1. **统一词汇入 `qaqh-core-vocab` + `qaqh-ringing-v3` 直通 `ToolArtifactView` / `ToolFailureView`**：
   - 领域原语（`GoalView`、`WorktreeView`、`WorktreeBindingView`、`GitSnapshot`、`TodoListSnapshot`、`ExecSessionState`、`ExecStopReason`、`TaskView`、`AgentPath`、`InterAgentActor`、`InterAgentEnvelope`、`ProviderFinish` 等）归口 `qaqh-core-vocab`；
   - `qaqh-ringing-v3::ToolCallView` 直接新增结构化 `view: Option<ToolArtifactView>` 与 `failure: Option<ToolFailureView>`，严禁带 `V3` 业务前缀、严禁 `serde_json`、严禁 `skip_serializing_if` / `serde(default)` / `serde(alias)`（`postcard` 位置编码安全红线）；改动同步递增 `crates/qaqh-ringing-v3/protocol_rev.txt` 并由 `build.rs` 自动重算 `PROTOCOL_FINGERPRINT`。
2. **纯血新 SQLite 格式与模块化 `SessionOwner`**：
   - `SCHEMA_VERSION` 跃升至 `20`（`MIN_SUPPORTED_SCHEMA = 20`），**物理删除 `schema 5..13` 全部历史迁移代码与旧对话行兼容分支**，遇到旧版本数据库一律 Fail-Closed 返回显式错误提示重库；
   - `tool_calls` 表以 `view_postcard BLOB` / `failure_postcard BLOB` 与结构化终态列取代旧 `ToolResult` JSON；
   - 拆小 `qaqh-session/src/db/`（`schema.rs`、`sessions.rs`、`turns.rs`、`timeline.rs`、`tool_calls.rs`、`exec_sessions.rs` 等）与 `owner/`，全模块单文件非测试代码严格 `< 600` 行；`SessionOwner` 直接落库并广播 `qaqh_ringing_v3::SessionEvent`（保留 `attach_after` 原子回放尾语义，禁止回放漏帧）。
3. **`SessionLoop` 纯 Effect 状态机与 4 Trait 解耦**：
   - 物理拆解 `session_loop.rs`（2,601 行）为纯同步状态机 `loop_sm/`（`step(&mut LoopState, LoopInput) -> Vec<LoopEffect>`）+ 4 个窄 Trait（`ProviderPort`、`ToolExecutor`、`InteractionPort`、`SessionSink`）+ 薄异步驱动器 `loop_driver.rs`，单文件非测试代码严格 `< 600` 行；
   - 工具结果链路直接消费 `ToolArtifact` → `ModelToolOutput` / `ToolArtifactView` / `AuditArtifactFacts`，不再生成 `qaqh_types::ToolResult`。
4. **Per-Root Actor 消除 `L-01` 中央锁，显式注入取代 `GLOBAL_TRUSTED`**：
   - 用 `RootDirectory`（轻索引 `SessionId -> RootHandle`，只存通道句柄、不裹阻塞 IO）与每根会话树独占异步任务 `RootActor` 替换 `Arc<Mutex<AgentRegistry>>`；树内父子协作、配额、消息投递与下线由本树 Actor 串行裁决，跨树零争用；
   - 物理删除 `authorization.rs` 中的 `static GLOBAL_TRUSTED`，改为由 `QaqhService` 持有的显式 `TrustedFolderStore` 并经 `ToolPolicySnapshot` 传入授权层。
5. **物理清场 `qaqh-ringing-contract`、`v3_bridge/projection/` 与 `qaqh-types/src/tool_result.rs`**：
   - `v3_bridge` 直接消费 `SessionOwner` 产出的 `v3::SessionEvent`，整目录物理删除 `crates/qaqh-daemon/src/v3_bridge/projection.rs` 与 `projection/`、`crates/qaqh-ringing-contract/` 及 `crates/qaqh-types/src/tool_result.rs`。
6. **边界锁定与 QAQHarness `handoff` 施工法**：
   - [ADR-0047](0047-audit-and-journal-consolidation.md) 单写者文件账本保持不动，绝不并入 `qaqh.db`；
   - [ADR-0046](0046-native-structured-visualization-no-webview.md) 可视化组件树 DTO 从本计划主线剥离，留作独立后续切片或 `v4.11` 桌面联调，不干扰核心四大件；
   - `v4.10` 全程采用 **`V4_10_EXECUTION_PLAN.md` + `P5-0..P5-4` 刚性 Spec + 一会话一切片 `handoff`**，禁止长会话依赖强制压缩跨切片混做。

---

## 被否选项

- **保留 `qaqh-ringing-contract` 作为 re-export 兼容壳**：违反宪法 #2/#8，会让新旧枚举并存继续制造翻译漂移。
- **在 SQLite 引入 `migrate-on-read` 或保留 `schema 5..13` 兼容转换**：宪法 #6/#8 明确 `v4.10` SQLite 直接切纯血新格式、不背旧对话行历史包袱。
- **只把 `session_loop.rs` 拆成几个大 impl 块而不做 Effect 状态机拆分**：无法脱离 IO 进行确定性表驱动验证，单文件很快回弹 > 1,000 行。
- **把 `Mutex<AgentRegistry>` 简单换成 `RwLock<AgentRegistry>`**：写操作（spawn/unload/quota）仍锁死全部无关根树，且无法消灭同步锁跨越阻塞/通道边界的结构问题。
- **把所有 5 个切片塞进单个 Agent 会话靠强制压缩硬推**：上下文稀释后必发编译阻断偷懒、弱化断言与接口不闭合。

---

## 后果

- **正面收益**：全仓消除 `1,456 + 1,416 + 1,008` 行契约与投影冗余，四大单体文件全部收敛到 `< 600` 行模块，RingingV3 真正成为前后端与存储层共同遵循的唯一权威模型，根除 `L-01` 中央锁并打通 `ToolArtifact` 到 GPUI 强类型卡片的最后一公里。
- **破坏性与约束**：
  - 存量旧格式 `qaqh.db`（`schema <= 13`）在 `v4.10` 启动时直接 Fail-Closed 拒绝，需重建库（开发者/测试环境预期行为）；
  - `qaqh-ringing-v3::PROTOCOL_REV` 与 `PROTOCOL_FINGERPRINT` 变更后，姐妹仓 `../qaqh-gpui` 需按统一指纹同步消费新版 `ToolCallView`（纳入 `v4.11` 桌面全量联调清单）。

---

## 落地清单（对应 `docs/v4.9-4.11/V4_10_EXECUTION_PLAN.md`）

- [ ] `P5-0`：`qaqh-core-vocab` 补齐领域原语 & `qaqh-ringing-v3::ToolCallView` 直通 `ToolArtifactView` / `ToolFailureView`（Spec：[P5-0](../v4.9-4.11/specs/v4.10/P5-0-v3-vocab-and-tool-view.spec.md)）
- [ ] `P5-1`：纯血新 SQLite（`schema = 20`）+ 模块化 `SessionOwner` 直产 `v3::SessionEvent` + `process-tools`/`gitx`/`subagent` 脱钩 `qaqh-ringing-contract`（Spec：[P5-1](../v4.9-4.11/specs/v4.10/P5-1-pure-sqlite-and-v3-owner.spec.md)）
- [ ] `P5-2`：`SessionLoop` 纯 Effect 状态机 + 4 Trait 替换 2,601 行 `session_loop.rs` + 断开 `qaqh-types::ToolResult`（Spec：[P5-2](../v4.9-4.11/specs/v4.10/P5-2-session-loop-effect-sm.spec.md)）
- [ ] `P5-3`：`RootDirectory` + Per-Root Actor 消灭 `Mutex<AgentRegistry>` + `TrustedFolderStore` 消灭 `GLOBAL_TRUSTED`（Spec：[P5-3](../v4.9-4.11/specs/v4.10/P5-3-per-root-actor-and-trusted-store.spec.md)）
- [ ] `P5-4`：`v3_bridge` 直通 V3 流 + 物理删除 `qaqh-ringing-contract/`、`v3_bridge/projection/` 与 `qaqh-types/src/tool_result.rs` + 全仓门禁收官（Spec：[P5-4](../v4.9-4.11/specs/v4.10/P5-4-demolish-contract-and-projection.spec.md)）

## 未验范围（诚实登记）

- 本 ADR 当前状态为 **`已采纳（未实施）`**：尚未新建 `qaqh-wt-v4.10-*` worktree，亦未修改任何 Rust 源码或运行 `P5-0..P5-4` 目标门禁；
- `../qaqh-gpui` 对应新 `PROTOCOL_REV` 与 `ToolArtifactView` / `ToolFailureView` 的实际 UI 渲染交互留待 `v4.11` 桌面联调验证；
- [ADR-0046](0046-native-structured-visualization-no-webview.md) 原生结构化可视化组件帧细节不在本次 `P5-0..P5-4` 中实施。
