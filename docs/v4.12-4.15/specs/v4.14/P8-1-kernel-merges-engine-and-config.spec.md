# SPEC: P8-1 — 内核两合（`qaqh-engine` 平铺合并 `runtime`/`agent-runtime`/`memwatch` + `qaqh-config` 吸收 `profile`/`hooks`/`qaqh-types::config`）

> **所属阶段**：`v4.14` 第 2 棒（r2 修订定稿） · **前置要求**：`P8-0` 已在 `../qaqh-wt-v4.14` 绿灯提交（活跃 crate = 29） · **下游交付**：`P8-2`（工具域收拢 `qaqh-tools`）
> **执行蓝图**：[V4_14_EXECUTION_PLAN.md](../../V4_14_EXECUTION_PLAN.md) · **架构 ADR**：[ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)

---

## 1. 勘察基线（`main @ 417e12f6` 实测）

| 源 Crate | 文件数 | 生产行 | fan-in | 现存消费者 | 归宿 |
|---|---:|---:|---:|---|---|
| `qaqh-runtime` | 40 | 10,698 | 1 | `qaqh-daemon` | `crates/qaqh-engine/`（平铺，lib 49+ 测 + 8 集成 target） |
| `qaqh-agent-runtime` | 51 | 10,466 | 2 | `qaqh-runtime`、`qaqh-daemon` | `crates/qaqh-engine/`（平铺，保留 `src/turn_engine/` 隔离目录，120 测） |
| `qaqh-memwatch` | 1 | 580 | 1 | `qaqh-runtime` | `crates/qaqh-engine/src/memwatch.rs`（删死 `ts-rs`） |
| `qaqh-config` | 8 | 1,907 | 7 | 多 crate | `crates/qaqh-config/`（原地吸收并建立 feature 分层） |
| `qaqh-profile` | 6 | 778 | 5 | `qaqh-config`、`qaqh-acp`、`qaqh-agent-runtime`、`qaqh-runtime`、`qaqh-daemon`（+ 姐妹仓 `../qaqh-gpui`） | `crates/qaqh-config/src/profile/`（删死 `ts-rs`） |
| `qaqh-hooks` | 9 | 1,870 | 3 | `qaqh-config`、`qaqh-types`（仅 `config.rs:54`）、`qaqh-agent-runtime` | `crates/qaqh-config/src/hooks/` |

**前置拆雷事实（二审实码核实）**：
1. **防循环依赖**：`crates/qaqh-types/src/config.rs:54` 含 `pub hooks: Option<qaqh_hooks::HookEventsConfig>`，且全仓仅被 `qaqh-config`、`qaqh-runtime/src/service.rs:801` 与 `qaqh-daemon` 消费。本切片必须同步将 `qaqh-types/src/config.rs` 迁入 `qaqh-config/src/persistent.rs` 并从 `qaqh-types/Cargo.toml` 移除 `qaqh-hooks`，彻底打断循环依赖。
2. **轻量模式精确模块依赖**：
   - `qaqh-hooks/src/matcher.rs:2` 直接依赖 `regex::Regex`（`config.rs`/`event.rs`/`result.rs` 均不依赖 `matcher`）；
   - `qaqh-config/src/config.rs:2,491` 硬依赖 `crate::secrets::SecretStore` 与 `crate::watch::publish`（`tokio`）；`dto.rs` 与 `mcp_import.rs` 均依赖 `crate::config::Config`；`secrets.rs` 在 Windows 依赖 `windows`（DPAPI）；
   - `qaqh-acp` 仅消费 `ProfilesDocument` 与 `ModelSelection`；`../qaqh-gpui` 仅消费 `profile::*` / `ConfigDto` / `ConfigPatch` / `resolve_model_selection`，均不消费 `qaqh_config::Config`。
3. **`unsafe_code` lint 冲突**：`qaqh-agent-runtime` 为 `forbid(unsafe_code)`，而 `qaqh-runtime` 与 `qaqh-memwatch` 为 `deny(unsafe_code)` 并带真实 `#[allow(unsafe_code)]`。`qaqh-engine` 根用 `deny`，原 `qaqh-agent-runtime` 全部模块（特别是 `turn_engine/mod.rs`）在内层保留 `#![cfg_attr(not(test), forbid(unsafe_code))]`。
4. **保留对外可见字面量（所有者已拍板）**：`hooks/runner.rs:243` 与 `hooks/event.rs:268` 的 `[qaqh-hooks: output/payload truncated]` 保持不变。

---

## 2. 冻结目标架构

### 2.1 `qaqh-config` 吸收 `qaqh-profile`、`qaqh-hooks` 与 `qaqh-types/src/config.rs`（-2 crate）

#### 强制模块 → Feature 归属表（编译器可验证）

