# ADR-0067：TUI 工具输出投影——单权威去重与「摘要=结论徽标」

- **状态**：`已取代 by [ADR-0098](0098-tool-call-view-single-source-and-search-contract.md)（2026-12-29）` — 本 ADR 已实施的 TUI 单权威去重不变式（`ToolResult` 不进 transcript、`call_id` 唯一键、结论走独立徽标）由 ADR-0098 完整吸收为全端统一契约，挂账未实施的契约层富计数（`file_count` / `ExecOutput` 规模锚）并入 ADR-0098 冻结收口；本文件保留以追溯。
- **适用版本**：`27.0.0-alpha.2`（分支 `feat/27.0-e2-3-desktop-plugin-workbench`）
- **上游依据**：[AGENTS.md](../../AGENTS.md)《项目宪法 v2》第 1/2/3/5/10/12/13 条、[ADR-0066](0066-tui-ringing-v3-projection.md)（`已采纳并完成实施`：TUI 单向投影 V3、`adapter` 唯一投影点）、[ADR-0046](0046-native-structured-visualization-no-webview.md)（`已采纳 · 未实施`——指无 WebView 可视化面；其 `ToolArtifactView` 结构化产出投影已于 `v4.10 P5-0` 冻结落地，见 `core/crates/qaqh-protocol/src/tool_view.rs`）

## 1. 背景（只写已被代码验证的事实）

1. 后端对每次工具调用落**两个**时间线块：`ToolCall`（空正文，`session_persist::declare_tool_call_with_opaque`，block_id 为内核 ULID）+ `ToolResult`（**输出全文**，`tool_batch::tool_result_block`）；同时 `ToolCallView.output` 经 `owner/pump.rs::process_settle` 携带同一份权威输出（内联或外置 blob）。即输出在协议里有**两份载体**，`ToolResult` 块是给模型上下文用的冗余副本。
2. TUI 旧 `block_kind` 把 `ToolResult => TimelineBlockKind::Text`，`adapter` 再当助手正文渲染——与工具卡里的 `output` 构成**双倍渲染**。实测单次调用投影出 3 个块、同一输出文本上屏 2 次。
3. `upsert_tool_view` 以 `tool_call_id` 为 block 键，而权威 `ToolCall` 块用 ULID `block_id`；`upsert_block_view` 只按 `block_id` 查找，永不命中那张 call_id 键的卡，于是克隆出**第二张**工具卡，且后续 `ToolCallUpdated` 只更新 call_id 键卡，ULID 卡永远停在克隆瞬间的 Running 态（幽灵卡）。
4. 折叠态的「摘要」实为几何取头/尾 3 行（`TOOL_BODY_PREVIEW=3`）；`artifact_body` 还把 `FileRead` 的「N 行」拼进正文首行、`SearchHits` 的「共 N 处命中」拼进正文末行——这些**结论**被当正文文本，会被 3 行预览截掉，还要逐字去重特殊处理。
5. GPUI 桌面端早已确立正确规则：`BlockKind::ToolResult => return None`（`timeline.rs`），`ToolCall` 块按 `tool_call_id` 查 `store.tools` 渲染**单卡**，结构化 summary/preview 走独立字段而非塞进正文。TUI 缺这两条投影规则。

## 2. 决策

1. **`ToolResult` 不进 transcript**：`block_kind` 改返回 `Option<TimelineBlockKind>`，`ToolResult => None`；事件（`upsert_block_view`）、快照（`Turn::from_snapshot`）、翻页（`prepend_page`）三条摄入路径统一经 `?`/`filter_map` 过滤。工具输出的**单权威**是 `ToolCallView.output`（工具卡渲染），与 GPUI 同律。
2. **工具卡模型键 = `tool_call_id`**：新增 `model_block_id`——`ToolCall` 取 `tool_call_id`，其余块取内核 `block_id`；ULID 退居纯排序序号（`ord`）。`upsert_block_view` 与 `Block::from_view` 共用此键，与早已按 call_id upsert 的 `upsert_tool_view` 命中同一块。ToolCall 缺 call_id 判协议畸形 → `None`/`Missing`（fail-closed，不静默兜底）。
3. **摘要 = 结论徽标（`outcome`），不是几何截断**：`adapter::artifact_outcome` 从 `ToolArtifactView` **已有**权威计数投影结论——`FileRead.line_count → 「N 行」`、`SearchHits.total_matches → 「N 处命中 · 显示前 M 条」`（截断时）；未知计数返 `None`，**绝不编数字**。`ToolBlock.outcome` 在 `tool_header` 渲染为 dim「· {outcome}」徽标，折叠态先扫结论。`artifact_body` 物理删除两处拼摘要 hack，正文只承载证据预览。
4. **单一投影点不变**（延续 ADR-0066 决策 4）：`artifact_header`/`artifact_body`/`artifact_outcome` 全部落在 `adapter`，由 V3 结构化视图单向派生；视图层（`ui/v2/*`）零协议依赖，不新增第二套 display 投影。

