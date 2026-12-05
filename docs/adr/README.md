# ADR 台账

本目录是**后端契约与分支模型的决策记录**。`Cargo.toml` 中 `undocumented_unsafe_blocks = "deny"`
的注释早已指向 `docs/adr`，本目录即其落点。

## 什么情况必须写 ADR

1. 任何触及 `docs/lts-v3.0-maintenance.md` §1 冻结面的提案 —— **被否决也要写**，否则同一提案会反复重提；
2. 任何机器闸门的**新增或退役**（CI job、守卫脚本、导出工件）；
3. 任何"为了兼容再加一层转换"的念头被接受或被拒绝时（项目宪法第 9 条要求留痕）。

## 状态词表

| 状态 | 含义 |
|---|---|
| `已采纳` | 决策定稿 **且代码已落地** |
| `已采纳（未实施）` | 决策定稿，代码未动。**禁止把此状态读成"已完成"** |
| `提议中` | 等待拍板 |
| `已拒绝` | 明确不做的方案，防止反复重提 |
| `已取代 by ADR-xxxx` | 旧决策作废，保留以追溯 |

## 模板

```
# ADR-NNNN <标题>
状态: <词表之一> · 决策日期 · 决策人
## 背景        —— 只写已被代码验证的事实，附 file:line
## 决策        —— 祈使句，一句一个可验收的动作
## 被否选项    —— 选项 + 为什么不做（这是 ADR 的主要价值）
## 后果        —— 代价、失败模式、对本仓库现有闸门的冲击
## 落地清单    —— 未实施时逐条可勾
```

## 索引

