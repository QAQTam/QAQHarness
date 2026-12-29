# ADR-0098 工具调用单源投影、流式意图预览与 `SearchHits` 契约扩充

状态: `已采纳（未实施）` · 2026-12-29 · 所有者 / Gemini Antigravity · **取代 [ADR-0067](0067-tui-tool-output-projection-single-authority-and-outcome-badge.md)**（吸收其已落地的不变式并收口其挂账的契约层富计数）· **部分取代 [ADR-0064](0064-ptc-tool-mode-and-tool-brief-collapsed-view.md)**（仅取代 §2.3 `brief` 折叠直显与流式抽取规则，保留 `ToolMode::Ptc` 全部决策）

## 背景

以下事实均经当前工作树代码核验（`protocol_rev = 25`，`SCHEMA_VERSION = 27`）：

1. **执行与目录侧已单源，但协议投影与前端展示存在双事实源**：
   - 后端执行产出由 `ToolArtifact` 单源经 `project_v3_view`（`core/crates/qaqh-tool-core/src/v2/artifact.rs:927`）投影为 `ToolArtifactView`；工具目录由 `project_tool_catalog`（`core/crates/qaqh-tools/src/workspace/manager/catalog.rs:17-42`）从 `AsyncTool::spec()` / `display_meta()` 单源生成。
   - 但 `ToolCallView`（`core/crates/qaqh-protocol/src/stream.rs:252-287`）同时携带原始 `args` JSON、派生列 `description`（`core/crates/qaqh-session/src/db/tool_calls.rs:36-46`）、顶层 `diff`/`code_delta`/`output` 与结构化 `view: Option<ToolArtifactView>`；`finish_tool_call`（`core/crates/qaqh-session/src/db/tool_calls.rs:135-149`）在 `ON CONFLICT(call_id) DO UPDATE` 中亦未同步更新 `args_json`。
2. **`grep` / `glob` 在桌面 UI 丢失具体查询参数（4 层断点）**：
   - **折叠态标题**：`tool_file_label::is_file_tool`（`desktop/crates/qaqh-gpui-session/src/tool_file_label.rs:16-21`）只认 7 个文件工具，`view_path`/`target_of`（`tool_file_label.rs:115-152`）忽略 `SearchHits` 与 `pattern`/`glob`；`description` 仅对 `exec_command` 必填（`core/crates/qaqh-tools/src/workspace/manager.rs:135`），`grep` 又未重写 `display_meta()`（退回 `ToolDomain::Search` 默认值 `"检索内容"`，`core/crates/qaqh-tool-core/src/v2/spec.rs:172`），`glob` 仅显示 `"查找文件"`（`core/crates/qaqh-tool-fs/src/v2.rs:164-170`）。
   - **流式参数期**：`ArgLineEstimator::targets_for`（`core/crates/qaqh-tool-fs/src/arg_estimate.rs:119-133`）只服务 `write`/`edit`/`apply_patch`；`SessionEvent::ToolArgumentsDelta`（`core/crates/qaqh-protocol/src/stream.rs:699-716`）无意图或查询预览字段；桌面端 `render_arg_stream_item`（`desktop/crates/qaqh-gpui-session/src/timeline.rs:1435-1450`）仅靠手写 JSON 嗅探 `extract_streaming_description`。
   - **活体短词**：`live_work_phrase`（`desktop/crates/qaqh-gpui-session/src/activity_phrase.rs:70-120`）只查路径键 `path`/`file_path` 等，忽略 `pattern`/`glob`；无目录项兜底硬编码 `"检索代码"`（`activity_phrase.rs:179`）。
   - **展开态与 `SearchHits` 信息缺口**：`ToolArtifactView::SearchHits`（`core/crates/qaqh-protocol/src/tool_view.rs:138-145`）仅有 `{ query, hits, total_matches }`，`v2.rs:172-286` 与 `artifact.rs:960-969` 丢弃了 `path`/`glob`/`context`/`files_only` 及 `meta`（`files_scanned`/`files_searched`/`truncated`）；桌面端 `tool_view_output_text`（`timeline.rs:682-700`）对 `SearchHits` 返回 `None` 而回退渲染 `tool.output`，并在展开态同时渲染 `tool_view_detail_lines` 与 `args_summary(args)`（`timeline.rs:1174-1242`），造成 `query` 与 `pattern=...` 重复且口径不一。
3. **跨端分裂与旧 ADR 挂账**：
   - TUI（`tui/src/ui/v2/adapter.rs:766-768`、`843-855`、`919-932`）已按 `SearchHits` 单源渲染头栏/徽标/正文，但因协议缺范围字段只能写死 `scope: None`；桌面端仍落后于 TUI。
   - ACP（`core/crates/qaqh-core/src/acp/render.rs:74-89`）另维护一套 `TITLE_KEYS` 猜测逻辑。
   - `ADR-0067` 的 3 条核心不变式已在 TUI 落地，但其登记的契约层富计数（`file_count` / `ExecOutput` 规模锚）一直处于未实施状态。
   - `ADR-0064` §2.3 原定义的 `brief` 在代码中已演进为 `description`，且桌面端流式态仍通过解析 JSON 片段嗅探该字段，违背其自身“前端零 JSON 猜测”约束。

