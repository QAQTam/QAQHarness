# V4.10 → V4.11 桌面联调交接摘要（供 `../qaqh-gpui` 同步对齐）

> 2026-11-29 · v4.10 内核重构（P5-0..P5-4）收官。分支 `refactor/v4.10-kernel-pure-v3`，P5-3 基线 `4286ff84`，P5-4 为收官提交。姊妹仓按本文与 [ADR-0050](../adr/0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)「未验范围」对齐后进入 v4.11 桌面全量联调。

## 1. 协议版本位

- `PROTOCOL_REV = 2`（`crates/qaqh-ringing-v3/protocol_rev.txt`，唯一人工版本位）；
- `PROTOCOL_FINGERPRINT`：由 `build.rs` 从 ringing-v3 类型定义源码机器生成（32 字节），随类型源变更自动失效——GPUI 侧握手比对以运行值为准，勿硬编码；
- 握手在 `handshake.rs` / `endpoint.rs` 逐项比对，版本不符直接拒绝。

## 2. 工具卡结构化视图（P5-0 冻结，替代前端文本解析）

- `ToolCallView` 新增两字段：`view: Option<ToolArtifactView>`（成功产物）与 `failure: Option<ToolFailureView>`（失败脱敏卡）。结算管线（`ToolSettlement` → SQLite postcard → `tool_call_view` 投影 → `ToolCallUpdated` 帧）保证**原样直达、零改写**（daemon §4.1 端到端红测覆盖）；
- `ToolArtifactView`（17 变体，`tool_view.rs`）：`FileRead` / `FileMutation` / `ImageArtifact` / `SearchHits` / `ExecOutput` / `SubagentOp` / `TaskBoardOp` / `WorktreeOp` / `GoalState` / `TodoSnapshot` / `AskCard` / `WebDocument` / `SkillListing` / `VisualizationAck` / `McpCatalog` / `ControlAck` / `External`；`ContentRef` 统一 `Inline{text}` / `Blob{hash, len}` 两态；
- `ToolFailureView`（5 字段脱敏卡）：`stage` / `code` / `retryable` / `summary` / `recovery_hint`——**物理无内部原因链字段**（`with_cause` 的审计链在 `project_v3_failure` 投影期剔除，summary 不含底层细节）。

## 3. 模型面工具载荷换型（P5-2/P5-4，TS 形状变化）

- `qaqh-types` 的工具载荷收敛为瘦身 `ToolOutputPayload { status: ToolStatus, text, truncated, error: Option<ToolError>, diff, images: Vec<ToolImage> }`；`ToolStatus` 保留五态枚举 `Ok / Error / Partial / Backgrounded / Cancelled`（serde `rename_all = "snake_case"`，stats/audit/gate 同枚举消费）；
- **信封死面已物理删除**：历史 `data` / `display` / `metrics` / `context` / `continuation` / `output_ref` / `stamp_api_context` 等字段与 `code_delta.rs` 展示层不再存在；结构化重试元数据（如 `match_count` / `total_lines`）走 tool-core `ToolError.details`（内存面，供 v2 失败投影消费），**不出模型 wire**；
- **TS 导出目录 `qaqh/` 必须随本次换型重新生成**（`ts` feature 的 ts-rs 导出；`ToolError` 仅 `code/message/retryable/hint` 四字段）。

## 4. 退役与新增面清单

- **退役**：`session.turn` RPC 命令整体移除（变体 + 参数别名 + typed 方法元数据 + lookup 行）；
- **新增（daemon 侧自有 wire DTO）**：`qaqh-runtime/src/ringing/views.rs` 承载 `SessionActivity` / `SessionActivityState` / `ExecSessionView` 族 / `ContentValue` 族（`/activity` wire，snake_case 冻结，JSON 逐字节不变）——GPUI 活动面板按此消费；
- **保持预留勿删**：`RequestInteraction` / `InteractionAnswered`（ask 卡链路预留）、`EmitActivity`（当前 no-op 透传；活动快照消费面 `directory.activities()` 已就绪，v4.11 接通）。

## 5. 已知形状分歧（v4.11 收敛点）

1. `TodoItemView` 双形状：v3 直通版与宿主 `TodoListSnapshot` 版字段集不同（P5-1 遗留），联调时按 `TodoCountsView` / `TodoItemView` 实际 wire 为准，v4.11 内收敛单形状；
2. `qaqh-core-vocab` 枚举零 `rename_all`：`ExecSessionState` / `GoalStatus` 等枚举的 serde 变体名为 PascalCase 直出（postcard 设计取向）。凡这些枚举出现在 JSON/TS 面的位点，联调对齐时逐一核对——**不要**在 GPUI 侧假设 snake_case；
3. v3 重设计词表未回填旧形状：`from`/`to` Actor 字段重设计、`TaskView`（团队板）与 `WorktreeView` 的简化字段集（5 字段版）——GPUI 按 ringing-v3 现行定义消费，勿按 v4.9 记忆对齐；
4. `ExecSessionState` 换血映射、`ExecOutputSource`、diff 恒 inline（`tool_calls` 无 diff 外置列）、`tool_calls.turn_id NOT NULL` 维持 P5-1 结论。

## 6. 联调环境注意

- 宿主 daemon exec PATH 已注入 fnm 别名目录（`~/.local/share/fnm/aliases/default/bin`）——qaqh-mcp 生命周期类测试依赖 `node`，注入前会 ENOENT 假失败；
- 守卫基线：`cross_root_isolation`（L-01 延迟守卫）在并行编译负载下 20ms 探针偶发超阈（时序敏感），空闲单跑稳定通过——判失败前先空载复跑；
- 全量门禁终值与设计决断见 ADR-0050「P5-4 实施记录」。
