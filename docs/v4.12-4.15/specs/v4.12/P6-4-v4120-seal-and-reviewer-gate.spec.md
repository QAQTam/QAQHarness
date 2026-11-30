# SPEC: P6-4 — `v4.12` 收官验收、版本 `4.12.0` 递增与双仓锁同步封板

> **所属阶段**：`v4.12` 第 5 棒（收官） · **前置要求**：`P6-0` / `P6-1` / `P6-2` / `P6-3` 全部在 `../qaqh-wt-v4.12` 绿灯提交 · **下游交付**：`v4.13`（拆 `projector.rs` 二道泵 + 清 `sleep` + Loop 树干剥权）
> **工作区**：`../qaqh-wt-v4.12`（分支 `refactor/v4.12-async-service-and-demolish-v2-ghost`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §四 `P6-4` · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) · **架构 ADR**：[ADR-0054](../../../adr/0054-v4-12-async-service-and-v2-ghost-demolition.md)

---

## 1. 本切片职责（仅做收口与终检，严禁塞新功能）

1. **版本递增与锁同步**：
   - 根 `Cargo.toml:85` `version = "4.11.0"` → `"4.12.0"`，刷新本仓 `Cargo.lock`；
   - 确认 `qaqh-core-vocab` / `qaqh-ringing-v3` 全程零改动，`PROTOCOL_REV = 2` 与 `PROTOCOL_FINGERPRINT = 345f5823...128d` 保持不变；
   - 核验姐妹仓 `../qaqh-gpui`：在 `v4.12` 合入 `main` 后，刷新 `../qaqh-gpui/Cargo.lock`（因 path 依赖版本号随动至 `4.12.0`）并验证 `check-capabilities.py` 与 `cargo check --locked -p qaqh-gpui-wire` 全绿（**若在合入前执行，注意勿污染 `../qaqh-gpui` 的 `main`，可按惯例单建小提交或同窗同步**）。
2. **文档与 ADR 状态诚实回写（宪法 #10/#13）**：
   - [ADR-0054](../../../adr/0054-v4-12-async-service-and-v2-ghost-demolition.md)：状态更新为 `已采纳并实施（v4.12 P6-0..P6-4）`，勾选落地清单并补记实测数据（删行数、`service.rs` 前后行数、测试通过数、未验范围）；
   - [docs/adr/README.md](../../../adr/README.md)：同步刷新 `0054` 状态列；
   - [V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §九：回填 `P6-0`–`P6-4` 全部状态与提交 SHA。
3. **跨平台编译抽检（吸取 v4.11 教训）**：
   - 如有 `x86_64-pc-windows-msvc` target，额外跑一次 `cargo check --target x86_64-pc-windows-msvc -p qaqh-process-tools -p qaqh-tool-core --locked -j2`；无则诚实登记未跑（**严禁在文档里声称 Linux check 覆盖了 Windows `cfg(windows)`**）。
4. **交付 Reviewer 签发 `GO` 后再合入**：
   - 严禁自说自话合入 `main`；由大模型 Reviewer 按 §3 速审包复跑终检签发 `GO`；
   - `GO` 后执行 `--no-ff` 合入 `main`，清理 `../qaqh-wt-v4.12` worktree，遵守宪法 #17 `Co-Authored-By` 署名。

---

## 2. 终极机器验收脚本（`P6-4` 与 Reviewer 共用，必须全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 全部物理删除目标归零
for p in crates/qaqh-ringing crates/qaqh-import crates/qaqh-ptc-core crates/qaqh-ptc-bun \
         crates/qaqh-ptc-sdk crates/qaqh-ptc-tools crates/qaqh-ptc-qjs \
         crates/qaqh-tool-core/src/async_rt.rs crates/qaqh-runtime/src/ringing \
         crates/qaqh-runtime/src/service/handlers crates/qaqh-runtime/src/service/command.rs \
         crates/qaqh-runtime/src/service/params.rs crates/qaqh-ringing-runtime/src/attachment.rs \
         docs/api-surface; do
  test ! -e "$p" || { echo "STILL EXISTS: $p"; exit 1; }
done

# 2. v4.12 零幽灵与零跳床静态扫描（豁免 workspace exclude 的 mobile FFI 与 v3 Cargo.toml 禁用清单注释）
! rg -nP 'qaqh[-_]ringing(?![-_a-zA-Z0-9/])|RingingCommand|RingingWorkerCommandEnvelope|RingingV2SyncResult|service_methods::|RealBackend::blocking|json_call\(|block_on_host|fallback_runtime|static FALLBACK' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**' --glob '!crates/qaqh-ringing-v3/Cargo.toml'

# 3. 逐字复跑 .github/workflows/v3-ci.yml 两道源码红线 + 依赖树红线
! rg -n 'axum_server|RINGING_V2|/ringing/v2|/control/v1|/marketplace/v1|v2_stream|qaqh-contract-export' \
  crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n 'axum_server|RINGING_V2|v2_stream|serde_json|skip_serializing_if|serde\([^)]*(tag|flatten|untagged|alias)|legacy_|compat_' \
  crates/qaqh-core-vocab crates/qaqh-ringing-v3 crates/qaqh-v3-transport/src \
  crates/qaqh-daemon/src/v3_server crates/qaqh-client/src/v3
for crate in qaqh-core-vocab qaqh-ringing-v3 qaqh-v3-transport; do
  ! cargo tree --locked -p "$crate" -e normal,build | rg 'serde_json|iroh'
done
! cargo tree --locked -p qaqh-daemon -e normal,build | rg 'iroh'

# 4. 宪法 #8 上帝文件零增长 & 新增文件 < 600 行 & 禁止 #[ignore] / #[allow(dead_code)]
! git diff main..HEAD -- 'crates/' | rg '^\+.*#\[ignore|^\+.*#\[allow\(dead_code'
python3 - <<'EOF'
import subprocess

def prod_lines(text: str) -> int:
    lines = text.splitlines()
    return next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))

