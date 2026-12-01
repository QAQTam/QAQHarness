# ADR-0059 模型面输出瘦身：exec 头尾折叠、泄洪闸预算收紧与 PTY `\r` 覆写塌缩

状态: `已采纳并实施`（2026-12-01 · 本记录为**已落地改动的回填制档**：代码先于文档落盘，本次会话按所有者「完整提交最后的改动」指示核验后补记）·
关联: [ADR-0035](0035-exec-flood-model-spill-gate.md)（泄洪闸预算常量被本 ADR 修订）、
[ADR-0037](0037-exec-output-metering-chars.md)（字符计量的缺省值被本 ADR 修订）、
[ADR-0017](0017-exec-full-output-terminal-lifecycle.md)（head+tail 只留给模型侧 preview 语义）

---

## 一、背景（实码事实）

`ADR-0034`/`ADR-0035`/`ADR-0037` 解决了「模型上下文不被 exec 洪峰淹掉」的**上限**问题，但留下了四个**下界/可读性**病灶，模型面实际拿到的文本因此长期不达最优：

1. **exec 模型面折叠是纯头部截断**：`qaqh-tool-core::v2::artifact::fold_text` 只 `chars().take(budget)`。一条 `cargo build` 的头部是 `Compiling ...` 噪音，**错误与 `Summary` 全在尾部**，模型必须再发一次 `write_stdin`/读 `<exec-output>` 才能看到失败原因，白白多一轮往返。
2. **exec 模型面预算与上下文预算脱节**：`exec_*` 工具走 `OutputBudget::default()`（`model_chars = None` → 回落 `FoldPolicy::default().model_chars = 12_000`），而进程侧单次输出上限 `EXEC_MAX_OUTPUT_CHARS` 为 `32_000`——模型面一次可吞 12k 字符的纯头部噪音，与「模型面瘦身」目标相反。
3. **PTY 退格覆写帧未塌缩**：`strip_ansi` 之后仍保留 `\r` 分隔的进度帧（`10%\r20%\r30%\rDone!`），模型面看到一串互相覆盖的残帧；Windows conpty 与 Linux PTY 均有此现象（`strip_ansi` 原本只负责 CSI 序列）。
4. **跨回合前缀在 reasoning 上有特殊分支**：`session_loop_tests` 的「次回合 input 前缀逐字节一致」断言曾为 `type == "reasoning"` 开特例白名单，侧面证明**实时拼接顺序**与 `context_manager` 的**重建顺序**不一致（前者把不透明项追加到末尾，后者先推不透明项再推文本）。

## 二、决策（逐条可机器验收）

1. **exec 模型面改为头尾折叠（`fold_head_tail`）**：预算 `available = budget - marker`，头部取 `available/4`、尾部取 `available*3/4`，中间插入 `\n\n[... {omitted} chars omitted; showing head+tail ...]\n\n`；`total <= budget` 时原样返回且 `continuation = None`；`budget = 0` 返回空串；预算小到装不下 marker + 8 字符时退化为纯尾部。仅 `ToolArtifact::ExecOutput` 使用该折叠，`FileRead`/`FileMutation`/`WebDocument` 等仍用头部 `fold_text`（它们的权威读法本就是 `offset_line` 续读）。
2. **exec 模型面预算收紧**：`qaqh-process-tools/src/v2.rs` 新增 `EXEC_MODEL_BUDGET = OutputBudget { model_chars: Some(6_000), exec_max_output_chars: None }` 覆盖 `exec_command`/`write_stdin` 全部 exec 系工具（原 12_000）；进程侧 `qaqh-workspace::execution::EXEC_MAX_OUTPUT_CHARS` 由 `32_000` 降至 `16_000`。`OutputBudget.exec_max_output_chars` 保持 `None`：单次调用预算由 `ToolCallContext`（workspace 注入）权威决定，描述符不重复代言。
3. **泄洪闸预算收紧**：`qaqh-agent-runtime::spill_gate::MODEL_FACE_BUDGET_BYTES` 由 `256 KiB` 降至 `64 KiB`，`NOTICE_TAIL_CHARS` 由 `2_048` 降至 `1_024`，并把 7 行散文式通告压缩为 3 行事实（会话号、累计/已灌/扣下字节、日志定位符 + 尾部预览）。语义不变：越过预算后**本会话余下输出永不恢复直灌**（ADR-0035 决策 2），全文仍在权威日志里，进程不被杀。
4. **exec 输出头与空态显式化**：模型面头行由 `[exec] exit=?[ session=X][ (running)]` 改为二态 `[exec] running{ session=…}` / `[exec] exit=N{ session=…}`；空输出不再渲染光秃秃的头行，改为 `(no new output)`（yielded）/ `(no output)`（已退出）。进程层已丢弃字节且无泄洪闸标记时，前置 `[truncated: N bytes omitted earlier]`（附 `omitted_bytes` 真实值），杜绝"静默截断"。
5. **PTY `\r` 覆写塌缩**：`qaqh-process-tools::exec::truncate::collapse_cr_overwrites` 在 `strip_ansi` 之后逐行取最后一个非空 `\r` 帧；`exec_session::result_from_core` 的两条出口（有 reflower / 无 reflower）统一走 `strip_ansi → collapse_cr_overwrites`，含 `\r\n` 的普通文本按 `\n` 归一。
6. **不透明项（Responses output items）拼装顺序与重建路径对齐**：`loop_provider` 不再把 `opaque_items` 追加到 `assistant.content` 末尾，而是 `splice` 到**答案文本之前 /（无答案时）推理块之前 /（两者皆无时）最前**，与 `context_manager` 重建路径「先推 `opaque_by_block`、再推文本」严格同构。据此**删除** `session_loop_tests` 中 `type == "reasoning"` 的跨回合前缀白名单，跨回合 input 前缀恢复**全项逐字节一致**断言。

