# ADR-0105：`qaqh-llm` 收口 `*_sdk.rs` 与 `adapter/*.rs` 纵向双层结构

- **状态**：`提议中（未实施）`
- **决策日期**：2026-12-30
- **关联 ADR**：扩展 [ADR-0058](0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)、[ADR-0060](0060-qaqh-llm-unified-message-model.md)
- **线缆影响**：无（不涉及 `qaqh-protocol`、`PROTOCOL_REV`、`SCHEMA_VERSION` 或外部 wire 行为变更）

## 1. 背景与现状取证

[ADR-0058](0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md) 将原 `mutil-ai` 与 `qaqh-gate` 物理合并进单一 crate `qaqh-llm`，[ADR-0060](0060-qaqh-llm-unified-message-model.md) 进一步收敛为唯一 `Message`/`ContentPart`。但发送端仍保留着合并前的**纵向双层边界**，每条协议各自拆成一对命名相近、职责交叉的文件：

| 协议 (`ProviderKind`) | 上层编排（原 gate 胶水） | 下层 Wire 传输（真正发 HTTP） |
| --- | --- | --- |
| `Messages` | `messages_sdk.rs`（1,826 行） | `adapter/anthropic.rs`（1,464 行） |
| `Chat` | `chat_sdk.rs`（1,337 行） | `adapter/openai_chat.rs`（2,169 行）+ `adapter/endpoint.rs`（985 行） |
| `Responses` | `responses_sdk/`（~3,520 行） | `adapter/openai_responses.rs`（2,286 行）+ `adapter/openai_responses_custom.rs`（820 行） |
| `Gemini` | `gemini_sdk.rs`（761 行） | `adapter/gemini.rs`（1,231 行） |

### 已确认的问题与重复

1. **命名与心智负担**：`*_sdk.rs` 易被误解为调用外部 SDK，实际只是把 `ProviderConfig` / 会话消息 / 工具 / 策略翻译成内部 `ModelAdapter` 请求的胶水层。
2. **规则与解析分散**：以 2026-12-30 的 Kimi API（Messages API）适配（`5636b5a6`、`66484bf8`）为例，同一条服务商契约被迫跨 4 个文件落盘：
   - `messages_sdk.rs`：往 `extra_body` 塞顶层 `cache_control`（`ttl: "1h"`）、`output_config.effort`、`metadata.user_id`；
   - `adapter/anthropic.rs`：做 `merge_usage_raw` 的 `cache_creation` 合并与 `output_tokens_details.thinking_tokens` 解析；
   - `gateway.rs`：维护 `is_kimi_endpoint` 与 `is_native_exclusive_messages_endpoint`；
   - `profile.rs`（891 行）：另有一套 `ProviderProfile::kimi_compatible` / `ModelProfile::kimi_k3` / `EffortMapping::kimi_k3`，但只服务 `openai_chat.rs`，`Messages` 线完全未消费。
3. **重复机制**：重试包装、SSE 终态判别、`tool_call` 补齐、消息投影、`usage` 合并分别在 `sdk_common.rs` + `*_sdk.rs` 与 `adapter/mod.rs` + `adapter/*.rs` 各维护一段。

### 外部耦合度取证

2026-12-30 全仓扫描（`core/`、`desktop/`、`tui/`、`pets/`）：
- `qaqh-llm` crate 之外对 `ModelAdapter`、`EndpointAdapter`、`AnthropicMessages`、`OpenAIChat`、`OpenAIResponses`、`GeminiGenerateContent` **零调用方**（仅 `qaqh-tool-core::model::parts` 含 `ProviderStateFormat::{AnthropicMessages, GeminiGenerateContent}` 同名枚举变体）。
- 直接引用上述类型的仅 `qaqh-llm/tests/integration/*`（`audit`、`cancellation`、`retry_*`、`sse_limits`、`security_hardening`、`streaming`、`endpoint_dispatch` 等）。

因此，纵向收口在外部接口层面几乎无阻力。

## 2. 提议决策

1. **只合「纵向双层」，保持「横向四协议」独立**：
   - 将 `chat_sdk.rs + adapter/openai_chat.rs`、`responses_sdk/ + adapter/openai_responses*.rs`、`messages_sdk.rs + adapter/anthropic.rs`、`gemini_sdk.rs + adapter/gemini.rs` 各自收敛为单一协议模块（如 `protocols/{gemini,messages,chat,responses}/`）。
   - 不把 4 种协议揉进同一个巨型分发文件，保留协议间清晰的 wire 序列化、SSE 状态机与 `usage` 语义边界。
