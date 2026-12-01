# ADR-0058 `v4.14` Crate 机构大合并、统一模型网关 `qaqh-llm` 与物理拆空 `qaqh-types`

状态: **已采纳并实施（`v4.14` `P8-0`..`P8-5` · 封板 2026-12-01 · 经三审整改转 `GO` 并合入后端 `main`）** — **一项例外如实保留**：§二.4「彻底消灭二级翻译层」中 `Message`/`ContentBlock` 合并按 §四越界条件 #1 上报裁决、**未实施**（见 §六.4，所有者 `r1` 裁决另立 `v4.15` 切片），故不叙述为全量达成；测试下限 `>= 426` 按所有者 `r1` 裁决在 spec 第 172 行保持原样并记为已知红（实际零丢失基准为 `>= 412`，见 §六.6）；`ProviderUsage` 落点（§六.3）与 `qaqh-sandbox` `cfg(any(windows, test))`（`P8-0`）经所有者终审批准 · 2026-11-30 定稿 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[V4_12_TO_V4_15_REFORM_PLAN.md](../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md) §六、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0053](0053-agent-teammate-peer-model.md)、[ADR-0055](0055-rust-comment-purge-zero-exception.md)

---

## 一、背景（`main @ 417e12f6` 实码核查事实）

`v4.12`（合入 `c91dc98a`）与 `v4.13`（合入 `61d0e565`）已将活跃 workspace crate 由 42 个降至 **34 个**，并完成同步跳床清剿、V2 幽灵层拆除、事件单总线与 `turn_engine/` 树干剥权（非测试 941 行）。但全仓 Cargo 拓扑仍存在五类结构性病灶，持续拖慢编译、污染边界并阻碍 `v4.15` 硬标准闸门与 `27.0.0` 新功能落地：

1. **碎片 crate 过多（34 个活跃 crate）**：大量单职责/薄壳 crate `fan-in <= 2`，例如 `qaqh-memwatch`（580 行 / fan-in=1）、`qaqh-marketplace`（746 行 / fan-in=1）、`qaqh-oauth-core`（534 行 / fan-in=2）、`qaqh-siwc`（fan-in=1）、`qaqh-ringing-runtime`（1,386 行 / fan-in=2，且 `qaqh-runtime` 仅在 `service.rs:8` 引用 `RingingHub`）、`qaqh-pty`（948 行 / fan-in=2）、`qaqh-profile`（778 行 / fan-in=5）；
2. **协议与传输 crate 仍带过渡代际黑话且遗留一处同名多胞胎 DTO**：`qaqh-ringing-v3`、`qaqh-core-vocab`、`qaqh-v3-transport` 仍保留代际/拆分痕迹；且 `SubagentTerminalKind` 在 `qaqh-core-vocab/src/agent.rs:333`（3 变体，`rename_all = "snake_case"`）与 `qaqh-ringing-v3/src/session.rs:223`（4 变体，多 `TimedOut`）各存一份，直接合并会撞名；
3. **双层 LLM 网关翻译税**：`mutil-ai`（24 文件 / 14,284 生产行 / 263 测，剔除 3 个独立发布历史测试文件后核心有效 253 测 / 根 `Cargo.toml` 独立 `0.8.0` 版本位）仅被 `qaqh-gate`（16 文件 / 5,593 生产行 / 173 测）唯一消费（`fan-in = 1`），二者之间仍存在 `Message`/`ContentBlock`/`ReasoningKind`/`ToolCall`/`ToolOutputPayload`/`StreamEvent` 等双套类型翻译；所有者已明确拍板 **`mutil-ai` 不再独立发布**；
4. **`qaqh-types`（fan-in = 18）仍是全仓大杂烩抽屉**：包含 17 个杂糅子模块（其中 `state.rs` 为全仓 0 消费死模块；`memory.rs` 为跨 crate 零外部消费死链，仅 crate 内 `message.rs:7,92,182` 与 `tool_payload.rs:131` 存在 3 处无调用者的 `memory_usage_estimate()` 方法，且与 [ADR-0057](0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md) 无复用关系；`config.rs:54` 反向依赖 `qaqh-hooks::HookEventsConfig`），且 `qaqh-types`/`qaqh-profile`/`qaqh-dsaccount`/`qaqh-siwc`/`qaqh-memwatch`/`qaqh-runtime` 仍残留已随 `v4.8` 退役的 V2 `ts-rs` 可选依赖与 feature 转发；
5. **合并前置依赖与 lint 约束（实码二审核实）**：
   - `qaqh-config` 依赖 `qaqh-types` 与 `qaqh-hooks`，而 `qaqh-types/src/config.rs:54` 又依赖 `qaqh-hooks`——`P8-1` 必须在合并 `qaqh-hooks` 时同步迁走 `qaqh-types/src/config.rs` 破环；
   - `qaqh-hooks/src/matcher.rs:2` 依赖 `regex`，现有 `qaqh-config/src/config.rs:2,491` 依赖 `secrets` 与 `watch`（tokio）——`qaqh-config` 轻量模式（`default-features = false`）必须按模块精确分层；
   - `qaqh-ringing-runtime` 被 `qaqh-daemon` 与 `qaqh-runtime` 共同依赖——合并入 `qaqh-daemon` 前必须先将 `RingingHub` 归位 `qaqh-session`；
   - `qaqh-agent-runtime`/`qaqh-workspace`/`qaqh-permission` 为 `forbid(unsafe_code)`，而同批并入的 `qaqh-runtime`/`qaqh-memwatch`/`qaqh-pty`/`qaqh-process-tools` 存在真实 `unsafe` 块——合并 crate 根用 `deny(unsafe_code)`、原 `forbid` 子模块内层保留 `#![cfg_attr(not(test), forbid(unsafe_code))]`，防止安全等级降级或编译冲突；
   - `qaqh-ringing-v3/build.rs` 按 `(crate_name, rel_path)` 计算 `PROTOCOL_FINGERPRINT`——合并为 `qaqh-protocol` 并统一 `SubagentTerminalKind` 时必须按 ADR-0042 递增 `protocol_rev.txt`（`4 → 5`）并同窗同步 `../qaqh-gpui`。

---

## 二、决策（祈使句，逐条可机器验收）

