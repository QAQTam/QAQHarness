# ADR-0055: Rust 源码注释全量清剿——零例外除「机器可判定的硬约束」外，一律物理删除

状态: `历史实施；gate-7 CI 零注释强杀门禁已由宪法第 21 条废除（2026-12-23）` · 2026-11-30 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1、2、3、5、10、12、13、14、15、21 条）、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md) · **决策人：仓库所有者**

> 一句话：为消除源码注释对模型上下文的干扰，对全仓 620 个 `.rs` 文件执行**零例外**注释清剿（删除 21,960 个注释 span、行数 214,819 → 197,092），**仅保留两类机器可判定的硬约束注释**——① `#![deny(missing_docs)]` crate 的文档注释（否则 rustc 编译失败）；② `schemars::JsonSchema` 派生类型体（struct / enum）内的字段/变体文档注释（否则发给模型的工具 schema 丢失 277 条参数描述）。（2026-11-30 补记：[ADR-0056](0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md) `P7-1` 增补第 3 类豁免 C `// ALLOW-POLL:`，见 §二.7。）

---

## 一、背景（实测盘点，非估算）

盘点方法：Rust 感知逐字符词法扫描（正确跳过字符串 / `raw string` / 字节串 / 字符字面量 / 生命周期 / 嵌套块注释），并以 `rg` 独立交叉核对。

1. **体量**：全仓 620 个 `.rs` 文件、**214,819** 行；注释 span **23,951** 个（`///`+`//!` 18,622、`//` 5,328、`/* */` 1），注释正文 **901,940** 字符（CJK 占 31.9%），粗估 **≈ 39.2 万 tokens**，占全仓行数 **11.1%**。
2. **注释的主体是 rustdoc，不是行内注释**：`///`/`//!` 占注释字符的 **76.4%**。真正的 `//` 噪音只有 5,328 行。
3. **存在两类「机器可判定」的硬约束注释**，删掉会真实破门：
   - **编译期**：`crates/qaqh-ringing-v3/src/lib.rs` 与 `crates/qaqh-v3-transport/src/lib.rs` 携带 `#![deny(missing_docs)]`。实测在独立 worktree 上剥离其 doc 注释后，`cargo check` 分别报 **1,309 errors** 与 **57 errors**（`missing documentation for the crate / a function / a variant`）。`crates/qaqh-dsaccount/src/lib.rs` 为 `#![warn(missing_docs)]`，剥离后产生 **361 warnings**（非阻断；CI 无 `-D warnings`）。
   - **运行期**：[crates/qaqh-tool-core/src/tool_api/schema.rs](../../crates/qaqh-tool-core/src/tool_api/schema.rs) 明文规定「字段描述来自 doc comment（schemars derive 约定）」。实测 `schemars::JsonSchema` 派生类型的 **277 个字段/变体**（分布于 30+ 文件）其 JSON-Schema `description` 唯一来源就是 doc comment。剥离后 `exec_args_schema_keeps_shell_whitelist_and_no_argv` 立刻红（`exec.shell` 的 `description` 变 `Null`），且**发给模型的工具 schema 会静默丢掉参数描述**——这是宪法第 5 条「协议为前端开发与用户最终展示效果服务」直接受损。
4. **协议指纹对注释免疫**：[crates/qaqh-ringing-v3/build.rs](../../crates/qaqh-ringing-v3/build.rs) 的 `normalize()` 本就「剥注释 + 折叠空白」后哈希。实测剥离前后 `PROTOCOL_FINGERPRINT` 完全一致（`52cb8be330add44e401a`）、`PROTOCOL_REV = 2` 不变——**本清剿不需要 bump 协议版本**。
5. **CI 禁用词扫描只会变松**：[.github/workflows/v3-ci.yml](../../.github/workflows/v3-ci.yml) 的 V2 残留扫描与 V3 隔离扫描当前 0 命中；删注释只会减少命中，不会新增误伤。

## 二、决策

