# SPEC: P8-4 — 物理合并 `mutil-ai` + `qaqh-gate` → 单类型 `qaqh-llm` 并拆空处决 `qaqh-types`

> **所属阶段**：`v4.14` 第 5 棒（本版本核心攻坚 · r2 修订定稿） · **前置要求**：`P8-3` 已在 `../qaqh-wt-v4.14` 绿灯提交（活跃 crate = 20） · **下游交付**：`P8-5`（`v4.14` 终检、`4.14.0` 封板与合入）
> **执行蓝图**：[V4_14_EXECUTION_PLAN.md](../../V4_14_EXECUTION_PLAN.md) §四 · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.3 · **架构 ADR**：[ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)

---

## 1. 勘察基线（`main @ 417e12f6` 实测）

| 源 Crate | 文件数 | 生产行 | 精确测试基线 | 关键现状 |
|---|---:|---:|---:|---|
| `mutil-ai` | 24 | 14,284 | **253** 核心有效（263 减去 `api_freeze` 4 / `blocking` 1 / `consumer_0_2` 5） | `fan-in = 1`（仅 `qaqh-gate`）；根 `Cargo.toml` 挂独立 `mutil-ai = { version = "0.8.0", path = "crates/mutil-ai" }`；含 `examples/`、`docs/security-audit/` 与未用 `blocking` feature |
| `qaqh-gate` | 16 | 5,593 | **173**（含带参 `#[tokio::test(...)]`） | `fan-in = 1`（`qaqh-engine`）；四端点（`responses_sdk`/`messages_sdk`/`chat_sdk`/`gemini_sdk`）+ `cache_diag` + `usage_semantics` + `tool_parser`；含 `stored_reasoning_kind` 与 `mutil_ai::types` ↔ `qaqh_types` 双套类型翻译 |
| `qaqh-types` | 16 剩余（`P8-1` 已迁走 `config.rs`） | ~2,230 | — | `state.rs` 全仓 0 消费；`memory.rs` 跨 crate 零外部消费（仅 crate 内 `message.rs:7,92,182` 与 `tool_payload.rs:131` 3 处无调用者 `memory_usage_estimate()` 方法，且 [ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md) 不复用）；残留最后一批死 `ts-rs` |

**前置拆雷事实（二审实码核实 + 所有者口径锁定）**：
1. **`memory.rs` 必须连同 3 处死方法一起物理删除（P0-2）**：删除 `qaqh-types/src/memory.rs` 时同步删除 `message.rs`（`Message`/`ContentBlock`）与 `tool_payload.rs`（`ToolOutputPayload`）上无任何外部调用者的 3 处 `memory_usage_estimate()` 方法，避免编译报错。
2. **日志文件名与路由显式冻结（P1-8，所有者拍板）**：
   - `crates/qaqh-daemon/src/main.rs:33` 切为 `record.target().starts_with("qaqh_llm")`，L80 与 `v3_bridge/fs.rs:270` 日志文件名统一改名为 **`qaqh-llm.log`**；
   - `crates/qaqh-engine/src/provider_stream.rs` 切为 `target: "qaqh_llm::provider_classify"`；
   - 显式接受原 `mutil_ai::*` 日志随合并进入 `qaqh_llm::*` 并路由至 `qaqh-llm.log`。
3. **跨仓 GPUI 二次影响（P1-2）**：`../qaqh-gpui/crates/qaqh-gpui-session/src/store.rs:1874` 直接引用了 `profile::model::ModelSelectionOptions`（原 `qaqh-profile` 经 `pub use qaqh_types::...` 转发）。本切片拆空 `qaqh-types` 并将 `provider.rs` 归位 `qaqh-config` 时，必须在 `qaqh-config/src/profile/model.rs` 保持对应路径导出（或同步更新 `../qaqh-gpui-wt-v4.14`）并在本切片内复验 GPUI 全 `--workspace` 编译绿灯。
4. **`mutil-ai` 附属文件处理（P2）**：`crates/mutil-ai/docs/security-audit/` 归档至 `docs/history/mutil-ai-security-audit/`；其余独立发布文件（`examples/`、`AGENTS.md`、`README*.md`、`CHANGELOG.md`、`LICENSE*`、`docs/*.md`）随 `crates/mutil-ai/` 物理删除（许可证与主仓同为 `MIT OR Apache-2.0`）。
5. **双 commit 策略（P1-6）**：本切片必须在 `../qaqh-wt-v4.14` 上拆成 **两笔清晰 commit** 落地，保住 git rename 检测与可审阅性：
   - **Commit 1（纯结构搬迁与拆空 `qaqh-types`）**：`git mv` 拆空并物理删除 `crates/qaqh-types/`（含删 `memory.rs` + 3 处死方法与死 `ts-rs`）+ `git mv` 合并 `mutil-ai` 与 `qaqh-gate` 到 `crates/qaqh-llm/`（本 commit 允许暂保留原转换函数，仅求编译与全部测试 100% 绿）；
   - **Commit 2（单类型收敛与清剿二级翻译）**：在 `crates/qaqh-llm/` 内消灭 `stored_reasoning_kind` 与 `mutil_ai::types` ↔ `qaqh_llm` 双套 `Message`/`ContentBlock`/`ReasoningKind`/`ToolCall`/`StreamEvent` 翻译胶水，将 2 处历史 `static TEST_RT`（原 `gate_test`/`response_stream_limits`）改为标准 `#[tokio::test]`，更新日志 target 为 `qaqh_llm` / `qaqh-llm.log`，全量测试 `>= 426` 绿灯。