1. **按 6 层无环 DAG 将 34 个活跃 crate 物理收敛至精确 `18` 个（满足 `<= 18` 红线）**：
   - **协议与传输层（3）**：`qaqh-protocol`（`qaqh-ringing-v3` + `qaqh-core-vocab`）、`qaqh-transport`（`qaqh-v3-transport` 改名）、`qaqh-client`（保留）；
   - **配置与认证层（2）**：`qaqh-config`（`qaqh-config` + `qaqh-profile` + `qaqh-hooks` + 原 `qaqh-types` 的 `config`/`platform`/`policy`/`provider`/`image_store`）、`qaqh-auth`（`qaqh-oauth-core` + `qaqh-siwc` + `qaqh-dsaccount`）；
   - **模型网关层（1）**：`qaqh-llm`（`qaqh-gate` + `mutil-ai` + 原 `qaqh-types` 的 `api_types`/`message`）；
   - **工具与沙箱层（7）**：`qaqh-tool-core`（保留并吸收原 `qaqh-types` 的 `execution_contract`/`tool_def`/`tool_payload`/`tool_mode`）、`qaqh-sandbox`（`qaqh-sandbox` + `sbx-win`）、`qaqh-tools`（`qaqh-workspace` + `qaqh-file-tools` + `qaqh-process-tools` + `qaqh-pty` + `qaqh-permission` + 原 `qaqh-types` 的 `arg`/`code_delta`）、`qaqh-gitx`（保留）、`qaqh-mcp`（保留）、`qaqh-skills`（保留）、`qaqh-subagent`（保留，独立薄工具包，避免将 `27.0.0-alpha.1` 待退役的 `AgentPath` 焊死进 `qaqh-engine` 公共 API）；
   - **内核与服务层（3）**：`qaqh-session`（保留并吸收 `RingingHub` 与原 `qaqh-types::session`）、`qaqh-engine`（`qaqh-runtime` + `qaqh-agent-runtime` + `qaqh-memwatch` + 原 `qaqh-types::context_usage`，平铺模块布局，保持 `src/turn_engine/` 物理隔离目录）、`qaqh-daemon`（`qaqh-daemon` + `qaqh-ringing-runtime` 其余模块 + `qaqh-marketplace`）；
   - **外围二进制/桥（2）**：`qaqh-acp`（保留）、`sbx-cli`（保留，Windows 侧改为依赖 `qaqh-sandbox` 轻量 `win-helper` feature）。
   *(注：计 3 + 2 + 1 + 7 + 3 + 2 = 18 个活跃 workspace crate；`qaqh-ffi` 与 `qaqh-harmony-napi` 继续保持 `exclude`，不参与本轮修改。)*

2. **`qaqh-config` 建立严格按模块分层的轻量模式（`default-features = false`）**：
   - **常驻模块（`default-features = false`）**：`profile/**`、`persistent.rs`、`hooks/{mod,config,event,result}.rs`、`error.rs`、`resource_guard.rs`，以及 `P8-4` 迁入的 `platform.rs`、`policy.rs`、`provider.rs`、`image_store.rs`——零 `tokio`、零 `reqwest`、零 `regex`、零 `base64`、零 Windows DPAPI `windows` 依赖；
   - **运行时模块（`default = ["runtime"]`）**：`config.rs`、`dto.rs`、`mcp_import.rs`、`secrets.rs`、`watch.rs`、`hooks/{matcher,discovery,dispatcher,runner,trust}.rs`，其中 `tokio`/`reqwest`/`regex`/`base64` 以及 Windows 侧 `windows`（DPAPI）均设为 `optional` 并归口 `runtime` feature；
   - `P8-1` 合并 `qaqh-hooks` 时同步将 `qaqh-types/src/config.rs` 迁入 `qaqh-config/src/persistent.rs` 并从 `qaqh-types/Cargo.toml` 删除 `qaqh-hooks`，彻底消除临时循环依赖。

3. **`qaqh-protocol` 与 `qaqh-transport` 保持宪法级纯净度、`SubagentTerminalKind` 单一收敛与显式豁免边界**（所有者已拍板）：
   - 合并 `qaqh-core-vocab` + `qaqh-ringing-v3` → `qaqh-protocol` 后，保持 `#![deny(missing_docs)]`（补齐 `core-vocab` ~166 处公开项/字段文档注释）、`cargo tree --locked -e normal,build` 零 `serde_json` / `iroh`、源码与 `Cargo.toml` 零 V2/JSON 逃生禁词；
   - **ALPN 保持不变并显式豁免**：`RINGING_V3_ALPN = b"qaqh-ringing/3"` 保持不变（不动 [ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)），从 `qaqh-protocol` 禁词规则中显式豁免该 ALPN 字节串；
   - **`SubagentTerminalKind` 单一化（选 A，借 `protocol_rev 4 → 5` 一次清债）**：物理删除 `core-vocab` 原 3 变体版本，全仓唯一收敛为 4 变体 `SubagentTerminalKind { Completed, Failed, Cancelled, TimedOut }`（保留 `#[serde(rename_all = "snake_case")]` 满足 JSON 测试，且 `postcard` 位置编码下前 3 变体索引不变、新增索引 3；`../qaqh-gpui/crates/qaqh-gpui-session/src/timeline.rs:3735` 已具备 4 变体匹配），同步更新 `SubagentTerminalNotification` 消费方与 `P8-3` 停机条件 #2，并将 `SubagentTerminalKind` 纳入 12 核心 DTO 唯一性门禁；
   - **`ModelSelection` 组重复 DTO 有意保持分离（延后项）**：`qaqh-protocol`（线缆 `postcard` 位置编码、禁 `serde_json`）与 `qaqh-config`（TOML/JSON 配置文件读取、依赖 `#[serde(default)]`）各自保留一份 `ModelSelection` / `ModelSelectionOptions` / `OpenRouterProviderRouting`，不在 `v4.14` 让 `qaqh-config` 反向依赖 `qaqh-protocol`，防止协议层微调引发全仓配置下游大面积重编；本项登记为**有意边界分离/延后技术债**；
   - `qaqh-protocol/build.rs` 改为单 crate 扫描 `src/**/*.rs`（排除测试），`protocol_rev.txt` 显式递增 `4 → 5`；在 `qaqh-protocol/src/team.rs` 模块头登记 `AgentPath` 与 `TeamAgentSnapshot.parent_agent_path` 为 `27.0.0-alpha.1`（ADR-0053）退场目标；
   - 同步更新 `.github/workflows/v3-ci.yml` 与 `../qaqh-gpui` 全 workspace，并在 `P8-5` 收官清单中纳入 `AGENTS.md` 第 6、7 条路径修宪（`qaqh-ringing-v3/` → `qaqh-protocol/`，由所有者终审签批）。

4. **`mutil-ai` + `qaqh-gate` 物理合并为单一基础设施 `qaqh-llm`，彻底消灭二级翻译层**：
   - 物理删除 `crates/mutil-ai/`、`crates/qaqh-gate/`、根 `Cargo.toml` 中 `mutil-ai = { version = "0.8.0", path = "crates/mutil-ai" }` 及独立发布附属物（`examples/`、死 `blocking` feature、冗余 `README`/`CHANGELOG`/`LICENSE-*`/`AGENTS.md`），将 `crates/mutil-ai/docs/security-audit/` 归档至 `docs/history/mutil-ai-security-audit/`；
   - `qaqh-llm` 内部统一采用单一核心类型体系（消除 `stored_reasoning_kind` 与 `mutil_ai::types` ↔ `qaqh_types` 双套翻译），保留四端点（Responses / Messages / Chat / Gemini）wire 语义与全部核心测试，精确测试下限 **`>= 426`**（原 `qaqh-gate` 173 + 原 `mutil-ai` 核心有效 253，剔除 `api_freeze` 4 / `blocking` 1 / `consumer_0_2` 5）；
   - `P8-4` 在分支内按**两笔独立 commit** 落盘（① 纯 `git mv` 搬迁 + `qaqh-types` 归位；② 单类型收敛删胶水），保留 git rename 检测与可审阅性；
   - 同步冻结内部日志路由与文件名：`qaqh-daemon/src/main.rs` 与 `v3_bridge/fs.rs` 切为 `qaqh_llm` / **`qaqh-llm.log`**，`provider_stream.rs` 切为 `"qaqh_llm::provider_classify"`；显式接受原 `mutil_ai::*` 日志随合并统一并入 `qaqh-llm.log`。

