# ADR-0060 `qaqh-llm` 单消息模型：`Message`/`ContentPart` 双词汇收敛与纯血新存储格式

状态: `已采纳并实施` · 决策日期 2026-12-01 · 实施日期 2026-12-01 · 决策人：仓库所有者（`v4.15` 接力会话按 `L0` 规格 §2 先冻结设计，随后同会话落刀；实施记录见 §八）

> 上游依据：[ADR-0058](0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md) §六.4 / §八.7（`v4.14` 停机上报的延后项）；切片规格 [`L0-qaqh-llm-single-message-model.spec.md`](../v4.12-4.15/specs/v4.15/L0-qaqh-llm-single-message-model.spec.md)；执行蓝图 [`V4_15_EXECUTION_PLAN.md`](../v4.12-4.15/V4_15_EXECUTION_PLAN.md) §三 `L0`。

## 一、问题与现状（`main @ d3ab4810` 实码核验）

`crates/qaqh-llm/` 同时存在两套消息词汇，二者**不同构**，因此不能靠机械倒腾合并：

| 面 | 类型 | 关键形态 | 消费者 |
|---|---|---|---|
| 会话存储面 | `message::Message { msg_id, role: String, name, content: Vec<ContentBlock> }` | `ContentBlock::{Text, Reasoning{kind}, ToolUse, ToolResult(ToolOutputPayload), Image, ImageRef{sha256,mime,bytes_len}, WebSearchCall, ResponseOutputItem}` | `qaqh-session` 持久化 JSON、`qaqh-engine` 全链 |
| SDK 适配面 | `types::Message { role: Role, parts: Vec<Part> }` | `Part::{Text{provider_state}, Reasoning(Reasoning), ImageUrl, Image, ToolCall, NativeToolCall, ToolResult, ProviderItem}` | 四端点 SDK（Chat / Messages / Responses / Gemini） |

两套差异是**真实语义差**而非历史巧合：`ContentBlock` 持有内容寻址 `ImageRef` 与权威 `ToolOutputPayload`；`Part` 持有 `ProviderState`（Anthropic thinking 签名 / Responses 加密推理回放）、`NativeToolCall`、`ServerToolItem`、`ImageUrl`。跨仓消费面为 4 个 crate 共 27 个文件（`qaqh-llm` 12 / `qaqh-engine` 12 / `qaqh-acp` 1 / `qaqh-mcp` 2）。

## 二、冻结裁决 1：唯一权威消息模型（落 `crates/qaqh-llm/src/model.rs`，新增文件 `< 600` 行）

`qaqh-llm` 内 `pub struct Message` 物理唯一（`count == 1`），模型形如下（字段名为线缆/存储双权威）：

```text
Message { msg_id: Option<u64>, role: Role, name: Option<String>, parts: Vec<ContentPart> }

ContentPart {
    Text { text, provider_state: Option<ProviderState> },
    Reasoning { text, kind: Option<ReasoningKind>, provider_state: Option<ProviderState> },
    ToolCall { id, name, input: ToolInput },
    NativeToolCall { ... },
    ToolResult { tool_use_id, result: ToolOutputPayload },
    Image { mime_type, data },
    ImageRef { sha256, mime_type, bytes_len },
    ImageUrl { image_url },
    WebSearchCall { id, action },
    ServerItem { item },
}
```