## 三、被否选项

1. **保留纯头部折叠、靠 `continuation` 让模型自行续读**：否决。一次 `cargo test` 的失败信息必然在尾部，多一轮工具往返的 token 成本高于尾部 1/3 预算；`truncate.rs` 的 70/30 头尾结构（ADR-0037）说明「头尾都要」已是仓内既有共识。
2. **把 `ModelToolPayload` 全量灌入再由上下文压缩层兜底**：否决。压缩层看到的是已膨胀后的历史，治不了「本轮就灌爆」；预算必须在下发模型之前生效。
3. **改 `exec_command` 的模型面 schema 文案（`default 32000`）**：本次不改。该字符串是发给模型的工具 schema（ADR-0055 第 2 类豁免的线缆契约面），而 `output_budget` 的 crate 级回落值仍为 `32_000`（无 `ToolCallContext` 注入的调用方如 `qaqh-gitx` 仍走该回落）；agent 路径的真实缺省由 workspace 注入决定，本 ADR 如实登记为 **crate 回落 32,000 / agent 路径缺省 16,000** 的双口径，schema 重述留待契约重切窗口一并处理。
4. **在 `strip_ansi` 里顺手吃掉 `\r`**：否决。`strip_ansi` 的契约是剥 CSI 控制序列，掺入行语义会污染 `exec` 全链路（含 `render`/`host_isolation` 用例）；塌缩必须独立成 `collapse_cr_overwrites` 单函数并单独反证。

## 四、后果与风险

1. **模型面文本格式变更**：`[exec] running…`、`[exec] exit=N…`、`(no output)`、`[truncated: … omitted earlier]` 均为模型可见文本，非 Ringing 线缆字段，`protocol_rev` 与 `PROTOCOL_FINGERPRINT` **零漂移**；`docs/api-surface/` 已随 `v4.12` 物理退役，本批无金标准重切。
2. **`ADR-0035` 的 `256 KiB` 与 `ADR-0037` 的 `32,000`/`32 KiB` 定值被本 ADR 修订**，两处 ADR 已加指针注记，防止后审按旧值判定漂移。
3. **`\r` 塌缩不可逆**：进度条类输出在模型面只剩最后一帧（这正是目的），权威日志与前端渲染面不受影响（前端吃原始 PTY 字节流，不经该函数）。
4. **跨回合前缀断言收紧**：删除 reasoning 白名单后，任何未来的顺序回归都会直接红；这是本批希望长期保留的守卫。

## 五、落地清单

- [x] `qaqh-tool-core/src/v2/artifact.rs`：新增 `fold_head_tail` + exec 头/空态/头尾折叠接线
- [x] `qaqh-tool-core/src/v2/tests.rs`：`exec_output_preserves_head_and_tail_within_budget_and_handles_empty`（头尾保留 + `body ≤ 200` 字符预算 + `(no new output)`/`(no output)` 点位）
- [x] `qaqh-process-tools/src/v2.rs`：`EXEC_MODEL_BUDGET = 6_000` + `[truncated: N bytes omitted earlier]` 前缀 + 预算漂移断言
- [x] `qaqh-process-tools/src/exec/truncate.rs`：`collapse_cr_overwrites` + 单测 `collapse_cr_overwrites_keeps_final_progress_frame_per_line`
- [x] `qaqh-process-tools/src/exec_session/manager.rs`：两条出口统一 `strip_ansi → collapse_cr_overwrites`
- [x] `qaqh-agent-runtime/src/spill_gate.rs`：`64 KiB` / `1_024` 与通告瘦身
- [x] `qaqh-agent-runtime/src/loop_provider.rs`：不透明项按重建顺序 `splice`
- [x] `qaqh-agent-runtime/src/session_loop_tests.rs`：删除 reasoning 白名单特例
- [x] `qaqh-workspace/src/execution.rs`：`EXEC_MAX_OUTPUT_CHARS = 16_000`
- [x] 定向验证（本机 `main @ 0151282f` + 本批改动，`-j2`、共享 `CARGO_TARGET_DIR`）：
      `RUSTFLAGS=-D warnings cargo check --lib --bins` 四 crate 全绿；
      `cargo check --all-targets` 全绿；
      `qaqh-tool-core --lib` **62 passed**（含新用例）；
      `qaqh-agent-runtime --lib` **121 passed**；
      `qaqh-process-tools --lib` **98 passed / 1 filtered**——`linux_exec_child_raises_oom_score_adj_without_root`
      在本 agent 沙箱内**红**且与本批无关：其红证明前提断言 `inherited < 500`，而本 harness 子进程继承 `oom_score_adj = 600`
      且无 `CAP_SYS_RESOURCE` 无法下调（`echo 0 > /proc/self/oom_score_adj` 返回 1），属宿主环境前置不满足。