5. **物理拆空并删除 `crates/qaqh-types/`、逐片清剿死 `ts-rs` 与保留对外字面量**：
   - `qaqh-types` 17 模块按无环归属表归位，`state.rs` 直接删除，`memory.rs` 连同 `message.rs`/`tool_payload.rs` 中 3 处无外部调用者的 `memory_usage_estimate()` 方法一并物理删除；
   - 死 `ts-rs` 可选依赖与 feature 转发逐片清零（`P8-0` 同步移除 `qaqh-runtime/Cargo.toml:41` 的 `qaqh-siwc/ts`、`qaqh-dsaccount/ts` 转发；`P8-1` 清理 `engine`/`config`；`P8-4` 清零 `qaqh-types` 并以全仓 `ts-rs` 0 命中验收）；
   - **对外字面量与幽灵引用门禁口径（所有者已拍板）**：对外 HTTP User-Agent（`qaqh-siwc/<ver>`、`qaqh-dsaccount/<ver>`）、模型可见标记（`[qaqh-hooks: output/payload truncated]`）与 `qaqh-pty:` 错误前缀保持不变；各切片「幽灵引用门禁」收窄为 **`Cargo.toml`/CI 依赖清单 + Rust crate 路径 token（`use` / `extern crate` / `qaqh_xxx::`）**，并单独以精确规则核验 `qaqh-gate.log` 等明确要求改名的内部字面量。

6. **安全等级不降级（`unsafe_code`）与零 dev-dep 新环**：
   - `qaqh-auth` 与 `qaqh-daemon` 保持 crate 根 `#![cfg_attr(not(test), forbid(unsafe_code))]`；
   - `qaqh-engine` 与 `qaqh-tools` crate 根使用 `#![cfg_attr(not(test), deny(unsafe_code))]`，原 `forbid` 子模块（含 `qaqh-engine/src/turn_engine/mod.rs`、`qaqh-tools/src/permission/mod.rs`、`qaqh-tools/src/workspace/mod.rs`）内层显式写 `#![cfg_attr(not(test), forbid(unsafe_code))]` 并由机器门禁守卫；
   - `P8-2` 删除 `qaqh-tool-core` 零使用的 dev-dep `qaqh-permission`，并将 `qaqh-sandbox/tests/linux_pty_sandbox.rs` 与 `qaqh-config/tests/permission_level_fail_closed.rs` 迁至 `qaqh-tools/tests/`，消灭 dev-dep 循环；
   - 保持 `qaqh-subagent` 独立薄 crate，不把 `AgentPath`/`subagent_supervisor` 暴露进 `qaqh-engine` 公共 API（ADR-0053 接缝）。

---

## 三、被否选项

1. **保留 `qaqh-types` 作为薄 re-export 兼容壳以减少全仓 import 改动**
   - **否决原因**：违反宪法 #2（零兼容层 / 严禁空壳 re-export），且 `qaqh-types`（fan-in = 18）正是造成编译串行与边界腐化的根源；必须一次性物理清零。
2. **合并 `mutil-ai` + `qaqh-gate` 时把原 `mutil-ai` 塞进 `qaqh-llm::sdk` 子模块并用 `From`/`Into` 胶水包裹**
   - **否决原因**：违反宪法 #1/#2 与 Reviewer 审阅红线（换皮搬家 / 二级翻译胶水）；必须收敛为单套内部类型，消除重复分配与字段映射税。
3. **把 `qaqh-types` 的 `platform`/`policy`/`provider` 塞进 `qaqh-protocol`**
   - **否决原因**：`platform` / `policy` / `provider` 依赖 `serde_json` / `toml` / `dunce` / `tempfile` / OS API，直接破坏 ADR-0042 宪法红线（`qaqh-protocol` 恒零 `serde_json` 与零重依赖）。放在 `qaqh-config`（`default-features = false`）则既完全无环，又同时满足 `../qaqh-gpui` 与所有底层 crate 的轻量消费。
4. **修改 ALPN 为 `b"qaqh/5"` 或改写对外 HTTP User-Agent / `[qaqh-hooks: ...]` 标记**
   - **否决原因**：所有者拍板保持稳定——ALPN 改名会不必要地触及 ADR-0042 握手身份契约；UA 与模型标记属对外可见字符串，与 crate 内部组织解耦更合理。
5. **在 `v4.14` 强行合并 `ModelSelection` 重复 DTO 让 `qaqh-config` 依赖 `qaqh-protocol`**
   - **否决原因**：线缆位置编码（无 `serde(default)`）与配置文件反序列化（需 `serde(default)`）边界语义不同，且耦合后协议层微调将触发全仓配置下游重编；明确记为有意分离/延后项。
6. **把 `qaqh-subagent` 强行并入 `qaqh-engine` 以再减 1 个 crate**
   - **否决原因**：`qaqh-subagent` 承载的 `AgentPath` / parent-owned 模型即将于 `27.0.0-alpha.1`（ADR-0053）整体退役替换；保持独立薄 crate 可把未来拆除面限制在单目录，且精确 18 个活跃 crate 已严格达标 `<= 18` 红线。

---

## 四、后果与风险

1. **大面积路径迁移与双仓 `P8-3` + `P8-4` 两次影响 GPUI**：`P8-3` 变更 `qaqh-protocol`/`qaqh-transport`/`qaqh-config`，`P8-4` 变更 `profile::model::ModelSelectionOptions` 源路径；因此 `../qaqh-gpui-wt-v4.14` 必须在 `P8-5` Reviewer 签发 `GO` 前完成全 `--workspace` 编译验证（而非仅查 `wire`/`session`）。
2. **`PROTOCOL_FINGERPRINT` 刷新与 `SubagentTerminalKind` 统一**：`P8-3` 递增 `protocol_rev` (`4 → 5`) 后，旧版常驻 `qaqh-daemon` 与新版 `qaqh-gpui` 将 Fail-Closed 拒绝握手，需同步重启验证。
3. **`core-vocab` 补写 `missing_docs` 工作量**：`qaqh-core-vocab` 现存约 166 处无 `///` 文档注释的公开项/字段（不含枚举变体），并入 `#![deny(missing_docs)]` 的 `qaqh-protocol` 时需逐一补全（指纹剥注释，不影响线缆稳定性）。
4. **Windows 交叉编译约束**：Linux 宿主因缺 MSVC C 工具链无法编译 `aws-lc-sys`，仅对纯 Rust Windows 相关 crate（`qaqh-sandbox`、`sbx-cli`、`qaqh-config --no-default-features`、`qaqh-protocol`、`qaqh-transport`）实跑 `x86_64-pc-windows-msvc` 交叉 `check`，Windows 实机运行与真窗口联调按宪法 #13 如实登记为未验范围。

---

## 五、落地清单（`v4.14` 六切片 `P8-0..P8-5`）