裁决要点：
1. **`role` 取 `types::Role`（强类型枚举）**，物理删除 `role: String` 与其字面量比较散点；存储序列化为既有小写字面量（`user` / `assistant` / `system` / `tool`），**不引入 `#[serde(alias)]`**。
2. **`content` 字段名统一为 `parts`**，`ContentBlock` / `Part` 均物理删除；`ContentPart` 为唯一内容块枚举，`ReasoningKind` 沿用 `v4.14` 单源。
3. **工具结果只有一种表示**：`ToolResult { tool_use_id, result: ToolOutputPayload }` 为权威，四端点发送前**就地投影**为端点形状（Anthropic `tool_result` 块、Chat `role=tool` 消息、Responses `function_call_output`、Gemini `functionResponse`），删除 `types::ToolResult` 中间结构与全部 `From`/`TryFrom` 双向翻译壳。
4. **图片三形态保留**：`Image`（内联 base64）、`ImageRef`（内容寻址 + `stale_image_boundary` 打桩）、`ImageUrl`（远端 URL，Gemini/Chat 语义），发送前按端点能力就地解析或打桩，绝不把 `ImageRef` 强转成内联 base64。
5. **服务端不透明项收敛为单一 `ServerItem`**（承载 Responses `ResponseOutputItem` 与 Gemini `ServerToolItem`），禁止新增第三个“再包一层 JSON”的变体。
6. `ProviderState` 仅允许挂在 `Text` / `Reasoning` 上；`NativeToolCall` 仅由 Responses / Gemini 适配器产出。

## 三、冻结裁决 2：SQLite 持久化格式（宪法 #2 零兼容墙）

- **`SCHEMA_VERSION` 由 `20` 递增为 `21`**（`crates/qaqh-session/src/db/schema.rs`），消息列 JSON 形状随 `content → parts` 与 `ContentPart` 标签一同换代。
- **严禁**在持久化模型上堆 `#[serde(alias = "content")]`、双写兼容层、`migrate-on-read` 或“新旧两套解码器”。旧数据库（`schema = 20` 及更早）保持既有 **Fail-Closed 拒绝打开**语义（`DbError::UnsupportedSchema`，提示删除库文件重建），与 `v4.10` 纯血新格式原则一致。
- 迁移工具**不在本切片范围**：`v4.15` 不提供对话行搬迁脚本，本版本前的开发库一律重建。

## 四、冻结裁决 3：四端点投影边界（保留真实协议逻辑，删机械倒腾）

保留（属于端点协议语义，**必须**留在适配器内）：
1. system 归位（Anthropic `system` 顶层参数 / Chat `role=system` 消息 / Gemini `systemInstruction`）；
2. `tool_use` ↔ `tool_result` 配对与顺序约束（含 Anthropic 相邻性要求）；
3. `stale_image_boundary` 打桩与图片三形态的就地解析；
4. `ProviderState` 回放（thinking 签名 / encrypted reasoning）与 `NativeToolCall` 原生形状；
5. 既有 JSON 兼容形状（provider `compat` 声明）与安全防注入、超时/重试、流式取消归一化。

删除（属于双套结构机械倒腾）：
1. `message::Message ↔ types::Message` 的 `From`/`Into`/`TryFrom` 及 `convert_*` 系列；
2. 两套内容块各自的 `text()` / `tool_uses()` / `flatten()` 类访问器中重复的一份；
3. 仅为“喂给 SDK 再拆回来”存在的中转 `Vec`、临时 `Role` 转换与 `role: String` 兜底分支。

## 五、被否决方案（防反复重提）

| 方案 | 否决理由 |
|---|---|
| 保留双模型 + 双向转换层（现状） | 宪法 #2 零兼容层；27 个消费文件长期双词汇，任一端点改动都要写两遍 |
| 只删 `types::Message`、把 `Part` 语义塞进 `ContentBlock` | `ContentBlock` 已是存储权威，改动面更大且会把 `ProviderState` 污染进持久化形状 |
| 保留 `content` 字段名以“零迁移” | 与 `parts` 语义混淆，且仍需 bump schema；`content` 已被 `ContentRef`/`BlockView.content` 占用，重名放大误读 |
| 引入 `#[serde(alias = "content")]` 读旧库 | 宪法 #2 明令禁止别名墙；旧库应 Fail-Closed 重建 |
| 在 `qaqh-session` 保留一份独立消息 DTO 做“存储投影” | 又造第三套词汇，违反本 ADR 的唯一性目标 |

## 六、实施步骤与验收（宪法 #12 红→绿）