# 既有 > 1000 行生产文件不得净增长
changed = subprocess.check_output(["git", "diff", "--diff-filter=M", "--name-only", "main..HEAD", "--", "crates/"]).decode().splitlines()
for p in changed:
    if not p.endswith(".rs") or "test" in p:
        continue
    before = prod_lines(subprocess.check_output(["git", "show", f"main:{p}"]).decode())
    after = prod_lines(open(p).read())
    if before > 1000:
        assert after <= before, f"GOD FILE GREW: {p} ({before} -> {after})"
        print(f"god-file ok: {p} ({before} -> {after}, delta {after - before})")

# 新增生产文件 < 600 行
added = subprocess.check_output(["git", "diff", "--diff-filter=A", "--name-only", "main..HEAD", "--", "crates/"]).decode().splitlines()
for p in added:
    if not p.endswith(".rs") or "test" in p:
        continue
    after = prod_lines(open(p).read())
    assert after < 600, f"NEW FILE >= 600 PROD LINES: {p} ({after})"
print("god-file & new-file gates PASSED")
EOF

# 5. 全仓零告警编译 + 核心测试套件
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-v3-transport -p qaqh-tool-core -p qaqh-session -p qaqh-agent-runtime -p qaqh-runtime
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --lib shell_lock_tests -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture

# 6. 版本位与主仓干净核验
rg -n '^version = "4\.12\.0"' Cargo.toml
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```

---

## 3. 大模型 Reviewer 极简终审包（把审阅成本压到最低）

Reviewer 收到 `P6-4` handoff 后，按以下 **5 步（无需逐行通读几千行机械改名）** 即可完成高置信度 `GO / NO-GO` 裁决：

1. **一键跑 §2 终极脚本**：所有删目录、禁词、`v3-ci.yml`、上帝文件、`< 600` 行、`0 warnings`、核心测试一次性由机器证真；
2. **查 3 个结构要害**：
   - `crates/qaqh-runtime/src/actors/command.rs`：`InternalSessionCommand` 是否仅含单会话变体且无 `AgentPath` / `serde(tag = "type")`；
   - `crates/qaqh-runtime/src/service.rs` `delete_session`：是否已脱锁 `.await` `flush()` 且保持屏障语义；
   - `rg -n 'spawn_blocking' crates/qaqh-daemon/src/v3_bridge/`：是否仅限纯阻塞叶子 I/O，无换皮 `blocking` 包装；
3. **查集成测试无退水**：`git diff main..HEAD -- crates/qaqh-runtime/tests/` 快速扫一遍 `assert*`，确认原 7 份测试断言全部保真；
4. **查语义承接无丢失**：抽查 `service/accounts/`（`sync_dsaccount_catalog_best_effort` 仍在）、`service/providers/`（CAS `expected_revision` 仍在）、`v3_bridge/config_account.rs`（`redact` 脱敏仍在）；
5. **查提交与双仓同步**：`git log --format="%h %s%n%b" main..HEAD` 确认 `Co-Authored-By` 规范、ADR-0054 与台账回写诚实，合入后同步 `../qaqh-gpui/Cargo.lock` 并跑 `check-capabilities.py` + `cargo check --locked -p qaqh-gpui-wire`。