- [x] `P8-0`（`a88caeef`）：外围三小合（`qaqh-auth`、`qaqh-sandbox` 吸收 `sbx-win` 并新建 `default = ["host"]` / `win-helper`、`RingingHub` 归 `qaqh-session`、`ringing-runtime` 其余与 `marketplace` 归 `qaqh-daemon` 并将 `e2e.rs` 转为 bin 单测、清 `qaqh-runtime/Cargo.toml` 死 `ts` 转发）
- [x] `P8-1`（`a27f86f4`）：内核两合（`qaqh-engine` 平铺合并 `qaqh-runtime` + `qaqh-agent-runtime` + `qaqh-memwatch`，守护 `turn_engine/` 隔离与 `#![forbid(unsafe_code)]`；`qaqh-config` 吸收 `qaqh-profile` + `qaqh-hooks` + `qaqh-types/src/config.rs` 并按模块表建立零重依赖 `default-features = false`）
- [x] `P8-2`（`a728b70d`）：工具域收拢（`qaqh-tools` 合并 5 crate，内层保留 `permission`/`workspace` `forbid(unsafe_code)`；更新 `qaqh-gitx` dev-dep；删 `qaqh-tool-core` 零用 `qaqh-permission` dev-dep 并迁出 `sandbox`/`config` 成环测试）
- [x] `P8-3`（`3e0bf268`）：协议与传输去黑话改名（`qaqh-protocol` / `qaqh-transport`、补齐 `missing_docs`、单份 4 变体 `SubagentTerminalKind`、`protocol_rev 4 → 5`、显式豁免 ALPN `b"qaqh-ringing/3"`、更新 `.github/workflows/v3-ci.yml` 与 `../qaqh-gpui-wt-v4.14` 全 workspace 同步）
- [x] `P8-4`（`c4bf546c` 结构搬迁 + `cec14cc9` 单类型可落地部分 + `3b0a69e5` 千行守卫）：双提交落地——Commit 1 拆空并物理删除 `crates/qaqh-types/`（含删 `memory.rs` 及 3 处死方法）+ `git mv` 合并 `mutil-ai`/`qaqh-gate` → `qaqh-llm` + 归档 `security-audit/`；Commit 2 单类型收敛删胶水、日志切 `qaqh-llm.log`、验证 `qaqh-llm` `>= 426` 测与同步 GPUI
- [x] `P8-5`（**已完成并合入后端 `main`**）：`v4.14` 权威终极门禁（精确 `18` crate、零 `serde_json`/`iroh`、`turn_engine/` 全守卫、ADR-0055 注释零例外复查通过）、版本递增 `4.14.0`、修订 `AGENTS.md` 第 6/7 条（经所有者终审签批）、ADR/台账诚实回写、第三方三审整改转 `GO` 后后端 `--no-ff` 合入 `main`（GPUI 侧由所有者另行安排同步合入）

---

## 六、`P8-4` 实施记录与偏离披露（r3 · 已裁决）

> 状态：本切片（`P8-4`）**已按两笔提交落地结构目标**（活跃 crate `20 → 18`、`qaqh-types` 物理消失、`qaqh-llm` 建立），但 §二.4「单类型收敛」中关于 `Message`/`ContentBlock` 的一项**未实施**，按所有者 `r1` 裁决另立 `v4.15` 切片，不作「已完成」叙述。

1. **已实施（可机器验收）**：`crates/qaqh-types`、`crates/qaqh-gate`、`crates/mutil-ai` 三个目录物理消失；`crates/qaqh-llm` 由二者整目录 `git mv` 合成（gate 的 `src/types.rs` 改名 `src/gateway.rs` 以避开与 SDK `src/types.rs` 的同名冲突）；`memory.rs`、`state.rs` 与 3 处死 `memory_usage_estimate()` 一并删除；死 `ts-rs` 全仓 0 命中；日志路由切 `qaqh_llm` / `qaqh-llm.log`；`static TEST_RT` 两处改为 `#[tokio::test(flavor = "multi_thread")]`；`metadata` 实测活跃 crate = **18**。
2. **已实施（同 crate 撞名强制去重）**：`ReasoningKind` 单源收敛到 `qaqh_llm::message`，物理删除 `gateway::stored_reasoning_kind` 及 5 处调用点；`ErrorKind` / `ProviderUsage` / `ProviderConfig` / `ProviderKind` / `ResponsesCompat` 在合并 crate 内各仅一份。
3. **偏离 1（所有者已批准）：`ProviderUsage` 落点**。§四归位表把 `api_types.rs` 指派给 `qaqh-llm`，但 `qaqh-types::session`（→`qaqh-session::meta`）的 `SessionMeta.usage_totals` 依赖它；若落入 `qaqh-llm`，则 `qaqh-session` 必须反向依赖模型网关（等于把 `reqwest`/`rustls` 拖进状态权威层），并与本 spec §2.1.3 自列的 `qaqh-session` 依赖集（`qaqh-protocol` + `qaqh-config[no-default]` + `qaqh-tool-core`）直接冲突。故实际落 **`qaqh-config/src/provider.rs`**（`no-default` 轻量层、纯 `serde` DTO），`qaqh-llm` 经 `qaqh_config::provider::ProviderUsage` 复用同一实例，零翻译。
4. **偏离 2（所有者 `r1` 裁决另立 `v4.15` 切片）：`Message`/`ContentBlock` 双词汇未合并**。合并后 `qaqh-llm` 内仍并存两套消息模型：`qaqh_llm::message::{Message, ContentBlock}`（会话存储面，`role: String` + `content: Vec<ContentBlock>`，SQLite 行 JSON 形状）与 SDK 面 `qaqh_llm::Message`（`role: Role` + `parts: Vec<Part>`，四端点适配器输入）。二者不是同构 DTO：`Part` 携带 `provider_state`（Anthropic thinking 签名 / Responses 加密推理回放）、`NativeToolCall`、`ServerToolItem`、`ImageUrl`；`ContentBlock` 携带 `ToolOutputPayload`（工具侧富输出：图片/状态/错误）、`ImageRef`（内容寻址）。把它们物理合并意味着**同时**改写入库 JSON 形状、`qaqh-engine` 110 处消费点与 4 个适配器（约 1.0 万行 wire 语义），风险与工作量超出单切片可验证范围，且本仓现有 `ContentBlock → Part` 转换是**按端点语义投影**（system 归位、tool 结果配对、图片跨 user 边界打桩、compat 形状），并非 `From<Old>` 式换皮胶水。故本切片保留两层并显式标注边界，**未**声明 §二.4 该项达成，留待 `v4.15` 另立 ADR 冻结设计后再落刀。
5. **其余同名对（`StreamEvent` / `RequestContext` / `RetryPolicy`）经复核属不同层，不是重复 DTO**：`gateway::StreamEvent`（对外事件流：`ContentDelta`/`ReasoningDelta`/`Done`…）vs `stream::StreamEvent`（适配器归一化事件：`TextDelta`/`ToolCallDelta`…）；`request_context::RequestContext`（网关请求元数据）vs `headers::RequestContext`（请求头上下文）；`transport::RetryPolicy`（网关重试旋钮 `max_retries`/`idle_timeout`）vs `retry::RetryPolicy`（SDK 退避旋钮 `max_attempts`/`jitter_ratio`/`max_retry_after`/`require_idempotency_key`，由 `sdk_retry_policy` 单向投影）。三者已按模块路径消歧（根级只保留对外那一份），不再构成「二级翻译」。
6. **测试下限 426 的算术修正（所有者 `r1` 裁决：保持 spec 原文并记为已知红）**：`git worktree` 检出 `eda79efd` 实测 `cargo test --list` 基线为 **`mutil-ai` 249 + `qaqh-gate` 173 = 422**；spec 的 253 来自静态 `rg '#\[test\]'` 计数 263 减去 10，而该 263 含 `crates/mutil-ai/docs/security-audit/poc.rs` 的 13 个 `#[test]`——该文件位于 `docs/`，**从来不是 Cargo 编译目标**（已随本切片归档 `docs/history/mutil-ai-security-audit/`）。按 spec 强制删除的 10 个测试（`api_freeze` 4 / `blocking` 1 / `consumer_0_2` 5）后，可达上限实为 **412**；合并后实测 **414 条（411 绿 + 3 条既有 `--ignored` 性能对比用例）**，即零丢失且净增 2（`qaqh-types` 的 `image_ref` 序列化用例随迁入 + 一处特征并集后不再被 `cfg` 挡掉的用例）。按所有者 `r1` 裁决，P8-5 spec 第 172 行 `-ge 426` 保持原样不改并登记为已知红，实际零丢失验收基准为 **`>= 412`**。
---

