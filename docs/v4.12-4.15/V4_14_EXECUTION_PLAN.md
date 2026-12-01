# `v4.14`（第三刀）Crate 机构大合并、统一网关 `qaqh-llm` 与物理拆空 `qaqh-types` 执行蓝图

> **状态**：`r2 已实施完成（P8-0..P8-5 全部落盘 · 2026-12-01 封板 · 待 Reviewer 签 GO 后 --no-ff 合入 main）` · 2026-11-30（基于 `main @ 417e12f6` 实码复核 + Opus 评审 8 项 P0 / 11 项 P1 全量整改 + 所有者 4 项口径拍板）
> **架构 ADR**：[ADR-0058](../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)（`已采纳并实施（v4.14 P8-0..P8-5）`；一项越界待裁决见其 §六.4，测试下限 426→412 修正见 §六.6）
> **上游总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](V4_12_TO_V4_15_REFORM_PLAN.md) §六（*权威口径声明：原总蓝图 §六为早先 42→17 草案，已过时；`v4.14` 执行与 Reviewer 终检一律以本蓝图及 [P8-5 终极脚本](specs/v4.14/P8-5-v4140-seal-and-reviewer-gate.spec.md) §2 为唯一权威*） · **Reviewer 手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.3 · **前置内存插槽**：[V4_13_1_MEMORY_AND_RENDER_PLAN.md](V4_13_1_MEMORY_AND_RENDER_PLAN.md)（[ADR-0057](../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)）
>
> **前置排期与基线说明**：
> 1. 若按 [V4_13_1_MEMORY_AND_RENDER_PLAN.md](V4_13_1_MEMORY_AND_RENDER_PLAN.md) 先实施 `v4.13.1`（`M0`–`M3`），`v4.14` 开工时从最新 `main` 切出平级 worktree，原样承接 `M0`/`M1` 已落地的 `mimalloc`、`SessionOwner` 字节帽、`idle_unload` 与 `BlobStore` 限额改动，并在 `P8-5` 将版本位由 `4.13.x` 递增至 `4.14.0`。
> 2. 勘察时点主仓 `main @ 417e12f6` 工作树中存在未提交 WIP（当前尚未满足 `main` 干净前置条件）；开工 `P8-0` 前必须先清理/提交主仓 WIP 使 `git -C /home/qaqtam/项目/qaqh-backend status --porcelain` 为空，再自最新 `main` 创建平级 worktree `../qaqh-wt-v4.14`（分支 `refactor/v4.14-crate-consolidation-and-rename`）。

---

## 一、所有者已拍板口径锁定（施工与审阅零歧义）

1. **ALPN 与对外字面量**：
   - 协议握手 ALPN 保持 `b"qaqh-ringing/3"` 不变，并在 `qaqh-protocol` 禁词规则中显式豁免（不动 [ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)）；
   - 对外 HTTP User-Agent（`qaqh-siwc/<ver>`、`qaqh-dsaccount/<ver>`）、模型可见输出标记（`[qaqh-hooks: output/payload truncated]`）与 `qaqh-pty:` 错误前缀保持不变；
   - 幽灵引用门禁收窄为 **`Cargo.toml`/CI 依赖清单 + Rust crate 路径 token（`use` / `extern crate` / `qaqh_xxx::`）**，不再误扫文档、测试临时目录或对外字符串；
   - 内部网关日志文件明确改名为 **`qaqh-llm.log`**（同步切 `qaqh-daemon/src/main.rs` 与 `v3_bridge/fs.rs`），并显式接受原 `mutil_ai::*` 日志随合并路由至 `qaqh-llm.log`。
2. **`SubagentTerminalKind` 同名冲突（选 A）**：在 `P8-3` 物理合并为单份 4 变体 `SubagentTerminalKind { Completed, Failed, Cancelled, TimedOut }`（保留 `#[serde(rename_all = "snake_case")]`），修订 `P8-3` 停机条件 #2 并在 `../qaqh-gpui` 同窗同步，同步将其纳入 12 核心 DTO 唯一性门禁。
3. **`ModelSelection` 重复 DTO**：保持 `qaqh-protocol`（线缆 `postcard` 位置编码）与 `qaqh-config`（TOML/JSON `#[serde(default)]` 配置模型）双边界分离，在 [ADR-0058](../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md) 登记为有意边界分离/延后技术债。
4. **修宪清单**：批准将 [AGENTS.md](../../AGENTS.md) 第 6、7 条中 `qaqh-ringing-v3/` 路径更新为 `qaqh-protocol/` 纳入 `P8-5` 收官清单，由所有者终审签批。

---

## 二、核心改动预告与前置拆雷全表

`v4.14` 是 `v4.12`–`v4.15` 改革链的**第三刀（机构改革）**，将 **34 个活跃 crate 精确收敛为 18 个**，物理合并 `mutil-ai` + `qaqh-gate` → 单类型 `qaqh-llm`（取消 `mutil-ai 0.8.0` 独立发布），并物理拆空删除 `crates/qaqh-types/` 与全仓死 `ts-rs` 化石。