| 模块路径 | Feature 归属 | 依赖面 |
|---|---|---|
| `profile/{mod,dto,model,presets,resolver,store}.rs` | **常驻（`default-features = false`）** | `serde`、`serde_json`、`toml`、`thiserror`、`log`、`tempfile`、`qaqh-types`（`P8-4` 消除） |
| `persistent.rs`（原 `qaqh-types/src/config.rs`） | **常驻（`default-features = false`）** | `serde`、`toml`、`tempfile`、`crate::hooks::HookEventsConfig` |
| `hooks/{mod,config,event,result}.rs` | **常驻（`default-features = false`）** | `serde`、`serde_json`、`std`（零 `regex`/`tokio`/`reqwest`） |
| `error.rs`、`resource_guard.rs` | **常驻（`default-features = false`）** | `serde`、`thiserror` |
| `config.rs`、`dto.rs`、`mcp_import.rs` | **`runtime`（`default = ["runtime"]`）** | `secrets`、`watch` |
| `secrets.rs` | **`runtime`（`default = ["runtime"]`）** | `base64`、`[target.'cfg(windows)'] windows`（设 `optional = true` 并挂入 `runtime`） |
| `watch.rs` | **`runtime`（`default = ["runtime"]`）** | `tokio` |
| `hooks/{matcher,discovery,dispatcher,runner,trust}.rs` | **`runtime`（`default = ["runtime"]`）** | `regex`、`tokio`、`reqwest`、`sha2`、`hex`、`chrono` |

- `crates/qaqh-config/Cargo.toml`：
  - `default = ["runtime"]`
  - `runtime = ["dep:tokio", "dep:reqwest", "dep:regex", "dep:base64", "dep:windows"]`（`windows` 在 `[target.'cfg(windows)'.dependencies]` 中标记 `optional = true`）
  - 彻底删除 `qaqh-profile` 遗留的死 `ts-rs` 依赖与 `#[cfg_attr(feature = "ts", ...)]` 属性；
- `crates/qaqh-acp/Cargo.toml`：改为 `qaqh-config = { path = "../qaqh-config", default-features = false }`（并删 `qaqh-profile`）；
- `crates/qaqh-types/{Cargo.toml,src/lib.rs}`：删除 `pub mod config;` 与 `qaqh-hooks` 依赖；
- **物理删除**：`crates/qaqh-profile/`、`crates/qaqh-hooks/`、`crates/qaqh-types/src/config.rs`。

### 2.2 新建 `crates/qaqh-engine/` 平铺合并 `qaqh-runtime` + `qaqh-agent-runtime` + `qaqh-memwatch`（-2 crate）
- **冻结平铺布局**：实码已核查 `qaqh-runtime/src/` 与 `qaqh-agent-runtime/src/` 除 `lib.rs` 外**零同名文件**；统一平铺在 `crates/qaqh-engine/src/` 下（含 `src/turn_engine/`、`src/memwatch.rs`），使 `turn_engine/reducer.rs` 等既有 `crate::context_manager` 等上千处路径零机械重写；
- **`unsafe_code` 不降级**：
  - `crates/qaqh-engine/src/lib.rs` 顶部 `#![cfg_attr(not(test), deny(unsafe_code))]`；
  - `crates/qaqh-engine/src/turn_engine/mod.rs` 及所有原 `qaqh-agent-runtime` 模块文件头显式写 `#![cfg_attr(not(test), forbid(unsafe_code))]`；
- **死 `ts-rs` 清理**：`crates/qaqh-engine/Cargo.toml` 与 `memwatch.rs` 彻底清除 `ts-rs` 依赖、`ts` feature 与属性；
- **ADR-0053 边界守护**：`agent_catalog` 与 `subagent_supervisor` 保持 `mod`（`pub(crate)` 内部可见），`crates/qaqh-engine/src/lib.rs` 禁止以 `pub mod` 或 `pub use` 新增导出 `agent_catalog`、`subagent_supervisor`、`AgentPath`；
- **完整测试随迁**：完整迁移 `qaqh-runtime/tests/**` 与 `qaqh-agent-runtime/tests/**` 所有集成测试，精确 lib 单测数 `>= 169`（原 `agent-runtime` 120 + `runtime` 49）；
- 更新 `qaqh-daemon` 依赖 `qaqh-engine`，更新 `.github/workflows/v3-ci.yml` 中 `shell_lock_tests` 指向 `qaqh-engine`；
- **物理删除**：`crates/qaqh-runtime/`、`crates/qaqh-agent-runtime/`、`crates/qaqh-memwatch/`。

### 2.3 根 `Cargo.toml` 与 `Cargo.lock`
- 活跃 crate 29 → **25**；`cargo update --workspace` 同步锁文件。

---

## 3. 允许修改白名单

- 根 `Cargo.toml`、`Cargo.lock`、`.github/workflows/v3-ci.yml`
- 新建：`crates/qaqh-engine/**`
- 物理删除：`crates/qaqh-runtime/`、`crates/qaqh-agent-runtime/`、`crates/qaqh-memwatch/`、`crates/qaqh-profile/`、`crates/qaqh-hooks/`、`crates/qaqh-types/src/config.rs`
- 修改：`crates/qaqh-config/**`、`crates/qaqh-types/{Cargo.toml,src/lib.rs}`、`crates/qaqh-acp/{Cargo.toml,src/**}`、`crates/qaqh-daemon/{Cargo.toml,src/**}`
- 台账回填：`docs/v4.12-4.15/V4_14_EXECUTION_PLAN.md`（仅 §七 `P8-1` 行）