## 决策

### 1. 吸收并固化单权威投影不变式（取代 ADR-0067）
1. 全端（Desktop / TUI）统一执行以下不变式：`BlockKind::ToolResult` 不投影进时间线；工具卡以 `tool_call_id` 为唯一归属键；结论/计数走独立结构化字段（徽标），严禁混入正文首/末行。
2. 对存在结构化 `ToolArtifactView` 的工具（`FileRead` / `FileMutation` / `ExecOutput` / `SearchHits` / `WebDocument` / `ExploreMap`），正文、头栏目标与结论徽标一律只消费 `view`（及 `ToolCatalog`），不再回退解析 `tool.args` 或重复打印 `args_summary`。

### 2. 扩充 `ToolArtifactView::SearchHits` 与 `ExecOutput`（`[contract-refreeze]`）
3. `qaqh-protocol::ToolArtifactView::SearchHits`（`core/crates/qaqh-protocol/src/tool_view.rs:138-145`）扩充为自包含的查询与结果视图，保留 `postcard` 位置编码安全（禁 `serde_json` / `skip_serializing_if` / `serde(default)` / `serde(alias)`）：
   - 查询范围与过滤：`scope_path: Option<String>`、`glob: Option<String>`、`context_lines: Option<u32>`、`files_only: bool`；
   - 权威结果统计（收口 ADR-0067 挂账）：`file_count: Option<u64>`、`files_scanned: Option<u64>`、`files_searched: Option<u64>`、`truncated: bool`（用于区分“无匹配”“被过滤筛空”“达上限截断”）。
4. `qaqh-protocol::ToolArtifactView::ExecOutput`（`core/crates/qaqh-protocol/src/tool_view.rs:147-156`）补齐 ADR-0067 挂账规模锚：`line_count: Option<u64>`、`output_bytes: Option<u64>`（由内核在结算时填入，未知为 `None`，严禁前端自行计数编造）。
5. 为 `GrepTool`（`core/crates/qaqh-tool-fs/src/v2.rs`）补齐 `display_meta()`（例如 `"搜索内容"` / `"已搜索内容"`），与 `GlobTool` 对称；所有查询工具的图标与动词仅从 `ToolCatalog` 读取。

### 3. 流式与运行期意图/目标单源下发（部分取代 ADR-0064 §2.3）
6. 扩充 `SessionEvent::ToolArgumentsDelta`（`core/crates/qaqh-protocol/src/stream.rs:699-716`），由后端 `provider_display.rs` + `arg_estimate.rs` 统一增量解析并下发：
   - `description: Option<String>`（取代前端 `extract_streaming_description` 字符串嗅探）；
   - `target_summary: Option<String>`（覆盖文件路径、`exec_command` 命令首行、`grep`/`glob` 的 `pattern` 及可选范围）。
7. 扩充 `ToolCallView`（`core/crates/qaqh-protocol/src/stream.rs:252-287`），新增运行期目标摘要 `target_summary: Option<String>`（与流式 `ToolArgumentsDelta.target_summary` 同源，解决 `Running` 态尚未产出 `view` 时的空窗）；`description` 与 `target_summary` 均为后端从已解码/流式参数派生的单源字段。
8. 同步递增 `core/crates/qaqh-protocol/protocol_rev.txt`（`25 → 26`）并重算 `PROTOCOL_FINGERPRINT`；`desktop/` 与 `tui/` 按严格同版 Fail-Closed 同步切换。

### 4. 同窗口清理双事实源与过渡代码
9. 移除桌面端被替代逻辑（不留兼容壳）：
   - 删除 `tool_file_label.rs` 的 `is_file_tool` 白名单、`strip_suffix("文件")` 裁剪及完成态对 `tool.args` 的 JSON 解析回退；
   - 删除 `activity_phrase.rs` 的 `live_tool_name_phrase` 硬编码中文动词表；
   - 删除 `timeline.rs` 的 `extract_streaming_description` 与对 `view.is_some()` 工具重复渲染的 `args_summary`；
   - `timeline.rs` 折叠头栏、`tool_view_output_text` 与展开态对齐 TUI，统一消费 `SearchHits`（`query` / `scope_path` / `glob` / `hits` / `total_matches` / `files_scanned` / `files_searched` / `truncated`）。
10. 移除 `core/crates/qaqh-core/src/acp/render.rs` 中重复的 `TITLE_KEYS` 参数猜测表，改消费后端统一生成的 `target_summary` / `description`。
11. 在后续或同批收口中评估移除 `ToolCallView` 上与 `FileMutation` 重叠的顶层 `diff` / `code_delta` 字段（若无未结算期消费者）；`finish_tool_call` 与 `upsert_tool_call` 统一保证 `args_json` 与派生列不丢失。

## 被否选项