1. **全仓清剿 Rust 注释，零例外**——删除所有 `//`、`/* */`、`///`、`//!`，包括 ADR 引用（439 处）、安全/不变量说明（147 处）、`TODO`(84)/`BUG`(98) 标记、模块头架构随笔（521 个文件 / 4,553 行）、以及被注释掉的死代码（7 行）。唯一豁免见第 2、3 条。
2. **豁免 A（编译期硬约束）**：`qaqh-ringing-v3` 与 `qaqh-v3-transport` 两个 crate 的**全部**文档注释（`///`/`//!`）保留，其行内注释（`//`）仍删除。两 crate 的 `deny(missing_docs)` lint **保留不动**。
3. **豁免 B（运行期硬约束）**：全仓所有 `schemars::JsonSchema` 派生类型体（含其自身前置文档注释）内的**字段/变体文档注释**保留，共 **277** 处——它们是工具 schema 的 `description`，属于发给模型的线缆契约。
4. **豁免判定必须机器可判定**：豁免只允许由「编译器会拒绝」「运行期 schema 会变」或「静态闸按标记做确定性判定」（豁免 C，见第 7 条）三类事实推导；**不允许**以「ADR 引用」「安全说明」「写得好」等主观理由设例外。
5. **不删任何 lint，不改任何工具 schema 文本**：本清剿不触碰 `missing_docs` 等级、不新增 `#[schemars(description = ...)]` 覆盖、不改 `schema.rs` 生成逻辑。
6. **保留 `build.rs` 内生成模板中的注释文本**：`qaqh-ringing-v3/build.rs` 生成的 `contract.rs` 含 `///` 文档注释（位于字符串字面量内），本次清剿不触碰字符串字面量，生成物行为不变。
7. **豁免 C（静态闸硬约束标记，2026-11-30 由 ADR-0056 `P7-1` 增补登记）**：生产代码中 OS 级必然轮询的 **`// ALLOW-POLL: <具体 OS 约束原因>`** 行内标记保留（实测 20 处：`qaqh-process-tools` 16 / `sbx-cli/win.rs` 1 / `qaqh-runtime` registry+shell 2 / `qaqh-dsaccount` 1）。它是 `v4.15 HS-01` 与 `v4.13 P7-4` 终极闸「生产代码零未登记 `thread::sleep`」静态扫描的机器白名单判据——删除标记即闸门红，属机器可判定硬约束，不得删；新增 OS 级轮询必须先登记标记并给出具体 OS 约束原因。

## 三、被否选项

| 被否方案 | 为什么不做 |
|---|---|
| **零例外全删（含豁免 A/B）** | 实测直接破门：`qaqh-ringing-v3` 1,309 errors、`qaqh-v3-transport` 57 errors；且 277 条工具参数描述会从发给模型的 schema 里消失（`exec.shell` 描述变 `Null`）。这是**静默的契约降级**，比多留 1,969 行注释危险得多。 |
| **删掉 `#![deny(missing_docs)]` lint 以便全删** | 抹掉的是契约级门禁（项目宪法第 6/10 条），代价远超收益；且该 lint 是「公开 API 必须有文档」的唯一机器守卫。 |
| **把 277 条 doc 注释改写成 `#[schemars(description = "…")]` 属性** | 文本与 token 成本**完全不变**，只换载体，降噪目标落空；且属性噪音比 doc 注释更难读。 |
| **保留含 `ADR-` / `SAFETY` / `TODO` / `BUG` 的注释作例外** | 仓库所有者明确否决（零例外）。ADR 原文已在 `docs/adr/` 有落点，不依赖代码内注释存活。 |
| **保留 521 个文件的 `//!` 模块头架构随笔** | 同上，属主观例外，不予保留。 |
| **手写正则 `s#//.*##` 批量删** | 会误伤字符串字面量内的 `//`（如 `r#"{"glob":"src/**/*.rs"}"#`）、`raw string`、字符字面量与嵌套块注释；本仓已有 `build.rs::normalize()` 与本次新增的 Rust 感知词法器作为正确实现。 |

## 四、后果