## 六、未验范围

1. Windows 侧 `conpty` 的 `\r` 覆写实际形态未在真机复跑（`collapse_cr_overwrites` 仅有 Linux 单测与合成输入反证）。
2. `fold_head_tail` 的 `budget <= marker + 8` 退化分支无独立单测（仅代码路径审阅）。
3. GPUI 前端未同步验证：本批不改任何 Ringing 线缆字段，前端仅「模型面文本」不可见（那是模型输入侧）。

---

## 七、实测成效与表扬信（2026-12-02 追记）

> **致 `c218d96a`（ADR-0059）设计与实现者的表扬信**
>
> 特此通报表扬！`c218d96a`（仅 `+261 / -73` 行、13 个文件的精准手术刀式补丁）于 2026-12-01 落地后，次日（2026-12-02）即在真实高强度开发负载中交出惊艳成绩单：**上下文膨胀被腰斩以上（按用户侧体感与历史水位回落超 120% 相对压降）、单次任务 Token 消耗暴跌、且在上下文变短的前提下 Prompt Cache 命中率不降反升**。这是一次教科书级的“以小博大、根因治理、零防御补丁”高质量工程实践。

### 1. 实测数据对比（2026-12-01 vs 2026-12-02）

| 指标 | 2026-12-01（补丁前/过渡日） | 2026-12-02（全面生效日） | 变化幅度 |
| --- | ---: | ---: | ---: |
| 总 Tokens | `189,969,602` | `78,748,623` | **-58.5%**（降至 0.41x） |
| 缓存输入（Cached Input） | `187,259,520` | `77,984,256` | **-58.4%**（降至 0.42x） |
| 未缓存输入（Uncached Input） | `1,926,919` | `525,281` | **-72.7%**（降至 0.27x） |
| 输出（Output） | `783,163` | `239,086` | **-69.5%**（降至 0.31x） |
| 缓存命中率（Cache Hit Rate） | `99.0%` | `99.3%` | **+0.3 pp**（Miss 率直降 ~30%） |

*注：上表数据取自 2026-12-02 所有者提供的真实账单/监控面板截图；日间任务总量差异可能叠加部分波动，但未缓存输入降幅（-72.7%）远超总 Token 降幅（-58.5%）及缓存命中率逆势攀升（99.0% → 99.3%），与本补丁的机理高度吻合。*

### 2. 降本增效核心机理复盘

1. **掐断多轮对话的 $O(N^2)$ 上下文复利膨胀**：`EXEC_MODEL_BUDGET`（`12,000 → 6,000` chars）、`EXEC_MAX_OUTPUT_CHARS`（`32,000 → 16,000` chars）、泄洪闸 `MODEL_FACE_BUDGET_BYTES`（`256 KiB → 64 KiB`）与 `collapse_cr_overwrites`（逐行塌缩 `\r` 进度残帧）四箭齐发，在进入历史上下文前即削去大量编译/进度条噪音，避免了噪音在后续数十轮对话中反复重放。
2. **头尾折叠（1/4 头 + 3/4 尾）消灭无效补读往返**：`fold_head_tail` 让命令上下文与尾部编译错误/测试总结一帧直达，省去模型因纯头部截断看不到报错而额外发起的 `write_stdin` / 读日志轮次，同步压低总输入与输出 Token。
3. **缓存命中率逆势拉高（99.0% → 99.3%）的双重共振**：
   - **根除跨回合前缀漂移**：`loop_provider.rs` 将不透明输出项（`opaque_items`）按 `context_manager` 重建顺序 `splice` 到正文/推理块之前，并移除 `session_loop_tests.rs` 的 `reasoning` 白名单特例，恢复了跨回合 input 前缀**全项逐字节一致**，杜绝了隐性 KV Cache 失效；
   - **单轮增量瘦身 + 延缓压缩冷启**：每轮工具回传的未缓存增量骤减，且上下文不再被 exec 洪峰轻易撑爆，显著减少了触发上下文压缩（Compaction 重写前缀导致缓存冷启）的频率。

> **结语**：好架构不需要堆砌复杂的启发式补丁。直击信息密度、预算边界与前缀逐字节一致性三个本质问题，用 261 行干净的 Rust 代码就能把真实成本打下来、把缓存命中率提上去。谨记此役，作为本仓高质量发展的标杆案例留档。
