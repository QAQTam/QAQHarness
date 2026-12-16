# ADR-0068: 上下文瘦身（PromptTier / Read & Diff 投影 / PTC 预算 / DeepSeek Responses 推理裁剪）

- **状态**: 已实施（单元测试就绪，待桌面端实测与 A/B 验收）
- **日期**: 2026-12-16
- **目标版本**: `27.0.0-alpha.5`

## 背景与根因

用户反馈 `27.0.0-alpha.4` 在 `deepseek-flash` + PTC（`run_code`）场景下，数轮对话即膨胀至 `300K+` tokens。对照实际会话日志与源码，定位到四类叠加放大器：

1. **S1 — 模型分层误判**：`PromptTier::for_model` 将含 `"flash"` 的模型（如 `deepseek-flash`）归类为 `Guided`，注入 `"Never batch multiple tool calls"` 与 `"smaller model"` 提示，迫使模型把可并行的只读探索拆成大量串行轮次。
2. **S2 — `read` 与 `edit` 模型侧投影膨胀**：
   - `READ_MAX_CHARS` 设为 `24_000`，且超出后在字节边界静默截断，或对显式超限范围直接返回 `Err(range_too_large)`，引发重复/错位重读。
   - `ToolArtifact::project_model` 对 `edit`/`write` 变更将完整 12K unified diff 回显进模型上下文，与已存在的 `V3ToolView` 重复。
3. **S3 — PTC `run_code` 预算与尾注过宽**：`MAX_REPORT_CHARS` / `RunCodeTool` 预算为 `32_768`，`DEFAULT_CONSOLE_MAX_BYTES` 为 `24 KiB`，且全成功 subcall 仍逐条展开。
4. **S4 — DeepSeek Responses API 历史推理项回放**：
   - `responses_sdk/projection.rs` 跨轮回放历史 `reasoning` 项的明文 `content` 与已结束轮次的 `reasoning` 项。
   - 经对 `deepseek-oauth` `/responses` 实时探测验证：保留 `encrypted_content` 并剥离明文 `content` 时 KV cache 命中正常（`cached_tokens: 1536/1792`）；丢弃已结束轮次的 `reasoning` 项可省去全部历史推理 token 且保持前缀缓存（`1280/1495`）。
   - 大上下文窗口（如 1M）按比例触发硬交接前缺少用户可控的软交接提醒。

## 决策

- **S1 (`qaqh-engine/src/session_agent/prompt.rs`)**：从 `SMALL_MARKERS` 移除 `"flash"`，将 `"deepseek"`、`"qwen4"`、`"glm-5"`、`"sonnet"`、`"gemini-3"`、`"claude-4"` 纳入 `FRONTIER_MARKERS`；弱化 `Guided` 串行限制，并在 `[Working loop]` 与 `[Team policy]` 明确 `glob`/`grep` -> `read` 与只读子代理调研原则。
- **S2 (`qaqh-tool-core/src/v2/fold.rs`, `artifact.rs`, `qaqh-tools/src/file/file_shared.rs`, `file_query.rs`)**：
  - `READ_MAX_CHARS` 降至 `12_000`；显式超限范围钳位至 `READ_MAX_LINES` 并附带内联续读提示，而非报错。
  - 新增 `fold_file_read`（整行边界截断 + `[truncated at line X/Y; call read(...)]`）与 `project_mutation_diff`（非预览 unified diff 仅保留 hunk 头部，UI `V3ToolView` 保持完整 diff）。
- **S3 (`qaqh-tools/src/ptc/contract.rs`, `tool.rs`, `sdk.rs`, `qaqh-engine/src/ptc_host.rs`)**：
  - `DEFAULT_CONSOLE_MAX_BYTES` 降至 `12 * 1024`，`RunCodeTool` 与 `MAX_REPORT_CHARS` 降至 `16_000`。
  - `format_report` 在存在 console/subcall 时省略 `(completed with undefined)`，全成功 subcall 折叠为 `[subcalls: N ok · Xms]`（失败项仍展开）。
- **S4 (`qaqh-llm/src/gateway.rs`, `responses_sdk/projection.rs`, `qaqh-engine/src/session_agent/assembly.rs`, `handoff.rs`)**：
  - `ResponsesCompat` 新增 `strip_prior_turn_reasoning` 与 `strip_replayed_reasoning_content`，在 `apply_deepseek_responses_facts` 中启用。
  - 新增用户配置 `soft_handoff_tokens: u32`（`config.toml` / `ConfigDto` / `ConfigPatch` / Desktop 与 TUI 设置页，默认 `0` 关闭）；当用户配置正整数且 `used_tokens >= soft_handoff_tokens` 时，`handoff::ctx_footer` 追加软交接提示。

## 被否决方案

- **在 `execution.rs` 中直接截断历史消息**：`execution.rs` 处于上帝文件净行数管制，且会破坏前缀 KV cache。

## 验证范围

- `qaqh-tool-core --lib`：72 passed, 0 failed（含 `fold_file_read` 与 `project_mutation_diff` 单测）。
- `qaqh-llm --lib responses_sdk`：42 passed, 0 failed（含 `strip_prior_turn_reasoning_keeps_active_turn_and_strips_encrypted_content_plaintext`）。
- `qaqh-tools` 与 `qaqh-engine` 专项单测及 `27.0.0-alpha.5` 桌面端真实会话 A/B 对比待最终确认。