1. **规模**：575 个文件被改动，删除 **21,960** 个注释 span；全仓行数 **214,819 → 197,092（−8.3%）**。残留注释 **1,969** 条，全部为 `///`/`//!`：豁免 A 1,692 条 + 豁免 B 277 条。
2. **上帝文件缓解**：>1000 行的生产文件由 **36 个降到 23 个**（13 个文件跌回阈值以下，含 `mutil-ai/src/types.rs`、`qaqh-config/src/config.rs`、`qaqh-gate/src/sdk_common.rs`、`qaqh-mcp/src/connection.rs`、`qaqh-permission/src/permission.rs`、`qaqh-pty/src/lib.rs` 等），正面命中宪法第 8 条管制靶心。
3. **代价 A（已合入收口）**：`qaqh-dsaccount` 原带 `#![warn(missing_docs)]`，剥离 doc 注释后产生 361 条告警，会直接击穿 `RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` 零告警门禁。合入 `main` 时已移除 `crates/qaqh-dsaccount/src/lib.rs` 的 `#![warn(missing_docs)]`（非公开协议 crate，与其余 28 个内部 crate 口径一致），全仓 `--lib --bins` 恢复 **0 warnings**。
4. **代价 B：代码内不再有 ADR/不变量的就地锚点**。439 处 ADR 引用注释与 147 处不变量说明随注释一并删除；ADR 原文仍在 `docs/adr/`。**若某条不变量此前只存在于注释而未落 ADR，则该不变量在本 ADR 后失去代码内锚点**，须另行登记（见 §五）。
5. **失败模式**：未来新增 `schemars::JsonSchema` 派生字段若依赖 doc comment 供给 `description`，新写时必须写 `///`（而非 `//`）；否则该字段描述静默变空——**唯一能抓住它的守卫是 `exec_args_schema_keeps_shell_whitelist_and_no_argv` 这类 schema 断言**，故此类断言不得删除。

## 五、落地清单

- [x] 全仓 620 个 `.rs` 文件完成 Rust 感知词法清剿（零例外 + 两类豁免）。
- [x] 代码不变式校验：剥离前后「非注释、非空白字符序列」逐文件比对，**620/620 完全一致**（字符串 / raw string / 字符字面量零误伤）。
- [x] `cargo check --offline --workspace --all-targets` 通过（40.56s，仅存量 `dead_code` 与 `qaqh-dsaccount` 的 361 条 `missing_docs` 警告）。
- [x] 全量 `cargo test --offline --locked --workspace`：**1,194 passed / 1 failed**。唯一失败 `exec_session::resource_guard::resource_guard_tests::linux_exec_child_raises_oom_score_adj_without_root` 在**未修改基线上以同一 panic 失败**（宿主 `/proc/self/oom_score_adj = 600`，环境依赖，非本次改动引入）。
- [x] CI 门禁复跑：V2 残留扫描 **0 命中**；V3 隔离扫描 **0 命中**；CI 六道测试子集全绿。
- [x] 协议指纹复核：剥离前后 `PROTOCOL_FINGERPRINT` 一致（`52cb8be330add44e401a`）、`PROTOCOL_REV = 2` 不变。
- [x] **已决（合入 `main` 收口）**：移除 `crates/qaqh-dsaccount/src/lib.rs` 的 `#![warn(missing_docs)]`，消除 361 条警告并恢复 `RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins` 零告警绿灯。
- [ ] **待决**：复核 439 处 ADR 引用注释涉及的架构决策是否均已在 `docs/adr/` 有正式落点；若否，补 ADR。

## 六、未验范围

- 跨平台（Windows）构建未在本切片验证——本次改动不触碰任何条件编译分支的**代码**，只删注释，故推断风险为零，但**未实测**。
- 真机 GUI / 前端渲染行为未验（不属本 ADR 范围）。
- `cargo doc` 产物质量下降（豁免 crate 的 rustdoc 完整、其余 crate 的 rustdoc 大幅变薄）**未做可接受性评估**。
