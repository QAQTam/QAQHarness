# SPEC: L0 — `qaqh-llm` 单消息模型收敛（消除 `message::Message/ContentBlock` 与 `types::Message/Part` 双词汇）

> **所属阶段**：`v4.15` Phase A 第 3 棒（收口 [ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md) §六.4 / §八.7 所有者拍板延后项） · **工作树**：`../qaqh-wt-v4.15`（分支 `feat/v4.15-hard-standard-and-memory`） · **前置要求**：[M0](../v4.13.1/M0-backend-exec-fd-and-o1-bounds.spec.md) 与 [M1](../v4.13.1/M1-allocator-runtime-threads-and-sqlite.spec.md) 已在同分支通过提交 · **下游交付**：[P9-0](P9-0-hs01-static-gate-and-ci.spec.md)（`HS-01` 静态闸入 CI）
> **执行蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.3 / §四.4

---

## 1. 勘察基线（`main @ a0ec8f0e` 实码核验）

`v4.14 P8-4` 已完成 `mutil-ai` + `qaqh-gate` 物理合并与 `ReasoningKind` 单源化，但 `crates/qaqh-llm/` 内仍并存两套消息/内容块模型：

1. **会话存储面（`crates/qaqh-llm/src/message.rs`）**：`message::Message { role: String, content: Vec<ContentBlock>, name, ... }` + `ContentBlock { Text, Reasoning, ToolUse, ToolResult(ToolOutputPayload), Image, ImageRef, WebSearchCall, ResponseOutputItem }`；
2. **SDK 适配器输入面（`crates/qaqh-llm/src/types.rs`）**：`types::Message { role: Role, parts: Vec<Part>, ... }` + `Part { Text { text, provider_state }, Reasoning(Reasoning), ImageUrl, Image, ToolCall, NativeToolCall, ToolResult, ProviderItem }`；
3. **跨仓消费面（实测 `rg` 计数）**：
   - `crates/qaqh-llm/`：12 个文件（`message.rs`、`types.rs`、`cache_diag.rs`、`sdk_common.rs`、`chat_sdk.rs`、`messages_sdk.rs`、`gemini_sdk.rs`、`responses_sdk/{mod,projection,reconcile,tests}.rs`、`tests/{gate_test,response_stream_limits}.rs`、`examples/gate_wire_probe.rs`）；
   - `crates/qaqh-engine/`：12 个文件（`context_manager.rs`、`loop_provider.rs`、`ports.rs`、`provider_job.rs`、`provider_stream.rs`、`session_loop.rs`、`session_loop_tests.rs`、`session_persist.rs`、`session_sink.rs`、`tool_batch.rs`、`turn_host.rs`、`turn_runtime.rs`）；
   - `crates/qaqh-acp/src/lib.rs`（8 处）；
   - `crates/qaqh-mcp/src/gateway.rs`（6 处）与 `crates/qaqh-mcp/tests/http_transport.rs`（1 处）。
4. **为什么在 `v4.14` 停机上报**：二者并非同构 DTO——`ContentBlock` 携带 `ToolOutputPayload`/`ImageRef`（内容寻址），`Part` 携带 `ProviderState`（Anthropic thinking 签名 / Responses 加密推理回放）、`NativeToolCall`、`ServerToolItem`、`ImageUrl`。必须在**先冻结小 ADR（宪法 #1/#2/#10）** 后一次性落刀。

---

## 2. 冻结两步实施纪律（Step 1 冻 ADR → Step 2 落代码）

### Step 1：前置设计冻结（落盘 `docs/adr/0060-qaqh-llm-unified-message-model.md`，待所有者拍板后落刀）
在动任何 `.rs` 生产代码之前，先以简明 ADR 明确并冻结以下三项裁决（严禁边改边猜）：
1. **统一模型归属与字段设计**：确立 `qaqh-llm` 内唯一 `Message` / `Role` / `ContentPart`（或 `ContentBlock`）权威类型，覆盖：
   - 文本 + 可选 `ProviderState`、推理（复用单源 `ReasoningKind` + 可选签名/密文状态）、工具调用（含 `NativeToolCall`）、工具结果（直持 `ToolOutputPayload` 并在四端点发送前按端点语义投影文本/图片，消除中间 `ToolResult` 重复结构）、内联图片与内容寻址 `ImageRef`（发送前就地解析或按 `stale_image_boundary` 替换桩）、`ImageUrl`、以及服务端不透明项（`ServerToolItem` / `ResponseOutputItem` 收敛）；