| # | 实码勘察与二审发现的真坑 | 本版蓝图前置拆雷方案 |
|---|---|---|
| **1** | `qaqh-types/src/config.rs:54` 依赖 `qaqh_hooks::HookEventsConfig`，直接合并 `qaqh-hooks` 入 `qaqh-config` 会触发 Cargo 循环依赖 | `P8-1` 同步将 `qaqh-types/src/config.rs` 迁入 `qaqh-config/src/persistent.rs` 并删 `qaqh-types` 对 `qaqh-hooks` 依赖 |
| **2** | `qaqh-hooks/src/matcher.rs:2` 用 `regex`；现有 `qaqh-config/src/config.rs` 依赖 `secrets`/`watch`（tokio）且 Windows `secrets.rs` 用 `windows` DPAPI | `P8-1` 冻结 `qaqh-config` 逐模块 feature 归属表：`matcher`/`config`/`dto`/`mcp_import`/`secrets`/`watch` + `tokio`/`reqwest`/`regex`/`base64`/`windows` 全归 `default = ["runtime"]` |
| **3** | `qaqh-ringing-runtime` `fan-in = 2`（`qaqh-daemon` + `qaqh-runtime/src/service.rs:8` 仅用 `RingingHub`）；`qaqh-daemon` 无 `lib.rs` 无法直接承载 `qaqh-marketplace/tests/e2e.rs` | `P8-0` 将 `RingingHub` 迁入 `qaqh-session`，其余迁入 `qaqh-daemon`，并把 `marketplace/tests/e2e.rs` 改迁为 `src/marketplace/` 下的 `#[cfg(test)]` 单测 |
| **4** | `qaqh-runtime/Cargo.toml:41` 的 `ts` feature 转发 `qaqh-siwc/ts` 与 `qaqh-dsaccount/ts`，`P8-0` 删除两 crate 会立刻炸 manifest | 改为逐片清理 `ts-rs`：`P8-0` 同步移除 `qaqh-runtime/Cargo.toml` 死 `ts` 转发，`P8-1` 清 `engine`/`config`，`P8-4` 清零 `qaqh-types` |
| **5** | 合并后 `unsafe_code` 存在 `forbid` vs `deny` 冲突（`agent-runtime`/`workspace`/`permission` 为 `forbid`，同组其余 crate 含真实 `unsafe`） | `qaqh-engine`/`qaqh-tools` 根用 `deny(unsafe_code)`，原 `forbid` 模块（含 `turn_engine/mod.rs`、`permission/mod.rs`、`workspace/mod.rs`）内层显式 `#![cfg_attr(not(test), forbid(unsafe_code))]` 并入机器门禁 |
| **6** | `qaqh-gitx` 对 `qaqh-workspace` 有 dev-dep；`qaqh-tool-core` 对 `qaqh-permission` dev-dep 实测 0 用；`sandbox`/`config` 测试依赖 `pty`/`workspace` 会成 dev 环 | `P8-2` 补入 `qaqh-gitx` 白名单；直接删 `qaqh-tool-core` 的 `qaqh-permission` dev-dep；将 `linux_pty_sandbox.rs` 与 `permission_level_fail_closed.rs` 迁入 `qaqh-tools/tests/` |
| **7** | `qaqh-core-vocab` 与 `qaqh-ringing-v3` 各有一份 `SubagentTerminalKind`（3 变体 vs 4 变体）；`core-vocab` 约 166 处公开项无 `///`；GPUI `qaqh-gpui-shell` 也消费 `qaqh-profile` 且 `P8-4` 会再次触及 `profile::model` 路径 | `P8-3` 统一 4 变体 `SubagentTerminalKind`、补全 `missing_docs`、`protocol_rev 4→5`；`P8-3`/`P8-4`/`P8-5` 均对 `../qaqh-gpui-wt-v4.14` 跑全 `--workspace` 检查，且必须在 Reviewer 签 `GO` 前验真 |
| **8** | `qaqh-types/src/memory.rs` 被 crate 内 `message.rs:7,92,182` 与 `tool_payload.rs:131` 3 处方法引用（跨 crate 0 外部调用者，v4.13.1 亦无复用） | `P8-4` 物理删除 `memory.rs` 时同步删除这 3 处死 `memory_usage_estimate()` 方法，并按「双 commit（纯搬迁 → 单类型收敛）」保证 git rename 检测与 `>= 426` 精确测试基线 |

---

## 三、目标机构架构与无环分层 DAG（34 → 18 活跃 Crate）

```text
Layer 0 (零 serde_json / 零 iroh；ALPN b"qaqh-ringing/3" 显式豁免)
  qaqh-protocol ◄── qaqh-transport ◄── qaqh-client

Layer 1 (零重依赖配置/词表底座，default-features=false 供 GPUI 与底层消费)
  qaqh-config  (no-default: profile / persistent / hooks::{config,event,result} /
                            error / resource_guard / platform / policy / provider / image_store;
                default=["runtime"]: config / dto / mcp_import / secrets / watch /
                            hooks::{matcher,discovery,dispatcher,runner,trust})

Layer 2 (纯契约与基础基础设施)
  qaqh-tool-core   (deps: qaqh-protocol, qaqh-config[no-default])
  qaqh-sandbox     (deps: [host] qaqh-config[no-default]; #[cfg(windows)] win 子模块供 sbx-cli)
  qaqh-auth        (deps: qaqh-config；合并 oauth-core + siwc + dsaccount；根 forbid(unsafe_code))
  qaqh-skills      (独立无内部依赖)
  qaqh-gitx        (deps: qaqh-protocol, qaqh-tool-core)
  qaqh-mcp         (deps: qaqh-config, qaqh-tool-core)
  qaqh-subagent    (deps: qaqh-protocol, qaqh-tool-core, qaqh-config[no-default])
  qaqh-llm         (deps: qaqh-config[no-default], qaqh-tool-core；合并 mutil-ai + qaqh-gate)

Layer 3 (领域执行与状态权威)
  qaqh-tools       (deps: qaqh-protocol, qaqh-config, qaqh-tool-core, qaqh-sandbox, qaqh-skills, qaqh-auth)
  qaqh-session     (deps: qaqh-protocol, qaqh-config[no-default], qaqh-tool-core；含 RingingHub)

Layer 4 (编排内核 — 平铺模块布局，独立隔离 src/turn_engine/)
  qaqh-engine      (deps: qaqh-protocol, qaqh-config, qaqh-auth, qaqh-llm, qaqh-tool-core,
                          qaqh-sandbox, qaqh-tools, qaqh-gitx, qaqh-mcp, qaqh-skills,
                          qaqh-subagent, qaqh-session)

Layer 5 (进程与外围二进制)
  qaqh-daemon      (deps: 聚合服务 + 原 ringing-runtime 其余模块 + marketplace + qaqh-acp)
  qaqh-acp         (deps: qaqh-client, qaqh-protocol, qaqh-config[no-default])
  sbx-cli          (deps: #[cfg(windows)] qaqh-sandbox[no-default, features=["win-helper"]])
```

