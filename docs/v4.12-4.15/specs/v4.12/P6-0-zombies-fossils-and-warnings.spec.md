# SPEC: P6-0 — 物理清扫僵尸 Crate、V2 化石与存量告警归零

> **所属阶段**：`v4.12` 第 1 棒 · **前置要求**：`v4.11` 已合入 `main @ 5738e310` · **下游交付**：`P6-1` → `P6-2` → `P6-3` → `P6-4`
> **工作区**：独立平级 worktree `../qaqh-wt-v4.12`（分支 `refactor/v4.12-async-service-and-demolish-v2-ghost`，**严禁改主仓 `main`**，全仓禁用 `git checkout`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §四 `P6-0` · **架构 ADR**：[ADR-0054](../../../adr/0054-v4-12-async-service-and-v2-ghost-demolition.md)

---

## 1. 勘察基线（2026-11-30 `main @ 5738e310` 实测）

### 1.1 待物理删除目标

| 类别 | 精确路径 | 现状 |
|---|---|---|
| 僵尸 PTC crate（workspace exclude） | `crates/qaqh-ptc-core/`、`crates/qaqh-ptc-bun/`、`crates/qaqh-ptc-sdk/`、`crates/qaqh-ptc-tools/` | 根 `Cargo.toml:48-51` exclude，全仓活跃 crate 0 引用 |
| 独立实验 PoC crate | `crates/qaqh-ptc-qjs/` | 未纳入根 `Cargo.toml`，含独立 `Cargo.lock`；git 历史已留存，移出 `crates/`（物理删除） |
| 根 `Cargo.toml` 死条目 | `Cargo.toml:47` `"crates/qaqh-import"` 及 `:48-51` `"crates/qaqh-ptc-*"` | `crates/qaqh-import` 已不存在，清理过期 exclude（**保留 `qaqh-ffi` 与 `qaqh-harmony-napi`**） |
| V2 金标准化石 | `docs/api-surface/`（8.2 MiB：`v4.0`/`v4.1`/`v4.2`） | 旧 V2 TS 导出物，无活跃消费端；物理删除并正式关闭 ADR-0050 TS 重生成待办 |

### 1.2 全仓存量 21 条编译/Manifest 告警清单（实测必清零）

| Crate | 条数 | 精确位置与符号 | 处理口径 |
|---|---|---|---|
| `qaqh-file-tools` | 12 | `apply_patch.rs:74`（`ApplyPatchOutput.{model_text,first_path,diff}`）、`apply_patch.rs:311`（`DESCRIPTION`）、`copy_range.rs:373`（`CopyRangeOutput.{model_text,diff}`）、`edit/handler.rs:288`（`legacy_parse_error`）、`file_glob.rs:62`（`GlobOutput::{stop_note,model_text,display_summary}`）、`file_mutate.rs:207`（`WriteOutput.{model_text,diff}`）、`file_mutate.rs:546`（`DeleteOutput.diff`）、`grep_tool.rs:92,112`（`GrepOutput.lines` 与 `{stop_note,model_text,display_summary}`）、`journal.rs:382`（`export_patches`）、`read_image/mod.rs:173,180`（`ReadImageOutput.model_text` 与 `summary_text`） | **先确认是否有非测试调用者**；确为 v4.9 退役后的死字段/死函数 → **物理删除**（严禁用 `#[allow(dead_code)]` 盖盖子！） |
| `qaqh-workspace` | 4 | `web.rs:37`（`WebFetchOutput`）、`summary_text`、`to_envelope_value` / `to_envelope_string`（2 处） | 物理删除死结构与死方法，同步删对应孤儿构造代码 |
| `qaqh-subagent` | 3 | 2 处 `summary_text` 死方法 + `Cargo.toml:13` 未使用依赖 `qaqh-workspace` | 物理删除死方法与 `Cargo.toml` 冗余依赖 |
| `qaqh-runtime` | 1 | `registry/mod.rs`（或子模块）`ensure_loaded_in_tree` 未使用方法 | 物理删除死方法 |
| `qaqh-gitx` | 1 | `Cargo.toml:15` 未使用依赖 `qaqh-workspace` | 从 `Cargo.toml` 移除冗余依赖 |

> 注意：`crates/qaqh-subagent/Cargo.toml` 与 `crates/qaqh-gitx/Cargo.toml` 删依赖后，须刷新 `Cargo.lock` 保持 `--locked` 绿灯。

