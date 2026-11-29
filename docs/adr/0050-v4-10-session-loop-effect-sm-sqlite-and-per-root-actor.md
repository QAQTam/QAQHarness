# ADR-0050: v4.10 内核重构——`SessionLoop` Effect 状态机、纯血 SQLite、Per-Root Actor 与 `qaqh-ringing-contract` 清零

状态: `已采纳并实施（P5-0..P5-4 已合入 main @ c015187e；v4.11 D1-1 遗留收口见文末附录）` · 2026-11-28 采纳 · 2026-11-29 实施收官 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0045](0045-core-vocab-tool-mode-and-catalog.md)、[ADR-0046](0046-native-structured-visualization-no-webview.md)、[ADR-0047](0047-audit-and-journal-consolidation.md)、[ADR-0048](0048-permanently-abolish-session-driver-seat.md)、[ADR-0049](0049-v4-9-tool-architecture-and-codemode-v2.md)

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

- [x] `P5-0`：`qaqh-core-vocab` 补齐领域原语 & `qaqh-ringing-v3::ToolCallView` 直通 `ToolArtifactView` / `ToolFailureView`（Spec：[P5-0](../v4.9-4.11/specs/v4.10/P5-0-v3-vocab-and-tool-view.spec.md)；提交 `82b00a71`）
- [x] `P5-1`：纯血新 SQLite（`schema = 20`）+ 模块化 `SessionOwner` 直产 `v3::SessionEvent` + `process-tools`/`gitx`/`subagent` 脱钩 `qaqh-ringing-contract`（Spec：[P5-1](../v4.9-4.11/specs/v4.10/P5-1-pure-sqlite-and-v3-owner.spec.md)；提交 `cdb6f748`）
- [x] `P5-2`：`SessionLoop` 纯 Effect 状态机 + 4 Trait 替换 2,601 行 `session_loop.rs` + 断开 `qaqh-types::ToolResult`（Spec：[P5-2](../v4.9-4.11/specs/v4.10/P5-2-session-loop-effect-sm.spec.md)；提交 `c6591092`）
- [x] `P5-3`：`RootDirectory` + Per-Root Actor 消灭 `Mutex<AgentRegistry>` + `TrustedFolderStore` 消灭 `GLOBAL_TRUSTED`（Spec：[P5-3](../v4.9-4.11/specs/v4.10/P5-3-per-root-actor-and-trusted-store.spec.md)；提交 `4286ff84`）
- [x] `P5-4`：`v3_bridge` 直通 V3 流 + 物理删除 `qaqh-ringing-contract/`、`v3_bridge/projection/` 与 `qaqh-types/src/tool_result.rs` + 全仓门禁收官（Spec：[P5-4](../v4.9-4.11/specs/v4.10/P5-4-demolish-contract-and-projection.spec.md)；提交 `87765994` + 审计整改收官提交，实施记录见下节）

## P5-4 实施记录（2026-11-29，收官切片）

**清零收官**：旧 ringing 命令契约 crate 整目录物理删除（词表 verbatim 内化至 `qaqh-ringing/src/command_values.rs`，wire 形状冻结钉测试随迁）；v3_bridge 直通投影辅助模块五文件拆除（只余 `projector.rs` 帧直通泵 + 删除守卫，无读者的代际簿记同步删）；`qaqh-types/src/tool_result.rs` 物理删除，工具载荷收敛为瘦身 `ToolOutputPayload{status, text, truncated, error, diff, images}`（信封死面——data/display/metrics/context/continuation 等零读者面——物理删除；`session.turn` 退役命令整体移除）。

**观测面归属决断**：`SessionActivity` / `ExecSessionView` / `ContentValue` 族等活线缆 wire DTO verbatim 迁入 `qaqh-runtime/src/ringing/views.rs`（与 `service_methods.rs` 的 `FsEntry` 同址先例一致，JSON 逐字节冻结）；这不是"小号契约模块"重建——v3/vocab 的重设计词表（from/to Actor、简化 TaskView/WorktreeView）留给 `v4.11` GPUI 对齐时收敛。内部读模型 runtime 自有 slim 化：`SessionMetadataPatch`（9 字段，运行时零读者列物理删）、`RuntimeTaskBoardSnapshot`（subagent DTO 直填）。

