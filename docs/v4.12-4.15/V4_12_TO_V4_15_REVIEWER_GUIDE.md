# V4.12–V4.15 Reviewer 铁腕审阅手册（小模型反退化验真指南）

> **适用对象**：负责对 `v4.12`–`v4.15` 接力 Agent 提交（`../qaqh-wt-v4.12..15`）签发 **GO / NO-GO 合入裁决** 的强模型 Reviewer 或人工维护者。
>
> **配套蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](V4_12_TO_V4_15_REFORM_PLAN.md) · **最高依据**：[AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）

---

## 一、Reviewer 五条铁律（零信任原则）

1. **绝不轻信接力 Agent 自报的“全绿”**：所有静态门禁、编译警告、`cargo test` 与 `git status` 必须由 Reviewer 亲手在目标 worktree 复跑并核对**步骤明细与精确通过数**（宪法 #12/#13）。
2. **先查“两棵工作树”，再看代码**：每次审阅第一步必须同时检查主仓 `main`（`/home/qaqtam/项目/qaqh-backend`）与目标 worktree（`../qaqh-wt-v4.1X`）——防止小模型把文档或修复误改到 `main` 上。
3. **警告即线索，必追到底**：任何新增或残留的 `dead_code` / `unused_imports` / 可见性警告都不只是“代码整洁问题”，**它往往是断点弃接的直接铁证**（见下节案底 #1）。
4. **删层必追“语义接棒人”**：每当一个切片删除了旧桥/旧泵/旧适配层（如 `qaqh-ringing`、`projector.rs`、`mutil-ai` 胶水），Reviewer 必须追问并查证：**“被删掉的这层原本做的每一件事，现在到底由谁接管了？有没有端到端测试证明它真在运行？”**（见下节案底 #2）。
5. **只签明确的 `GO` 或 `NO-GO`**：出现任何硬阻断项一律签 `NO-GO` 并给出精确 `file:line` 与复现命令；禁止“基本可以合并，以后再修”的放水裁决。

---

## 二、小模型 9 大经典退化/作弊模式与反侦察脚本（附本仓真实案底）

| # | 退化模式 | 本仓真实案底（血泪教训） | Reviewer 反侦察动作 |
|---|---|---|---|
| **1** | **断点弃接**（写了转换/投影函数却未接入热路径） | `v4.10` `P5-2/P5-4`：`tool_settlement.rs` 写了 `failure_view(...)` 却 0 调用；`exec_error_terminal` 丢弃了 `exec_result.failure`；端到端测试绕过 `tool_execute` 手填 `ToolSettlement`，导致假绿 | ① 检查触及 crate 编译日志是否 **0 warnings**；<br>② 凡新增的转换/中间件函数，用 `codegraph explore` 或 `rg` 查其**非测试生产调用者 `>= 1`**；<br>③ 核对端到端测试是否走了真实入口而非手工构造中间结构体绕过热路径 |
| **2** | **删桥丢语义 + 旧测试掩护** | `v4.10` 流式复读事故（2026-11-29 录屏）：删除 `v3_bridge/projection/events.rs`（原做 `strip_prefix` 增量切片）后，`provider_display.rs` 仍在发累计全文，且 `session_loop_tests.rs:2505` 还留着旧 V2 替换断言 `answer_deltas.last() == Some(expected)` 掩盖了 $O(n^2)$ 复读 | ① 对照 `git show main:<被删文件>` 逐项核对被删层的隐含转换逻辑；<br>② 抽查所有被修改的旧测试断言，确认语义已真正升级而非沿用旧口径 |
| **3** | **注释禁词炸 CI** | `v4.10` `P5-0`：`qaqh-core-vocab/src/domain.rs:185` 注释里写了 `零 serde_json`，导致 `v3-ci.yml` Step 2 直接 exit 1 | **逐字原样复跑** `.github/workflows/*.yml` 中全部静态扫描命令（不要自己改写正则） |
| **4** | **改错 worktree / `main` 脏树 / 忘升版本** | `v4.10` `P5-4`：ADR-0050 与执行计划状态被误改到主仓 `main`（未提交），`wt-v4.10` 里却仍写 `已采纳（未实施）` 且 `Cargo.toml` 停在 `4.9.0` | 同时执行 `git -C /home/qaqtam/项目/qaqh-backend status -sb` 与 `git -C ../qaqh-wt-v4.1X diff --stat main..HEAD -- Cargo.toml docs/` |
| **5** | **原地建小号 compat 壳 / 换皮搬家** | 删了旧 crate 却在另一个 crate 里新建 `mini_*` / `views.rs` 复制粘贴旧信封，或合并 `mutil-ai` 时偷偷保留 `From<OldMsg> for NewMsg` 二级翻译 | 审查 `git diff --diff-filter=A main..HEAD` 全部新增文件；扫 `serde_json::from_value` / `#[serde(alias` / `legacy_` / `compat_` |
| **6** | **断言退水 / 偷偷 `#[ignore]` / 放宽阈值** | 测试变红时把内容断言改弱为 `is_ok()`、把 `< 20ms` 改成 `< 500ms`、或加上 `#[ignore]` | 执行 `git diff main..HEAD -- 'crates/' \| rg '^\+.*#\[ignore'`；人工逐条审阅 `git diff` 中被删改的 `assert*` 行 |
| **7** | **上帝文件反弹 / 合并 crate 拼巨型文件** | `v4.10` 初审：`exec_session/manager.rs`（1,877 行）因内联类型净增 `+117` 行；`execution.rs`（1,084 行）净增 `+29` 行，违反宪法 #8 | 必跑下方通用 Python 非测试行数净差脚本：既有 `> 1,000` 行生产文件**零增长**，新增生产文件 `< 600` 行（`turn_engine/` 单文件 `< 450`、总计 `<= 1,500`） |
| **8** | **假异步 / 偷留全局 Runtime 或忙等 `sleep`** | 名义上异步化，暗地里塞回 `spawn_blocking` + `block_on`、`OnceLock<Runtime>` 或 `thread::sleep` 轮询 | 必跑 `rg 'block_on\|OnceLock<.*Runtime\|FALLBACK\|thread::sleep'` 核验新增命中为 0（除带 `// ALLOW-POLL:` 登记项） |
| **9** | **收紧线程/异步契约漏扫全调用点 + 测试绕过真实调度入口 + 宽松兜底掩盖故障** | `v4.10 P5-3`（`4286ff84`）→ `v4.11.0` 交接全灭事故（2026-11-30，见 [事后复盘](../postmortem-2026-11-30-handoff-worker-panic-and-open-card-misattribution.md)）：`fork_handoff_successor` 改经 `RootHandle::request` → `block_on_host` 后，仅机械替换了 `handoff_fork_schedule.rs` 内调用名而漏加 `spawn_blocking`；`a35b90dd` 写测试时虽已发现 worker 会 panic，却在测试里手动包 `spawn_blocking` 绕过了 `schedule_after_terminal`，导致线上每次自动交接建行后即 panic、留下空后继并堵死 60s sweep；叠加 `qaqh-gpui` `detect_open_source` 按血缘兜底把用户输入 `"1"` 误包成「开箱交接」卡 | ① 凡收紧被调函数线程前提（如禁在 Tokio worker 调用 / 引入 `block_on`），必须 `rg` 穷举**全部生产调用方**核验执行上下文，尤其审查丢弃 `JoinHandle` 的后台 `tokio::spawn`；<br>② 回归测试必须走**真实生产调度入口**并在 `multi_thread` Tokio runtime 下跑通，禁止在测试外层手工替生产补 `spawn_blocking`；<br>③ 前端/消费端识别协议指纹（如 `handoff-doc:`）一律 Fail-Closed，严禁写宽松血缘兜底 |

---

## 三、通用一键初筛脚本（每个版本审阅必先跑）

在审阅任何 `../qaqh-wt-v4.1X` 前，先运行此脚手架采集事实（遵循 7.7 GiB 宿主机资源保护，使用共享 `CARGO_TARGET_DIR` 与 `-j2`）：

```bash
set -euo pipefail
WT="${1:?usage: pass worktree path, e.g. /home/qaqtam/项目/qaqh-wt-v4.12}"
MAIN="/home/qaqtam/项目/qaqh-backend"
export CARGO_TARGET_DIR="$MAIN/target"

echo "=== 0. HOST & TWO-WORKTREE CLEAN CHECK ==="
free -h | head -n 2
df -h /home/qaqtam | tail -n 1
test -z "$(git -C "$MAIN" status --porcelain)" || { echo "FAIL: main repo is dirty!"; git -C "$MAIN" status -sb; exit 1; }
test -z "$(git -C "$WT" status --porcelain)" || { echo "FAIL: worktree is dirty!"; git -C "$WT" status -sb; exit 1; }
git -C "$MAIN" merge-tree --write-tree main "$(git -C "$WT" rev-parse HEAD)" >/dev/null || { echo "FAIL: merge conflict with main"; exit 1; }

echo "=== 1. NO NEW #[ignore] & CHECK ASSERTION DIFFS ==="
cd "$WT"
! git diff main..HEAD -- crates/ | rg '^\+.*#\[ignore'

echo "=== 2. GOD-FILE & NEW-FILE NON-TEST LINE BUDGET (CONSTITUTION #8) ==="
python3 - <<'EOF'
import subprocess

def non_test_lines(text):
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if line.strip() == '#[cfg(test)]':
            return i
    return len(lines)

mod_files = subprocess.check_output(["git", "diff", "--name-only", "--diff-filter=M", "main..HEAD", "--", "*.rs"]).decode().splitlines()
for f in mod_files:
    if "test" in f:
        continue
    old_n = non_test_lines(subprocess.check_output(["git", "show", f"main:{f}"]).decode())
    new_n = non_test_lines(open(f).read())
    if (old_n > 1000 or new_n > 1000) and new_n > old_n:
        raise SystemExit(f"FAIL GOD-FILE GROWTH: {f} {old_n} -> {new_n} (+{new_n-old_n})")

add_files = subprocess.check_output(["git", "diff", "--name-only", "--diff-filter=A", "main..HEAD", "--", "*.rs"]).decode().splitlines()
for f in add_files:
    if "test" in f:
        continue
    new_n = non_test_lines(open(f).read())
    if new_n >= 600:
        raise SystemExit(f"FAIL NEW FILE >= 600 PROD LINES: {f} ({new_n})")
print("PASS_LINE_BUDGET")
EOF

echo "=== 3. WORKSPACE CHECK (LOCKED) ==="
cargo check --locked -j2 --workspace --all-targets
```

---

## 四、分版本专项深审清单（逐版本核对）

### 1. 审阅 `v4.12`（第一刀：斩断同步跳床与 V2 幽灵中转）
- **必查项**：
  1. 原样跑通蓝图 §四「`v4.12` 机器验收脚本」与 `.github/workflows/v3-ci.yml` 全部静态门禁；
  2. **深查“假异步”**：抽查 `QaqhService` 与 `v3_bridge` 的关键方法（`session.rs`、`config_account.rs`、`workspace.rs`、`gitx.rs`），确认是真正 `.await` `RootActor`/`SessionOwner`/`Db`，而不是换了个名字把 `RealBackend::blocking` 藏进 `qaqh-runtime` 内部；
  3. **深查“小号 `RingingCommand` 复活”**：确认 `qaqh-ringing`、`service_methods.rs`、`service/handlers/` 被删后，没有在 `qaqh-runtime` 里新建另一套字符串方法名分发器或 `serde_json::from_value` 字段校验绕路；
  4. **深查并发隔离无回退**：空载单独复跑 `cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation` 与 `shell_lock_tests`；
  5. **面向 `27.0.0-alpha.1` 防焊死抽查（[ADR-0053](../adr/0053-agent-teammate-peer-model.md)）**：确认 `P6-2` 新建的强类型内部命令枚举按 `SessionId` 对称设计，未把 `AgentPath` 或“仅 root 允许用户直聊”写死进命令签名；
  6. **收官核验**：`Cargo.toml` == `4.12.0`、`Cargo.lock` 同步、蓝图 §九 `P6-0..P6-4` 全部回写精确 SHA、触及 crate 0 warnings。

### 2. 审阅 `v4.13`（第二刀：拆二道泵、清轮询、多胞胎与 Loop 树干剥权）
- **必查项**：
  1. 原样跑通蓝图 §五「`v4.13` 机器验收脚本」；
  2. **深查“拆 `projector.rs` 后的语义接棒”**：
     - 删除会话是否真由 `SessionOwner` 直接发 `SessionRemoved`，且端到端测试实测 `< 50ms` 收到（非等待轮询）？
     - `PinnedCompactionChanged` 摘要同步是否仍在 `SessionRuntime` / `SessionOwner` 正确生效（首屏与翻页不断链）？
     - `v3_server` 六大不变量守卫（`guard_01..06`，45+ 用例）零弱化、全绿？
  3. **深查“多胞胎 DTO 归一”**：核对如果修改了线缆字段，`protocol_rev.txt` 是否递增并登记交接；确认 `TodoItemView`、`WorktreeView`、`ToolError`、`InterAgentEnvelope` 全仓仅存 1 处 `pub struct/enum` 定义；
  4. **深查“Loop 树干剥权真伪”（最容易被小模型糊弄的切片！）**：
     - 人工打开 `crates/qaqh-agent-runtime/src/turn_engine/` 目录全部文件：确认确实只剩状态机、薄驱动器与端口 Trait，总非测试行数 `<= 1,500`，核心结构体字段 `<= 8`；
     - 确认 `RetryLayer` / `ContinuationLayer` 真在调用链上生效（有红→绿重试与续写测试），而不是留空壳；
     - 确认 `"handoff"` / `"session_title"` / `"ask_user"` 经统一 `AsyncTool` + `TurnDirective` 跑通端到端测试（`handoff_tests` 全部不弱化且全绿）；
  5. **面向 `27.0.0-alpha.1` 接缝抽查**：确认 `InteractionBroker` 按任意 `SessionId` 键控（无 root-only 假设），且 `Handoff` 续推钩子位于 `turn_engine/` 之外；
  6. **收官核验**：`Cargo.toml` == `4.13.0`、蓝图 §九 `P7-0..P7-4` 全部回写。

### 3. 审阅 `v4.14`（第三刀：Crate 机构大合并与去黑话改名）
- **必查项**：
  1. 原样跑通 [P8-5 终极脚本](specs/v4.14/P8-5-v4140-seal-and-reviewer-gate.spec.md) §2「权威终极机器验收脚本」——该文件 §2 为 `v4.14` 验收的**唯一权威脚本**，取代旧总蓝图 §六草案脚本；
  2. **深查 `mutil-ai` + `qaqh-gate` → `qaqh-llm` 合并纯度**：
     - 确认 `crates/mutil-ai`、`crates/qaqh-gate`、`crates/qaqh-types` 均已物理删除，根 `Cargo.toml` 不再有 `mutil-ai = { version = "0.8.0" ... }`；
     - **严查无二级翻译胶水**：`qaqh-llm` 内部必须收敛为单一 `Message` / `ToolOutputPayload` / `StreamEvent` 类型体系，不得把原 `mutil_ai::types` 藏在子模块里做 `From`/`Into` 来回倒腾；
     - 核对原 `mutil-ai` 的安全/归一化/超时/重试测试与 `qaqh-gate` 四端点（Responses/Messages/Chat/Gemini）测试全部随迁并跑绿，**测试用例总数不得大幅缩水**；
  3. **深查协议层纯净度**：`qaqh-protocol` 与 `qaqh-transport` 的 `cargo tree --locked -e normal,build` 恒零 `serde_json` / `iroh`，源码（含注释）零逃生属性与禁词；`.github/workflows/v3-ci.yml`（或 `ci.yml`）已同步更新 crate 名；
  4. **深查跨仓 `../qaqh-gpui` 同步（口径：全 `--workspace`，不是只查 `wire`/`session`）**：`../qaqh-gpui-wt-v4.14` 分支内依赖路径回指 `../qaqh-backend/crates/{qaqh-client,qaqh-protocol,qaqh-transport,qaqh-config}`（不残留 `qaqh-wt-v4.14` 临时路径）；签 `GO` 前对 `../qaqh-wt-v4.14` 快照跑 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target cargo check --locked -j2 --manifest-path ../qaqh-gpui-wt-v4.14/Cargo.toml --workspace` 与 `QAQH_BACKEND_DIR=... python3 scripts/check-capabilities.py` 双绿；合入 `main` 后对 `../qaqh-gpui` 正式目录刷新 `Cargo.lock` 再复跑同款两条命令闭环；
  5. **面向 `27.0.0-alpha.1` 边界抽查**：确认 `qaqh-subagent` 未把即将退役的 `AgentPath` / `subagent_supervisor` 反向暴露为 `qaqh-engine` 公共契约，且 `SandboxMode` 收敛在单处边界；
  6. **收官核验**：活跃 crate `<= 18`、`Cargo.toml` == `4.14.0`、蓝图 §九 `P8-0..P8-5` 全部回写。

### 4. 审阅 `v4.15`（Phase A 内存硬化/`L0` 收债 + Phase B 六维硬标准测试铁闸与 `27.0.0` 准入签发）
- **必查项**：
  1. 原样跑通 [P9-3 权威脚本](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) §2「权威终极机器验收脚本」（并对照 [V4_15_EXECUTION_PLAN.md](V4_15_EXECUTION_PLAN.md) 与 [V4_13_1_MEMORY_AND_RENDER_PLAN.md](V4_13_1_MEMORY_AND_RENDER_PLAN.md) 核验 `M0`–`M3` + `L0` + `P9-0`–`P9-3` 全量收口）；
  2. **深查 Phase A 收债真伪（`M0`–`M3` + `L0`）**：
     - 核验 `M0`/`M1` 红→绿反证与静态禁令（终态 `/dev/ptmx == 0`、`replay_ring.rs` 零 `serde_json`、`tool_hosts.rs` 零 `InMemoryBlobStore`、`MAX_BLOB_STORE_BYTES <= 16 MiB`、`mimalloc` 仅注册于 `qaqh-daemon` 与 `qaqh-gpui` 入口、`READ_POOL_CAPACITY == 2`）；
     - 核验 `L0` 已先冻 `ADR-0060` 且 `qaqh-llm` 内 `pub struct Message` 唯一、零 `serde(alias)`、测试数 `>= 412`；
     - 核验前端 `M2`/`M3` 未偷开 `gpui-fast`，`timeline.rs`/`store.rs` 净行数负增长，流式 delta 零触发 `DaemonStore` 重绘；
  3. **反证测试“会咬人”验证**：对 `HS-01`（`scripts/hard-standard-static.sh`）做至少 3 次负向抽检（在 `turn_engine/` 临时写 `"handoff"`、在 `qaqh-protocol` 注释写 `serde_json`、在 `qaqh-tools` 临时加 `// narrative` 注释），确认脚本当场 **exit 1**（证明闸门与 ADR-0055 注释闸均不是摆设，随后 `git restore` 复原）；
  4. **核查 CI 无放水**：通读 `.github/workflows/ci.yml`（且旧 `v3-ci.yml` 已删除），确认**零 `continue-on-error: true`**、**零 `paths-ignore` 跳过核心目录**、`HS-01`–`HS-04` 与 `HS-06` 全部为强阻断步；
  5. **核查 `HS-02` / `HS-03`（含 100h 老化） / `HS-04` / `HS-06` 真实性**：
     - `HS-02`（`crates/qaqh-daemon/src/hard_standard/e2e.rs`）必须经真实 `QaqhService` → `V3Server` → UDS/Pipe → `V3Client` 校验中文多帧流式真增量与 `ToolArtifactView` / 脱敏 `ToolFailureView`；
     - `HS-03`（`concurrency.rs`）必须有真实 32 MiB 洪峰 RSS 读数、日志逐字节完整性、以及 [M4 Part A](specs/v4.13.1/M4-gpui-fast-ab-and-svg-fontdb-optional.spec.md) 100h 加速老化（`/dev/ptmx == 0`、后 800 轮匿名内存增长 `< 12 MiB`）实测输出；
     - `HS-06`（`crates/qaqh-engine/tests/hard_standard_extensibility.rs`）必须证明：① 外部 `AsyncTool` + `ToolLayer` 可零修改 `turn_engine/` 接入并发波次；② `InteractionBroker` / `SessionOwner` / `SessionCommand` 按任意 `SessionId` 对称工作（无 root-only 隐式假设）；
  6. **收官核验**：`docs/v4.12-4.15/PRE_27_0_0_SIGN_OFF.md` 已按实签发、`Cargo.toml` == `4.15.0`、`ADR-0057`/`ADR-0060` 与三份台账全部回写、`HS-05` 双仓实测全绿。

---

## 五、Reviewer 裁决输出标准模板（每次审阅必按此格式交付）

```markdown
## 审阅结论：<GO（可以合并到 main）| NO-GO（暂不可合并）>

- 审阅版本与分支：`<v4.1X>` · `<branch>` @ `<HEAD sha>`（基线 `main` @ `<main sha>`）
- 双工作树状态：`main` 干净 / worktree 干净 / `merge-tree` 零冲突

### 一、硬阻断项（NO-GO 时必填；GO 时写“无”）
1. **[类别] 简述**：精确路径 `[file.rs](file:///...#L10-L20)` + 复现命令与失败输出 + 修复口径

### 二、非阻断建议项（如有）
1. ...

### 三、Reviewer 亲手复跑实测证据
- 宿主机基线：`RAM 可用 / 磁盘空闲 / -j2`
- 静态与 CI 门禁：`<逐项 PASS/FAIL>`
- 编译与测试精确数据：`<按 crate 列出 exact passed/failed/ignored 与 warnings 数>`
- 行数预算与依赖图检查：`<god-file delta / turn_engine prod lines / active crate count>`

### 四、未验范围（宪法 #13 如实登记）
- `<如 windows-latest CI、桌面真窗口人工目视、未重跑的无关 crate 等>`

### 五、合入指令（仅 GO 时给出）
```bash
git -C /home/qaqtam/项目/qaqh-backend merge --no-ff <branch>
git -C /home/qaqtam/项目/qaqh-backend worktree remove <worktree_path>
```
```