## 七、`P8-5` 封板实测与终检记录（2026-12-01 · 交 Reviewer 签 `GO`）

> 机器口径：`CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target`、`-j2`、`--offline --locked`；脚本按 [P8-5 spec](../v4.12-4.15/specs/v4.14/P8-5-v4140-seal-and-reviewer-gate.spec.md) §2 逐条执行。**两处执行侧差异（均不放宽断言）**：`cargo metadata` / `cargo tree` 追加 `--offline`；§7 `qaqh-llm` 下限临时按 `-ge 412` 执行（`426` 为 spec 算术错误，见 §六.6，仍待所有者裁决）。

1. **版本位与锁**：根 `Cargo.toml` `[workspace.package] version = "4.14.0"`；`cargo update --workspace --offline` 后 `Cargo.lock` 漂移**仅** 17 个工作区 crate 的 `version = "4.13.0" → "4.14.0"`（`git diff -U0 Cargo.lock` 剥掉 `version = ` 行后为空）→ **第三方依赖零漂移**；同日补 `qaqh-config` 的 Windows 目标依赖后再增 1 行 `windows-sys`（见第 6 条），`sbx-cli` 维持 `0.1.0` 不动。
2. **协议指纹（机器生成真值）**：`PROTOCOL_REV = 5`；`PROTOCOL_FINGERPRINT = e635ee738aa2f29af17ae826d5c3a3c1aef4ee7b9a8e7ab0f9c7c3b9f059cb4d`（32 字节，取自 `target/debug/build/qaqh-protocol/*/out/contract.rs`）。版本位递增不影响指纹——指纹只对 `crates/qaqh-protocol/src/**/*.rs` 结构 + `protocol_rev` 敏感（`build.rs` 剥注释、折叠空白）。
3. **最终 18 个活跃 crate（按 DAG 层，`cargo metadata --no-deps` 实测 `len == 18`）**：
   - Layer 0：`qaqh-protocol`、`qaqh-transport`、`qaqh-client`
   - Layer 1：`qaqh-config`
   - Layer 2：`qaqh-tool-core`、`qaqh-sandbox`、`qaqh-auth`、`qaqh-skills`、`qaqh-gitx`、`qaqh-mcp`、`qaqh-subagent`、`qaqh-llm`
   - Layer 3：`qaqh-tools`、`qaqh-session`
   - Layer 4：`qaqh-engine`
   - Layer 5：`qaqh-daemon`、`qaqh-acp`、`sbx-cli`
   - `qaqh-ffi` / `qaqh-harmony-napi` 维持 `exclude`（不参与构建）。
4. **§2 静态门禁逐条（全绿）**：22 个被合并/改名路径全部不存在 + `docs/history/mutil-ai-security-audit/` 在位；`cargo metadata` 活跃 crate `= 18`；幽灵引用（`Cargo.toml`/CI 依赖面、`*.rs` crate 路径 token）**0** 命中；`qaqh-gate.log` / `"qaqh_gate` / `stored_reasoning_kind` / `memory_usage_estimate` / `MemoryUsageEstimate` **0** 命中；死 `ts-rs` **0** 命中；协议/传输/`v3_server`/`client/v3` V2 与 JSON 逃生禁词 **0** 命中，ALPN `b"qaqh-ringing/3"` 在位（`lib.rs:66`）；`protocol_rev.txt` = `5`；`qaqh-protocol`/`qaqh-transport` 依赖树零 `serde_json`/`iroh`、`qaqh-daemon` 零 `iroh`；`qaqh-config --no-default-features` 编译绿且依赖树零 `reqwest/tokio/regex/base64/windows`；`qaqh-tool-core` 零 `qaqh-tools|engine|daemon|rusqlite|reqwest|rmcp|iroh`；`qaqh-sandbox`/`qaqh-config` 零 `qaqh-tools`；7 处内层 `forbid(unsafe_code)` 全在位；12 个核心 DTO `count == 1`（含 `SubagentTerminalKind`）；`turn_engine/` 非测试 **952** 行（≤1500）、单文件 `< 450`、`LoopEffect` **9** 变体、`TurnEngine` **6** 字段；未登记生产 `thread::sleep` **0**；`#[ignore]` `main=4 → HEAD=4`、`#[allow(dead_code)]` `main=19 → HEAD=19`（只减不增）。
5. **§7 编译与测试（实测）**：`RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` **0 告警**；`cargo check --workspace --all-targets` 绿（仅存量 test-only `dead_code`：`qaqh-tools` 3 / `qaqh-subagent` 2，`main` 同款）；`qaqh-llm` **414** 条（≥ 修正下限 412、< spec 字面 426）；`qaqh-engine --lib` **181**（spec 下限 169）；16-crate 矩阵 **1567 绿 / 1 环境红 / 4 ignored**；`qaqh-engine` 全 target **201 绿**；`qaqh-daemon --bin qaqh-daemon`（`--test-threads=1`）**105 绿**；`qaqh-engine --lib shell_lock_tests` **1 绿**；`cross_root_isolation` **1 绿**。
6. **本切片发现并修复的真实缺陷（红→绿反证）**：`P8-4` 把 `qaqh-types/src/platform.rs` 迁入 `qaqh-config` 时**漏带 `windows-sys` 目标依赖**，`x86_64-pc-windows-msvc` 下 `qaqh-config`（`--no-default-features`）与 `qaqh-sandbox` 直接 **E0433 ×2**（`platform.rs:346/349` 的 `windows_sys::Win32::{Foundation,System::Threading}`）。已按 `qaqh-types` 原口径补 `[target.'cfg(windows)'.dependencies] windows-sys = { workspace = true, features = ["Win32_Foundation", "Win32_System_Threading"] }`。复验交叉 `check` 全绿：`qaqh-config --no-default-features`、`qaqh-sandbox`（默认 `host`）、`qaqh-sandbox --no-default-features --features win-helper`、`sbx-cli`、`qaqh-protocol`、`qaqh-transport`、`qaqh-tool-core`、`qaqh-skills`、`qaqh-subagent`。该依赖是 Windows 目标专属，Linux 依赖树不变（`--no-default-features` 红线仍为空）。
7. **已知红项 3 类（均非 `P8-5` 引入，逐条留证）**：
   - **环境红（既有）**：`qaqh-tools` `process::exec_session::resource_guard::resource_guard_tests::linux_exec_child_raises_oom_score_adj_without_root` —— 继承 `oom_score_adj=600`、无 `CAP_SYS_RESOURCE`，测试自身前提「继承值低于护栏窗口下限」不成立；`main` 同条件同红（`P8-2` 已登记）。
   - **编排红（本切片新发现，待所有者裁决）**：`qaqh-engine` `session_loop_tests::handoff_tests::handoff_ends_the_turn_and_persists_the_durable_fact` 在「17 crate 单命令矩阵」中 **2/2 复现红**（`turns[0].terminal` 为 `Null`），但 `-p qaqh-engine` 单独跑 **3/3 绿**、`-p qaqh-tools -p qaqh-engine` 绿、`-p qaqh-mcp -p qaqh-session -p qaqh-engine` 绿、16-crate 矩阵（不含 engine）绿。定位：`wait_until` 的谓词 `idle_with_turns` 只要求「`activity == idle` 且 `turns` 非空」，**起跑前的中间态即可满足**（turn 行已建、`terminal` 未写），累积负载下 10ms 轮询更容易落进该窗口；测试体与 `main` 的 `qaqh-agent-runtime/src/session_loop_tests.rs` **逐行同源**（仅 crate 路径改名 + `P8-1` 内层 `forbid` 属性），非 `P8-5` 引入。建议后续切片把谓词收紧为「turn 的 `terminal` 已落库」；本切片不改（白名单之外，且需所有者裁决）。**（`r1` 更新：所有者已批准，Reviewer 本棒即修复，见 §八.3，提交 `868a1cd9`。）**
   - **宿主 PATH 缺 `node`（已修，非仓库变更）**：`qaqh-mcp` 的 `lifecycle`/`orphan_reap`/`secrets_env` 6 条用例以 `node` 拉起 `tests/fixtures/mcp_stdio_server.mjs`，沙箱 exec 的 PATH 缺 fnm 别名目录 → 全红；已通过宿主 `~/.config/qaqh/config.toml` `[exec.env]` 注入 `PATH`（含 `~/.cargo/bin` 与 `~/.local/share/fnm/aliases/default/bin`）修复，复跑 `-p qaqh-mcp` **39/39 全绿**。