2. **统一服务商规则来源**：
   - 废除两套并行的规则层（`profile.rs` 仅服务 Chat vs `gateway.rs` / `*_sdk.rs` 的 host helper）；合并过程中将每家服务商的端点判定、缓存语义、思考/强度映射与 header 规则收敛到单处声明。
   - 若 `EndpointAdapter` 仅服务测试且无生产需求，在收口最后一并评估删除，避免空壳抽象。
3. **消除双层重复职责**：
   - 消息投影、工具参数补齐、`usage` 归一化（含 `inclusive`/`exclusive` 语义与 `cache_creation` / `output_tokens_details` 解析）、重试/取消/重连只在单一层执行一次。
   - 禁止通过 `extra_body` 在上层与下层之间中转本 crate 自身明确建模的字段（如顶层 `cache_control`、`output_config`、`metadata.user_id`）。
4. **保持零兼容层**：
   - 每条协议切换完成的同一窗口删除对应的旧 `*_sdk.rs` / 旧 `adapter/*.rs` 与冗余测试胶水，不留 `legacy_*` 或 re-export 过渡壳。

## 3. 分阶段实施路线（按复杂度从低到高）

1. **Phase 1 — `gemini`**：`gemini_sdk.rs`（761 行）+ `adapter/gemini.rs`（1,231 行）。
2. **Phase 2 — `messages`**：`messages_sdk.rs`（1,826 行）+ `adapter/anthropic.rs`（1,464 行）；将 Kimi Messages 实测契约（见 §5）直接建模为强类型字段并固化回归测试。
3. **Phase 3 — `chat`**：`chat_sdk.rs`（1,337 行）+ `adapter/openai_chat.rs`（2,169 行）+ `adapter/endpoint.rs`（985 行）；同步裁决 `profile.rs` 与 `EndpointAdapter` 去留。
4. **Phase 4 — `responses`**：`responses_sdk/`（~3,520 行）+ `adapter/openai_responses*.rs`（3,106 行）。

每个 Phase 必须：
- 将涉及的 `qaqh-llm/tests/integration/*` 迁至统一入口，保留原有取消/重试/重连/SSE 上限/安全头红→绿覆盖；
- 不改变任何外部可观测的请求体、鉴权头、SSE 终态与 `usage` 计费语义。

## 4. 否决的备选方案

- **维持现状，仅重命名 `*_sdk.rs`**：治标不治本，无法消除双层消息投影、`extra_body` 绕行、`usage` 双重解析与 `profile.rs` 分裂。
- **一次性重写全部 4 条协议**：改动面超 15,000 行，回归风险集中且难评审；分 4 个独立 Phase 更可控。

## 5. 附：Kimi API（Messages）实测基线（2026-12-30）

以下事实已通过大陆区 `api.moonshot.cn` 真实临时密钥 12 项在线请求验证，供 Phase 2 收口时直接固化为强类型回归约束：

- `GET /anthropic/v1/models` 返回 `404`（`url.not_found`）；必须走 `GET /v1/models`（`Authorization: Bearer`），且响应自带 `reasoning_efforts` / `think_efforts` / `reasoning.effort`（当前 4 个 K3 模型均为 `["low", "high", "max"]`、默认 `"max"`）。
- `cache_control` **仅顶层生效**：块级 `ttl: "1h"` 会静默降级为 `5m`（`ephemeral_5m_input_tokens: 1024`）；顶层 `cache_control: { type: "ephemeral", ttl: "1h" }` 实测写入并命中 1h 缓存（`Msh-Usage-Cache-Write-Tokens-1h` / `Msh-Context-Cache-Token-Saved`）。
- `usage` 为 Anthropic **exclusive** 语义（`input_tokens + cache_creation_input_tokens + cache_read_input_tokens == prompt_tokens`），思考 token 位于 `output_tokens_details.thinking_tokens`。
- `output_config.effort` 参与缓存分桶：会话内切换 `low ↔ max` 会触发缓存 miss 并重写 1h 缓存；非声明强度值（如 `medium`/`ultra`）服务端静默接受，须由本地 `model.reasoning_levels` 约束。
- `metadata.user_id` 被接受且不影响跨请求前缀缓存命中；多轮无 `signature` 的 `thinking` 回放可正常返回 `200`。
- 响应头同时返回 `X-Request-ID` 与 `Msh-Request-Id`；不发送 `X-Msh-Device-*`、`X-Msh-Context-Cache*`、`X-Msh-Request-Nonce` 请求头。