### 34 → 18 精确减员账本

| 切片 | 合并 / 删除动作 | 净减 crate 数 | 切片后活跃 crate 数 |
|---|---|---:|---:|
| 基线（`v4.13` 合入 `main`） | 现存 34 个活跃 workspace crate（`qaqh-ffi` / `qaqh-harmony-napi` 维持 `exclude`） | 0 | **34** |
| **`P8-0`** | `oauth-core`+`siwc`+`dsaccount` → `qaqh-auth`（-2）；`sbx-win` → `qaqh-sandbox`（-1）；`ringing-runtime` → `qaqh-session`+`qaqh-daemon`（-1）；`marketplace` → `qaqh-daemon`（-1） | **-5** | **29** |
| **`P8-1`** | `qaqh-runtime`+`qaqh-agent-runtime`+`qaqh-memwatch` → `qaqh-engine`（-2）；`qaqh-profile`+`qaqh-hooks`(+`qaqh-types::config`) → `qaqh-config`（-2） | **-4** | **25** |
| **`P8-2`** | `workspace`+`file-tools`+`process-tools`+`pty`+`permission` → `qaqh-tools`（-4） | **-4** | **21** |
| **`P8-3`** | `qaqh-ringing-v3`+`qaqh-core-vocab` → `qaqh-protocol`（-1）；`qaqh-v3-transport` → `qaqh-transport`（0） | **-1** | **20** |
| **`P8-4`** | `qaqh-gate`+`mutil-ai` → `qaqh-llm`（-1）；物理拆空并删除 `qaqh-types`（-1） | **-2** | **18** |
| **`P8-5`** | 终极验收、版本递增 `4.14.0`、`AGENTS.md` 修宪（待终审）与双仓同步封板 | **0** | **18**（`== 18` ✅） |

---

## 四、`qaqh-types` 17 模块精确归位全表（无环且零残留）

| 原模块 (`crates/qaqh-types/src/`) | 原行数 | 归位目标 | 迁移切片 | 说明 |
|---|---:|---|---|---|
| `config.rs` | 248 | `qaqh-config/src/persistent.rs` | **`P8-1`** | 提前迁出以打断 `qaqh-config → qaqh-types → qaqh-hooks` 环（常驻无重依赖） |
| `platform.rs` | 526 | `qaqh-config/src/platform.rs` | `P8-4` | 位于 `no-default` 层，供 `config`/`auth`/`session`/`mcp`/`tools`/`llm`/`engine`/`daemon` 共享 |
| `policy.rs` | 320 | `qaqh-config/src/policy.rs` | `P8-4` | 位于 `no-default` 层，供 `sandbox`/`tool-core`/`config`/`mcp`/`tools` 零环消费 |
| `provider.rs` | 465 | `qaqh-config/src/provider.rs` | `P8-4` | 位于 `no-default` 层，与 `profile` 同域且供 GPUI/`llm`/`subagent` 消费；`ModelSelection` 组与 `qaqh-protocol` 保持有意边界分离 |
| `image_store.rs` | 101 | `qaqh-config/src/image_store.rs` | `P8-4` | 位于 `no-default` 层，依赖 `platform::data_dir` + `sha2`/`hex` |
| `execution_contract.rs` | 193 | `qaqh-tool-core/src/execution_contract.rs` | `P8-4` | `ExecSessionId`/`ToolCallOutcome`/`ToolCancellationReason`/`ToolInterruptionReason` |
| `tool_def.rs` | 19 | `qaqh-tool-core/src/tool_def.rs` | `P8-4` | `ToolDef`/`ToolFunction`，`tool-core`/`tools`/`llm`/`engine` 共用 |
| `tool_payload.rs` | 212 | `qaqh-tool-core/src/tool_payload.rs` | `P8-4` | `ToolOutputPayload`/`ToolImage`/`ToolPayloadError`/`ToolStatus`（同步删除 `L131` 死 `memory_usage_estimate()`） |
| `tool_mode.rs` | 84 | `qaqh-tool-core/src/tool_mode.rs` | `P8-4` | 预设工具模式常量表（与 `qaqh-protocol::ToolMode` 单向对齐） |
| `api_types.rs` | 31 | `qaqh-llm/src/usage.rs`（或 `types.rs`） | `P8-4` | `ProviderUsage`，仅 `qaqh-llm` 与 `qaqh-engine` 消费 |
| `message.rs` | 275 | `qaqh-llm/src/message.rs` | `P8-4` | 与原 `mutil-ai` 单类型收敛（同步删除 `L7`/`L92`/`L182` 死 `memory_usage_estimate()`） |
| `arg.rs` | 16 | `qaqh-tools/src/arg.rs` | `P8-4` | 仅原 `qaqh-workspace` 消费 |
| `code_delta.rs` | 12 | `qaqh-tools/src/code_delta.rs` | `P8-4` | 仅原 `qaqh-workspace` 消费 |
| `session.rs` | 457 | `qaqh-session/src/meta.rs` | `P8-4` | `SessionListEntry`/`SessionMeta`/`SessionRunStatus`，仅 `engine` 与 `daemon` 消费 |
| `context_usage.rs` | 104 | `qaqh-engine/src/context_usage.rs` | `P8-4` | 仅原 `qaqh-agent-runtime` 消费 |
| `memory.rs` | 72 | **物理删除（连同 3 处死方法）** | `P8-4` | 跨 crate 零外部消费（仅 crate 内 `message.rs`/`tool_payload.rs` 3 处死方法引用，且 ADR-0057 不复用） |
| `state.rs` | 23 | **物理删除** | `P8-4` | `DebugLevel` 全仓 0 消费 |

---

## 五、六切片刚性规格索引（一会话一切片）