---

## 2. 冻结目标架构

### 2.1 拆空并物理删除 `crates/qaqh-types/`（-1 crate）
按 [V4_14_EXECUTION_PLAN.md](../../V4_14_EXECUTION_PLAN.md) §四无环归位表迁入各域（严禁残留 `mod qaqh_types` 兼容壳或死 `ts-rs`）：

1. **归位 `qaqh-config`（常驻 `default-features = false` 轻量层）**：
   - `platform.rs`（含 `[target.'cfg(windows)'] windows-sys`、`[target.'cfg(unix)'] libc`、`dunce`、`chrono`、`tempfile`、`sha2`、`hex`；**不得引入 `tokio`/`reqwest`/`regex`/`base64`/`windows` DPAPI**）
   - `policy.rs`、`provider.rs`（`ModelSelection` 组与 `qaqh-protocol` 保持 ADR-0058 登记的有意分离）、`image_store.rs`
2. **归位 `qaqh-tool-core`**（依赖 `qaqh-protocol` + `qaqh-config[default-features = false]`）：
   - `execution_contract.rs`、`tool_def.rs`、`tool_payload.rs`（同步删除 `L131` 死 `memory_usage_estimate()`）、`tool_mode.rs`
3. **归位 `qaqh-session`**（依赖 `qaqh-protocol` + `qaqh-config[default-features = false]` + `qaqh-tool-core`）：
   - `session.rs` → `crates/qaqh-session/src/meta.rs`
4. **归位 `qaqh-tools`**：
   - `arg.rs`、`code_delta.rs`
5. **归位 `qaqh-engine`**：
   - `context_usage.rs`
6. **归位 `qaqh-llm`**：
   - `api_types.rs`（`ProviderUsage`）、`message.rs`（同步删除 `L7`/`L92`/`L182` 死 `memory_usage_estimate()`，并在 Commit 2 与原 `mutil-ai` 单类型收敛）
7. **物理删除死模块**：
   - `crates/qaqh-types/src/memory.rs`（连同上述 3 处死方法）、`crates/qaqh-types/src/state.rs`
8. **物理删除整个目录**：`crates/qaqh-types/`。

### 2.2 物理合并 `mutil-ai` + `qaqh-gate` → 统一基础设施 `crates/qaqh-llm/`（-1 crate）
- **根 `Cargo.toml` 清理**：
  - 删除 `[workspace.dependencies]` 中 `mutil-ai = { version = "0.8.0", path = "crates/mutil-ai" }`；
  - `members` 新增 `crates/qaqh-llm`，删除 `crates/mutil-ai`、`crates/qaqh-gate`、`crates/qaqh-types`（活跃 crate 20 → **18**）；
- **安全等级**：原 `qaqh-gate` 与 `mutil-ai` 均无生产 `unsafe`，`crates/qaqh-llm/src/lib.rs` 顶部设 `#![cfg_attr(not(test), forbid(unsafe_code))]`；
- **单一核心类型体系（Commit 2 硬红线）**：
  - 严禁把原 `mutil-ai/src/types.rs` 藏进子模块再写 `From<OldMsg> for NewMsg` 来回倒腾；
  - `qaqh-llm` 内部收敛为单一 `ReasoningKind`（物理删除 `stored_reasoning_kind`）、`ErrorKind`、`ProviderUsage`、`Message`/`ContentBlock`/`ToolCall`/`FunctionCall`、`StreamEvent`、`ProviderConfig`、`ProviderKind`、`ResponsesCompat`、`RequestContext`、`RetryPolicy`；
  - 保留全部四端点与核心基础设施子模块，拆除独立发布死代码（`blocking.rs`、`blocking` feature、`examples/`、`tests/{api_freeze,blocking,consumer_0_2}.rs`）；
  - 将 `crates/mutil-ai/docs/security-audit/` 归档至 `docs/history/mutil-ai-security-audit/`；
- **物理删除**：`crates/mutil-ai/`、`crates/qaqh-gate/`。

### 2.3 日志路由、全仓与 GPUI 同步
- `qaqh-engine/src/provider_stream.rs`、`qaqh-daemon/src/main.rs`、`qaqh-daemon/src/v3_bridge/fs.rs` 统一切换至 `qaqh_llm` / `qaqh-llm.log`；
- 更新全部消费 `qaqh-types` / `qaqh-gate` 的活跃 crate 并执行 `cargo update --workspace`；
- 核验 `../qaqh-gpui-wt-v4.14` 全 `--workspace` 编译通过（确认 `profile::model::ModelSelectionOptions` 等路径不断链）。