2. **SQLite 持久化格式口径（遵守宪法 #2 零兼容墙）**：明确 `qaqh-session` / `qaqh-engine` 持久化消息 JSON 的新规范——严禁在序列化模型上堆砌 `#[serde(alias)]` 或双写兼容层；若需要递增 `SCHEMA_VERSION`（`20 → 21`），遵循 `v4.10` 纯血新格式原则（旧版 Fail-Closed 拒绝打开）并在 ADR 中明示；
3. **四端点（Responses / Messages / Chat / Gemini）投影边界**：明确区分「协议端点语义投影」（如 system 归位、tool_use/tool_result 配对、stale image 打桩、compat 形状——这些是**真实端点协议逻辑**，保留）与「双套消息结构机械倒腾」（物理删除）。

### Step 2：代码一次性清剿（双 commit 策略保可审阅性）
- **Commit 1（ADR 冻结 + 单一模型落地 + 消解双套 `Message`）**：
  - 在 `crates/qaqh-llm/src/` 合并为单一 `Message` / 内容块类型（`qaqh-llm` 内 `pub struct Message` 计数 **`== 1`**，物理删除冗余第二套消息结构与纯倒腾胶水）；
  - 保持 `#![cfg_attr(not(test), forbid(unsafe_code))]`、`qaqh-llm.log` 日志路由、`qaqh-config::provider::ProviderUsage` 复用不变；
  - 保留全部四端点 wire 语义（Responses / Messages / Chat / Gemini）、安全防注入、超时/重试、流式取消与归一化测试；
- **Commit 2（全仓消费方迁齐 + 测试零缩水验证）**：
  - 同步更新 `qaqh-engine`（12 文件）、`qaqh-acp`、`qaqh-mcp` 全部消费方；
  - 严守宪法 #8：既有 `> 1,000` 行生产文件（`types.rs` / `chat_sdk.rs` / `messages_sdk.rs` / `sdk_common.rs` / `adapter/*.rs` / `qaqh-acp/src/lib.rs`）净行数**只减不增**，新增辅助文件 `< 600` 行；
  - 严守 ADR-0055：零新增非豁免注释。

---

## 3. 允许修改白名单

- 新增 ADR：`docs/adr/0060-qaqh-llm-unified-message-model.md` + 更新 `docs/adr/README.md`
- `crates/qaqh-llm/**`
- `crates/qaqh-engine/src/{context_manager.rs, loop_provider.rs, ports.rs, provider_job.rs, provider_stream.rs, session_loop.rs, session_loop_tests.rs, session_persist.rs, session_sink.rs, tool_batch.rs, turn_host.rs, turn_runtime.rs}`
- `crates/qaqh-session/src/db/**`（仅当 ADR-0060 显式决定递增 `SCHEMA_VERSION` 时）
- `crates/qaqh-acp/src/lib.rs`、`crates/qaqh-mcp/{src/gateway.rs, tests/http_transport.rs}`
- 台账回填：`docs/v4.12-4.15/V4_15_EXECUTION_PLAN.md`（§五 `L0` 行）与 `docs/adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md`（补记收口交叉引用）

---

## 4. 越界停机条件

1. 合并过程中被迫保留 `#[serde(alias)]`、双套 `Message` 结构体或 `From<OldMessage> for NewMessage` 兼容壳 → **立即停机**，回退修正设计。
2. 合并后 `qaqh-llm` 测试清单数 `< 412`（`v4.14` 实测零丢失下限为 412，现状 414）或新增 `#[ignore]`，或四端点任一 wire/replay/provider_state 测试弱化/失败 → **立即停机**。
3. 任一 `> 1,000` 行生产文件净增行，或触及 `qaqh-protocol` 线缆契约（本切片不得改变 `PROTOCOL_REV` 与 `PROTOCOL_FINGERPRINT`） → **立即停机**。

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. qaqh-llm 内唯一 Message 定义，零 serde(alias) 兼容墙
msg_count=$(rg -n '^pub struct Message\b' crates/qaqh-llm/src/ | wc -l)
echo "qaqh-llm pub struct Message count = $msg_count"
test "$msg_count" -eq 1
! rg -n 'serde\([^)]*alias' crates/qaqh-llm/src/

# 2. 不得触碰协议层
test -z "$(git diff main -- crates/qaqh-protocol/)"

# 3. 编译零告警 + 测试基线零缩水
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets

llm_tests=$(cargo test --locked -j2 -p qaqh-llm -- --list 2>/dev/null | rg ': test$' | wc -l)
echo "qaqh-llm test count = $llm_tests"
test "$llm_tests" -ge 412
cargo test --locked -j2 -p qaqh-llm -p qaqh-engine -p qaqh-mcp -p qaqh-acp
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

# 4. 主仓干净确认
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```