| 切片 | 刚性规格文件 | 核心产出与红线 |
|---|---|---|
| **`P8-0`** | [specs/v4.14/P8-0-peripheral-merges-auth-sandbox-daemon.spec.md](specs/v4.14/P8-0-peripheral-merges-auth-sandbox-daemon.spec.md) | 建 `qaqh-auth`（保留 `forbid(unsafe_code)`）；`sbx-win` 并入 `qaqh-sandbox`（新建 `default = ["host"]` / `win-helper`）；`RingingHub` 归 `qaqh-session`、`ringing-runtime` 其余与 `marketplace`（含 `e2e.rs` 转单测）归 `qaqh-daemon`；清理 `qaqh-runtime/Cargo.toml` 死 `ts` 转发；净减 **5** crate（34→29） |
| **`P8-1`** | [specs/v4.14/P8-1-kernel-merges-engine-and-config.spec.md](specs/v4.14/P8-1-kernel-merges-engine-and-config.spec.md) | 建 `qaqh-engine`（平铺合并，守护 `turn_engine/` 全部守卫与 `#![forbid(unsafe_code)]`）；`qaqh-config` 吸收 `profile`+`hooks`+`qaqh-types::config` 并按模块表建立 `default-features = false`；净减 **4** crate（29→25） |
| **`P8-2`** | [specs/v4.14/P8-2-tools-consolidation-and-tool-core-purity.spec.md](specs/v4.14/P8-2-tools-consolidation-and-tool-core-purity.spec.md) | 建 `qaqh-tools`（5 crate 合并，内层保留 `permission`/`workspace` `forbid(unsafe_code)`）；更新 `qaqh-gitx` dev-dep；删 `qaqh-tool-core` 零用 `qaqh-permission` dev-dep 并迁出 `sandbox`/`config` 成环测试；净减 **4** crate（25→21） |
| **`P8-3`** | [specs/v4.14/P8-3-protocol-transport-rename-and-gpui-sync.spec.md](specs/v4.14/P8-3-protocol-transport-rename-and-gpui-sync.spec.md) | `qaqh-protocol` / `qaqh-transport`、补齐 ~166 处 `missing_docs`、`SubagentTerminalKind` 单份 4 变体化、`protocol_rev 4→5`、显式豁免 ALPN `b"qaqh-ringing/3"`、同步 `v3-ci.yml` 与 `../qaqh-gpui-wt-v4.14` 全 workspace；净减 **1** crate（21→20） |
| **`P8-4`** | [specs/v4.14/P8-4-merge-qaqh-llm-and-demolish-qaqh-types.spec.md](specs/v4.14/P8-4-merge-qaqh-llm-and-demolish-qaqh-types.spec.md) | 双提交落地：`qaqh-types` 拆空物理删除（含 `memory.rs` + 3 死方法）+ `mutil-ai` 归档 `security-audit/` → 单类型 `qaqh-llm`（零二级翻译、`qaqh-llm.log`、`>= 426` 测）+ 同步 GPUI 全 workspace；净减 **2** crate（20→18） |
| **`P8-5`** | [specs/v4.14/P8-5-v4140-seal-and-reviewer-gate.spec.md](specs/v4.14/P8-5-v4140-seal-and-reviewer-gate.spec.md) | 权威终极门禁（精确 18 crate、零 `serde_json`/`iroh`、`turn_engine/` 全守卫、双仓全 workspace 在签 `GO` 前验真、双工作树干净）、bump `4.14.0`、`AGENTS.md` 第 6/7 条修宪（待终审签批）、ADR/台账诚实回写、Reviewer `GO` 后 `--no-ff` 合入 |

---

## 六、接力施工铁律与防退化守则

1. **一会话一切片，单平级 worktree**：
   - 后端 worktree：`../qaqh-wt-v4.14`（分支 `refactor/v4.14-crate-consolidation-and-rename`）；
   - 前端同窗 worktree（`P8-3`–`P8-5` 启用）：`../qaqh-gpui-wt-v4.14`（分支 `sync/v4.14-protocol-and-config`）；
   - 开工前必须确认主仓 `main` 干净，全仓禁用 `git checkout`（宪法 #15）。
2. **宿主机资源守卫（7.7 GiB RAM / 8 核）**：
   - 后端统一 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target` + `-j2`；GPUI 统一 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target` + `-j2`。
3. **目录分治、`unsafe_code` 不降级与 ADR-0055 注释纪律**：
   - 合并 crate 必须使用 `git mv` 保持目录分治，新增生产文件 `< 600` 行，既有 `> 1,000` 行生产文件净行数只减不增（宪法 #8）；
   - `qaqh-engine` / `qaqh-tools` 根 `deny(unsafe_code)`，原 `forbid` 子模块内层显式 `#![cfg_attr(not(test), forbid(unsafe_code))]`；
   - 严禁新增叙事/`TODO`/ADR 引用注释，仅保留 `#![deny(missing_docs)]`（`qaqh-protocol`/`qaqh-transport`）、`schemars::JsonSchema` 字段文档与 `// ALLOW-POLL:` 机器豁免（ADR-0055）；
   - `qaqh-protocol` / `qaqh-transport` / `v3_server` / `client/v3` 连注释与 `Cargo.toml` 内也不得出现 `serde_json` / `RINGING_V2` / `axum_server` / `legacy_` / `compat_` / `skip_serializing_if`（ALPN `b"qaqh-ringing/3"` 显式豁免）。
4. **越界停机条件（触发即停机上报）**：
   - `P8-4` 合并 `mutil-ai` + `qaqh-gate` → `qaqh-llm` 时发现某端点无法收敛为单套类型、被迫保留二级翻译胶水或有效测试低于 `426` 测；
   - `P8-3`/`P8-4` 在 `../qaqh-gpui-wt-v4.14` 跑 `--workspace` 检查发现未预料的后端直接依赖或 `check-capabilities.py` 无法保持绿灯；
   - 合并后 `turn_engine/` 非测试行数 `> 1,500`、单文件 `>= 450`、`LoopEffect > 9`、`TurnEngine > 8` 字段、引用原 `qaqh-runtime` 模块或出现业务禁词。