---

## 4. 越界停机条件

1. `qaqh-config --no-default-features` 编译失败，或依赖树拉入 `reqwest` / `tokio` / `regex` / `base64` / `windows`；
2. `crates/qaqh-engine/src/turn_engine/` 非测试行数 `> 1,500`、任一文件 `>= 450`、`LoopEffect` 变体 `> 9`、`TurnEngine` 字段 `> 8`、丢失 `forbid(unsafe_code)`、引用原 `qaqh-runtime` 模块（`registry`/`service`/`actors`/`shell`）或出现业务禁词；
3. `cross_root_isolation`（`L-01 < 20ms`）、`shell_lock_tests` 失败，或 `qaqh-engine` lib 单测总数 `< 169`。

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

for p in crates/qaqh-runtime crates/qaqh-agent-runtime crates/qaqh-memwatch \
         crates/qaqh-profile crates/qaqh-hooks crates/qaqh-types/src/config.rs; do
  test ! -e "$p"
done

# 幽灵引用门禁（仅扫 Cargo.toml/CI 与 Rust crate 路径 token，保留 [qaqh-hooks: ...] 输出标记）
! rg -n '\bqaqh-(runtime|agent-runtime|memwatch|profile|hooks)\b' \
  Cargo.toml crates/*/Cargo.toml .github/workflows/v3-ci.yml \
  --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n '\b(?:use|extern crate)\s+qaqh_(?:runtime|agent_runtime|memwatch|profile|hooks)\b|\bqaqh_(?:runtime|agent_runtime|memwatch|profile|hooks)::' \
  crates/ --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'

active=$(cargo metadata --no-deps --format-version 1 | python3 -c "import sys,json; print(len(json.load(sys.stdin)['packages']))")
echo "active workspace crates = $active"
test "$active" -eq 25

# qaqh-config 轻量模式零重依赖（含 Windows DPAPI）
cargo check --locked -j2 -p qaqh-config --no-default-features
! cargo tree --locked -p qaqh-config --no-default-features -e normal,build | rg '\b(reqwest|tokio|regex|base64|windows)\b'

# turn_engine/ 完整防膨胀、反向隔离与安全等级红线
rg -n 'forbid\(unsafe_code\)' crates/qaqh-engine/src/turn_engine/mod.rs
! rg -n '"handoff"|"set_title"|"session_title"|"ask"|"ask_user"|"<widget-state>"|MAX_TURN_RETRIES|is_control_plane_tool' \
  crates/qaqh-engine/src/turn_engine/
! rg -n '\buse crate::(registry|service|actors|shell)\b' crates/qaqh-engine/src/turn_engine/
! rg -n 'pub (mod|use) .*(agent_catalog|subagent_supervisor|AgentPath)' crates/qaqh-engine/src/lib.rs

python3 - <<'EOF'
import os, re
trunk = "crates/qaqh-engine/src/turn_engine"
total = 0
for root, _, files in os.walk(trunk):
    for fn in sorted(files):
        if not fn.endswith(".rs") or "test" in fn: continue
        p = os.path.join(root, fn)
        lines = open(p, encoding="utf-8").read().splitlines()
        prod = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
        assert prod < 450, f"trunk file >= 450: {fn} = {prod}"
        total += prod
print(f"qaqh-engine/src/turn_engine prod lines = {total}")
assert total <= 1500

effect_src = open(os.path.join(trunk, "effect.rs"), encoding="utf-8").read()
m = re.search(r"pub enum LoopEffect\s*\{(.*?)\n\}", effect_src, re.S)
assert m, "LoopEffect not found"
variants = [l for l in m.group(1).splitlines() if re.match(r"^\s+[A-Z]\w*", l)]
print(f"LoopEffect variants = {len(variants)}")
assert len(variants) <= 9

state_src = open(os.path.join(trunk, "engine.rs"), encoding="utf-8").read() if os.path.exists(os.path.join(trunk, "engine.rs")) else open(os.path.join(trunk, "driver.rs"), encoding="utf-8").read()
m2 = re.search(r"pub struct TurnEngine[^{]*\{(.*?)\n\}", state_src, re.S)
if m2:
    fields = [l for l in m2.group(1).splitlines() if re.match(r"^\s+(?:pub(?:\([^)]*\))?\s+)?[a-z_]\w*\s*:", l)]
    print(f"TurnEngine fields = {len(fields)}")
    assert len(fields) <= 8
EOF

RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-config -p qaqh-acp
cargo test --locked -j2 -p qaqh-engine --lib
lib_tests=$(cargo test --locked -j2 -p qaqh-engine --lib -- --list 2>/dev/null | rg ': test$' | wc -l)
echo "qaqh-engine lib test count = $lib_tests"
test "$lib_tests" -ge 169
cargo test --locked -j2 -p qaqh-engine --lib shell_lock_tests -- --test-threads=1
cargo test --locked -j2 -p qaqh-engine --test cross_root_isolation -- --nocapture
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```