8. **双仓验收（签 `GO` 前）**：`../qaqh-gpui-wt-v4.14` 对 `../qaqh-wt-v4.14` 精确快照：`QAQH_BACKEND_DIR=... python3 scripts/check-capabilities.py` → `protocol_rev=5, domains=12, bridge.rs=462 lines`；`CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target cargo check --locked --offline -j2 --workspace` → **exit 0、0 警告**；`Cargo.lock` 漂移 4 行（4 个 path 依赖 `4.13.0 → 4.14.0`），第三方零漂移（`dbe1e15` + 本切片 `321efdd`）。随后按 spec §1.4 把 4 条 path 依赖**回指 `../qaqh-backend/crates/...`**：该状态下 `--locked --workspace` 必然失败（`main` 尚未合入 `v4.14`，`crates/qaqh-protocol` 在 `main` 中还不存在，实测 `exit 101 failed to load manifest`），故**最终 `--locked` 复跑与 `../qaqh-gpui/Cargo.lock` 刷新由 Reviewer 在合入后执行**（spec §1.6）。
9. **`AGENTS.md` 修宪（已获终审签批）**：第 6 条 `V3 契约 crate（qaqh-ringing-v3）` → `qaqh-protocol`；第 7 条 `qaqh-ringing-v3/` → `qaqh-protocol/`；文末条目同步更新为「经所有者于 `v4.14 P8-5` 终审签批」。
10. **未验范围（宪法 #13 如实登记）**：Windows **实机运行**与真窗口联调未验（仅交叉 `check`）；`qaqh-session` 及任何拉 `libsqlite3-sys`/`aws-lc-sys`/`rustls` 的 crate 交叉 `check` 不可用（宿主缺 MSVC C 工具链，`qaqh-session` 实测死在 `libsqlite3-sys` build script）；`../qaqh-gpui` 正式目录的 `--locked` 复跑待合入后；`guard_02_backpressure_isolation_with_quantified_latency_iroh` 的 PTY P99 抖动属 [ADR-0056](0056-v4.13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md) §五.3 已批准抑制项；`P8-1` 台账行原有 4 处多余未转义 `|`（表格撑成 9 列），**已按所有者批准由 Reviewer 修复**（见 §八.4）。
11. **`v4.14.0` 结算**：`34 → 29 → 25 → 21 → 20 → 18`，与 §二.1 的 `<= 18` 红线一致；本切片净减 0，交付物为版本位、终端门禁、修宪草案与双仓预验。---

## 八、Reviewer `r1` 独立复核记录（2026-12-01 · 单方审，未签 `GO`、未合入）

> 口径：本棒以 Reviewer 身份**独立复跑** [P8-5 spec](../v4.12-4.15/specs/v4.14/P8-5-v4140-seal-and-reviewer-gate.spec.md) §2 全脚本，**不采信上游交接自报**；机器口径同 §七（`-j2 --offline --locked`，`--offline` 为唯一执行侧追加）。
> **结论：单方复核未发现阻断性问题**；按所有者裁决，本棒**不签 `GO`、不合入**，合入前另需**第三方模型三审**。本棒只执行所有者已批准的两项修复（§八.3 谓词收紧、§八.4 台账行转义），其余待决项按所有者口径原样登记、不自行判定为完成。