Step 2 落刀顺序（双 commit，先模型后消费方）：
1. **Commit 1**：新增 `crates/qaqh-llm/src/model.rs`（`Message` + `ContentPart` + 端点投影函数），物理删除 `message.rs` 与 `types.rs` 中的双套 `Message`/`ContentBlock`/`Part`；`SCHEMA_VERSION 20 → 21`；`qaqh-llm` 内 `pub struct Message` 计数 `== 1`。
2. **Commit 2**：`qaqh-engine`（12 文件）/ `qaqh-acp` / `qaqh-mcp` 消费方迁齐；四端点 wire 语义零退化。

机器门禁（全部必绿，摘自 `L0` 规格 §5）：
- `rg -n '^pub struct Message\b' crates/qaqh-llm/src/ | wc -l == 1`；
- `rg 'serde\([^)]*alias' crates/qaqh-llm/src/` 零命中；
- `git diff main -- crates/qaqh-protocol/` 为空（`PROTOCOL_REV` 与 `PROTOCOL_FINGERPRINT` 零漂移）；
- `RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` 零告警；
- `qaqh-llm` 测试清单 `>= 412`（`v4.14` 零丢失下限），零新增 `#[ignore]`，四端点 wire/replay/`provider_state` 用例零弱化；
- `cargo test -p qaqh-llm -p qaqh-engine -p qaqh-mcp -p qaqh-acp` 与 `qaqh-daemon` 全绿。

红→绿反证（Step 2 必附）：先在 `main` 上跑通新用例证明旧双模型下必红（例如“同一逻辑消息经 `message`↔`types` 往返后 `ProviderState` / `ImageRef` 丢失”），再在新模型下转绿并保留两侧日志。

## 七、影响与风险

- **破坏性**：`v4.15` 前创建的开发数据库不可读（Fail-Closed 重建），`qaqh-llm` 对外 `message::*` / `types::*` 路径全部改由 `model::*` 单点导出（前端/外部 crate 零引用面，已核实仅 4 个 crate 消费）。
- **上帝文件纪律**：`types.rs`（1181 行）与 `chat_sdk.rs` / `messages_sdk.rs` / `sdk_common.rs` / `adapter/*.rs` 净行数只减不增；新模型落 `model.rs`（新增 `< 600` 行）。
- **注释纪律**：`qaqh-llm` 非豁免，`model.rs` 零叙事注释（ADR-0055）。
- **未决**：`ToolInput`（`ToolCall.input`）是否继续用 `serde_json::Value` 由 `L0` 实施时按四端点实测收敛；本 ADR 不预先放宽 `qaqh-protocol` 的零 `serde_json` 红线（该红线只约束线缆 crate）。

## 八、实施记录（2026-12-01，`v4.15` `L0` 落刀，与 §二/§三/§四 的偏差逐条披露）

代码归属：新增 `crates/qaqh-llm/src/model.rs`（375 行：`Role` / `ReasoningKind` / `ServerToolState` / `ServerItem` / `ContentPart` / `Message` + 构造与访问器），物理删除 `crates/qaqh-llm/src/message.rs`（整文件）与 `crates/qaqh-llm/src/types.rs` 内 `Role` / `Part` / `Message` / `ToolResult` / `ToolResultPart` / `ImagePart` / `ImageSource` / `ServerToolItem` / `ServerToolState`（`types.rs` 1181 → 747 行）。`SCHEMA_VERSION 20 → 21`（`crates/qaqh-session/src/db/schema.rs`），旧库仍 `DbError::UnsupportedSchema` Fail-Closed 拒绝，无 `#[serde(alias)]`、无双写、无 `migrate-on-read`。

实施中对 §二 形态的**四处收紧**（均为保留真实协议语义，非兼容层）：