### 给接力 Agent 的起跑指令模板

```text
请先阅读 `AGENTS.md`（项目宪法 v2）、`docs/adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md`、`docs/v4.12-4.15/V4_14_EXECUTION_PLAN.md` 以及本次分配的切片规格 `docs/v4.12-4.15/specs/v4.14/<SLICE_SPEC>`。
确认工作目录位于平级 worktree `../qaqh-wt-v4.14`（严禁误改主仓 `main`，严禁使用 `git checkout`），显式设置 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target` 与 `-j2`。
严格按「核对基线与白名单 → 目录分治迁移（禁拼巨型文件、禁降级 forbid(unsafe_code)、禁建 compat 壳、禁注释写禁词） → 跑通本切片机器验收脚本并逐条粘贴精确通过数与 warnings=0 → 确认主仓与 worktree 均干净 → commit + 输出标准 handoff 摘要」执行；触发任意越界停机条件立即停机汇报。
```

---

## 七、实施进度台账（每切片按实回写）

| 切片 | 状态 | 提交 SHA | 活跃 crate 数 | 实测摘要 |
|---|---|---|---:|---|
| `P8-0` 外围三小合（`auth`/`sandbox`/`daemon`+`session`） | 🟡 已实施待合入 | `a88caeef` | 34 → 29 | `cargo metadata` = **29**；`RUSTFLAGS=-D warnings cargo check --workspace --lib --bins` 全绿、`--all-targets` 全绿（仅存量 test-only dead_code 警告）；测试零丢失：`qaqh-auth` **156+3+4 = 163**（原 oauth-core 23 + siwc 60 + dsaccount 80）、`qaqh-session` **35**（原 32 + `hub` 3）、`qaqh-sandbox` **19**（原 13 + `sbx-win` 6 个 `nt::tests`）、`qaqh-daemon` **105**（原 74 + `marketplace` 10 + `ringing_state` 21，`--test-threads=1` 全绿）、`qaqh-runtime --lib` **51**；Windows 交叉 `check`（`win-helper` 无 host / `host`+`sbx-cli`）双绿。**规格偏离 1 处（主动披露）**：`crates/qaqh-sandbox/src/lib.rs` 用 `#[cfg(any(windows, test))] pub mod win;` 而非规格字面 `#[cfg(windows)]`——仅为让 `win/nt.rs` 6 个纯逻辑单测继续在 Linux 跑（生产语义等价，Linux 非 test 构建仍不含 `win`）。**清理副作用**：合并后成为 bin 私有的死 API 已按宪法 #2 处置——删 `Scope::at_least`/`DeviceRegistry::{lookup_by_digest,touch,len,is_empty}`/`TOUCH_MIN_DELTA_MS`/`PairingGrant.platform`（含 `PairingTable::issue` 第三参），并以 `#[cfg(test)]` 收口仅测试使用的 `PendingCommandStore::{record,record_fingerprint,is_known,rollback,mark_running,mark_terminal,mark_terminal_with_result,existing_receipt_for_session,status_for_session}` 与 `CommandReceiptStatus`。`guard_02_…_iroh` 在负载抖动时曾红（PTY P99 18.5/20.7ms > 16.6ms），终次全量跑 **105/105 绿**，且 `main` 同样负载下亦红（19.2ms）→ 属 ADR-0056 §五.3 已批准抑制项，非本切片引入 |
| `P8-1` 内核两合（`engine`+`config`） | 🟡 已实施待合入 | `a27f86f4` | 29 → 25 | `cargo metadata` = **25**；`RUSTFLAGS=-D warnings cargo check --workspace --lib --bins` 全绿、`--all-targets` 全绿；`cargo check -p qaqh-config --no-default-features` 绿且 `cargo tree … -e normal,build` 零 `reqwest\|tokio\|regex\|base64\|windows`；`turn_engine/` 非测试 **952** 行（≤1500）、`LoopEffect` **9** 变体（≤9）、`TurnEngine` **6** 字段（≤8）、`forbid(unsafe_code)` 在位、零业务禁词、零 `use crate::{registry,service,actors,shell}` 反向引用、`lib.rs` 零 `pub` 泄漏 `agent_catalog`/`subagent_supervisor`/`AgentPath`；测试零丢失：`qaqh-engine` lib **177 = 51(runtime) + 121(agent-runtime) + 5(memwatch)**、`qaqh-config` lib **49 = 22(config) + 12(profile) + 15(hooks)**，10 个集成测试 target 全数随迁；`shell_lock_tests`、`cross_root_isolation`、`qaqh-daemon --test-threads=1` **105/105** 全绿。**实现要点**：`pub`/`pub(crate)` 可见性逐项保留（绝不因并 crate 而放大 API）；原 `qaqh-agent-runtime` 的 50 个源文件逐个加内层 `#![cfg_attr(not(test), forbid(unsafe_code))]`，crate 根为 `deny`；`qaqh-types/src/config.rs` → `qaqh-config/src/persistent.rs`（`qaqh_types::platform` 依赖改写）、`qaqh-types` 的 `toml` 降为 dev-dep。**存量告警（白名单外不改）**：`qaqh-session` 的 `toml` 依赖零引用，`main` 同样零引用，留待 `P8-4` 迁入 `meta.rs` 时处置 |
| `P8-2` 工具域收拢（`tools`+纯契约 `tool-core`） | 🟡 已实施待合入 | `a728b70d` | 25 → 21 | `cargo metadata` = **21**；5 个旧 crate 目录物理消失；幽灵引用门禁 Cargo.toml **0** 命中、`*.rs` crate 路径 token **0** 命中（`qaqh-pty:` 错误前缀 **20** 处与 `// ALLOW-POLL:` **16** 处逐字保留，`qaqh-skills/DESIGN.md` 按规格豁免）；`permission/mod.rs`+`workspace/mod.rs` 的 `forbid(unsafe_code)` 在位（crate 根为 `deny`，`pty.rs` 与 process 组 4 处 os 级直调逐文件精确放开）；`RUSTFLAGS=-D warnings cargo check --workspace --lib --bins` 全绿、`--all-targets` 全绿（仅存量 test-only dead_code 警告）；`cargo tree -p qaqh-tool-core` 零 `qaqh-tools\|engine\|daemon\|rusqlite\|reqwest\|rmcp\|iroh`、`-p qaqh-sandbox` 与 `-p qaqh-config` 零 `qaqh-tools`（三条 dev 环已物理拆除）；测试零丢失对账 **567 = 162(workspace)+232(file)+113(process)+9(pty)+43(permission)+4(sandbox 迁入)+4(config 迁入)**；`qaqh-tools` lib **479**(477 绿/1 环境红/1 ignored) + 20 个集成 target 全绿（含迁入的 `linux_pty_sandbox` 4 绿、`permission_level_fail_closed_from_config` 4 绿），`qaqh-tool-core` 62、`qaqh-sandbox`/`qaqh-subagent`/`qaqh-config`/`qaqh-gitx` 全绿，`qaqh-engine --lib shell_lock_tests` 1 绿（lib 总量 177 不变），`qaqh-daemon --bin` **105/105** 绿；`>1,000` 行净行数守卫：`exec_session/manager.rs` 2104→2104、`execution.rs` 1318→1318、`process_registry.rs` 1120→1120、其余 4 个千行文件均 0 净增；`src/lib.rs` 23 行，无新增 ≥600 行生产文件。**环境红 1 项（非本切片引入）**：`process::exec_session::resource_guard::resource_guard_tests::linux_exec_child_raises_oom_score_adj_without_root` —— 本 harness 子进程继承 `oom_score_adj=600` 且 `CapEff=0` 无 `CAP_SYS_RESOURCE`，测试自身前提 `inherited < 500` 不成立；`main` 同条件同样红。**规格偏离/裁决项（主动披露）**：①`qaqh-tools` 新增 `[[bin]] qaqh-tools-sandbox-exec`（`path` 复用 `../qaqh-sandbox/src/bin/qaqh-sandbox-exec.rs`）——`env!("CARGO_BIN_EXE_…")` 只对本包 bin target 生效，`linux_pty_sandbox.rs` 迁入后没有可解析 helper 路径即无法编译，helper 实现单一源仍在 sandbox；②config 侧迁入测试改名 `permission_level_fail_closed_from_config.rs`（与 workspace 侧同名文件冲突）；③删 `qaqh-workspace` 零引用的 `thiserror` 死依赖与只对 `.rlib` 无效果的 `build.rs`+`winresource`（图标资源单源在 `qaqh-daemon/build.rs`）；④未造 `lib.rs` 顶层 re-export 门面（规格 §2.1 "按需 re-export" 为可选），调用方统一直走 `qaqh_tools::{workspace,file,process,permission,pty}::`，不造兼容层。**存量告警（白名单外不改）**：`qaqh-tools` 3 处 test-only `dead_code`（`TestToolResult.output/details`、`DynArgs.server/tool`、`ExecAskResult.output`）与 subagent 2 处、`qaqh-session` 的 `toml` 零引用，`--all-targets` 有 warning 但不在 `-D warnings` 门禁面内 |
| `P8-3` 协议与传输去黑话改名 + GPUI 同步 | 🟡 已实施待合入 | `3e0bf268` | 21 → 20 | `cargo metadata` = **20**；`crates/qaqh-core-vocab`、`crates/qaqh-ringing-v3`、`crates/qaqh-v3-transport` 三目录物理消失；幽灵引用门禁 Cargo.toml/CI **0** 命中、`*.rs` crate 路径 token **0** 命中；协议禁词红线（整目录含注释与 Cargo.toml）**0** 命中，ALPN `b"qaqh-ringing/3"` 字面未动并由 `tests.rs` 断言守护；`cargo tree --locked -e normal,build`：`qaqh-protocol` 与 `qaqh-transport` 零 `serde_json`/`iroh`、`qaqh-daemon` 零 `iroh`；`RUSTFLAGS=-D warnings cargo check --workspace --lib --bins` 全绿、`--all-targets` 全绿（仅存量 test-only dead_code 警告）；`cargo test -p qaqh-protocol -p qaqh-transport -p qaqh-client -p qaqh-acp` 全绿（44 / 12 / 29 / 3，doc-tests 0），`qaqh-daemon --bin` **105/105** 绿；测试零丢失对账 **44 = 25(core-vocab) + 19(ringing-v3)** → `qaqh-protocol` lib 44 绿，`qaqh-transport` 12 绿保持不变；`#![deny(missing_docs)]` 补写 **336** 处公开项/字段/变体/方法文档注释（编译器 missing_docs 报错 357 → 0）；千行守则：`qaqh-protocol` 生产文件最大 `stream.rs` **831** 行（`control.rs` 680、`agent.rs` 615、`domain.rs` 520），唯一 ≥1,000 行的是测试文件 `tests.rs`（1516，非生产）；6 个迁入模块剥文档/空白后逐行 token 比对：仅余 rustfmt 式结构变体展开与计划内的 `TimedOut` 第 4 变体，**零语义漂移**。**实现要点**：`SubagentTerminalKind` 单源定义落 `agent.rs`（域单源），`session.rs` 改 `pub use crate::agent::SubagentTerminalKind` 并物理删除重复体——ADR-0058 §3 字面为「删 core-vocab 版本」，为同时保住 `#[serde(rename_all = "snake_case")]` 与 4 变体，采取「合并为一份 4 变体 snake_case 定义、删除 session.rs 副本」，语义与停机条件 #2 一致、postcard 前 3 索引不变；`build.rs` 单路径扫描 `src/**/*.rs` 并去掉「两 crate 前缀拼接」的隐式耦合；`lib.rs` 顶层 re-export 逐字保留旧 core-vocab 显式清单（另增 `AgentPathSegmentError`，它是 `AgentPathError` 的公开错误面）。**规格偏离/裁决项（主动披露）**：①`qaqh-client` 的 tokio 依赖补 `macros`——`v3/blob.rs` 的 `tokio::select!` 是硬需求，此前靠 daemon 侧 tokio 特性并集偶然兜住，前端单仓编译实测 E0433；②`qaqh-transport` 仅改名与 dep 指向，其余依赖面（`tokio`/`yamux`/`rustix`/`windows-sys`）原样保留；③未跑 `cargo fmt`：仓库多处存量文件本就不 fmt-clean（`build.rs`/`stream.rs`/`yamux_backend.rs` 等），全量 fmt 会把无关文件卷进 diff，且 CI 无 fmt 门禁；④`../qaqh-gpui-wt-v4.14` 的 3 条后端 path 依赖本切片指向 `../qaqh-wt-v4.14`（否则无法对分支实编），**`P8-5` 必须在签 `GO` 前改回 `../qaqh-backend/crates/...`**。**姐妹仓实测（`../qaqh-gpui-wt-v4.14`，分支 `sync/v4.14-protocol-and-config`，提交 `d7d1492`）**：全 `--workspace` `cargo check --locked -j2` 绿（含 `qaqh-gpui-shell` 与 `qaqh-gpui`）；`python3 scripts/check-capabilities.py` 绿（`protocol_rev=5`、12 个 `ControlRequest` 域、`bridge.rs` 462 行）；28 个 `.rs` 文件 token 重写、6 个 CRLF 文件行尾逐字保持；`store.rs` 补 `routing_to_protocol`/`routing_to_profile` 双向逐字段搬运（后端 `ModelSelectionOptions` 的 `provider_routing` 字段，禁止静默置 `None`）；`qaqh-gpui` 主仓 6 个未提交文件本轮未触碰。**存量红/未验范围**：`../qaqh-gpui` HEAD（`e4939ff`）本身相对后端 `v4.13` 已缺 `provider_routing` 填充（其主仓未提交改动正在补同一块），本切片按最小补齐；GPUI 仅做编译与能力门禁，**未跑 `cargo test` 与 GUI 实机**（宪法 #13 如实登记）；Windows 交叉 `check` 未验（`aws-lc-sys` 环境限制，`P8-2` 已登记）。 |
| `P8-4` 合并 `qaqh-llm` + 拆空物理删除 `qaqh-types` | 🟡 已实施待合入（单类型收敛 1 项越界上报） | `c4bf546c`（结构）+ `cec14cc9`（单类型可落地部分）+ `3b0a69e5`（>1000 行守卫） | 20 → 18 | `cargo metadata` = **18**；`crates/qaqh-types`/`qaqh-gate`/`mutil-ai` 三目录物理消失，`crates/qaqh-llm` 由二者整目录 `git mv` 合成（gate `src/types.rs` → `src/gateway.rs` 避同名）；`qaqh-types` 17 模块归位：`platform`/`policy`/`provider`(含 `ProviderUsage`)/`image_store` → **`qaqh-config`**、`execution_contract`/`tool_def`/`tool_payload`/`tool_mode` → **`qaqh-tool-core`**、`session` → **`qaqh-session::meta`**、`arg`/`code_delta` → **`qaqh-tools`**、`context_usage` → **`qaqh-engine`**、`message` → **`qaqh-llm`**，`memory.rs`（连同 3 处死 `memory_usage_estimate`）与 `state.rs` 物理删除；`security-audit/` 归档 `docs/history/mutil-ai-security-audit/`。**门禁实测**：幽灵引用（Cargo.toml/CI + `*.rs` crate 路径 token）**0** 命中；`qaqh-gate.log`/`"qaqh_gate`/`stored_reasoning_kind`/`memory_usage_estimate`/`MemoryUsageEstimate` **0** 命中；死 `ts-rs` 全仓 **0** 命中；`qaqh-llm.log` 在 `daemon/main.rs:82` 与 `v3_bridge/fs.rs:270`、`qaqh_llm` 前缀在 `main.rs:35`、`target: "qaqh_llm::provider_classify"` 在 `engine/provider_stream.rs:340`；`forbid(unsafe_code)` 在 `qaqh-llm/src/lib.rs:1`；`qaqh-config --no-default-features` 依赖树零 `reqwest\|tokio\|regex\|base64\|windows`；`qaqh-protocol`/`qaqh-transport` 零 `serde_json`/`iroh`；`RUSTFLAGS=-D warnings cargo check --workspace --lib --bins` 绿、`--all-targets` 绿（仅存量 test-only `dead_code`）；`qaqh-llm` 测试 **414 条（411 绿 + 3 条既有 `--ignored` 性能对比）= 零丢失且净增 2**（`main` 基线实测 `mutil-ai` 249 + `qaqh-gate` 173 = 422，spec 的 426 把 `docs/security-audit/poc.rs` 里 13 个从不编译的 `#[test]` 计入，详见 ADR-0058 §六.6）；`qaqh-config`+`qaqh-tool-core`+`qaqh-session` **231** 绿、`qaqh-sandbox`+`qaqh-engine` **216** 绿、`qaqh-daemon --test-threads=1` **105/105** 绿；**千行守则**：`gateway.rs` 660（←669）、`types.rs` 1181（←1193）净减，`chat_sdk` 1249（←1250）/`messages_sdk` 1676（=）/`sdk_common` 1062（←1063）全部 ≤0，新增生产文件最大为 `qaqh-llm/src/lib.rs` 183 行（<600）；`qaqh-tools` 477 绿 / **1 红**（`resource_guard_tests::linux_exec_child_raises_oom_score_adj_without_root`，harness 继承 `oom_score_adj=600` 无 `CAP_SYS_RESOURCE`，`main` 同条件同样红，存量）；姐妹仓 `../qaqh-gpui-wt-v4.14` 全 `--workspace` `cargo check` **rc=0**（`Cargo.lock` 仅随 `qaqh-types` 消失与 `qaqh-config` 依赖面变化），`QAQH_BACKEND_DIR=../qaqh-wt-v4.14 python3 scripts/check-capabilities.py` 绿（`protocol_rev=5`/12 域/`bridge.rs` 462 行）。**偏离披露（详见 ADR-0058 §六）**：①`ProviderUsage` 落 `qaqh-config/src/provider.rs` 而非 `qaqh-llm`（否则 `qaqh-session` 须反依赖模型网关，与本 spec §2.1.3 自列依赖集冲突）；②**`Message`/`ContentBlock` 双词汇未合并**（`Part` 携带 `provider_state`/`NativeToolCall`/`ServerToolItem`/`ImageUrl`，`ContentBlock` 携带 `ToolOutputPayload`/`ImageRef`；合并需同改入库 JSON + `engine` 110 处 + 四适配器约 1 万行 wire 语义）→ **按 §4 越界条件 #1 上报裁决，未声明达成**；③`StreamEvent`/`RequestContext`/`RetryPolicy` 三对经复核属不同层（非重复 DTO），已按模块路径消歧；④**测试下限 426 → 建议修正 412**（同上算术证据）。**已做**：`ReasoningKind` 单源到 `message`、物理删除 `stored_reasoning_kind` 与 5 处调用点、`static TEST_RT` 两处改 `#[tokio::test(flavor = "multi_thread")]`、删 `qaqh-tool-core` 存量死依赖 `log`。 |
| `P8-5` `v4.14` 终检、`4.14.0` 封板与合入 | 🟡 已实施待合入（交付物已落，勾选待 Reviewer 签 `GO`） | `69cffb6f`（封板：版本位 + Windows 目标依赖）+ `b6c3c83a`（ADR/台账回写） | 18 (`== 18`) | **§2 权威脚本逐条实测**：静态门禁 §2.1–§2.6 全绿（22 陈旧路径不存在、活跃 crate **18**、幽灵引用/死 `ts-rs`/协议禁词 **0** 命中、ALPN `b"qaqh-ringing/3"` 在位且 `protocol_rev=5`、`qaqh-config --no-default-features` 依赖树零 `reqwest/tokio/regex/base64/windows`、`qaqh-tool-core` 零重依赖、7 处内层 `forbid(unsafe_code)`、12 核心 DTO `count == 1`、`turn_engine/` **952** 行 / `LoopEffect` **9** / `TurnEngine` **6** 字段、未登记 prod `thread::sleep` **0**、`#[ignore]` 4→4 与 `#[allow(dead_code)]` 19→19 只减不增）；`RUSTFLAGS="-D warnings" cargo check --workspace --lib --bins` **0 告警**、`--all-targets` 绿（仅存量 test-only `dead_code`：tools 3 / subagent 2）；`qaqh-llm` **414** 测、`qaqh-engine --lib` **181** 测、16-crate 矩阵 **1567 绿 / 1 环境红 / 4 ignored**、`qaqh-engine` 全 target **201 绿**、`qaqh-daemon --bin` **105 绿**、`shell_lock_tests` 1 绿、`cross_root_isolation` 1 绿；**版本位** `4.14.0` + `cargo update --workspace`（锁漂移仅 17 个工作区 crate 版本行，第三方零漂移）；**协议指纹** `PROTOCOL_REV = 5` / `PROTOCOL_FINGERPRINT = e635ee73…f059cb4d`（全值见 ADR-0058 §七.2）。**本切片修复的真实缺陷（红→绿）**：`P8-4` 迁 `platform.rs` 入 `qaqh-config` 时漏带 `windows-sys` 目标依赖 → `x86_64-pc-windows-msvc` 下 `qaqh-config`（no-default）与 `qaqh-sandbox` E0433 ×2，补齐后 9 个 crate 交叉 `check` 全绿（`qaqh-session` 仍死在 `libsqlite3-sys` build script，属宿主缺 MSVC C 工具链）。**双仓预验**：`qaqh-gpui-wt-v4.14` 对 `../qaqh-wt-v4.14` 快照 `cargo check --locked -j2 --workspace` **exit 0 / 0 警告** + `check-capabilities.py` PASS（`protocol_rev=5, domains=12, bridge.rs=462`），随后 path 依赖回指 `../qaqh-backend/crates/...`（回指后 `--locked` 必红，最终复跑交合入后）。**待裁决 3 项**：①`Message`/`ContentBlock` 合并越界（ADR-0058 §六.4）②测试下限 426→412（§六.6）③`handoff_ends_the_turn_…` 在 17-crate 单命令矩阵中 2/2 红、单跑 3/3 绿（谓词 `idle_with_turns` 可命中起跑前窗口，ADR-0058 §七.7）。**未验**：Windows 实机运行/真窗口联调、`../qaqh-gpui` 正式目录合入后 `--locked` 复跑。**Reviewer `r1` 单方复核（ADR-0058 §八，`868a1cd9`）**：独立复跑 §2 全脚本——静态门禁全绿、`RUSTFLAGS=-D warnings` 0 告警、16-crate **1567/1/4**、`qaqh-engine` **201 绿**、`qaqh-daemon` **105 绿**、单命令 17-crate 修复后 **1768/1/4**（唯一红仍为 `oom_score_adj` 环境红）；已批准修复 `idle_with_turns` 谓词（编排红→绿）与 `P8-1` 台账行 4 处竖线转义；跨仓修复姐妹仓锁漂移 `windows-sys 0.61.2`（GPUI `2172c74`）；`-ge 426` 按裁决保持原样、登记为已知红；`Message`/`ContentBlock` 另立 `v4.15`；`AGENTS.md` **未签批**、双仓**未合入**（待第三方模型三审）。新发现未修：`qaqh-session tests/owner_thread_budget.rs::dropped_owners_reclaim_their_pump_tasks` 负载敏感红（与 `main` 逐字节同源、单跑 3/3 绿） |