| 选项 | 为什么不做 |
|---|---|
| **仅在桌面端解析 `tool.args` JSON 补齐 `grep`/`glob` 参数** | 加剧与 `ToolArtifactView` 的双事实源债，违背 `ADR-0042` / `ADR-0064` “前端零 JSON 猜测、开箱即渲染”原则，且无法解决 TUI `scope: None` 与流式期嗅探问题。 |
| **继续保留 `ToolArtifactView::SearchHits` 精简结构，前端自行拼接 `output` 文本** | `SearchHits.hits` 成为死字段，桌面端与 TUI 分裂，且无法区分“无匹配”“被过滤筛空”“达上限截断”。 |
| **仅保留 `ADR-0067` 原文并另开零散补丁 ADR** | `ADR-0067` 的核心挂账正是 `SearchHits` / `ExecOutput` 契约扩充；若散落多份 ADR，同一线缆结构的 `PROTOCOL_REV` 会反复抖动且双端口径难对齐。 |
| **将 `ToolMode::Ptc` 一并纳入本 ADR 取代范围** | `ToolMode::Ptc`（`ADR-0064` §2.1–2.2）正交且已落地稳定，本次只取代其 §2.3 折叠直显与流式抽取规则。 |
| **为旧桌面端/TUI 保留 `brief` 别名或 `serde(default)` 兼容层** | 违反项目零兼容层与 `postcard` 位置编码安全红线。 |

## 后果

- **收益**：
  - `grep` / `glob` 在流式、运行中、折叠、展开四态均能零猜测展示查询词、范围、过滤条件与权威命中统计；
  - 消除桌面端、TUI、ACP 三端各自维护的参数猜测表与硬编码中文动词表；
  - 一次性关闭 `ADR-0067` 挂账的 `SearchHits` / `ExecOutput` 契约层富计数。
- **代价与风险**：
  - 触及冻结协议面（`[contract-refreeze]`：`PROTOCOL_REV 25 → 26`），旧版 `desktop/` 或 `tui/` 客户端会在握手阶段按指纹校验被 Fail-Closed 拒绝，必须同批更新；
  - `core/crates/qaqh-session` 需确认 `tool_calls` 持久化投影是否需要新增 `target_summary` 列（若加列须递增 `SCHEMA_VERSION 27 → 28`，不写 `migrate-on-read`）；
  - 未经过实机 GUI / TUI 渲染前，视觉截断与密度（遵守 `desktop/docs/DESIGN-LAW.md`）需按独立清单验收。
- **影响范围**：`qaqh-protocol`、`qaqh-tool-core`、`qaqh-tool-fs`、`qaqh-engine`、`qaqh-session`、`qaqh-core`（ACP）、`desktop/crates/qaqh-gpui-session`、`tui/`。

## 落地清单

### 阶段 1：契约冻结与后端投影
- [ ] 在 `qaqh-protocol` 扩充 `ToolArtifactView::SearchHits`、`ToolArtifactView::ExecOutput`、`ToolArgumentsDelta`、`ToolCallView.target_summary`，并递增 `protocol_rev.txt`（`25 → 26`）
- [ ] 在 `qaqh-tool-core::v2::artifact` 与 `qaqh-tool-fs::v2` 透传 `SearchHits` 范围/过滤/统计字段；为 `GrepTool` 补齐 `display_meta()`
- [ ] 在 `qaqh-tool-fs::arg_estimate` 与 `qaqh-engine::provider_display` 实现 `description` + `target_summary` 增量提取并下发
- [ ] 核实并对齐 `qaqh-session` 的 `tool_calls` 持久化与 `projection.rs`（如需新增 `target_summary` 列则同步 `SCHEMA_VERSION 27 → 28`）
- [ ] 评估是否同批移除 `ToolCallView.{diff, code_delta}`；补 `qaqh-protocol` 编解码与 `tokio::io::duplex` 端到端红→绿测试

### 阶段 2：消费端单源切换与双源清理
- [ ] `desktop/crates/qaqh-gpui-session`：接入 `SearchHits` 头栏/正文/徽标、`ToolArgumentsDelta.{description, target_summary}`、`ToolCallView.target_summary`；同步删除 `is_file_tool`、`live_tool_name_phrase`、`extract_streaming_description` 及对 `view.is_some()` 的重复 `args_summary`
- [ ] `tui/`：填充 `ToolHeader::Query.scope`、`SearchHits` 过滤/截断徽标与 `ExecOutput` 规模锚；同步 `ToolArgumentsDelta` / `ToolCallView`
- [ ] `core/crates/qaqh-core/src/acp/render.rs`：删除 `TITLE_KEYS` 猜测表，改消费后端统一 `target_summary` / `description`

### 阶段 3：验证与验收
- [ ] 红→绿测试覆盖：`grep`/`glob` 流式期 `pattern`/`description` 提取、运行态 `target_summary`、终态 `SearchHits` 范围/过滤/零匹配区分、桌面端不再重复渲染 `query` 与 `args_summary`、`ExecOutput` 规模锚
- [ ] 运行定向校验：`cargo test -p qaqh-protocol -p qaqh-tool-fs -p qaqh-engine -p qaqh-session -p qaqh-tui`、`just check-desktop`、`just test-desktop`、`just hs05`
- [ ] 实机桌面 GUI / TUI 视觉验收（折叠态密度与长正则截断 tooltip）
