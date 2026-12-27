# ADR-0092 模型历史单源真值化：`context_entries` 与 `BlockView` 单向投影翻转

- **状态**: `已实施待合入（PR 1 代码落盘于 worktree refactor/context-entries-truth，定向单测与 HS-01 全绿；尚未合入 main，未跑真实多供应商联网回放及 main 红→绿基线）`
- **决策日期**: 2026-12-27
- **决策人**: 仓库所有者已确认（零新增 crate 下沉 `qaqh-tool-core::model` + 新增 `context_content_refs` 索引表）
- **关联**: 承接 [ADR-0060](0060-qaqh-llm-unified-message-model.md)（单消息模型）、[ADR-0067](0067-tui-tool-output-projection-single-authority-and-outcome-badge.md)（工具输出单权威投影）、[ADR-0091](0091-workspace-build-split-and-parallel-dag.md)（编译并行度与 `<= 24` crate 预算）；遵守 [ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（PR 1 零触碰 `qaqh-protocol` 与 `PROTOCOL_FINGERPRINT`）

## 一、背景（2026-12-27 实码核验）

全仓核心拧巴点只有一个：**存储真源与前端投影用了同一份形状，方向反了。** 磁盘 `blocks.payload_json` 整份存面向前端的 `BlockView`，下一轮 prompt 再经 `assemble_messages_with_resources` 把视图块逆向还原为模型 `Message`。同时，[ADR-0060](0060-qaqh-llm-unified-message-model.md) 已完成唯一 `Message` / `ContentPart` 模型收敛并具备完整 `serde` 能力，但持久化层尚未翻转过去。

这条反转已在现码中制造五处可核验分叉/缺陷：

1. **工具输出双权威分叉**：`tool_batch.rs` ([tool_batch.rs:617-647](../../core/crates/qaqh-engine/src/tool_batch.rs#L617-L647)) 在 `tool_dispatch` 已向 `OwnerMsg::Settle` 发送 `ToolSettlement`（写入 `tool_calls.output_*`，见 [pump.rs:173](../../core/crates/qaqh-session/src/owner/pump.rs#L173)）**之后**，才执行 `post_tool_use_gate` 并追加 `ToolResult` 块；hook 改写或追加内容时，工具卡与下一轮 prompt 并非同一段文本。
2. **非 `Inline` 数据还原静默退化**：`assemble_messages_with_resources` ([context_manager.rs:289-339](../../core/crates/qaqh-engine/src/context_manager.rs#L289-L339)) 重建 `ToolCall` / `ToolResult` 时，遇到非 `Inline`（例如外置 `Blob`）仅打错误日志并退回 `serde_json::Value::Null` 与 `""`。
3. **`opaque` 旁路漏存非 Responses 状态**：`blocks.text` 被重载存储 `opaque_items` JSON（[timeline.rs:286-312](../../core/crates/qaqh-session/src/db/timeline.rs#L286-L312)、[owner/blocks.rs:121-162](../../core/crates/qaqh-session/src/owner/blocks.rs#L121-L162)）；同时 `messages_sdk.rs:684` 将 Anthropic thinking 签名写入 `state.opaque_items`，但 [provider_stream.rs:268-274](../../core/crates/qaqh-engine/src/provider_stream.rs#L268-L274) 仅抽取 `ProviderStateFormat::OpenAiResponses`，导致其他供应商的 `ProviderState` 跨回合丢失。
4. **压缩无模型水位**：`assemble_messages_with_resources` ([context_manager.rs:344-346](../../core/crates/qaqh-engine/src/context_manager.rs#L344-L346)) 直接丢弃 `BlockKind::System` 且完全不读 `pinned_compaction`；`latest_compaction` ([projection.rs:267](../../core/crates/qaqh-session/src/db/projection.rs#L267)) 查询 `kind = 'compaction'`，仅在 [owner/blocks.rs:516](../../core/crates/qaqh-session/src/owner/blocks.rs#L516) 的 `(BlockKind::System, None)` 分支映射，且 `core/` 当前无生产写入方。
5. **取 prompt 背负全量前端快照 + 字符串扫表 GC**：`turn_host.rs` ([turn_host.rs:62-99](../../core/crates/qaqh-engine/src/turn_host.rs#L62-L99)) 每回合调用 `owner.snapshot()`（`u32::MAX`，不截断尾窗，但额外查询 `interactions` / `exec_sessions` / `subagents` / `goal` / `surfaces` / `workspaces`）；`delete_orphan_session_contents` ([maintenance.rs:169](../../core/crates/qaqh-session/src/db/maintenance.rs#L169)) 依赖 `instr(b.payload_json, ?2)` 扫全表判断 blob 是否存活。

前端侧已正确单向投影：桌面端（`desktop/crates/qaqh-gpui-session/src/timeline.rs:2883`）与 TUI（`tui/src/app/timeline_model.rs:1271`）均已过滤 `BlockKind::ToolResult => None` 并从 `ToolCallView` 渲染工具卡。`core/` 内唯一依赖 `BlockKind::ToolResult` 线缆事件的守卫测试是 [hard_standard/batch.rs:27](../../core/crates/qaqh-core/src/hard_standard/batch.rs#L27)。

## 二、决策：PR 1 最小 Crate / 模块拆分清单（零新增 Crate）

核验 `Cargo.toml` 依赖图与 `scripts/hard-standard-static.sh` 铁闸得到两条硬约束：

- `qaqh-session` 目前**不依赖** `qaqh-llm`，而 `qaqh-llm` 依赖 `reqwest`（`rustls`/`http2`/`gzip`/`stream`）、`httpdate`、`time` 等重运行时，绝不能把 `qaqh-llm` 引入 `qaqh-session`。
- `HS-01 gate-1` 当前活跃 crate 数为 **24 / 24**（`<= 24`, ADR-0091）；且 `model.rs:1` 直接持有 `qaqh_tool_core::ToolOutputPayload`，新开一个 `qaqh-model-ir` crate 若不搬走 `ToolOutputPayload` 仍需依赖 `qaqh-tool-core`（无并行收益）。

因此 **PR 1 零新增 crate、零新增外部依赖**，将纯消息 IR 下沉至双方共同依赖的 `qaqh-tool-core`（并拆两文件避开 `gate-10` 单文件 `< 600` 行上限）：

| 动作 | 路径 | 说明 / 行数预算 |
|---|---|---|
| 新增 | `core/crates/qaqh-tool-core/src/model/mod.rs` | `Role`、`ReasoningKind`、`ServerToolState`、`ServerItem`、`ContentPart`、`Message`（自 `qaqh-llm/src/model.rs` 迁入，~410 行 `< 600`） |
| 新增 | `core/crates/qaqh-tool-core/src/model/parts.rs` | `ProviderStateFormat`、`ProviderState`、`Reasoning`、`ImageDetail`、`ImageUrl`、`ToolCall`、`NativeToolKind`、`NativeToolPayload`、`NativeToolCompletion`、`NativeToolCall`（自 `qaqh-llm/src/types.rs` 迁入，~230 行 `< 600`）；`NativeToolCall::validate_completed` 改返回 `Result<(), &'static str>`，避免把 `qaqh_llm::Error` 带入底层 |
| 修改 | `core/crates/qaqh-tool-core/src/lib.rs` | 暴露 `pub mod model;`（保持 `#![cfg_attr(not(test), forbid(unsafe_code))]`） |
| 删除 | `core/crates/qaqh-llm/src/model.rs` | 物理删除，零双定义 |
| 修改 | `core/crates/qaqh-llm/src/types.rs` | 删除已迁出类型（747 → ~510 行）；剩余 `ChatRequest`/`ChatResponse`/`ToolSpec`/`Usage` 等 HTTP/SDK 类型不动 |
| 修改 | `core/crates/qaqh-llm/src/lib.rs` | 移除 `pub mod model;`，仅对 SDK 公开函数签名用到的参数类型做 `pub use qaqh_tool_core::model::{...}`；内部模块改为直接引用 `qaqh_tool_core::model::*` |
| 修改 | `core/crates/qaqh-llm/src/{responses_sdk/{reconcile,projection},normalize,native_tool_stream,adapter/openai_responses_custom}.rs` | `call.validate_completed().map_err(\|code\| crate::Error::InvalidRequest(code.into()))`（5 处调用点） |
| 修改 | `scripts/hard-standard-static.sh` | `gate-3` 唯一 `pub struct Message` 计数与零 `serde(alias)` 扫描范围同步迁至 `crates/qaqh-tool-core/src` 与 `crates/qaqh-llm/src`（收紧守卫，覆盖跨 crate 唯一性） |

**依赖零变化确认**：`qaqh-tool-core/Cargo.toml`、`qaqh-session/Cargo.toml`、`qaqh-llm/Cargo.toml`、`qaqh-protocol/` 均无需增删任何依赖；`qaqh-protocol` 仍保持零 `serde_json` 与零指纹漂移；`qaqh-tool-core` 仍满足 `HS-01 gate-2`「零工具链回边」检查。

## 三、决策：PR 1 存储与执行路径翻转（`SCHEMA_VERSION` 26 → 27）

遵守「存储迁移与协议变更分离」原则，PR 1 不改 `qaqh-protocol` 与前端。

1. **新增权威模型日志表 `context_entries` 与内容引用表 `context_content_refs`**（`core/crates/qaqh-session/src/db/schema.rs`）：
   ```sql
   CREATE TABLE context_entries (
       entry_id      TEXT PRIMARY KEY,
       session_id    TEXT NOT NULL REFERENCES sessions(session_id),
       turn_id       TEXT REFERENCES turns(turn_id),
       seq           INTEGER NOT NULL,
       kind          TEXT NOT NULL, -- 'message' | 'compaction'
       payload_json  TEXT NOT NULL, -- Message 或 CompactionEntry
       created_at_ms INTEGER NOT NULL
   );
   CREATE INDEX idx_context_entries_session ON context_entries(session_id, seq);

   CREATE TABLE context_content_refs (
       session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
       entry_id   TEXT NOT NULL REFERENCES context_entries(entry_id) ON DELETE CASCADE,
       part_index INTEGER NOT NULL DEFAULT -1,
       content_id TEXT NOT NULL,
       PRIMARY KEY (session_id, entry_id, part_index, content_id)
   );
   CREATE INDEX idx_context_content_refs_content ON context_content_refs(session_id, content_id);
   ```
   - `SCHEMA_VERSION` 由 `26` 递增为 `27`；既有 `DbError::UnsupportedSchema` Fail-Closed 语义不变，**严禁** `migrate-on-read`、双解码器或 `#[serde(alias)]`。
   - `CompactionEntry` 强类型定义为 `{ covers_through_seq: i64, blocks_compacted: u64, summary: String }`。
   - **仅定义契约与读水位逻辑，不在本 PR 新增「会话内自动压缩」策略**（维持现有 `handoff` 与回合内 `fold_tool_results`）。

2. **彻底删除 `opaque_items` 旁路**：
   - 删除 `ProviderOutcome.opaque_items` 以及 `provider_stream.rs:268-274` 按 `OpenAiResponses` 过滤剥离 `ContentPart::ServerItem` 的逻辑；整条 `Message`（含全部供应商的 `ProviderState`、`Reasoning` 签名/密文、`NativeToolCall`、`ServerItem`）原样写入 `context_entries`。
   - 删除 `set_block_opaque_json`、`load_session_opaque_json`、`append_block_with_opaque`、`load_opaque_items` 及 `ports.rs` / `session_sink.rs` 对应接口；`blocks.text` 不再承载任何 JSON。

3. **`blocks` 降级为同事务单向派生投影**：
   - `SessionOwner` 提供域写入入口（`append_user_turn`、`seal_assistant_message`、`settle_tool_call`、`append_compaction`），在**同一个 SQLite 事务**内先写 `context_entries`（及 `context_content_refs`），再由权威记录单向投影写入 `blocks` / `tool_calls`。
   - `pinned_compaction` 投影自最新 `kind = 'compaction'` 的 `context_entries` 行；保留 `blocks` 承载 UI 独有元数据（`actor`/`purpose`/`model`/`usage`/`generated_ms`/`inter_agent`/`subagent_terminal`）以及 `TranscriptPage` / `inter_agent_deliveries` / `turn_*_text` 查询，**PR 1 对前端零影响**。
   - **硬边界**：`turn_host.rs::host_start_turn` 改从 `context_entries` 读取（先取最新 `compaction` 水位，再按 `seq > watermark` 升序读 `kind = 'message'` 并按 `content_id` 回填外置载荷，缺失/损坏直接 fail-closed 返回错误）。物理删除 `assemble_messages_with_resources` / `assemble_messages_with_opaque` / `assemble_messages`。

4. **消除工具输出双权威**：
   - 将 `post_tool_use_gate`（replacement / `additional_context` / `block_reasons`）前移至构建 `ToolSettlement` **之前**；新增逻辑落 `core/crates/qaqh-engine/src/tool_settlement.rs` 或独立子模块，保证超 1,000 行大文件 `tool_batch.rs`（1,172 行）**净行数 `<= 0`**。
   - 最终模型可见文本只生成一次；超过阈值时只向 `session_contents` 写入**一份** blob，`tool_calls.output_content_id` 与 `context_entries` 中的 `ToolResult`（及 `context_content_refs`）共享同一 `content_id`。

5. **同步收口生命周期操作**：
   - `fork_session_prefix`（[fork.rs](../../core/crates/qaqh-session/src/db/fork.rs)）：克隆前缀对应的 `context_entries` 与 `context_content_refs`，重映射 `turn_id`、`ToolCall.id`、`ToolResult.tool_use_id`。
   - `truncate_from_turn`（[timeline.rs:208-284](../../core/crates/qaqh-session/src/db/timeline.rs#L208-L284)）：同步删除 `seq >= cutoff` 的 `context_entries`（级联清理 `context_content_refs`）。
   - `delete_orphan_session_contents`（[maintenance.rs:146-176](../../core/crates/qaqh-session/src/db/maintenance.rs#L146-L176)）：改查 `context_content_refs` 索引表，替代 `instr(b.payload_json, ?2)` 全表扫描。

## 四、PR 2（`[contract-refreeze]`）：退役线缆 `BlockKind::ToolResult`

- **状态**: `已实施待合入（worktree refactor/context-entries-truth；协议/核心/桌面检查/TUI/HS-01 均已验）`
- **契约变更**: 从 `qaqh-protocol/src/session.rs` 删除 `BlockKind::ToolResult`；`protocol_rev.txt` 由 `23` 递增为 `24`，`PROTOCOL_FINGERPRINT` 由 `build.rs` 自动重算；零兼容别名、零存储 DDL 变更（`SCHEMA_VERSION` 维持 `27`）。
- **核心与测试收口**:
  - `SessionOwner::append_tool_result_entry` 与 `tool_settlement::persist_tool_result` 移除 `BlockView` 写入及 `TimelineAppended` 发射，仅写 `context_entries` / `context_content_refs` / `tool_calls` 并发射 `SessionEvent::ToolCallUpdated`；删除 `tool_result_block` 与 `v3_server/facade/session.rs` 冗余 `append_block(BlockKind::ToolResult, ...)`。
  - `hard_standard/batch.rs` 改为断言终态且 `output.is_some()` 的 `SessionEvent::ToolCallUpdated`（按 `call_id` 去重保序，吸收 `settle_failed` + `persist_tool_result` 两次发射）。
  - `session_loop_tests.rs`：`tool_image_reaches_provider_request_and_replay` 改直接断言 `context_entries` 的 `ContentPart::ImageRef`；`inject_failed_tool_results_persist_failure_aborts_retry` 触发器改挂 `BEFORE UPDATE OF output_text ON tool_calls`。
  - 前端：`desktop/crates/qaqh-gpui-session/src/{controls,timeline}.rs` 与 `tui/src/app/timeline_model.rs` 移除死分支 `BlockKind::ToolResult` 及合成夹具。
- **PR 2 已验证（2026-12-27）**: `qaqh-protocol` 41/41、`qaqh-session` 54/54、`qaqh-engine::context_truth_tests` 2/2、`inject_failed_tool_results_persist_failure_aborts_retry` 1/1、`tool_image_reaches_provider_request_and_replay` 1/1、`qaqh-core::real_backend_serves_accounts_dynamic_sessions_direct_attach_and_compaction` 1/1、`cargo check -p qaqh-gpui-session --lib` 通过、`qaqh-tui` `timeline_model::tests` 10/10、`HS-01 ALL GREEN`（失败门数 = 0）。`qaqh-core::hard_standard::batch` 编译通过，运行时在 Windows 下因 `concurrency.rs:200` 读取 Linux `/proc/self/fd` 提前 panic（预存跨平台限制）。
- **PR 2 未验范围**: `hard_standard::batch` 运行态（需 Linux）、桌面端完整 UI 交互与单测、worktree 尚未 commit/合入 `main`。

## 五、被否选项

| 选项 | 为什么不做 |
|---|---|
| 让 `qaqh-session` 直接依赖 `qaqh-llm` | 拉入 `reqwest`/`rustls`/`http2`/`time`，违背 `ADR-0091` 编译并行与轻依赖原则 |
| 新建 `qaqh-model-ir` crate（`gate-1` 24 → 25） | `ContentPart::ToolResult` 强引用 `qaqh_tool_core::ToolOutputPayload`，新 crate 无法位于 `qaqh-tool-core` 之下，徒增包数且无并行收益 |
| 在同一 PR 中彻底删除 `blocks` 表改读时纯折叠 | 需重写 `TranscriptPage` 游标、`inter_agent_deliveries`、`turn_*_text` 与流式 `block_id` 稳定性，且会混入 UI/actor 元数据信封，扩大半径 |
| 保留 `blocks.payload_json` 并在读路径加 `migrate-on-read` / `#[serde(alias)]` | 违反宪法零兼容层与 Fail-Closed 纪律，旧库必须通过 `SCHEMA_VERSION` 显式拒绝重建 |
| 继续保留 `opaque_items` 旁路并仅补 Anthropic 分支 | 两份表示无不变量保证一致，且继续污染 `blocks.text` |

## 六、风险、闸门冲击与红→绿验收清单

- **破坏性**：`SCHEMA_VERSION 26 → 27`，旧开发库将触发 `DbError::UnsupportedSchema` Fail-Closed 拒绝（重建库即可）。
- **并发写入注意**：施工前先 `git fetch` 并在独立 sibling worktree（如 `../qaqh-wt-context-truth`）进行，避开主检出树上正在改动 `qaqh-llm/src/{chat_sdk,gemini_sdk,sdk_common}.rs` 与 `qaqh-engine/src/{service,tool_job}.rs` 的并发写入者。
- **闸门冲击**：`HS-01 gate-1` 维持 `24 <= 24`；`gate-3`（唯一 `Message` + 零 `serde(alias)`）按 §二 同步迁路径；`gate-10`（`model/mod.rs` < 600、`model/parts.rs` < 600、`tool_batch.rs` 净增 <= 0）。
- **红→绿与实测验收记录（2026-12-27，`D:\qaqh-wt-context-truth`）**：
  - [x] Anthropic thinking 签名跨回合保真：`qaqh-engine::context_truth_tests::anthropic_thinking_signature_survives_across_turns`（通过）。
  - [x] `responses_opaque_items_stay_byte_identical_across_turns`（1/1 通过）。
  - [x] `post_tool_use` 改写与追加输出后，`tool_calls.output_*` / `ToolCallView.output` 与下一轮模型 `ContentPart::ToolResult` 逐字节一致：`qaqh-engine::context_truth_tests::post_tool_use_rewrite_matches_tool_call_view_byte_for_byte`（通过，验证 `updatedToolOutput` + `additionalContext`）。
  - [x] 大工具输出外置 `session_contents` 回填且缺失/损坏 fail-closed：`qaqh-session::db::context_entries::tests::externalized_tool_result_hydrates_and_fails_closed_when_missing`（通过）。
  - [x] `compaction` 水位过滤：`qaqh-session::db::context_entries::tests::compaction_watermark_filters_older_messages` 与 `qaqh-engine::context_manager::tests::compaction_watermark_summary_is_prepended_during_hydration`（通过）。
  - [x] `fork_session_prefix` / `truncate_from_turn` / orphan GC 一致性：`fork_prefix_clones_and_remaps_context_entries_and_refs` 与 `truncate_and_gc_clean_context_entries_and_orphans`（通过）。
  - [x] 静态铁闸与定向单测：`bash scripts/hard-standard-static.sh --base main`（`gate-1`～`gate-10` 失败门数 = 0，`HS-01 ALL GREEN`；合并 3 个 adapter 的相邻 `use qaqh_tool_core::model` 行以满足 `gate-10` 零净增）；`qaqh-tool-core` 77/77、`qaqh-session` 54/54、`qaqh-llm` 261/261（及合并 import 后 `cargo check -p qaqh-llm --lib` 零警告通过）、`qaqh-engine` `context_manager` 3/3、`qaqh-core` `real_backend_serves_accounts_dynamic_sessions_direct_attach_and_compaction` 1/1。
  - [ ] **未验范围**：未在 `main` 基线上单跑上述两条新引擎用例的红态；未跑 `qaqh-core::hard_standard::batch`、全仓全量测试及真实多供应商联网回放；worktree 尚未 commit/合入 `main`。

## 七、落地清单

- [x] 所有者确认本草案（含「零新增 crate 下沉 `qaqh-tool-core::model`」与 `context_content_refs` 索引表）。
- [x] 在独立 worktree（`../qaqh-wt-context-truth`）实施 §二（`qaqh-tool-core::model` 下沉 + `gate-3` 更新）并通过验证。
- [x] 在同一 worktree 实施 §三（`SCHEMA_VERSION 27`、`context_entries`、删 `opaque_items`、`post_tool_use` 前置、删 `assemble_messages*`、同步 fork/truncate/GC）并通过 §六 定向验证与 `HS-01`。
- [ ] 提交并合入 `main`，视需要补跑 `hard_standard/batch.rs` 与全量 CI。