| 编号 | 标题 | 状态 |
|---|---|---|
| [0001](0001-kernel-userspace-branch-model.md) | kernel/user-space 分支模型与 LTS API 冻结 | 已采纳 |
| [0002](0002-contract-source-of-truth-no-openapi.md) | 契约真相源 = Rust DTO；拒绝 OpenAPI 承载 RingingV2 | 已采纳（含 `已拒绝` 方案） |
| [0003](0003-route-registry-fail-closed.md) | 冻结守卫必须 fail-closed：路由 registry 单一真相源 | **已落地于 main**（表驱动 + 删正则 + 禁止型 lint + 双向覆盖闸 + 行为测试）· r2 修订：registry 本就存在 |
| [0004](0004-wire-compat-classes.md) | wire 兼容方向是声明数据，不是隐含 serde 行为 | **已采纳（部分实施）** · §待决**已决**：出站引入 `unknown` fallback（入站维持 reject）· 落地清单**前两条 fail-open 已落 `main`**（契约盲区入导出物 + `.ok()` 改显式失败） |
| [0005](0005-n-minus-one-pairing-tests.md) | 兼容性由 N-1 配对测试证明，不由字节相等证明 | 已采纳（未实施） |
| [0006](0006-contract-as-versioned-package.md) | 契约分发为版本化包 + provenance | 已采纳（未实施） |
| [0007](0007-refreeze-governance.md) | 换锁治理：CODEOWNERS + refreeze/tightening 标签 + 守卫自保护 | **已落地于 main** + **LTS 分支保护已开**（缺口表见手册 §7） |
| [0008](0008-neutral-ir-per-language-projection.md) | 中立 ContractIR + 每语言投影，退役 ts→cs 解析链 | **第 1 步 + 第 2 步的量尺已落地**（`schema-preview` + `ir-diff`）· 替换投影与删解析机未实施 · §第 2 步（量）记着实测：ts-rs 无结构化 IR ⇒ 原计划"双跑逐字节 diff"改为属性级对账 |
| [0009](0009-wire-view-vs-artifact-bytes.md) | 冻结粒度区分 wire 语义与产物字节：分类从两类改三类 | **已落地于 main**（`wire_view` + `doc-only-refresh`）· 由真实误判触发 |
| [0010](0010-cut-lts-v3.1-line.md) | 换锁：v3.1 线的待拍板取值与攒着的 refreeze 清单 | 已采纳 · 已实施（2026-11-13 所有者指令切线 LTS-v3.1 + v3.1.0 发版；revision 取 commands-9/session-2，裁决与实测见 §切线实施记录；未实施条目留 main 演进归 v3.2 账本） |
| [0011](0011-frozen-lock-identity.md) | 冻结线的锁必须有登记身份：main 上「改金标准让它变绿」这条路从此被封死 | **已采纳（agent 落地于 main，待 owner 复核）** · 反证已做 |
| [0012](0012-exec-pwsh-uutils-preamble.md) | exec 的 pwsh 壳集成 uutils coreutils：探测式 preamble 注入 + 最小别名手术 | **已采纳（代码已落地）** · vendor 分发与引导下载延后（另行 ADR） |
| [0013](0013-legacy-history-graft.md) | 旧史嫁接：QAQ-Harness 298 提交并入 qaqh-backend（1387 连续历史） | 已采纳 · 已执行并 force-push · commit-map 与 gpgsig 陷阱见正文 |
| [0014](0014-subagent-as-session.md) | 子代理=会话：单权威收敛与跨会话消息（collector/双身份机构退役，wire 不变） | 已采纳（部分实施）· 切片 A–G 已落地；决策 4 超时扫描已取代 by ADR-0018 |
| [0015](0015-goal-mode.md) | Goal 模式：持久会话目标 + 空闲自动续跑 + 预算熔断（Codex 语义，ADR-0014 机构承载） | 已采纳 · 切片 A–E 代码落工作区（待提交）；wire 实变已记 ADR-0010，revision -9 |
| [0016](0016-handoff-kernel-fork.md) | Handoff 内核 fork：封箱续推归内核，前端退化为纯投影（翻转 0015 切片F「内核不代建会话」的机器续推部分） | 已采纳 · 切片 0–4 已实施（封箱闭门/内核 fork 引擎/HandoffSealed+血缘导出/daemon sweep/前端纯投影化,证据见落地清单）；运行半边未跑；wire 实变（HandoffSealed + 血缘导出）已记 ADR-0010；决策 3 经所有者 2026-11-13 复核确认,决策 6 [立即继续] 口径统一中 |
| [0017](0017-exec-full-output-terminal-lifecycle.md) | exec 完整输出与只读终端生命周期：持久化 offset 日志 + 区间读（不引 WebSocket）；附加决策：移除 exec 终态唤醒注入链（已实施）、revision 不 bump | 已采纳（部分实施） · 切片 0 后端半 + 切片 1 已实施（append-only 日志、`exec_session.output` 区间读、DTO 导出，证据见落地清单）；切片 0 前端半随前端仓切片 2、切片 2/3 未实施；决策 2 result 形状修订为单 `text`（实施时定夺）；wire 实变（`exec_session.output` + 2 DTO）已记 ADR-0010 |
| [0018](0018-subagent-terminal-truth.md) | 子代理终态说真话：掐流=失败、预算与父同律、配置面退役（取代 0014 决策 4） | 已采纳 · 投影/gate/清扫/配置面/迁移已落地；wire 实变（ConfigDto/ConfigPatch 删 subagent 段 + 两型）已记 ADR-0010 |
| [0019](0019-team-inbox-inter-agent-actor.md) | Team inbox 跨根署名：`InterAgentActor` 寻址统一（path/session union），跨根投递入 inbox | 已采纳 · 已实施（2026-11-13 随 LTS-v3.1 切线：读侧 + 死变体退役，含孤儿 InterAgentContent/MAILBOX_TEAM）；wire 实变由 v3.1 金标准机器重切吸收 |
| [0023](0023-retire-inline-think-split.md) | 退役 gate 的 inline `<think>` 兼容切分：正文只认端点声明的 reasoning 字段 | 已采纳 · 代码已落工作区，发布/标注见落地清单未完成项 |
| [0024](0024-home-control-mcp-transport.md) | 硬件控制 MCP：Rust 独立进程 + stdio + 2026-07-28 无状态协议 | **已采纳（部分实施）** · server 侧真机闭环（2026-11-17：四工具 + 策略层 + 云侧读写 + 审计/幂等/冷却/带外批准/会话探活与静默续期(默认关)；`cargo test` 35 绿 + rmcp Auto 客户端集成测试 3 绿、stdio 冒烟 50 断言绿（含 era 反证））；**daemon/`qaqh-mcp` 侧未接线**，零 wire 变化验证未跑；era 反证两半边都已用 rmcp 客户端/手搓管道验证，但**未过真实 daemon** |
| [0025](0025-mcp-default-on-and-third-party-compat.md) | MCP 默认开与三方兼容（client 侧）+ rmcp 统一 3.10.0 | 已采纳 · 切片 A–D + R1（精确锁 =3.10.0）+ R2（被否：不砍 qaqh-skills 复用 MCP Skills）已留痕；延后项见落地清单 |
| [0026](0026-exec-notify-on-exit-subscription.md) | exec 订阅终态推送：`write_stdin notify_on_exit`（订阅制回调决策 8；armed+delivered 恰一次交付、注入不带正文、Exited/TimedOut 可推送白名单） | **被取代（ADR-0029）** · "竞态归零"声称被证伪（入队≠消费，残余窗口=整个活跃回合）；机构整体砍除 |
| [0027](0027-v4-0-gold-standard-recut-for-tool-image-ref.md) | 在 `main` 上就地机器重切 v4.0 金标准，追认 `ToolImageRef` + `TimelineEntry.images` | **已采纳 · 已实施**（2026-11-17 所有者裁定：用户空间不可变只在 LTS 仓、当前无 LTS 发版计划）· `check` 实测 exit 1→0 · 已知不严格：`ringing-commands-10`/`ringing-session-3`/`wire_version 2` 三戳**未 bump**，禁止当成 refreeze 免记账的先例 |
| [0028](0028-user-shell-terminal-on-backend.md) | 用户 shell 终端落后端：复用 `qaqh-pty`，前端 node-pty 退役；数据面走 ws | **已采纳 · 切片 1+2 已实施（实测：pty 2 passed / runtime shell 3 passed / runtime lib 54 passed）· 切片 3–5 未实施** · 生命周期考据：断联**不** kill（`ExecStopReason` 无 client 档），owner=`instance_key` 而非 `session_id`，idle 回收挂既有 60s sweep · **§D3 已裁定 = B（ws）并显式 supersede ADR-0017 决策 6 与§被否选项第 4 条**，ADR-0017 头部加了指回注记；候选 A（长轮询 offset 区间读）留作显式回退 · §更正记录列出第一版 7 处未实测引用 |
| [0029](0029-retire-exec-notify-single-channel-long-poll.md) | 砍掉 exec 订阅终态推送，回归单通道长轮询（取代 0026；codex unified_exec 同款：空 poll 5s–300s、非空 ≤30s，终态只经读取通道） | 已采纳 · 机构整体砍除（manager/工具面/桥/权限/registry/service/daemon/模板/skill）；验证结果见落地清单；git fetch 比对受限已登记 |
| [0030](0030-exec-output-delta-pump-coalescing.md) | exec 输出 delta 泵侧合帧：帧频与 DB 写放大的源端上限（P0 修复 F 第一半） | 已采纳并实施（经 0034 承接，2026-11-20）· 泵侧 20ms/256KiB 合帧批，wire 零变更；折叠/熔断、前端降级 pull、exec ws 隔离流仍为非目标 |
| [0031](0031-tag-not-lts-release-model.md) | tag ≠ LTS：发版与冻结线解耦（规则 15/21 松绑修订） | 已采纳 · refreeze 在 main 的去处=新版本位（minor bump + 机器重切），不再强制开 LTS；三戳只随命令/事件词表与 wire 协议实变 bump；LTS-v3.x 纪律不动 |
| [0032](0032-cut-lts-v4.1-line.md) | 切 LTS-v4.1 线：新一期 LTS 开发，金标准等机器按需恢复（真源 `da33cbae^`） | 已采纳 · 分支 `LTS-v4.1` 自 main `bb28211b` 切出，线版本 4.1.0；tag 待线就绪另发 |
| [0033](0033-agent-team-2-colleagues-over-sessions.md) | AgentTeam 2.0：同事=会话，一块任务板一条通道 | 已采纳并实施（切片 A/B/C+D 全落 main，见落地清单；`[contract-refreeze]` 三戳 bump + v4.0 金标准重切 EXIT=0）· 冒烟待真实模型环境 · 前端同批（姊妹仓）未动 |
| [0034](0034-exec-flood-memory-surface.md) | exec 洪峰内存面：源端水位 Arc 共享 + 全文权威源=日志文件（P0，修订 0017 决策 3 写入面） | 已采纳并实施 · reader 64KiB + 同 run 合帧 + `ExecOutputWatermark(Arc<str>)`；settle 不读日志内容，对账降级 `output_complete`，content 复制废除；wire 形状零变更 |
| [0035](0035-exec-flood-model-spill-gate.md) | exec 洪峰模型消费面泄洪闸：超限转引用 + 不恢复 + 阈值硬编码 | 已采纳并实施（2026-11-27 `v4.6 P3-1`）· `spill_gate.rs` 独立子模块，预算 256 KiB 硬编码（与 capture `MODEL_PENDING_BYTES` 同界）、开闸不恢复、通告帧含权威日志绝对路径 + tail 预览；接线只在 `tool_job` exec 宿主两出口、`session_loop.rs` 零改动；客户端 SSE 面不设闸；daemon 级 32 MiB 真实洪峰冒烟落地（承接 0034 遗留端到端验证）；熔断仍为未实施的分级响应第三档 |
| [0036](0036-remove-tokenizers-facility.md) | 移除 tokenizers 库与全套 tokenizer 配置设施 | 已采纳并实施 · `[contract-refreeze]` 4.0.2→4.1.0 + v4.1 金标准机器重切 EXIT=0；tokenizerPath wire 字段删除；count_tokens 启发式当时保留（0037 推翻） |
| [0037](0037-exec-output-metering-chars.md) | exec 输出计量 tokens→chars：本地 token 估算层退役 | 已采纳并实施 · wire 零变更（内核空间）；max_output_chars 参数/policy/预算链改名；token.rs/estimate_tokens/total_tokens 删除；记账全靠上游 usage 字段 |
| [0038](0038-lifecycle-hooks.md) | 生命周期 hooks:17 事件词表+五门+独立信任存储+wire 事件面 | 已采纳并实施(`[contract-refreeze]`:4.1.0→4.2.0 minor bump + v4.2 金标准机器重切 + check EXIT=0)· SESSION_CONTRACT_REVISION ringing-session-4→5 · HookStarted/HookFinished/PromptBlocked 三帧 ProviderRetrying 同律 |
| [0039](0039-unify-tls-crypto-provider-aws-lc-rs.md) | TLS/密码学栈统一:全图单 provider aws-lc-rs,host 构建图移除 ring(client target 分治,ohos 保 ring;dsaccount/siwc/rcgen 弃 ring;非契约面) | 已采纳并实施(`-p` 定向测试 60+65+84+7 全绿;host 编译单元 ring=0;lock 保留 ohos-only ring 条目) |
| [0040](0040-windows-sandbox-preflight-and-escalation-permission.md) | Windows 沙箱分步自检协议(`sandbox.preflight.start/status`)、`exec_command` 接入 `sbx-win` 执行会话、`with_escalated_permissions`+`justification` 提权摘要与 `PermissionGrantScope`(`once\|session\|persistent`)本对话默认授权 | 已采纳并实施(`[contract-refreeze]`:`ringing-commands-11`/`ringing-session-6` + v4.2 金标准机器重切) |
| [0041](0041-qaqh-gitx-worktree.md) | qaqh-gitx:工作区 git 消费(`gitx.snapshot`)与 linked-worktree 会话隔离(`worktree_list/create/remove/bind/unbind`,注册表+owner CAS,双锚点) | 已采纳并落 main(自 LTS-v4.1 e8d6ae6d 移植,ADR 顺延改号 0033→0041 防与 AgentTeam 撞号;wire `qaqh.ringing.gitx/v1` additive;金标准重切随 v4.2 批次) |
| [0042](0042-ringing-v3-rust-native-ipc-and-quic.md) | RingingV3：Rust Native 二进制多路流（`qaqh-core-vocab` + 零 `serde_json` `postcard` + 本地 Named Pipe[Owner-Only DACL]/UDS `yamux` + 远端纯 QUIC `iroh`[`EndpointId` 公钥寻址/NAT 打洞/加密 Relay] + 薄 `MuxTransport` 同构）+ 七条零遗留设计铁律（含“前端第一与用户体验初心”、因果独立域分流与同会话单流单 `seq`、桌面与移动端统一严格同版 Fail-Closed）与六条反腐迁移纪律（含 `skip_serializing_if` 零命中、无版本 `daemon.endpoint`、`v4.6` 冻协议、`v4.7` 切 GPUI、`v4.8` 切移动端 `iroh` 多端联动、`v4.9` 物理立斩 V2、`v4.11` 切 nightly、`v4.12` 封板） | 已采纳 · 未实施（**2026-11-27 `v4.6` 滚动进度**：`P3-2` `qaqh-core-vocab`、`P3-3` `qaqh-ringing-v3` 契约、`P3-4` 隔离骨架（`qaqh-v3-transport` + `v3_server`/`client/v3` + `duplex` 闭环 + 六大不变量守卫全绿）均已落地；生产线缆切换仍留 `v4.7`；见 ADR §六 实施进度）· 2026-11-25 拍板 · 2026-11-26 r2/r3/r4 修订：纳入 `V4_6_DECISION_PACK` 二审定案与 r4 协议复核定案 · 2026-11-27 r5 修订：维持本地 `UDS/Pipe + yamux`、本地全走 `iroh` 记为附切换条件被否方案、双后端不变量矩阵，对齐 `v4.5`–`v4.12` → `v5.0` 高质量演进路线） |
| [0043](0043-p2-2a-handrolled-wheel-replacements.md) | v4.5 P2-2a：基础设施手写轮子清剿——Base64→`base64`、sha256 hex 循环→`hex`、固定 `.tmp` 原子写/`MoveFileExW` FFI→`tempfile::NamedTempFile::persist`、`\\?\` 剥离→`dunce`、词法归一→`path-clean`、civil_from_days→`chrono`、伪 ULID→`ulid`；含 plan 文本三条事实偏差登记与反证红→绿实录 | 已采纳 · 本批同落（v4.5 P2-2a PR） |
| [0044](0044-p2-2b-openprocess-and-jsonc-cst.md) | v4.5 P2-2b：系统级/重型手写轮子退役——`process_is_running` 的 tasklist/kill 子进程派生（L-27）换 `OpenProcess`+`GetExitCodeProcess` RAII / `libc::kill(pid,0)` 原生直查并收编 client 复制版单源、zed_integration 404 行手写 JSONC 状态机换 `jsonc-parser`(dprint) CST 一等编辑；含 types unsafe 闸门 forbid→deny 有界放宽、plan 四条偏差与净删目标未达成如实登记 | 已采纳 · 本批同落（v4.5 P2-2b PR） |
| [0045](0045-core-vocab-tool-mode-and-catalog.md) | `qaqh-core-vocab` 纯原语底座 + V3 工具模式三档 + 只读 `ToolCatalog`（目录不带 JSON Schema、分组＝权限类别、禁用原因判定顺序固定、压测档 `minimal:b/c` 当场拒绝） | 已采纳并实施（2026-11-27 `v4.6 P3-2`）· 依赖面 `serde`/`thiserror`/`hex`（`cargo tree -i serde_json` 恒空）· 单向投影 `qaqh_workspace::project_tool_catalog`、`ToolCapabilities::image_output` 给 `image_input` 配上真消费方 · `qaqh-types`/`qaqh-ringing-contract` 零改动（`1C′`） |
| [0046](0046-native-structured-visualization-no-webview.md) | 无 WebView 的原生结构化可视化策略：`widget-directive-protocol-2026-11-12.md`（HTML iframe + PUA marker + `srcdoc` + `window.qqh` 桥）**正式退役**，可视化数据面改走 V3 强类型帧 + `ContentRef::Blob`（大内容外置）、渲染面交原生组件、`sendFollowUpMessage` 语义保留而通道换 `SendPrompt` + 结构化 `widget_context`（禁 `serde_json::Value`）；被否：GPUI 内嵌 webview / 保留 marker 解析层 / Markdown+Mermaid 顶替 | 已采纳 · 未实施（`v4.10 P4-1`；`qaqh-gpui` 渲染与组件 DTO 形状未验） |
| [0047](0047-audit-and-journal-consolidation.md) | `audit v1`(CSV) / `audit v2`(JSONL) 与 `JOURNAL_IO`(`qaqh-file-tools/src/journal.rs`) 最终归属：**保留显式单写者 append-only 文件账本，不收编 `qaqh.db`**（风险隔离 + `rename` 滚动语义 + 只读消费面），`JOURNAL_IO` 全局单调 `seq` 是契约面、锁内 `fsync` 是它的代价；三条「不做」：不收编 / 不加第二写者 / `v4.x` 不做锁外预备 | 已采纳 · 未实施（`v4.10 P4-1` 只做台账收尾与两处注释，无行为改动） |
| [0048](0048-permanently-abolish-session-driver-seat.md) | **永久废除全会话驱动权（Driver Seat）与排他输入门禁（永不翻案）**：物理删除 V3 `SwitchDriver` / `DriverChanged` / `SessionSnapshot.driver_*` / `is_driver` 门禁及 GPUI 对应字段，恢复 `2026-10-26`（`b94bb75e`）队列化多端并发受理模型（底层由 `SessionLoop::send_input` + 单调 `seq` 裁决） | 已采纳 · 已实施 · **永久废除（永不翻案）**（2026-11-28） |
| [0049](0049-v4-9-tool-architecture-and-codemode-v2.md) | `v4.9` 工具侧重构：`AsyncTool` + 封闭单源 `ToolArtifact`（大载荷外置 Blob，三端纯投影）+ 强类型 `ToolFailure`（`ErrorStage`+`ErrorDetail` 三面分级）+ `audit v2` 因果链/隐私底线 + 三态 `ResourceScope` + **首回合冻结 100% Native 工具面 & 动态 MCP 双网关（`mcp_list`/`mcp_call`）** + 确定性波次调度 + `oxc+rquickjs` Code Mode v2 接缝 + 提示词/Schema 机器守卫 | 已采纳并实施（2026-11-28 · P4-0~P4-4/P4-C 落地；未验范围见 ADR §落地清单后节 · 施工见 `docs/v4.9-4.11/V4_9_EXECUTION_PLAN.md`） |
| [0050](0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md) | `v4.10` 内核重构：`qaqh-core-vocab`+`qaqh-ringing-v3` 直通 `ToolArtifactView`/`ToolFailureView`、纯血新 SQLite（`schema=20` 零旧史迁移）与模块化 `SessionOwner`、`SessionLoop` 纯 Effect 状态机（4 Trait 替换 2,601 行单体）、Per-Root Actor 消除 `Mutex<AgentRegistry>` + `TrustedFolderStore` 消除 `GLOBAL_TRUSTED`、物理清零 `qaqh-ringing-contract` / `v3_bridge/projection` / `tool_result.rs`，并固化 `handoff` 一会话一切片施工法 | 已采纳并实施（2026-11-29 · `P5-0..P5-4` 落地 + 审计整改收官；未验范围见 ADR §未验范围 · 施工见 `docs/v4.9-4.11/V4_10_EXECUTION_PLAN.md` 与 `docs/v4.9-4.11/specs/v4.10/`） |
| [0051](0051-exec-os-resource-guard-and-daemon-cgroup-escape.md) | `exec` 子进程树 OS 级资源护栏与 daemon cgroup 逃逸：Linux `systemd-run --user` 瞬态 service 防连坐、子进程 `oom_score_adj` 靶标、per-exec cgroup scope（`MemoryHigh`/`MemoryMax`/`MemorySwapMax`，禁 `--collect`）与 Windows Job Object 硬护栏、按需 `[resource]` 遥测行与纯净 `resource_oom_killed` 失败卡 | 已采纳（已实施 · 2026-11-29/30 落地于 `v4.11` `e0f7ae73` + 复审整改 `5738e310`，真窗口与 Windows 实机登记未验） |
| [0052](0052-subagent-collab-deadlock-fixes.md) | 子代理协作链路死点修复：`send_message` 默认 `trigger` + 排水点 `QueueOnly` 升格、listing/wait outcome 结果面回归（修正 ADR-0014 切片 D）、`wait_agent` 叠加内存在飞面闭合落库空窗、取消终态早退不唤醒父会话、协作原语权限自批、省略 `agent_name` 顺延去重 | 已采纳并实施（2026-11-29 · 7 项红→绿反证全绿，含宪法 #8 上帝文件同窗减重） |
| [0053](0053-agent-teammate-peer-model.md) | **Agent Teammate 平等队友管理体系**：退役旧 `parent-owned` 子代理树（`AgentPath` / `subagent_supervisor` / 父停连坐取消 / 禁用户直聊 / `SandboxMode::Subagent` 硬拒），升级为独立 `Team` + `TeamMember` + 双向 `Handoff` 链头原子迁移 + `MemberRouter` + 用户直聊与显式 `InteractionPolicy` | 已采纳（未实施 · 排期 `27.0.0-alpha.1` · 施工蓝图见 `docs/v27.0/V27_0_ALPHA_1_PLAN.md`，`v4.11`–`v4.15` 前置接缝已同步登记） |
| [0054](0054-v4-12-async-service-and-v2-ghost-demolition.md) | **`v4.12` 斩断同步跳床与 V2 幽灵中转**：清扫僵尸 crate 与 `docs/api-surface/` 化石、消灭 `v3_bridge` 5 处 `json_call`、物理处决 `qaqh-ringing`/`ringing/`/`service/handlers/` 并按域拆分模块（`< 600` 行、`service.rs` 只减不增）、建立 `SessionId` 对称内部命令（零触碰 V3 线缆契约与 `PROTOCOL_FINGERPRINT`）、`QaqhService` 纯异步化并物理删除 `RealBackend::blocking` 与 `qaqh-tool-core/src/async_rt.rs` | 已采纳并实施（2026-11-30 · `v4.12` `P6-0..P6-4` 已在 `refactor/v4.12-async-service-and-demolish-v2-ghost` 落地、六道门全绿并通过终审门禁；已于 2026-11-30 合入 `main`（merge `c91dc98a`）。未验范围见 ADR §六.8 · 规格见 `docs/v4.12-4.15/specs/v4.12/`） |
| [0055](0055-rust-comment-purge-zero-exception.md) | **Rust 源码注释全量清剿（零例外）**：全仓 620 个 `.rs` 文件删除 21,960 个注释 span（行数 214,819 → 197,092），仅保留两类**机器可判定**的硬约束注释——① `#![deny(missing_docs)]` crate（`qaqh-ringing-v3` / `qaqh-v3-transport`）的文档注释；② `schemars::JsonSchema` 派生类型的字段/变体文档注释（277 处，工具 schema 的 `description`，属发给模型的线缆契约）。ADR 引用、安全说明、`TODO`/`BUG`、模块头随笔一律随注释删除。协议指纹与 `PROTOCOL_REV = 2` 零漂移。2026-11-30 补记：ADR-0056 `P7-1` 增补第 3 类豁免 C `// ALLOW-POLL:`（静态闸白名单标记，20 处） | 已采纳并实施（2026-11-30 · 575 文件单次提交 · 代码不变式 620/620 一致 · 全量测试 1194 passed / 1 failed（宿主环境项，基线同红）） |
| [0056](0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md) | **`v4.13` 单事件总线、清剿生产轮询、多胞胎 DTO 收敛与 `turn_engine/` 树干剥权**：物理删除 `v3_bridge/projector.rs`（`RealBackend::serve_session_events` 直连 `SessionOwner::attach_after` + 复用 `DeltaCoalescer`，`delete_session_tree` 主动广播 `SessionRemoved`）；清剿生产 `thread::sleep` 轮询与 `server.rs` 3s 僵尸巡检（登记 `// ALLOW-POLL:` 为 ADR-0055 第 3 类机器豁免）；收敛 7 处存量多胞胎 DTO（含 `ToolError`）+ 删除 0 生产调用的 `ModelToolPlan`/`native-tool-plan`（`protocol_rev 2 → 3`；main WIP 合并引入 `provider_routing` 线缆变更后再递增 `3 → 4`）；剥离 `turn_engine/` 纯树干（`<= 1,500` 行、`<= 8` 字段，消灭 `"ask"`/`"handoff"`/`"set_title"` 硬编码与 4 项寄生职责，预留 ADR-0053 插槽） | 已采纳并实施（`v4.13` `P7-0..P7-4` + 三处审查修正，`turn_engine/` 终值 941 行 / 120 单测绿 / `protocol_rev 4`，见 ADR §五.1/§五.2；已于 2026-11-30 合入 `main`（merge `61d0e565`），gpui 同窗同步 `e4939ff`；`guard_02_iroh` 负载抖动豁免留痕见 §五.3） |
| [0057](0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md) | **100h `< 300 MiB` 前后端内存硬契约、O(1) 字节封顶与 GPUI 渲染解耦**：`finalize_session` 秒关 `/dev/ptmx` 与清 `Capture`（`TERMINAL_RETENTION 600s→60s`）、`SessionOwner` 单总线 `Arc` 共享与 `2 MiB` 零分配字节帽、默认开启 `session_idle_unload_secs=300` 全链清理、消灭 `qaqh-mcp` 无界 `InMemoryBlobStore` 并收紧 `BlobStore 256→16 MiB`、三端统一 `mimalloc` + Tokio/SQLite 线程与页缓存收敛、`qaqh-gpui` 修 `output_tail` 泄漏 + `SessionStore` 滑窗 + 全局单份 `16 MiB BlobCache` + 巨型实体视图解耦；`gpui-fast` 切换与上游 `SvgRenderer` 85.5 MiB 字体懒加载延至 `27.0` 稳定期实测拍板，100h 老化门禁并入 `v4.15 HS-03` | 已采纳并实施（后端 `M0`/`M1` + `HS-03` 100h 老化门禁落地于 `v4.15`（`2265347a` / `0a915be2` / `P9-2`），峰值 `60.3 MiB`、`/dev/ptmx` 净增 `0`；前端 `M2`/`M3` 落地于 `1f42e72` + 复审整改 `c32c86c`，`HS-05` 四道 43/43 绿；`M4 Part B/C` 维持延后至 `27.0` 稳定期 · 终审 `GO` 与未验范围见 `docs/v4.12-4.15/PRE_27_0_0_SIGN_OFF.md` §八/§十一） |
| [0058](0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md) | **`v4.14` Crate 机构大合并、统一模型网关 `qaqh-llm` 与物理拆空 `qaqh-types`**：按 6 层无环 DAG 将 34 个活跃 crate 物理收敛至精确 `18` 个（`qaqh-auth` / `qaqh-sandbox` 吸收 `sbx-win` 并建 `host`/`win-helper` feature / `RingingHub` 归 `qaqh-session` / `qaqh-daemon` 吸收其余 `ringing-runtime` 与 `marketplace` / `qaqh-engine` 平铺合并并守护 `turn_engine/` 与 `forbid(unsafe_code)` / `qaqh-config` 吸收 `profile`+`hooks`+`qaqh-types::config` 并按模块表拆分零重依赖 `default-features = false` / `qaqh-tools` 合并 5 crate 守护 `qaqh-tool-core` 纯契约 / `qaqh-protocol`+`qaqh-transport` 去黑话改名、`SubagentTerminalKind` 4 变体单源化、`protocol_rev 4→5`、保留 ALPN `b"qaqh-ringing/3"` 与对外 UA/hook/pty 字面量、GPUI 全 workspace 同步）；`mutil-ai` + `qaqh-gate` 物理合并为单类型 `qaqh-llm`（取消 `mutil-ai 0.8.0` 独立发布、零二级翻译胶水、日志切 `qaqh-llm.log`、`>= 412` 实际零丢失基准）；物理拆空删除 `crates/qaqh-types/`（含 `memory.rs` 及 3 处死方法）与死 `ts-rs` 化石；`ModelSelection` 重复 DTO 登记为有意边界分离/延后项；`AGENTS.md` 第 6/7 条路径修宪经所有者于 `v4.14 P8-5` 终审签批 | **已采纳并实施（`v4.14` `P8-0`..`P8-5` · 封板 2026-12-01 · 三审整改后后端合入 `main`，GPUI 另行同步）** — 例外：§二.4 `Message`/`ContentBlock` 合并按 `r1` 裁决另立 `v4.15` 切片（见 ADR §六.4），spec 第 172 行 `-ge 426` 保持原样并记为已知红（见 ADR §六.6）；**2026-12-02 补注：§六.4 / §八.7 ① 的延后项已由 `v4.15` `L0` 收口（ADR-0060，`3c3de8b6` 冻结 + `062a3882` 落刀，见本 ADR §十），§八 其余项状态不变**；执行蓝图见 `docs/v4.12-4.15/V4_14_EXECUTION_PLAN.md`，终检脚本见 `specs/v4.14/P8-5-v4140-seal-and-reviewer-gate.spec.md` §2 |
| [0059](0059-model-face-output-slimming-and-pty-cr-collapse.md) | **模型面输出瘦身**：exec 模型面投影由纯头部截断改为**头尾折叠**（头 1/4 + `[... N chars omitted; showing head+tail ...]` + 尾 3/4，仅 `ExecOutput` 生效）、exec 系工具描述符预算 `6_000` chars、进程侧 `EXEC_MAX_OUTPUT_CHARS 32_000→16_000`、泄洪闸 `MODEL_FACE_BUDGET_BYTES 256 KiB→64 KiB`/`NOTICE_TAIL_CHARS 2_048→1_024` 且通告瘦身为 3 行事实、exec 头行改二态 `[exec] running` / `[exec] exit=N` 并显式 `(no output)`/`(no new output)`/`[truncated: N bytes omitted earlier]`、PTY `strip_ansi` 后新增 `collapse_cr_overwrites` 逐行取末帧、`loop_provider` 不透明项按 `context_manager` 重建顺序 `splice` 到答案文本之前（并删除跨回合前缀的 reasoning 白名单特例）；`protocol_rev`/指纹零漂移 | 已采纳并实施（2026-12-01 · 回填制档：代码先落盘，本次会话核验后补记 · 修订 ADR-0035 预算常量与 ADR-0037 缺省值 · 验证见 §五） |
| [0060](0060-qaqh-llm-unified-message-model.md) | **`qaqh-llm` 单消息模型**：`message::Message/ContentBlock` 与 `types::Message/Part` 双词汇收敛为唯一 `Message`/`ContentPart`（`role: Role`、`parts`、`ToolResult` 直持 `ToolOutputPayload`、图片三形态 `Image`/`ImageRef`/`ImageUrl` 保留、服务端不透明项收敛 `ServerItem`）；SQLite `SCHEMA_VERSION 20→21` 纯血新格式、旧库 Fail-Closed 拒绝打开、零 `#[serde(alias)]`；四端点（Responses/Messages/Chat/Gemini）只保留协议语义投影，物理删除双结构机械倒腾 | 已采纳并实施（2026-12-02 · `L0` 已落刀：`3c3de8b6` 冻结设计 + `062a3882` 物理删除双词汇；`HS-01` gate-3「唯一 `Message`」常态化守卫、`qaqh-llm` 测试 `413`（`>= 412`）、`SCHEMA_VERSION = 21` 旧库 Fail-Closed；实施记录与偏离见 ADR §八） |
| [0061](0061-locked-nightly-2026-12-02-and-selective-cranelift.md) | **全仓锁定 `nightly-2026-12-02` 与业务层按包 Cranelift 混合编译**：根目录唯一 `rust-toolchain.toml` 精确锁 `nightly-2026-12-02`（含 `rustfmt`/`clippy`/`rust-src`/`rustc-codegen-cranelift-preview`，三端可用）并删除重复 `desktop/rust-toolchain.toml`；仅在 `.cargo/config.toml` 对高频自研业务 crate 的 `dev/test` 启用按包 Cranelift（第三方重依赖与全部 `release` 走 LLVM）；严禁业务源码引入非必要 `#![feature(...)]` 保持 Stable 兼容；`justfile` 与 CI 统一改用 `CARGO_BUILD_WARNINGS=deny` 消除缓存击穿 | 已采纳并实施（2026-12-02 · 所有者拍板 · 实测 `qaqh-gpui-session` 冷编 `452.46s→364.65s`、增量 `7.49s→4.81s`、Cranelift 产物 38/38 单测含无头 GPUI 建窗全绿） |