**§4.1 端到端红测与 reviewer 整改反证**：
- `v3_bridge_streams_deliver_tool_artifact_view_and_failure_view_end_to_end`（daemon `v3_bridge/tests.rs`）——真实 `QaqhService` + RealBackend + 本地 IPC + `V3Client` 全链路；成功结算的 `ToolArtifactView` 原样直达 `SessionEvents` 订阅端（流零改写），失败结算经 `project_v3_failure` 脱敏（`with_cause` 的内部原因链物理不出线）。随测新增 daemon dev-dependency `qaqh-tool-core`（测试面驱动 v2 事实源）。
- `execute_preserves_v2_failure_card_from_tool_execute`（agent-runtime `tool_job.rs`）——针对 reviewer 发现的 `ToolExecResult.failure` 在结算热路径被弃接断点做红→绿反证：修通 `exec_error_terminal` 与 `tool_execute` 优先透传 `failure_view(exec_result.failure)` 后，`ArgsDecode` / `field_violation` / `recovery_hint` 经真实 `WorkspaceToolPort::execute` 完整保真送达 `ToolCallView.failure`。
- 同步修复 `qaqh-core-vocab/src/domain.rs` 注释触发 `v3-ci.yml` Step 2 禁词表扫描失败的问题、拆分 `exec_session/types.rs` 与 `execution_audit.rs` 使 `manager.rs`（`1,644 → 1,542`）与 `execution.rs`（`1,084 → 779`）双双实现净行数下降、清理 `qaqh-daemon`/`qaqh-agent-runtime` 编译警告并将 workspace 版本升至 `4.10.0`。

**测试替身读数口显式化**：`TestToolResult{payload, output, details}`（file-tools / process-tools 同款）——失败分支的结构化重试元数据（`match_count` / `total_lines` 等）读 `ToolError.details`（live 面：`to_v2_failure` 消费 `path`/`closest_match` 进 v2/v3 管线），模型 wire 载荷不携带。

## 未验范围（诚实登记，2026-11-29 收官时点）

- `../qaqh-gpui` 对应新 `PROTOCOL_REV` 与 `ToolArtifactView` / `ToolFailureView` 的实际 UI 渲染交互留待 `v4.11` 桌面联调验证；`ContentBlock::ToolResult` 的载荷已换型为瘦身 `ToolOutputPayload`（TS 导出目录 `qaqh/` 需随 GPUI/TS 对齐一并重生成）；
- [ADR-0046](0046-native-structured-visualization-no-webview.md) 原生结构化可视化组件帧细节不在本次 `P5-0..P5-4` 中实施；
- `EmitActivity` 事件仍为 no-op 透传，活动快照消费面（`directory.activities()`）已就绪，接通留待 `v4.11`；
- `TodoItemView` 双形状分歧（P5-1 遗留：v3 直通版与宿主 snapshot 版字段集不同）在 `v4.11` 收敛；
- `qaqh-core-vocab` 枚举面为 postcard 设计、个别 JSON 面缺 `rename_all` 的 snake_case 遗漏清单见 P5-0 验收记录，`v4.11` 统一收敛；
- `windows-latest` CI 矩阵与 Linux 桌面真机联调留待对应平台 / `v4.11` 桌面封板阶段验证。

**v4.11 D1-3 收口对照（2026-11-29，逐项关闭说明；关闭 = 验收日志条目引用）**：

