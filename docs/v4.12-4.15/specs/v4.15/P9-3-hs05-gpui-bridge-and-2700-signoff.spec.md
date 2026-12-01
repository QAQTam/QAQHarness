# SPEC: P9-3 — `HS-05`（跨仓 GPUI 联动门禁）、签发 `27.0.0` 准入报告与 `4.15.0` 封板合入

> **所属阶段**：`v4.15` Phase B 第 4 棒（`v4.12`–`v4.15` 改革链终极收官） · **前置要求**：后端 `M0`/`M1`/`L0`/`P9-0`/`P9-1`/`P9-2` 全部在 `../qaqh-wt-v4.15` 绿灯提交，且前端 `M2`/`M3` 已在 `../qaqh-gpui-wt-v4.15` 绿灯提交 · **下游交付**：`27.0.0-alpha.1`（[ADR-0053](../../../adr/0053-agent-teammate-peer-model.md) + PTC / Code Mode v2 + Mobile）正式开工绿灯
> **权威声明**：本文件 §2 为 `v4.15` 终极验收与强模型 Reviewer 裁决的**唯一权威脚本**（取代旧总蓝图 [V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §七草案脚本）。
> **工作区**：`../qaqh-wt-v4.15`（分支 `feat/v4.15-hard-standard-and-memory`）+ 姐妹仓 `../qaqh-gpui-wt-v4.15`（分支 `perf/v4.15-gpui-memory-and-render`）
> **执行蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.4

---

## 1. 本切片职责（仅做跨仓联动门禁、准入报告、版本递增与双仓终检，严禁塞新功能）

1. **落地 `HS-05` 跨仓前端联动脚本（`scripts/hard-standard-gpui-bridge.sh`）**：
   - 支持环境变量 `QAQH_BACKEND_DIR`（默认当前仓根）与 `QAQH_GPUI_DIR`（默认 `../qaqh-gpui`），便于在合入前对 `../qaqh-gpui-wt-v4.15` 只读快照验真、合入后对正式 `../qaqh-gpui` 闭环复跑；
   - 联动执行 4 道硬检查：
     1. `QAQH_BACKEND_DIR="$BACKEND" python3 "$GPUI/scripts/check-capabilities.py"`（校验 `protocol_rev >= 5`、12 域、零旧 crate 幽灵引用）；
     2. `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target cargo check --locked -j2 --manifest-path "$GPUI/Cargo.toml" --workspace`（全 workspace 零错误、零告警）；
     3. `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target cargo test --locked -j2 --manifest-path "$GPUI/Cargo.toml" -p qaqh-gpui-wire -p qaqh-gpui-render -p qaqh-gpui-session`（含 `M2`/`M3` 全部内存滑窗、`SharedBlobCache`、`output_tail`、零连坐重绘与 `qaqh-gpui-wire` 交付语义测试）；
     4. **真实跨进程握手联通烟测**：启动当前编译的 `qaqh-daemon`（独立临时 `QAQH_DATA_DIR`）并用 `qaqh-client` / `qaqh-gpui-wire` 完成一次真实 UDS/Pipe 握手 + `SystemRequest::Ping` / `Status` + 优雅停机（零残留进程）。
2. **版本位递增与锁文件同步**：
   - 根 `Cargo.toml` `[workspace.package]` `version` 由 `"4.14.0"` 递增至 **`"4.15.0"`**，执行 `cargo update --workspace` 刷新后端 `Cargo.lock`（第三方依赖零非预期漂移，仅含 `M1` 已审过的 `mimalloc`）；
   - 同步刷新 `../qaqh-gpui-wt-v4.15/Cargo.lock`（确认其 `Cargo.toml` 4 条后端 path 仍干净指向 `../qaqh-backend/crates/{qaqh-client,qaqh-protocol,qaqh-transport,qaqh-config}`，不残留 `qaqh-wt-v4.15` 临时路径）。
3. **签发 `27.0.0` 准入报告（`docs/v4.12-4.15/PRE_27_0_0_SIGN_OFF.md`）**：
   - 逐项汇录机器实测证据（绝不估算、绝不抄旧数）：
     - `HS-01`–`HS-06` 精确通过数与零告警结果；
     - `M0`–`M3` 实测数据（`/dev/ptmx == 0`、100h 加速老化峰值 `RssAnon + VmSwap` 与后 800 轮斜率、32 MiB 泄洪 RSS 增量、前端滑窗与 `SharedBlobCache` 单测、`L-01` 实测毫秒数）；
     - `L0` 收口数据（`qaqh-llm` 单一 `Message` 定义与精确测试数 `>= 412`）；
     - 活跃 crate 清单（`== 18`）、`turn_engine/` 非测试行数与 `LoopEffect`/`TurnEngine` 指标、`PROTOCOL_REV` 与 64 位 hex `PROTOCOL_FINGERPRINT` 真值；
     - **宪法 #13 未验范围诚实清单**（如 Windows 实机/真窗口人工目视、`M4 Part B/C` 延后项状态）。
4. **ADR 与台账诚实回写（宪法 #10/#13）**：
   - [ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)：状态更新为 `已采纳并实施（M0–M3 与 HS-03 老化门禁落地于 v4.15；M4 Part B/C 维持延后至 27.0 稳定期）`；
   - `ADR-0060`（`L0` 产出的单消息模型 ADR）：状态更新为 `已采纳并实施`；
   - [docs/adr/README.md](../../../adr/README.md)：同步 `0057`、`0058`（补注 `L0` 收口）、`0060` 状态；
   - [V4_13_1_MEMORY_AND_RENDER_PLAN.md](../../V4_13_1_MEMORY_AND_RENDER_PLAN.md) §五、[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) §五、[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §九：全部回填精确提交 SHA。
5. **交强模型 Reviewer 亲手复跑签 `GO` 后双仓同窗 `--no-ff` 合入 `main`**：
   - 严禁自审自合；合入后对 `../qaqh-gpui` 正式主目录复跑一次 `scripts/hard-standard-gpui-bridge.sh` 闭环，再移除两个临时 worktree。

---

## 2. 权威终极机器验收脚本（`P9-3` 与强模型 Reviewer 共用，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. HS-01 全套静态铁闸（含 18 crate、协议纯净、turn_engine 防膨胀、ADR-0055 注释、M0/M1 内存红线、L0 唯一 Message、上帝文件零增长）
bash scripts/hard-standard-static.sh --base main

# 2. 全仓零告警编译
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets

# 3. 测试基线守卫（L0 后 qaqh-llm >= 412，qaqh-engine --lib >= 169）
llm_tests=$(cargo test --locked -j2 -p qaqh-llm -- --list 2>/dev/null | rg ': test$' | wc -l)
echo "qaqh-llm test count = $llm_tests"
test "$llm_tests" -ge 412
engine_lib_tests=$(cargo test --locked -j2 -p qaqh-engine --lib -- --list 2>/dev/null | rg ': test$' | wc -l)
echo "qaqh-engine lib test count = $engine_lib_tests"
test "$engine_lib_tests" -ge 169

# 4. HS-02 / HS-04 / HS-03（含 100h 老化与 32MiB 泄洪）/ HS-06 全套硬标准套件
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::e2e:: -- --test-threads=1
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::faults:: -- --test-threads=1
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::concurrency:: -- --test-threads=1 --nocapture
cargo test --locked -j2 -p qaqh-engine --test hard_standard_extensibility -- --nocapture

# 5. 全量后端回归（核心 crate + 空载并发隔离 + daemon 全套不变量）
cargo test --locked -j2 -p qaqh-protocol -p qaqh-transport -p qaqh-client \
  -p qaqh-config -p qaqh-auth -p qaqh-llm -p qaqh-tool-core -p qaqh-sandbox \
  -p qaqh-tools -p qaqh-gitx -p qaqh-mcp -p qaqh-skills -p qaqh-subagent \
  -p qaqh-session -p qaqh-engine -p qaqh-acp -p sbx-cli
cargo test --locked -j2 -p qaqh-engine --lib shell_lock_tests -- --test-threads=1
cargo test --locked -j2 -p qaqh-engine --test cross_root_isolation -- --nocapture
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

# 6. HS-05 跨仓前端联动（签 GO 前对快照验真；合入 main 后对正式 ../qaqh-gpui 复跑闭环）
bash scripts/hard-standard-gpui-bridge.sh

# 7. 版本位、准入报告与双工作树干净
rg -n '^version = "4\.15\.0"' Cargo.toml
test -f docs/v4.12-4.15/PRE_27_0_0_SIGN_OFF.md
! rg -n 'continue-on-error:\s*true|paths-ignore' .github/workflows/ci.yml
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```

---

## 3. 允许修改白名单

- 后端仓（`../qaqh-wt-v4.15`）：
  - 新增：`scripts/hard-standard-gpui-bridge.sh`、`docs/v4.12-4.15/PRE_27_0_0_SIGN_OFF.md`
  - 修改：根 `Cargo.toml`、`Cargo.lock`、`docs/adr/0057-*.md`、`docs/adr/0058-*.md`、`docs/adr/0060-*.md`、`docs/adr/README.md`、`docs/v4.12-4.15/{V4_13_1_MEMORY_AND_RENDER_PLAN.md,V4_15_EXECUTION_PLAN.md,V4_12_TO_V4_15_REFORM_PLAN.md}`
- 前端仓（`../qaqh-gpui-wt-v4.15`）：
  - `Cargo.lock`（同步 `4.15.0` 版本位）及 `M2`/`M3` 已完成代码

---

## 4. 越界停机条件

1. `HS-01`–`HS-06` 任一维度红灯或需临时加 `#[ignore]` 绕过 → **立即停机**，严禁带病签发 `27.0.0` 准入。
2. `../qaqh-gpui-wt-v4.15/Cargo.toml` 残留临时 worktree 路径（未回指 `../qaqh-backend/crates/...`）或 `../qaqh-gpui` 主仓有未清理冲突 WIP → **立即停机**，待清理干净后方可执行双仓合入。