---

## 3. 允许修改白名单

- 本仓（`../qaqh-wt-v4.14`）：
  - 根 `Cargo.toml`、`Cargo.lock`
  - 新建：`crates/qaqh-llm/**`、`docs/history/mutil-ai-security-audit/**`
  - 物理删除：`crates/qaqh-types/`、`crates/qaqh-gate/`、`crates/mutil-ai/`
  - 修改：全仓消费 `qaqh-types` / `qaqh-gate` 的活跃 crate（`qaqh-config`、`qaqh-auth`、`qaqh-sandbox`、`qaqh-tool-core`、`qaqh-mcp`、`qaqh-subagent`、`qaqh-session`、`qaqh-tools`、`qaqh-engine`、`qaqh-daemon`）
  - 台账回填：`docs/v4.12-4.15/V4_14_EXECUTION_PLAN.md`（仅 §七 `P8-4` 行）
- 姐妹仓（`../qaqh-gpui-wt-v4.14`，仅在需要同步 `profile::model` 导出路径或刷新锁时）：
  - `Cargo.lock`、`crates/**`

---

## 4. 越界停机条件（触发任意一条立即停机上报）

1. 四端点（Responses / Messages / Chat / Gemini）中任一端点的消息/推理/工具块无法收敛为单一类型，被迫保留 `mutil_ai::types` → `qaqh_llm` 二级翻译胶水；
2. 合并后 `qaqh-llm` 测试清单数 `< 426`（精确下限 = 原 `qaqh-gate` 173 + 原 `mutil-ai` 核心有效 253）或新增 `#[ignore]`；
3. `qaqh-config --no-default-features` 或 `qaqh-protocol` / `qaqh-transport` 依赖图出现任何回流重依赖（`reqwest`/`tokio`/`regex`/`base64`/`windows` DPAPI/`serde_json`/`iroh`）；
4. 任一新增生产 `.rs` 文件达到或超过 `600` 行，或既有 `> 1,000` 行生产文件净增行（原 `mutil-ai`/`qaqh-gate` 已超 600 行文件通过 `git mv` 保留且不得净增行）。

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

for p in crates/qaqh-types crates/qaqh-gate crates/mutil-ai; do
  test ! -e "$p"
done
test -d docs/history/mutil-ai-security-audit

# 幽灵引用门禁（Cargo.toml/CI + Rust crate 路径 token + 明确改名的内部日志与已删胶水）
! rg -n '\b(qaqh-(types|gate)|mutil-ai)\b' \
  Cargo.toml crates/*/Cargo.toml .github/workflows/v3-ci.yml \
  --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n '\b(?:use|extern crate)\s+(?:qaqh_(?:types|gate)|mutil_ai)\b|\b(?:qaqh_(?:types|gate)|mutil_ai)::' \
  crates/ --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n 'qaqh-gate\.log|"qaqh_gate|stored_reasoning_kind|memory_usage_estimate|MemoryUsageEstimate' \
  crates/ --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
rg -n 'qaqh-llm\.log' crates/qaqh-daemon/src/main.rs crates/qaqh-daemon/src/v3_bridge/fs.rs
rg -n 'forbid\(unsafe_code\)' crates/qaqh-llm/src/lib.rs

# 死 ts-rs 化石全仓清零
! rg -n 'ts[-_]rs' Cargo.toml crates/*/Cargo.toml crates/ \
  --glob '*.toml' --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'

active=$(cargo metadata --no-deps --format-version 1 | python3 -c "import sys,json; print(len(json.load(sys.stdin)['packages']))")
echo "active workspace crates = $active"
test "$active" -eq 18

# 轻量底座与协议红线不回退
cargo check --locked -j2 -p qaqh-config --no-default-features
! cargo tree --locked -p qaqh-config --no-default-features -e normal,build | rg '\b(reqwest|tokio|regex|base64|windows)\b'
for crate in qaqh-protocol qaqh-transport; do
  ! cargo tree --locked -p "$crate" -e normal,build | rg 'serde_json|iroh'
done

RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets

# qaqh-llm 精确测试基线 >= 426 且全绿
llm_tests=$(cargo test --locked -j2 -p qaqh-llm -- --list 2>/dev/null | rg ': test$' | wc -l)
echo "qaqh-llm test count = $llm_tests"
test "$llm_tests" -ge 426
cargo test --locked -j2 -p qaqh-llm

cargo test --locked -j2 -p qaqh-config -p qaqh-tool-core -p qaqh-sandbox -p qaqh-tools -p qaqh-session -p qaqh-engine
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```

> **姐妹仓同窗复验（必跑，防 `profile::model` 断链）**：
> 在 `../qaqh-gpui-wt-v4.14` 复跑 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target cargo check --locked -j2 --workspace` 与 `python3 scripts/check-capabilities.py`。