1. **§2 静态门禁独立复跑（全绿，逐条与 §七.4 一致）**：22 个被合并/改名路径全部不存在且 `docs/history/mutil-ai-security-audit/` 在位；`cargo metadata --no-deps` 活跃 crate **18**；幽灵引用（`Cargo.toml`/CI 与 `*.rs` crate 路径 token）**0**；`qaqh-gate.log` / `"qaqh_gate` / `stored_reasoning_kind` / `memory_usage_estimate` / `MemoryUsageEstimate` **0**；`ts[-_]rs` **0**；协议禁词（`crates/` 全域 + `qaqh-protocol` + `qaqh-transport/src` + `v3_server` + `client/v3`）**0**，ALPN `b"qaqh-ringing/3"` 在 `crates/qaqh-protocol/src/lib.rs:66`，`protocol_rev.txt` = **5**；`cargo tree`：`qaqh-protocol`/`qaqh-transport` 零 `serde_json|iroh`、`qaqh-daemon` 零 `iroh`；`qaqh-config --no-default-features` 编译绿且依赖树零 `reqwest|tokio|regex|base64|windows`；`qaqh-tool-core` 零 `qaqh-tools|engine|daemon|rusqlite|reqwest|rmcp|iroh`；`qaqh-sandbox`/`qaqh-config` 零 `qaqh-tools`；7 处内层 `forbid(unsafe_code)` 全在位；12 个核心 DTO `count == 1`；`turn_engine/` 非测试 **952** 行、单文件 `< 450`、`LoopEffect` **9** 变体、`TurnEngine` **6** 字段；未登记生产 `thread::sleep` **0**；`#[ignore]` `4 → 4`、`#[allow(dead_code)]` `19 → 19`；`Cargo.toml:60` 为 `version = "4.14.0"`；主仓 `main` 与 worktree 双干净。
   > 执行侧注意：spec §2.6 的 `for sym in …; do … "${sym}" …` 在本 harness 的 shell 包装层会被吞成空串（实测得 `count=1166` 假红），复核改用 `python3` 逐符号 `rg` 计数，方为真值；`${…}` 形式的变量展开在本环境一律不可靠。
2. **§2.7 编译与测试独立复跑**：`RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` **rc=0（0 告警）**；`cargo check --workspace --all-targets` **rc=0**（仅存量 test-only `dead_code`：`qaqh-tools` 3 / `qaqh-subagent` 2）；`qaqh-llm -- --list` = **414**（按所有者裁决**不修改** spec 第 172 行 `-ge 426`，该条**登记为已知红**：spec 算术错误，`426` 把 `docs/security-audit/poc.rs` 里 13 个从不编译的 `#[test]` 计入，可达上限实为 412，见 §六.6）；`qaqh-engine --lib -- --list` = **181**；16-crate 矩阵 **1567 绿 / 1 红 / 4 ignored**（唯一红为 §七.7 环境红）；`-p qaqh-engine` 全 target **201 绿**；`-p qaqh-daemon --bin qaqh-daemon -- --test-threads=1` **105 绿**；`shell_lock_tests` **1 绿**、`cross_root_isolation` **1 绿**。单命令 17-crate（spec 第 177–180 行逐字）**修复前**复现红（§八.3），**修复后**该用例 `handoff_ends_the_turn_and_persists_the_durable_fact ... ok`。
3. **已批准修复 ①：`idle_with_turns` 谓词收紧（`868a1cd9`，编排红 → 绿）**。复现：单命令 17-crate 下 `qaqh-engine` `session_loop_tests::handoff_tests::handoff_ends_the_turn_and_persists_the_durable_fact` 断言 `turns[0].terminal` 得 `Null`（`test result: FAILED. 180 passed; 1 failed`），而 `-p qaqh-engine` 单跑 201 全绿。根因核对（**排除产品缺陷**）：`crates/qaqh-session/src/owner/turns.rs:35-50` 的 `start_turn` 事件序为 `TurnStarted`（落行）→ `TurnPhaseChanged(Running)` → `ActivityChanged(Running)`，因此「turn 行已建、`terminal` 未写、`activity` 仍为 `idle`」是**产品侧真实存在的合法瞬态**，10ms 轮询在累积负载下会落进该窗口；`qaqh-engine/src/session_loop_tests.rs` 与 `main` 的 `qaqh-agent-runtime/src/session_loop_tests.rs` 经剥离 crate 名后**仅差 1 行** `#![cfg_attr(not(test), forbid(unsafe_code))]`（零逻辑差异）。修法：谓词改为要求**最后一回合的 `terminal` 已落库**——`turns.as_array().and_then(last).is_some_and(|turn| !turn["terminal"].is_null())`，与下游断言同语义。反证：修复后同命令中该用例 ok，且 `-p qaqh-engine` 全 target 仍 **201 绿**。
4. **已批准修复 ②：`P8-1` 台账行未转义 `\|`（本棒内 doc-only）**。`docs/v4.12-4.15/V4_14_EXECUTION_PLAN.md` 第 164 行原有 **10** 个未转义竖线（该行 6 个是列分隔、另 4 个在 `` `reqwest|tokio|regex|base64|windows` `` 内），表格被撑成 9 列；已把 4 个转义为 `\|`，`P8-0`/`P8-1`/`P8-2`/`P8-3`/`P8-4`/`P8-5` 六行现均为 **6** 个竖线（5 列数据 + 首尾）。
5. **本棒新发现、未修复：`qaqh-session` 泵任务计数负载敏感红**。`crates/qaqh-session/tests/owner_thread_budget.rs::dropped_owners_reclaim_their_pump_tasks` 在 spec 逐字（fail-fast）单命令中 **1 次红**：`assert_eq!(after, baseline)` 落在 `left: 0` / `right: 1`，即 250ms 截止窗口内 `num_alive_tasks()` 未回到基线。属性判定：该文件 `git diff --stat main HEAD` **为空**（与 `main` 逐字节同源）；该 target 单独跑 **3/3 绿**；同日另两次全包跑（16-crate 矩阵、17-crate `--no-fail-fast`）均绿 → 存量、负载敏感、非本切片引入。**未修**（不改白名单外测试，待裁决）。
6. **本棒新发现并修复 ③：姐妹仓锁文件漂移（跨仓，非后端代码）**。`../qaqh-gpui-wt-v4.14`（`321efdd`）的 `Cargo.lock` 中 `qaqh-config` 依赖列表缺 `windows-sys 0.61.2`——`69cffb6f` 为 `qaqh-config` 补的 `cfg(windows)` 目标依赖属**非可选目标依赖**，无论宿主机是否为 Windows 都必须记入 lock，而姐妹仓 lock（`dbe1e15`）早于该修复；实测 `cargo check --locked --workspace` **rc=101 `cannot update the lock file`**。修复：仅补这一行，提交 `2172c74`（第三方依赖零漂移，`cargo metadata --offline` 自动生成的差异仅此 1 行）。验真方式（**只读、不改任何仓库文件**）：`git archive 321efdd | tar -x -C /tmp/qaqh-gpui-verify` + `ln -s ../qaqh-wt-v4.14 /tmp/qaqh-backend`（即让提交态的相对 `../qaqh-backend` 解析到后端 worktree 快照），再跑 `cargo check --offline --locked -j2 --workspace` → **rc=0、0 警告**；`QAQH_BACKEND_DIR=/home/qaqtam/项目/qaqh-wt-v4.14 python3 scripts/check-capabilities.py` → `PASS: protocol_rev=5, domains=12, bridge.rs=462 lines`。对照：默认路径（指向未合入的 `../qaqh-backend`）必红 `FileNotFoundError: …/crates/qaqh-protocol/protocol_rev.txt`，属**设计中的过渡窗口**，只能在后端合入后闭环。
   > 备查：`cargo --config 'paths = [...]'` 的路径覆盖**不能**用来做这件事——依赖清单解析早于覆盖生效，实测仍报 `failed to load manifest for dependency qaqh-protocol`。