## 3. 被否选项

| 选项 | 为什么不做 |
|---|---|
| **保留 `ToolResult => Text` 投影** | 输出双倍（实测 tool_cards=2、同一输出上屏 2 次）。`ToolResult` 是模型上下文副本，用户可见输出的权威在工具卡。 |
| **工具卡按 ULID 建键、`ToolCallUpdated` 按 call_id** | 两键永不命中 → 每次调用克隆出第二张永远卡 Running 的幽灵卡。归属键必须唯一（call_id）。 |
| **继续用几何头/尾 3 行当「摘要」** | search/read/list 的结论是**计数/规模**，不是随机 3 行；几何截断会把结论截掉，折叠态扫不到「产出了什么」。 |
| **把计数拼进正文首/末行（旧 hack）** | 被 3 行预览截掉、逐字去重要特殊处理、与头部徽标重复。结论应是独立结构化字段，不是正文文本。 |
| **前端数正文行数 / 拼命中计数** | 违反宪法 #5 薄投影：后端权威计数（`line_count`/`total_matches`）已存在，前端不数、不拼、不猜。 |
| **为兼容旧前端留 `ToolResult` 转换层** | 违反宪法 #2：退役即物理删除，不留兼容壳。 |

## 4. 后果

- **收益**：工具输出单权威、单卡；折叠态头行先扫结论（`✓ Read src/lib.rs · 240 行` / `✓ Grep "fn main" · 9 处命中 · 显示前 1 条`）；TUI 与 GPUI 投影规则一致；正文回归纯证据。
- **代价（诚实台账）**：
  1. **契约层富计数未实施**：`SearchHits.file_count`、`ExecOutput.line_count`/`bytes`、成功 exec 的规模锚等更丰富结论需**协议演进**（动 `ToolArtifactView`，按宪法 #5/#6 先冻协议 + 只上 V3 + 另立 ADR）。本次只投影契约**已给**字段，不擅自改契约。
  2. `ToolResult` 块仍然后端落库（模型上下文用），TUI 只是不投影；导出 likewise 不含（与 GPUI `conversation_text` 过滤一致）。
  3. **真机 GUI/TUI 视觉验收未跑**；证据来自单测级「投影 + 渲染」取证（`render_transcript` 实渲染计数）。
- **闸门冲击**：新增 4 个守卫测试——`tool_output_renders_once_live`/`_snapshot`（去重）、`file_read_outcome_carries_line_count_not_body`/`outcome_badge_renders_on_header`（摘要），均带红→绿反证（去重修复前实测 tool_cards=2；`artifact_outcome` 置 None 时 file_read 守卫红）。`cargo test -p qaqh-tui` **366 passed / 0 failed**。
- **并发写入者撞车留痕**（宪法 #15）：施工期主检出树 `core/crates/qaqh-engine/src/session_agent/assembly.rs`、`core/crates/qaqh-llm/src/{gateway,messages_sdk}.rs` 有另一写入者未提交改动；本切片只动 `tui/`，不触碰 core，合并时互不影响。

## 5. 落地清单

- [x] `block_kind` Option 化 + `ToolResult` 三路径过滤（commit `12b6289b`）
- [x] `model_block_id`：ToolCall 以 call_id 为模型键（commit `12b6289b`）
- [x] `artifact_outcome` 结论投影 + `artifact_body` 删拼摘要 hack（commit `3b9b57c2`）
- [x] `ToolBlock.outcome` + `tool_header` 结论徽标（commit `3b9b57c2`）
- [x] 4 个守卫测试 + 红→绿反证留痕
- [ ] 契约层富计数（`file_count` / exec `line_count`/`bytes` / 成功 exec 规模锚）——后续协议演进 ADR
- [ ] 真机 GUI/TUI 视觉验收（需有终端的人）