---

## 2. 小模型防歪红线（Anti-Drift Guardrails）

1. **严禁 `#[allow(dead_code)]` / `#[allow(unused)]` 掩盖告警**：本切片目标就是物理清剿 v4.9/v4.10 遗留死代码，加 `#[allow(...)]` 视为作弊，Reviewer 一律 `NO-GO`。
2. **严禁触碰 `qaqh-ffi` / `qaqh-harmony-napi`**：根 `Cargo.toml` `exclude` 必须保留这两行（27.0.0 Mobile 回归窗口使用）。
3. **严禁顺手改 `qaqh-core-vocab` 或 `qaqh-ringing-v3`**：保持 `PROTOCOL_REV = 2` 与封板指纹 `345f5823...128d` 零变化。
4. **删除字段前核对 `#[derive(Serialize)]` 或单测消费**：若某输出 struct 的死字段在 `#[cfg(test)]` 里被断言但生产零读取，核实该测试属于旧 v1 信封残留后一并清理（禁止把生产代码删成空壳，也禁止把正常测试断言弱化成 `is_ok()`）。
5. **检查文档/脚本是否引用 `docs/api-surface/`**：删除前用 `rg 'docs/api-surface|api-surface' crates/ scripts/ .github/` 核实无活跃 CI/测试依赖；若历史 ADR 文本提到它，**不要改历史 ADR**。
6. **上帝文件零增长**：触及的任何 `> 1,000` 行生产文件净行数必须 `<= 0`（本切片为纯删代码，应为净负）。

---

## 3. 允许修改白名单

- 根 `Cargo.toml`、`Cargo.lock`
- 物理删除：`crates/qaqh-ptc-core/`、`crates/qaqh-ptc-bun/`、`crates/qaqh-ptc-sdk/`、`crates/qaqh-ptc-tools/`、`crates/qaqh-ptc-qjs/`、`docs/api-surface/`
- `crates/qaqh-file-tools/src/**`
- `crates/qaqh-workspace/src/**`
- `crates/qaqh-subagent/{Cargo.toml, src/**}`
- `crates/qaqh-gitx/Cargo.toml`
- `crates/qaqh-runtime/src/registry/**`
- `docs/adr/0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md`（仅在收口表「TS 导出重生成」行注明由 ADR-0054 `P6-0` 正式随 V2 化石退役关闭）
- `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md`（仅回填 §九 `P6-0` 台账行）

---

## 4. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 物理清零断言
for p in crates/qaqh-import crates/qaqh-ptc-core crates/qaqh-ptc-bun \
         crates/qaqh-ptc-sdk crates/qaqh-ptc-tools crates/qaqh-ptc-qjs docs/api-surface; do
  test ! -e "$p" || { echo "STILL EXISTS: $p"; exit 1; }
done

# 2. 禁止新增 #[allow(dead_code)] 掩盖
! git diff main..HEAD -- 'crates/' | rg '^\+.*#\[allow\(dead_code|^\+.*#\[allow\(unused'

# 3. 零告警全仓编译 + 触及 crate 回归测试
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-file-tools -p qaqh-workspace -p qaqh-subagent -p qaqh-gitx
cargo test --locked -j2 -p qaqh-runtime --lib

# 4. v3-ci 静态门禁原样复跑
! rg -n 'axum_server|RINGING_V2|v2_stream|serde_json|skip_serializing_if|serde\([^)]*(tag|flatten|untagged|alias)|legacy_|compat_' \
  crates/qaqh-core-vocab crates/qaqh-ringing-v3 crates/qaqh-v3-transport/src \
  crates/qaqh-daemon/src/v3_server crates/qaqh-client/src/v3

# 5. 主仓干净核验
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```

---

## 5. Reviewer 速审卡片（低成本验收）

大模型 Reviewer 仅需核查 4 项即可签发 `GO / NO-GO`：
1. `git diff --stat main..HEAD` 确认仅触及白名单且大额净删；
2. 确认无新增 `#[allow(dead_code)]` / `#[allow(unused)]`；
3. 确认根 `Cargo.toml` 保留了 `qaqh-ffi` / `qaqh-harmony-napi` 且 `qaqh-core-vocab` / `qaqh-ringing-v3` 零改动；
4. 复跑 §4 的 `RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins` 与单测，核实 `0 warnings` 且提交含 `Co-Authored-By`。
