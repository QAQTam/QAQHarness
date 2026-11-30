# SPEC: P7-4 — `v4.13` 收官验收、版本 `4.13.0` 递增与双仓同步封板

> **所属阶段**：`v4.13` 第 5 棒（收官） · **前置要求**：`P7-0` / `P7-1` / `P7-2` / `P7-3` 全部在 `../qaqh-wt-v4.13` 绿灯提交 · **下游交付**：`v4.14`（Crate 机构大合并与去黑话改名）
> **工作区**：`../qaqh-wt-v4.13`（分支 `refactor/v4.13-single-bus-dedup-and-turn-trunk`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §五 `P7-4` · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.2 · **架构 ADR**：[ADR-0056](../../../adr/0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md)

---

## 1. 本切片职责（仅做收口、同步与终检，严禁塞新功能）

1. **版本递增与锁同步**：
   - 根 `Cargo.toml` `[workspace.package]` `version = "4.12.0"` → `"4.13.0"`，执行 `cargo update --workspace` 刷新本仓 `Cargo.lock`（零第三方依赖漂移）；
   - 记录 `P7-2` 后 `qaqh-ringing-v3` 构建期生成的 `PROTOCOL_REV`（`3`）与 `PROTOCOL_FINGERPRINT` 真值；
   - 合入 `main` 后同窗刷新姐妹仓 `../qaqh-gpui/Cargo.lock`，并验证 `python3 ../qaqh-gpui/scripts/check-capabilities.py` 与 `cargo check --locked -j2 --manifest-path ../qaqh-gpui/Cargo.toml -p qaqh-gpui-wire -p qaqh-gpui-session` 全绿。