1. `ContentPart::ToolResult { tool_use_id, name: Option<String>, result: ToolOutputPayload }` —— 比冻结形态多一个 `name`。理由：Chat `role=tool` 消息与 Gemini `functionResponse.name` 由协议强制要求，`normalize` 的「空 id 按函数名配对」与 `NormalizeAction::{FilledToolResultId, ReconciledToolResultId, FlattenedToolResultIntoText, DroppedOrphanToolResult}` 诊断同样依赖它；删除 `types::ToolResult` 后该信息无处安放。`tool_use_id` 为空串即「未知」，四端点发送前由适配器按 `name` 兜底（与原 `call_id.unwrap_or(name)` 行为一致）。
2. `ContentPart::Reasoning(Reasoning)` —— 保留单源 `Reasoning { kind, summary, text, state }` 结构体，而非摊平成 `{ text, kind, provider_state }`。理由：`summary`（OpenAI reasoning summary）与 `text`（Anthropic thinking / Responses reasoning_text）是**不同字段**，摊平会丢掉端点区分；`ReasoningKind` 仍单源、`state` 仍承载 thinking 签名与 encrypted reasoning 回放。
3. `ContentPart::ToolCall(ToolCall { id: Option<String>, name, arguments, provider_state })` —— 复用 `types::ToolCall` 结构体而非新造 `ToolInput`（§七「未决」项的收敛结论：四端点实测只需要 `serde_json::Value`，`qaqh-protocol` 的零 `serde_json` 红线不受影响）；`id` 为 `None` 对应「provider 未给 id」，`normalize` 负责补 `call_{n}` 合成 id。
4. `ContentPart::Image { mime_type, data }` 落地后 `ImagePart` / `ImageSource`（含 `FileRef` 分支，全仓零构造）**整类物理删除**；远端 URL 只走 `ImageUrl`，内容寻址只走 `ImageRef`。

删除的机械倒腾（§四.2）：`chat_sdk` / `gemini_sdk` / `messages_sdk` / `responses_sdk/{projection,reconcile}` 内 `ContentBlock → Part` 的逐块翻译与 `WireToolResult::new(...)` 中间壳全部消失，四端点改为**就地投影** `ContentPart::ToolResult{..}`（Chat 走 `render_xml_envelope()`，Anthropic/Gemini/Responses 走 `result.text` + `result.images`，`is_error = !result.is_success()`）。`ServerItem` 单点承载 Responses `ResponseOutputItem` 与 Gemini `ServerToolItem`（`ServerItem::responses(value)` / `ServerItem::payload()`），不再有第三种「再包一层 JSON」的变体。

偏差的**唯一功能收缩**（诚实披露）：`adapter/mod.rs` 的 `unsupported_tool_metadata` 计数器原以 `ToolResult.status/metadata` 判定，该两字段在全仓零写入方（死字段），现改判 `error.is_some() || truncated || diff.is_some()`，计数语义从「未知字符串状态」变为「端点无法表达的结构化元数据」。

机器验收（本机实测，见 `V4_15_EXECUTION_PLAN.md` §五 `L0` 行）：`rg '^pub struct Message\b' crates/qaqh-llm/src/ | wc -l == 1`；`cargo test -p qaqh-llm -- --list` **413**（≥ 412，`#[test]` 函数 317 → 316，唯一减少项是随 `ContentBlock` 删除的 `image_ref_block_serializes_with_tagged_shape`）；`cargo test -p qaqh-llm` 25 个 target 全绿；`-p qaqh-session`（183 + 16 集成）与 `-p qaqh-engine`（183 lib + 14 集成）全绿；`-p qaqh-daemon --bin qaqh-daemon -- --test-threads=1` **107 passed**；`RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` 零告警；`bash scripts/hard-standard-static.sh --base main` → `HS-01 ALL GREEN`（gate-3 `qaqh-llm 唯一 Message 定义` 由红转绿）。

未验范围：四端点真实网络往返未跑（仅有本机 `MockServer` wire 断言与 `examples/gate_wire_probe.rs` 探针）；旧 `schema = 20` 库的拒绝行为由单测覆盖，未做真机升级演练。