7. **所有者裁决落地台账（`r1`）**：①`Message`/`ContentBlock` 双词汇合并 → **另立 `v4.15` 切片**，本棒保持 ADR §六.4「待裁决」，未实施、未声明达成；②spec 第 172 行 `-ge 426` → **保持原样不改**，按本节 §八.2 登记为已知红；③`idle_with_turns` 谓词 → 已修（§八.3）；④`P8-1` 台账行 → 已修（§八.4）；⑤`AGENTS.md` 第 6/7 条 → **未签批**，文字仍为「待所有者终审签批」，签批权仅所有者；⑥双仓 `--no-ff` 合入 → **未执行**（所有者口径：先三审）。`crates/qaqh-sandbox/src/lib.rs` 用 `#[cfg(any(windows, test))] pub mod win;` 的规格偏离仍待裁决（`P8-0` 已披露）。
8. **未验范围（宪法 #13 如实登记）**：**第三方模型三审未做**（本棒为单方审）；`../qaqh-gpui` 正式目录的 `--locked` 复跑只能在合入后执行；GPUI 仅做编译与能力门禁，**未跑 `cargo test` 与 GUI/真窗口实机**；Windows **实机**运行未验（仅交叉 `check`）。**合入前的前置条件**：`../qaqh-gpui` 主仓 `main @ e4939ff` 有 6 个用户未提交在途文件，其中 5 个与待合入分支改动重叠（`gpui-session/src/{composer,store,timeline}.rs`、`gpui-shell/src/settings_ui.rs`、`gpui-wire/src/profile_vocab.rs`），`git merge --no-ff` 会被 git 拒绝（内容层面 `git merge-tree --write-tree` 预检 **0 冲突**）；须由所有者先自行提交/stash 后再合入。后端侧 `git merge-tree --write-tree main HEAD` 亦 **0 冲突**（分支 16 笔领先、0 落后，`main @ c218d96a` 为祖先）。

---

## 九、第三方模型三审整改与后端合入记录（2026-12-01 · 后端已合入 `main`）

> 依据第三方独立三审结果及所有者指令（「根据 reviewer 意见，你完成后端合并；gpui 我另行派人处理」），本轮在 `../qaqh-wt-v4.14` 完成全部硬阻断整改与终审签批登记，并将后端分支 `--no-ff` 合入 `main`。

1. **硬阻断 #1 清剿（ADR-0055 新增注释违规归零）**：物理删除 7 个非豁免文件中的 31 行叙事/随笔/安全说明注释——[crates/qaqh-tools/src/lib.rs](../../crates/qaqh-tools/src/lib.rs)（15 行 `//!` + 1 空行）、[crates/qaqh-tools/src/process/exec/pipe.rs](../../crates/qaqh-tools/src/process/exec/pipe.rs)（2 行）、[crates/qaqh-tools/src/process/exec_session/resource_guard.rs](../../crates/qaqh-tools/src/process/exec_session/resource_guard.rs)（2 行）、[crates/qaqh-tools/src/process/exec_session/resource_guard_windows.rs](../../crates/qaqh-tools/src/process/exec_session/resource_guard_windows.rs)（2 行）、[crates/qaqh-tools/src/process/mod.rs](../../crates/qaqh-tools/src/process/mod.rs)（3 行）、[crates/qaqh-tools/src/pty.rs](../../crates/qaqh-tools/src/pty.rs)（2 行）、[crates/qaqh-engine/src/session_loop_tests.rs](../../crates/qaqh-engine/src/session_loop_tests.rs)（5 行 `///`）。复跑 `git diff -M -U0 main` 注释审计仅余 2 处既有 `schemars::JsonSchema` 豁免字段路径改名。
2. **硬阻断 #2 终审签批落地**：[AGENTS.md](../../AGENTS.md) 第 6/7 条路径同步（`qaqh-ringing-v3` → `qaqh-protocol`）已定稿为「经所有者于 `v4.14 P8-5` 终审签批」；同步确认批准 `qaqh-sandbox` `#[cfg(any(windows, test))] pub mod win;` 与 `ProviderUsage` 落点 `qaqh-config/src/provider.rs` 两项规格偏离，并与 §六/§七/台账口径对齐。
3. **整改后复验（实测全绿）**：`RUSTFLAGS="-D warnings" cargo check --offline --locked -j2 --workspace --lib --bins` **0 告警**；`cargo check --offline --locked -j2 --workspace --all-targets` 仅余 5 条存量 test-only `dead_code`（`qaqh-tools` 3 / `qaqh-subagent` 2）；`-p qaqh-tools` **552 passed / 0 failed / 1 ignored**（478 lib + 74 integration）；`-p qaqh-engine` **201 passed / 0 failed**（181 lib + 20 integration）；`-p qaqh-engine --lib shell_lock_tests -- --test-threads=1` **1 passed / 0 failed**；7 处 `forbid(unsafe_code)`、零 `ts-rs` 与 `Cargo.toml` 版本 `4.14.0` 复检全过。
4. **分仓收口说明（宪法 #13）**：本次仅执行后端 `refactor/v4.14-crate-consolidation-and-rename` `--no-ff` 合入 `../qaqh-backend` `main`；姐妹仓 `../qaqh-gpui`（`main` 含 6 个在途未提交文件，`sync/v4.14-protocol-and-config @ 2172c74`）按所有者安排另行派人处理。
---

## 十、`L0` 收口补记（2026-12-02 · 本 ADR §六.4 / §八.7 ① 的延后项已结）

> 补记性质：本节只登记「§六.4 `Message`/`ContentBlock` 合并」这一项延后项的收口事实，**不改写 §九 的历史结论**，也不代表 §八 其余待决项已闭环。

1. **收口落点**：由 `v4.15` 切片 `L0` 承接，先冻结小 ADR [ADR-0060](0060-qaqh-llm-unified-message-model.md)（`3c3de8b6`），再落刀 `062a3882`。`qaqh_llm::message` 与 `qaqh_llm::types::{Message, Part}` 双词汇已物理消除，收敛为唯一 `Message` / `ContentPart`（`crates/qaqh-llm/src/model.rs`）；`message.rs` 与 `types.rs` 的双套 `Message`/`ContentBlock`/`Part`/`ToolResult`/`ToolResultPart`/`ImagePart`/`ImageSource` 全部删除（`types.rs` 1181 → 747 行，`qaqh-llm` 净减约 660 行），**零 `#[serde(alias)]` 兼容墙、零双写、零 `migrate-on-read`**。
2. **存储口径**：`SCHEMA_VERSION 20 → 21`，纯血新格式；旧库 `UnsupportedSchema` Fail-Closed 拒绝打开（`v4.15` `HS-04` ① 覆盖 `schema = 13` / `20` / `999` 三档拒绝）。
3. **实测口径**：`rg '^pub struct Message\b' crates/qaqh-llm/src/ | wc -l` = **1**（`v4.15` `HS-01` gate-3 常态化守卫）；`cargo test -p qaqh-llm -- --list` = **413**（≥ 412 零丢失基准）。
4. **本节不覆盖的未闭环项**：§八.5（`qaqh-session` 泵任务计数负载敏感红）、§八.6（姐妹仓锁文件漂移，已由 `2172c74` 修但需在 `v4.15` 合入后对正式目录闭环复跑）、§八.8（Windows 实机、GPUI 真窗口均未验）仍按原文状态保留。