| 未验项 | 关闭说明 | 去向 |
|---|---|---|
| GPUI `ToolArtifactView`/`ToolFailureView` 渲染交互 | 消费面已实施（timeline 17 变体 + 失败卡直投） | 关闭于 D1-1-6；真窗口交互 → W-01..W-06（如实登记） |
| TS 导出目录重生成 | 随 V2 金标准化石退役关闭：`docs/api-surface/`（`v4.0`/`v4.1`/`v4.2`，1,902 文件 / 8.2 MiB）已由 ADR-0054 `P6-0` 物理删除，全仓 0 活跃消费端，重生成待办失去客体 | 关闭于 ADR-0054 `P6-0`（v4.12） |
| `EmitActivity` no-op 透传 | 已接通（cells 单权威 + seq 单调 + cancel 路径发射） | 关闭于 D1-1-1 |
| `TodoItemView` 双形状分歧 | 四合一单形状收敛（core-vocab 唯一权威） | 关闭于 D1-1-2 |
| 枚举 snake_case 遗漏清单 | 28 枚举 golden 表驱动收敛 | 关闭于 D1-1-3 |
| `windows-latest` CI + Linux 真机 | 本机无 Windows 实机；CI 结论与实机项如实登记 | 去向 D1-3 W-12 / W-01..W-11 |

---

## 附录（v4.11 D1-1 遗留收口留痕，2026-11-29）

### A. `qaqh-core-vocab` 枚举 JSON 面 snake_case 收敛（spec §4）

28 枚举补 `#[serde(rename_all = "snake_case")]`（`domain.rs` 17 + `exec.rs` 2 +
`tool_catalog.rs` 6 + `tool_mode.rs` 1 + `agent.rs` 2，另 `TodoStatus` 随四合一
自带）：`ActivityState` / `TurnTerminal` / `ContentRef` / `PermissionGrantScope` /
`GoalStatus` / `TurnPhase` / `CredentialSource` / `ExecOutputSource` /
`InteractionEndStatus` / `HookRunStatus` / `ProviderFinish` / `AssistantBlockKind` /
`PermissionDecisionKind` / `ActorKind` / `InputPurpose` / `InputKind` / `TitleSource` /
`ExecSessionState` / `ExecStopReason` / `ToolGroup` / `ToolRiskLevel` /
`ToolConcurrency` / `ToolOrigin` / `ToolAvailability` / `ToolUnavailableReason` /
`ToolMode` / `InterAgentActor` / `SubagentTerminalKind`。豁免：纯内存错误族
（`IdError` / `AgentPathError` / `AgentPathSegmentError` / `ToolModeError`）与
`SettingOverride<T>` / `Wire` 不动。

**SQLite 存量影响（诚实留痕）**：`qaqh-session/src/db/{schema.rs,exec_sessions.rs}`
以 `serde_json` 将 `ExecSessionState` 等落 `schema=20` 列——加 `rename_all` 后既有
`v4.10.0` 开发机本库旧 PascalCase 行将 Fail-Closed 拒绝反序列化（严禁
`serde(alias)` / `migrate-on-read`，宪法 #2/#6）。处置：**联调前删本机旧库重跑**
（`v4.10.0` 仅本机内部流转，尚未桌面封板外发）。反证：
`qaqh-tool-core::v2::tests::json_face_vocab_enums_are_snake_case`（golden 表驱动 31 断言，自 `qaqh-core-vocab` 迁出以满足 `v3-ci.yml` 源码零 `serde_json` 字面量扫描红线）；
`cargo tree -e normal,build -p qaqh-core-vocab` 恒零 `serde_json`。

### B. apply_patch scenario 015 差异决断归档（spec §5，被否决方案留痕）

**决断**：保留 QAQH Fail-Closed 全量预检语义（任何 `no_match` 失败保证 0 副作用），
**否决**上游「部分成功残留」语义。理由：残留状态对模型/用户呈现"补丁半途而废"的
不一致文件系统视图，且重试不可幂等。fixture 更名
`015_failure_after_partial_success_leaves_changes` →
`015_fails_before_partial_success_zero_side_effects`（`expected/` 置空），runner
零改动（名字含 `fails` 命中既有 `expects_error` 判定）；差异登记于
`fixtures/apply_patch_scenarios/README.md`「QAQH Fail-Closed divergence」小节。
