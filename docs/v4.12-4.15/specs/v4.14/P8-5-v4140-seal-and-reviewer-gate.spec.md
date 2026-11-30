# SPEC: P8-5 — `v4.14` 权威终极收官验收、版本 `4.14.0` 递增、`AGENTS.md` 修宪与双仓同步封板

> **所属阶段**：`v4.14` 第 6 棒（收官 · r2 修订定稿） · **前置要求**：`P8-0`–`P8-4` 全部在 `../qaqh-wt-v4.14` 绿灯提交（活跃 crate = 18），`../qaqh-gpui-wt-v4.14` 已完成全部同步 · **下游交付**：`v4.15`（六维硬标准测试铁闸与 `27.0.0` 准入）
> **权威声明**：本文件 §2 为 `v4.14` 验收与强模型 Reviewer 裁决的**唯一权威脚本**（取代旧总蓝图 [V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §六草案脚本）。
> **工作区**：`../qaqh-wt-v4.14`（分支 `refactor/v4.14-crate-consolidation-and-rename`）+ 姐妹仓 `../qaqh-gpui-wt-v4.14`（分支 `sync/v4.14-protocol-and-config`）
> **执行蓝图**：[V4_14_EXECUTION_PLAN.md](../../V4_14_EXECUTION_PLAN.md) · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.3 · **架构 ADR**：[ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)

---

## 1. 本切片职责（仅做收口、修宪草案、双仓预验与终检，严禁塞新功能）

1. **版本递增与锁同步**：
   - 根 `Cargo.toml` `[workspace.package]` `version` 递增至 **`"4.14.0"`**，执行 `cargo update --workspace` 刷新本仓 `Cargo.lock`（零第三方依赖漂移）；
   - 记录 `crates/qaqh-protocol` 构建期生成的 `PROTOCOL_REV = 5` 与精确 `PROTOCOL_FINGERPRINT`（64 位 hex 真值）。
2. **`AGENTS.md` 修宪草案（已获所有者批准纳入本切片，待所有者终审签批）**：
   - 将 [AGENTS.md](../../../../AGENTS.md) 第 6、7 条中已改名的 `qaqh-ringing-v3` / `qaqh-ringing-v3/` 路径更新为 `qaqh-protocol` / `qaqh-protocol/`（不改动任何宪法实质条文，显式注明「经所有者于 `v4.14 P8-5` 终审签批」）。
3. **文档与 ADR 状态诚实回写（宪法 #10/#13）**：
   - [ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)：状态更新为 `已采纳并实施（v4.14 P8-0..P8-5）`，勾选落地清单并补记实测数据（18 个最终 crate 清单、`qaqh-llm` 精确测试数、`qaqh-engine` 精确测试数、`turn_engine/` 行数与变体/字段数、`PROTOCOL_REV = 5` 新指纹、未验范围）；
   - [docs/adr/README.md](../../../adr/README.md)：同步刷新 `0058` 状态列；
   - [V4_14_EXECUTION_PLAN.md](../../V4_14_EXECUTION_PLAN.md) §七 与 [V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §九：回填 `P8-0`–`P8-5` 全部精确 SHA 与备注（并同步 [V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.3 引用至本文件 §2 权威脚本及 GPUI `--workspace` 口径）。
4. **签发 `GO` 前的姐妹仓全 workspace 预验（P1-2）**：
   - **严禁等到合入 `main` 后才验 GPUI**！在交 Reviewer 签 `GO` 前，必须在 `../qaqh-gpui-wt-v4.14` 针对 `../qaqh-wt-v4.14` 的精确快照完成全 `--workspace` 编译与 `check-capabilities.py` 验真，同时确认分支内 `Cargo.toml` 正式 path 仍干净指向 `../qaqh-backend/crates/{qaqh-client,qaqh-protocol,qaqh-transport,qaqh-config}`（不残留任何 `qaqh-wt-v4.14` 临时路径）。
5. **跨平台编译抽检（诚实登记未验范围）**：
   - 若宿主机已安装 `x86_64-pc-windows-msvc` target，对不依赖 MSVC C 工具链的纯 Rust Windows 相关 crate（`qaqh-sandbox`、`sbx-cli`、`qaqh-config --no-default-features`、`qaqh-protocol`、`qaqh-transport`）跑交叉 `check` 并登记结果；Windows 实机运行与真窗口联调按宪法 #13 如实记入未验范围。
6. **交付强模型 Reviewer 签发 `GO` 后合入**：
   - 严禁自审自合；由 Reviewer 亲手复跑 §2 终极脚本、核验 GPUI 全 `--workspace` 绿灯并由所有者签批 `AGENTS.md` 修宪后，执行双仓同窗 `--no-ff` 合入 `main`，刷新 `../qaqh-gpui/Cargo.lock` 复跑最终 `--locked` 验真，最后移除两个临时 worktree。

---

## 2. 权威终极机器验收脚本（`P8-5` 与 Reviewer 共用，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 22 个被合并/改名/物理删除路径断言（全部必须不存在；34 - 22 + 6 新建 = 18）
for p in crates/qaqh-types crates/mutil-ai crates/qaqh-gate \
         crates/qaqh-ringing-v3 crates/qaqh-core-vocab crates/qaqh-v3-transport \
         crates/qaqh-ringing-runtime crates/qaqh-marketplace \
         crates/qaqh-oauth-core crates/qaqh-siwc crates/qaqh-dsaccount \
         crates/sbx-win crates/qaqh-memwatch crates/qaqh-profile crates/qaqh-hooks \
         crates/qaqh-runtime crates/qaqh-agent-runtime \
         crates/qaqh-workspace crates/qaqh-file-tools crates/qaqh-process-tools \
         crates/qaqh-pty crates/qaqh-permission; do
  test ! -e "$p" || { echo "STALE PATH STILL EXISTS: $p"; exit 1; }
done
test -d docs/history/mutil-ai-security-audit

# 2. 活跃 workspace crate 数精确等于 18
active_crates=$(cargo metadata --no-deps --format-version 1 | python3 -c "import sys,json; print(len(json.load(sys.stdin)['packages']))")
echo "active workspace crates = $active_crates"
test "$active_crates" -eq 18

# 3. 幽灵引用与死化石门禁（收窄为 Cargo.toml/CI 依赖与 Rust crate 路径 token，保留对外 UA / [qaqh-hooks: ...] / qaqh-pty: / ALPN）
! rg -n '\b(qaqh-(types|gate|ringing-v3|core-vocab|v3-transport|ringing-runtime|marketplace|oauth-core|siwc|dsaccount|memwatch|profile|hooks|runtime|agent-runtime|workspace|file-tools|process-tools|pty|permission)|mutil-ai|sbx-win)\b' \
  Cargo.toml crates/*/Cargo.toml .github/workflows/v3-ci.yml \
  --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n '\b(?:use|extern crate)\s+(?:qaqh_(?:types|gate|ringing_v3|core_vocab|v3_transport|ringing_runtime|marketplace|oauth_core|siwc|dsaccount|memwatch|profile|hooks|runtime|agent_runtime|workspace|file_tools|process_tools|pty|permission)|mutil_ai|sbx_win)\b|\b(?:qaqh_(?:types|gate|ringing_v3|core_vocab|v3_transport|ringing_runtime|marketplace|oauth_core|siwc|dsaccount|memwatch|profile|hooks|runtime|agent_runtime|workspace|file_tools|process_tools|pty|permission)|mutil_ai|sbx_win)::' \
  crates/ --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n 'qaqh-gate\.log|"qaqh_gate|stored_reasoning_kind|memory_usage_estimate|MemoryUsageEstimate' \
  crates/ --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n 'ts[-_]rs' Cargo.toml crates/*/Cargo.toml crates/ \
  --glob '*.toml' --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'

# 4. 协议层、传输层、轻量 config 与纯契约 tool-core 依赖红线 + ALPN 豁免断言
! rg -n 'axum_server|RINGING_V2|/ringing/v2|/control/v1|/marketplace/v1|v2_stream|qaqh-contract-export' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n 'axum_server|RINGING_V2|v2_stream|serde_json|skip_serializing_if|serde\([^)]*(tag|flatten|untagged|alias)|legacy_|compat_' \
  crates/qaqh-protocol crates/qaqh-transport/src crates/qaqh-daemon/src/v3_server crates/qaqh-client/src/v3
rg -n 'b"qaqh-ringing/3"' crates/qaqh-protocol/src/lib.rs
test "$(tr -d '[:space:]' < crates/qaqh-protocol/protocol_rev.txt)" = "5"

for crate in qaqh-protocol qaqh-transport; do
  ! cargo tree --locked -p "$crate" -e normal,build | rg 'serde_json|iroh'
done
! cargo tree --locked -p qaqh-daemon -e normal,build | rg 'iroh'
cargo check --locked -j2 -p qaqh-config --no-default-features
! cargo tree --locked -p qaqh-config --no-default-features -e normal,build | rg '\b(reqwest|tokio|regex|base64|windows)\b'
! cargo tree --locked -p qaqh-tool-core | rg '\b(qaqh-tools|qaqh-engine|qaqh-daemon|rusqlite|reqwest|rmcp|iroh)\b'
! cargo tree --locked -p qaqh-sandbox | rg '\bqaqh-tools\b'
! cargo tree --locked -p qaqh-config | rg '\bqaqh-tools\b'

# 5. 安全等级不降级（forbid(unsafe_code) 内层守护）
rg -n 'forbid\(unsafe_code\)' \
  crates/qaqh-auth/src/lib.rs \
  crates/qaqh-llm/src/lib.rs \
  crates/qaqh-protocol/src/lib.rs \
  crates/qaqh-daemon/src/main.rs \
  crates/qaqh-engine/src/turn_engine/mod.rs \
  crates/qaqh-tools/src/permission/mod.rs \
  crates/qaqh-tools/src/workspace/mod.rs

# 6. 12 核心 DTO 唯一定义（新增 SubagentTerminalKind）+ turn_engine/ 全量防膨胀 + 零未登记 prod thread::sleep
for sym in TodoItemView TodoListSnapshot WorktreeView InterAgentEnvelope InterAgentDelivery ToolError UsageInfo GoalStatus PermissionGrantScope InputPurpose ExecSessionState SubagentTerminalKind; do
  count=$(rg -n "^pub (struct|enum) ${sym}\b" crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**' | wc -l)
  test "$count" -eq 1 || { echo "DUPLICATE OR MISSING SYMBOL: $sym (count=$count)"; exit 1; }
done

! rg -n '"handoff"|"set_title"|"session_title"|"ask"|"ask_user"|"<widget-state>"|MAX_TURN_RETRIES|is_control_plane_tool' \
  crates/qaqh-engine/src/turn_engine/
! rg -n '\buse crate::(registry|service|actors|shell)\b' crates/qaqh-engine/src/turn_engine/
! rg -n 'pub (mod|use) .*(agent_catalog|subagent_supervisor|AgentPath)' crates/qaqh-engine/src/lib.rs

python3 - <<'EOF'
import os, re, subprocess

# 6a. 未登记 prod thread::sleep 检查
bad = []
for root, _, files in os.walk("crates"):
    if any(ex in root for ex in ("qaqh-ffi", "qaqh-harmony-napi", "/tests", "/examples")):
        continue
    for fn in sorted(files):
        if not fn.endswith(".rs") or "test" in fn or fn == "fixture.rs": continue
        p = os.path.join(root, fn)
        lines = open(p, encoding="utf-8").read().splitlines()
        prod_end = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
        for i in range(prod_end):
            if "thread::sleep" in lines[i]:
                prev = lines[i - 1] if i > 0 else ""
                if "ALLOW-POLL:" not in lines[i] and "ALLOW-POLL:" not in prev:
                    bad.append(f"{p}:{i+1}")
assert not bad, f"unregistered prod thread::sleep: {bad}"

# 6b. turn_engine/ 非测试行数 <= 1500、单文件 < 450、LoopEffect <= 9、TurnEngine <= 8
trunk = "crates/qaqh-engine/src/turn_engine"
total = 0
for root, _, files in os.walk(trunk):
    for fn in sorted(files):
        if not fn.endswith(".rs") or "test" in fn: continue
        p = os.path.join(root, fn)
        lines = open(p, encoding="utf-8").read().splitlines()
        prod = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
        assert prod < 450, f"trunk file >= 450: {p} = {prod}"
        total += prod
print(f"qaqh-engine/src/turn_engine prod lines = {total}")
assert total <= 1500

effect_src = open(os.path.join(trunk, "effect.rs"), encoding="utf-8").read()
m = re.search(r"pub enum LoopEffect\s*\{(.*?)\n\}", effect_src, re.S)
assert m, "LoopEffect not found"
variants = [l for l in m.group(1).splitlines() if re.match(r"^\s+[A-Z]\w*", l)]
print(f"LoopEffect variants = {len(variants)}")
assert len(variants) <= 9

state_path = os.path.join(trunk, "engine.rs") if os.path.exists(os.path.join(trunk, "engine.rs")) else os.path.join(trunk, "driver.rs")
state_src = open(state_path, encoding="utf-8").read()
m2 = re.search(r"pub struct TurnEngine[^{]*\{(.*?)\n\}", state_src, re.S)
if m2:
    fields = [l for l in m2.group(1).splitlines() if re.match(r"^\s+(?:pub(?:\([^)]*\))?\s+)?[a-z_]\w*\s*:", l)]
    print(f"TurnEngine fields = {len(fields)}")
    assert len(fields) <= 8

# 6c. #[ignore] 与 #[allow(dead_code)] 总量只减不增（避免 rename 相似度 <50% 误报）
def count_pat(ref: str, pat: str) -> int:
    out = subprocess.run(["git", "grep", "-E", pat, ref, "--", "crates/", ":(exclude)crates/qaqh-ffi", ":(exclude)crates/qaqh-harmony-napi"], capture_output=True, text=True)
    return len(out.stdout.splitlines()) if out.returncode == 0 else 0

for label, pat in [("#[ignore]", r"#\[ignore"), ("#[allow(dead_code)]", r"#\[allow\(dead_code")]:
    before = count_pat("main", pat)
    after = count_pat("HEAD", pat)
    print(f"{label}: main={before} -> HEAD={after}")
    assert after <= before, f"{label} increased: {before} -> {after}"
print("PASS: sleep / turn_engine / ignore & dead_code budget gates")
EOF

# 7. 全仓零告警编译与全量测试（含 qaqh-llm >= 426 与 qaqh-engine lib >= 169 精确下限）
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets

llm_tests=$(cargo test --locked -j2 -p qaqh-llm -- --list 2>/dev/null | rg ': test$' | wc -l)
echo "qaqh-llm test count = $llm_tests"
test "$llm_tests" -ge 426
engine_lib_tests=$(cargo test --locked -j2 -p qaqh-engine --lib -- --list 2>/dev/null | rg ': test$' | wc -l)
echo "qaqh-engine lib test count = $engine_lib_tests"
test "$engine_lib_tests" -ge 169

cargo test --locked -j2 -p qaqh-protocol -p qaqh-transport -p qaqh-client \
  -p qaqh-config -p qaqh-auth -p qaqh-llm -p qaqh-tool-core -p qaqh-sandbox \
  -p qaqh-tools -p qaqh-gitx -p qaqh-mcp -p qaqh-skills -p qaqh-subagent \
  -p qaqh-session -p qaqh-engine -p qaqh-acp -p sbx-cli
cargo test --locked -j2 -p qaqh-engine --lib shell_lock_tests -- --test-threads=1
cargo test --locked -j2 -p qaqh-engine --test cross_root_isolation -- --nocapture
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

# 8. 版本位、主仓与当前 worktree 双干净
rg -n '^version = "4\.14\.0"' Cargo.toml
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```

> **签发 `GO` 前（以及合入 `main` 后）姐妹仓全 workspace 验真**：
> ```bash
> python3 ../qaqh-gpui-wt-v4.14/scripts/check-capabilities.py
> CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target cargo check --locked -j2 \
>   --manifest-path ../qaqh-gpui-wt-v4.14/Cargo.toml --workspace
> ```
> *（合入 `main` 后对 `../qaqh-gpui` 正式主目录以同款两条命令再复跑一次，确保 `Cargo.lock` 与 `../qaqh-backend/crates/*` 路径 100% 闭环。）*