2. **文档与 ADR 状态诚实回写（宪法 #10/#13）**：
   - [ADR-0056](../../../adr/0056-v4-13-single-event-bus-poll-purge-dto-dedup-and-turn-trunk.md)：状态更新为 `已采纳并实施（v4.13 P7-0..P7-4）`，勾选落地清单并补记实测数据（`turn_engine/` 精确非测试行数、`ALLOW-POLL` 登记清单、测试通过数、新旧指纹、未验范围）；
   - [docs/adr/README.md](../../../adr/README.md)：同步刷新 `0056` 状态列；
   - [V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §九：回填 `P7-0`–`P7-4` 全部精确 SHA 与备注。
3. **跨平台编译抽检**：
   - 若宿主机已安装 `x86_64-pc-windows-msvc` target，执行 `cargo check --target x86_64-pc-windows-msvc -p qaqh-process-tools -p qaqh-tool-core -p qaqh-oauth-core --locked -j2` 并如实登记结果与未验范围（Windows 实机运行仍为未验）。
4. **交付强模型 Reviewer 签发 `GO` 后合入**：
   - 严禁自审自合；由 Reviewer 按 §2 终极脚本与 [审阅手册 §四.2](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) 核验签发 `GO` 后 `--no-ff` 合入 `main`，移除 `../qaqh-wt-v4.13` worktree。

---

## 2. 终极机器验收脚本（`P7-4` 与 Reviewer 共用，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 物理删除断言
test ! -e crates/qaqh-daemon/src/v3_bridge/projector.rs
test ! -e crates/qaqh-tool-core/src/model_tool_plan.rs

# 2. 11 个核心领域 DTO 唯一定义（count == 1）
for sym in TodoItemView TodoListSnapshot WorktreeView InterAgentEnvelope InterAgentDelivery ToolError UsageInfo GoalStatus PermissionGrantScope InputPurpose ExecSessionState; do
  count=$(rg -n "^pub (struct|enum) ${sym}\b" crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**' | wc -l)
  test "$count" -eq 1 || { echo "DUPLICATE OR MISSING SYMBOL: $sym (count=$count)"; exit 1; }
done

# 3. 禁词、轮询与树干隔离扫描
! rg -n 'native-tool-plan|ModelToolPlan|warn_stale_running|is_control_plane_tool|ensure_projector|ProjectorTasks' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n '"handoff"|"set_title"|"session_title"|"ask"|"ask_user"|"<widget-state>"|MAX_TURN_RETRIES' \
  crates/qaqh-agent-runtime/src/turn_engine/

# 4. v3-ci 源码与依赖树红线
! rg -n 'axum_server|RINGING_V2|/ringing/v2|/control/v1|/marketplace/v1|v2_stream|qaqh-contract-export' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n 'axum_server|RINGING_V2|v2_stream|serde_json|skip_serializing_if|serde\([^)]*(tag|flatten|untagged|alias)|legacy_|compat_' \
  crates/qaqh-core-vocab crates/qaqh-ringing-v3 crates/qaqh-v3-transport/src \
  crates/qaqh-daemon/src/v3_server crates/qaqh-client/src/v3
for crate in qaqh-core-vocab qaqh-ringing-v3 qaqh-v3-transport; do
  ! cargo tree --locked -p "$crate" -e normal,build | rg 'serde_json|iroh'
done
! cargo tree --locked -p qaqh-daemon -e normal,build | rg 'iroh'

# 5. 生产代码零未登记 thread::sleep + turn_engine 体积红线 + 上帝文件零增长
python3 - <<'EOF'
import os, re, subprocess

# 5a. 未登记 prod thread::sleep 检查
sleep_bad = []
for root, _, files in os.walk("crates"):
    if any(ex in root for ex in ("qaqh-ffi", "qaqh-harmony-napi", "/tests", "/examples", "security-audit")):
        continue
    for fn in sorted(files):
        if not fn.endswith(".rs") or "test" in fn or fn == "fixture.rs":
            continue
        p = os.path.join(root, fn)
        lines = open(p, encoding="utf-8").read().splitlines()
        prod_end = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
        for i in range(prod_end):
            if "thread::sleep" in lines[i]:
                prev = lines[i - 1] if i > 0 else ""
                if "ALLOW-POLL:" not in lines[i] and "ALLOW-POLL:" not in prev:
                    sleep_bad.append(f"{p}:{i+1}")
assert not sleep_bad, f"unregistered prod thread::sleep: {sleep_bad}"

# 5b. turn_engine/ 体积与 LoopEffect 变体上限
trunk = "crates/qaqh-agent-runtime/src/turn_engine"
total = 0
for root, _, files in os.walk(trunk):
    for fn in sorted(files):
        if not fn.endswith(".rs") or "test" in fn:
            continue
        p = os.path.join(root, fn)
        lines = open(p, encoding="utf-8").read().splitlines()
        prod = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
        assert prod < 450, f"trunk file too large: {p} = {prod}"
        total += prod
print(f"turn_engine prod lines = {total}")
assert total <= 1500, f"turn_engine exceeds 1500 lines: {total}"

# 5c. 上帝文件零增长 & 新增文件 < 600 行
def prod_lines(text: str) -> int:
    lines = text.splitlines()
    return next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))

for p in subprocess.check_output(["git", "diff", "--diff-filter=M", "--name-only", "main..HEAD", "--", "crates/"]).decode().splitlines():
    if not p.endswith(".rs") or "test" in p: continue
    before = prod_lines(subprocess.check_output(["git", "show", f"main:{p}"]).decode())
    after = prod_lines(open(p, encoding="utf-8").read())
    if before > 1000:
        assert after <= before, f"GOD FILE GREW: {p} ({before} -> {after})"
for p in subprocess.check_output(["git", "diff", "--diff-filter=A", "--name-only", "main..HEAD", "--", "crates/"]).decode().splitlines():
    if not p.endswith(".rs") or "test" in p: continue
    after = prod_lines(open(p, encoding="utf-8").read())
    assert after < 600, f"NEW FILE >= 600 PROD LINES: {p} ({after})"
print("PASS: sleep / turn_engine / god-file gates")
EOF

# 6. 全仓零告警编译 + 核心测试全绿
! git diff main..HEAD -- crates/ | rg '^\+.*#\[ignore|^\+.*#\[allow\(dead_code'
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-v3-transport \
  -p qaqh-tool-core -p qaqh-session -p qaqh-agent-runtime -p qaqh-runtime \
  -p qaqh-workspace -p qaqh-gitx -p qaqh-gate -p qaqh-oauth-core -p qaqh-subagent
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --lib shell_lock_tests -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture

# 7. 版本位与主仓干净
rg -n '^version = "4\.13\.0"' Cargo.toml
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```