| [0063](0063-core-multiform-unification-and-dual-protocol-boundary.md) | **`qaqharness-core` 多形态合体与内外双协议边界**：`qaqh-daemon` + `qaqh-acp` 物理收敛为单一核心产物 `qaqharness-core`（`bin = qaqh`，5 种运行形态 + `qaqharness_core::sdk`）；`CoreRuntime` 成为 `serve` / 进程内 TUI / 单次往返 / SDK 的唯一自举真源；`qaqh-tui` 新 crate 只依赖 `qaqh-protocol` + 窄端口 `CoreLink`（`InProcessCoreLink` 零拷贝 `Arc<SessionEventFrame>` / `IpcCoreLink` 单点 wire→内存转换，`core_link_parity` 断言两链路事件判别序列同构）；`platform::push_data_root` RAII 守卫取代测试侧 `unsafe { env::set_var }`（基线红灯根治）；打包只交付 `qaqh(.exe)` + `qaqh-gpui(.exe)` | **已采纳（`27.0.0-alpha.1` 实施中 · 2026-12-03）** — `C1-0`/`C1-1`/`C1-2`/`C1-3` 代码已落工作树并通过 `cargo check --lib --bins --tests` 零告警；未验范围与遗留项见 ADR §4/§5 |
| [0064](0064-ptc-tool-mode-and-tool-brief-collapsed-view.md) | **`ToolMode::Ptc`（Code Mode v2）与工具调用 `brief` 折叠直显**：`qaqh-protocol::ToolMode::Ptc` 配合桌面「标准模式 / PTC 模式」二档切换（会话开始即静默禁用）；`oxc 0.160.0 + rquickjs 0.15.0` 内嵌 `qaqh-tools::ptc`（`ptc` feature 隔离移动端，保 `<= 18` crate），折入 10 个核心工作区工具并补齐审批挂起暂停看门狗与 `ImageRefView` 回流；工具 Schema 外围注入 `brief` 并在入口剥离，`PROTOCOL_REV 5→6` + `SCHEMA_VERSION 21→22` 透传 `ToolCallView.brief`，桌面折叠区与 TUI 流式/终态优先直显 | **已采纳（`27.0.0-alpha.2` 实施中 · 2026-12-05）** — 见 `docs/v27.0/V27_0_ALPHA_2_PTC_AND_BRIEF_PLAN.md` |
| [0065](0065-tui-ringing-v3-projection.md) | 独立 `tui/` 全量投影 RingingV3（零 V2 残留、`ToolArtifactView` 富卡片、配对化 `/remote`、三方二进制打包） | 已采纳 · M0–M5 已实测（360+ 单测、真 daemon 端到端、`just package-debug` 三二进制）· 未覆盖：真机 GUI 操作/Windows-macOS 打包/跨机配对 |

## 阅读顺序

0001 定义"什么不许变"；0002 定义"以什么为真相源、拒绝什么外框"；
0003/0004 修现有闸门的**失效模式**（fail-open、语义未声明）；
0005 把证明方式从"字节相等"升级为"行为配对"；0006/0007 管分发与治理；
0008 是 0003/0004/0005 的承载体 —— registry 与 compat 声明最终都长在 IR 上；
0010 是 0007 那条"换锁只能走新线"的**账本**：main 上攒了几笔 refreeze、切线时要不要 bump
代际、由谁拍板，都记在那里。
0011 补 0007 剩下的最后一个缺口：分类闸只看"改没改金标准",看不见"改了契约却没动金标准",
于是 main 上那条 report-only 的红可以被"重切一下"抹掉 —— 锁的身份从此必须登记。
