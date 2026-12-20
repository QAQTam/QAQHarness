# 包 A 切片 A0：B1 `EnforcementProof` + 能力 fail-closed（P0-8）交付报告

- **Timeline**：`tree=tree-c5302725f6c4326f; tasks=pkg-a-proof`
- **Worktree / 分支**：`D:\qaqh-wt-pkg-a-proof` / `feat/sandbox-pkg-a-proof`（基于 `main @ dd83a078`，未合入、未 push）
- **代码提交**：`fb3f172b` — `feat(sandbox): B1 EnforcementProof and fail-closed capability/preflight (P0-8)`
- **报告与日志**：`spike/sandbox-pkg-a/`（本文件 + 8 个原始日志，均未提交大构建产物）
- **范围**：只做 B1 + P0-8（Windows 能力 fail-closed、Linux seccomp 字段读取、preflight 线程失败收敛、同源消费者扫描）。未改 `docs/adr/*`、`authorization.rs`、`lib.rs` 执行层回退逻辑、B2/B7/UI（P1-11）。

## 1. 结论

1. **不可伪造的 `EnforcementProof` 已落地**：字段私有、无公开构造器、无 `Default`/`Serialize`/`Deserialize`；唯一签发入口是 crate 私有 `enforcement::settle_run`，只由 preflight 状态机在**本进程**一轮真实探针以 `Completed` 结束且 `filesystem_write_enforced == true`、且生效后端确实执行过写隔离探针时调用。下游只能通过 `qaqh_sandbox::preflight::enforcement_proof()` 取值并断言。
2. **能力/预检 fail-closed 已落地**：Windows `SandboxCapabilities::detect()` 的 `unwrap_or(true)` 改为 `unwrap_or(false)`；未跑 preflight 时写隔离报告为 `false`（旧实现为 `true`，已取红灯）；Linux `detect_linux` 实际读取 `/proc/self/status` 的 `Seccomp:` 字段（缺失/读失败/非法值 → `false`）；preflight 工作线程 spawn 失败（以及探针 panic）会收敛为 `Failed`、清空能力缓存、撤销证明且可用 `start(true)`/`run_blocking()` 重试，不再永久卡 `Running`。
3. **B11 行数**：`preflight.rs` 1035 → **680** 行（状态机与测试移入新子模块 `preflight/guard.rs`、`preflight/tests.rs`，`preflight.rs` 仅保留探针执行/报告类型与薄 `pub use` 接线）；`authorization.rs` 保持 1186 行未动。
4. **B12 守卫**：`qaqh-sandbox/src` 中 `unwrap_or(true)` 出现次数为 **0**；`cached_write_isolation_verified` 仅被 `capability.rs`（fail-closed `unwrap_or(false)`）、`win/capability.rs`（同为 fail-closed）和测试消费，不再以 `unwrap_or*` 默认成真。
5. **验证**：本机 Windows 11 非提权环境下，`qaqh-sandbox` 全量 lib 单测（42 个）+ 新增 A-4 集成测试（1 个）+ doctest（1 个正例 + 4 个 `compile_fail`）全绿；`cargo check -p qaqh-tools` 通过。**Linux 实机路径未验**（见 §7）。

## 2. 改动清单（文件:行，提交 `fb3f172b`）

| 文件:行 | 改动 |
|---|---|
| `core/crates/qaqh-sandbox/src/enforcement.rs:1-191`（新增） | `EnforcementProof` 类型；私有字段 `backend/run_id/generation`；`backend()`、`run_id()`、`is_current()`、`holds_for(backend)`；私有构造路径 `settle_run` + `begin_run` + `current`（均 `pub(crate)`）；`backend_has_live_write_probe` 限定仅 `WindowsToken/WindowsRedirect` 可签发；不可伪造 `compile_fail` doctest 4 段 + 调用正例 |
| `core/crates/qaqh-sandbox/src/preflight/guard.rs:1-381`（新增） | 从 `preflight.rs` 迁出的进程级状态机：`PREFLIGHT_STATE`、`RUN_SEQ`、`CACHED_WRITE_ISOLATION`、`initial_steps`、`state_slot`、`cached_write_isolation_verified`（:166）、`enforcement_proof`（:179）、`begin_run`（:186，清缓存为 0 + 撤销证明）、`spawn_worker`（:191）、`execute_guarded`（:201，`catch_unwind` 收敛 panic）、`fail_run`（:215）、`start`/`start_with`（:242/:247，spawn 失败 → `fail_run`）、`status`（:301）、`run_blocking`（:317，重置 + `execute_guarded`）、`finish_run`（:351，终态写缓存并 `enforcement::settle_run` :379） |
| `core/crates/qaqh-sandbox/src/preflight.rs:1-680`（原 1035） | 删除迁出的状态机代码与测试模块（净减 355 行）；新增 `mod guard; #[cfg(test)] mod tests;` 与 `pub use guard::{cached_write_isolation_verified, enforcement_proof, run_blocking, start, status};`（:10-17）；保留 `mark_step_running`/`complete_step`（:71/:86）、`execute_preflight_run`（:117）、`execute_windows_preflight`（:150）、`execute_linux_preflight`（:599） |
| `core/crates/qaqh-sandbox/src/capability.rs:63-72` | 新增 `SandboxCapabilities::write_isolation_proven(&self, &EnforcementProof)`：报告布尔为真且证明针对同一后端且仍有效才为 true |
| `core/crates/qaqh-sandbox/src/capability.rs:97-98` | Windows `cached_write_isolation_verified().unwrap_or(true)` → `unwrap_or(false)`；detail 文案改为 `preflight-verified=... (false until this process passes preflight)`（:113-117） |
| `core/crates/qaqh-sandbox/src/capability.rs:151-169` | 新增 `seccomp_mode_from_status`（只接受真实 `Seccomp:` 字段，取值为 `0..=2`）与 `seccomp_supported_at`（读失败/字段缺失/非法 → false）；`detect_linux` :176 改用后者读取 `/proc/self/status`，不再 `is_file()` |
| `core/crates/qaqh-sandbox/src/capability.rs:277-325` | 新增测试：伪造 status 文件（存在但无 `Seccomp:` 字段）→ false；解析器边界；`#[cfg(target_os="linux")]` 实机 `/proc/self/status` 一致性测试（本机不编译/不运行） |
| `core/crates/qaqh-sandbox/src/lib.rs:20-21,29-30` | `pub mod enforcement;` 与 `pub use enforcement::EnforcementProof;` |
| `core/crates/qaqh-sandbox/src/win/capability.rs:16-26` | 同源清理：`win::capability::detect()` 原先硬编码 `filesystem_write_isolation: true`，改为与 `SandboxCapabilities` 共用 fail-closed 能力缓存（该结构体当前全仓无消费者，属死代码，建议包 D/E 物理删除） |
| `core/crates/qaqh-sandbox/src/preflight/tests.rs:1-256`（新增） | 迁入原 2 个 preflight 测试（路径不变，模块仍是 `preflight::tests::*`）并补：`spawn_failure_fails_closed_and_is_retryable`（:120）、`proof_lifecycle_is_bound_to_real_probe_outcomes`（:177）、`assert_proof_matches_report`（:34）；全部与既有 preflight 测试共用 `TEST_LOCK` 串行 |
| `core/crates/qaqh-sandbox/tests/enforcement_proof.rs:1-29`（新增） | 独立测试进程（全局 preflight 初始 `Idle`）断言 Windows 未跑 preflight 时 `SandboxCapabilities::detect().filesystem_write_isolation == false` 且 `cached_write_isolation_verified() == None`（A-4 红灯用例） |

## 3. API 设计与 B2 消费方式

```rust
// 类型由 crate 根导出；构造器私有，下游只能持有与断言。
use qaqh_sandbox::{EnforcementProof, SandboxBackend, SandboxCapabilities};

// 1) 取当前进程内有效证明（未实测/运行中/失败/无真实探针 → None）
let proof: Option<EnforcementProof> = qaqh_sandbox::preflight::enforcement_proof()?;

// 2) 断言证明覆盖将要执行本次调用的后端（失效/后端不一致 → false）
let proven_for_backend = proof.holds_for(resolved_backend);

// 或者用能力报告 + 证明联合断言（要求报告布尔为真且报告后端 == 证明后端）
let proven_for_report = SandboxCapabilities::detect().write_isolation_proven(&proof);
```

- 不变量：`EnforcementProof::holds_for(backend)` = 该证明针对 `backend` 签发 **且** 仍是当前进程内最新一轮成功预检的产物；`is_current()` 独立暴露同一判断。
- 旧证明（含克隆）在新一轮 `preflight::start` / `run_blocking` 开始后立即失效；运行期间能力查询为 `false`。
- `SandboxCapabilities` 的 `Serialize/Deserialize` 契约完全未变（未向其中加入任何证明字段）；序列化报告里的 `filesystem_write_enforced: true` 不能补出证明。
- 下游无法构造：字段私有（字面量 `E0451` 类错误）、无 `Default`、无 `Deserialize`（`serde_json::from_str::<EnforcementProof>` 报 `E0277`）、无 `new()`（`E0599`）；以上均由 4 个 `compile_fail` doctest 固定，`cargo test -p qaqh-sandbox --doc` 验证。

**B2 接入建议**：在准入层“能力证明”一级用 `preflight::enforcement_proof()` + `proof.holds_for(生效后端)` 作为 `Unclassified` 自动放行的唯一能力依据（同时仍需满足“本次调用确实在沙箱内执行”）；不要再直接用 `SandboxCapabilities::detect().filesystem_write_isolation` 或 `exec_backend_enforces_write_isolation()` 的布尔值作为授权依据。`detect()` 的布尔值现在是 fail-closed 的报告值，可用于提示/降级展示，但不是证明。

## 4. 同进程语义（明确生命周期）

1. **进程启动**：证明为空、能力缓存为 0；`SandboxCapabilities::detect()` 在 Windows 报告 `filesystem_write_isolation == false`（旧实现 `unwrap_or(true)` 会报告 true）。
2. **新一轮开始**（`preflight::start` 真正启动后台线程，或 `run_blocking`）：`guard::begin_run()` 把缓存清回 `None` 并让 `enforcement::begin_run()` 递增 generation、清空当前证明；此前取得/克隆的证明立刻失效。
3. **运行中**（`Running`）：`enforcement_proof() == None`、`cached_write_isolation_verified() == None`、能力报告为 false。
4. **成功终态**：`finish_run` 仅在 `state == Completed && filesystem_write_enforced == true` 且 `backend ∈ {WindowsToken, WindowsRedirect}` 时由 `enforcement::settle_run` 签发新证明（绑定本轮 `run_id` 与 generation）；`SandboxCapabilities::detect()` 读到缓存 `Some(true)`，`write_isolation_proven` 才可能为 true。
5. **失败终态 / 线程 spawn 失败 / 探针 panic**：`finish_run(Failed, None, false, false)` 或 `guard::fail_run` → 缓存 `Some(false)`、证明 `None`；状态为 `Failed`（非 `Running`），`start(true)` 可重新发起一轮。
6. **Linux**：`execute_linux_preflight` 当前只做能力探测（bwrap 版本/命名空间探针、Landlock LSM、`Seccomp:` 字段），**没有执行真实写隔离探针**，因此 `backend_has_live_write_probe(Linux*) == false`，不签发证明。这是有意的 fail-closed：在包 C 接入真实 Linux 写隔离探针前，Linux 上 `enforcement_proof()` 恒为 `None`，B2 若按 ADR-0073 只凭证明放行，Linux 的 `Unclassified` 将转审批（行为变化，已在 §8 提示 lead/包 A/B2 与包 C 协调）。
7. **跨进程**：证明只存在进程内存，进程重启即空；`cached_write_isolation_verified()` 也是进程内静态量，测试 `proof_lifecycle_is_bound_to_real_probe_outcomes` 的第 4 段专门证明“缓存为 `Some(true)`（Linux 能力报告）但证明仍为 `None`”，缓存不可代偿证明。

## 5. 红→绿反证（宪法第 12 条）

所有命令在 `D:\qaqh-wt-pkg-a-proof\core` 下执行，统一前缀：

```bash
export CARGO_TARGET_DIR=D:/QAQHarness/core/target
bash /d/qaqh-wt-coord/with-cargo-lock.sh pkg-a-proof /d/qaqh-wt-pkg-a-proof -- <cargo 命令>
```

### 红 1：A-4 未运行 preflight 时能力误报 true（旧实现必红）

命令：`cargo test --locked --offline -j1 -p qaqh-sandbox --test enforcement_proof -- --nocapture`（日志 `spike/sandbox-pkg-a/red-a4-capability.log`）

```text
test windows_capabilities_do_not_claim_write_isolation_before_preflight ...
thread '...' panicked at crates\qaqh-sandbox\tests\enforcement_proof.rs:14:5:
未运行 preflight 时写隔离必须报告为未验证，实际为 true（detail: sbx TokenPlane (restricted token + cap-SID DACL) enforces filesystem writes=true; network NOT enforced on token plane; ProjFS redirect available=false）
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
```

### 红 2：A-4 preflight 线程 spawn 失败仍停在 `Running`（旧实现必红）

做法（诚实说明）：在已加入 `start_with` 测试注入缝与新测试的前提下，把 `guard.rs` 中的 spawn 错误处理临时还原为旧实现的 `.ok()` 吞错语义（不调用 `fail_run`），运行定向用例得到红灯，随后恢复修复代码并重跑绿灯；临时还原未提交。

命令：`cargo test --locked --offline -j1 -p qaqh-sandbox --lib preflight::tests::spawn_failure_fails_closed_and_is_retryable -- --nocapture`（日志 `red-a4-spawn-failure.log`）

```text
test preflight::tests::spawn_failure_fails_closed_and_is_retryable ...
thread '...' panicked at crates\qaqh-sandbox\src\preflight\tests.rs:140:5:
assertion `left == right` failed
  left: Running
 right: Failed
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 41 filtered out
```

### 红 3：Linux `Seccomp:` 字段缺失时旧判据 `is_file()` 误报可用（旧实现必红）

做法（诚实说明）：`seccomp_supported_at` 是平台无关的纯文件判据，`detect_linux` 直接调用它。临时把它的函数体还原为旧实现的 `status_path.is_file()`，对“文件存在但无 `Seccomp:` 字段”的伪造 status 文件运行定向用例得到红灯，随后恢复读取字段的实现。**真实 Linux 上的 `detect_linux` 路径本机未运行**（见 §7）；本机跑的是同一判据函数在 Windows 上的平台无关测试。

命令：`cargo test --locked --offline -j1 -p qaqh-sandbox --lib capability::tests::seccomp_requires_real_status_field_not_file_existence -- --nocapture`（日志 `red-a4-linux-seccomp.log`）

```text
test capability::tests::seccomp_requires_real_status_field_not_file_existence ...
thread '...' panicked at crates\qaqh-sandbox\src\capability.rs:285:9:
assertion failed: !seccomp_supported_at(&without_field)
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 41 filtered out
```

### 绿：最终实现

| # | 命令（统一前缀见上） | 日志 | 结果摘录 |
|---|---|---|---|
| G1 | `cargo test --locked --offline -j1 -p qaqh-sandbox --lib --test enforcement_proof -- --test-threads=1` | `green-sandbox-lib-tests.log` | `test result: ok. 42 passed; 0 failed; ...`（lib）＋ `test result: ok. 1 passed; 0 failed; ...`（`tests/enforcement_proof.rs`） |
| G2 | `cargo test --locked --offline -j1 -p qaqh-sandbox --doc` | `green-doctests.log` | `running 4 tests ... compile fail ... ok` ×4（`Default` / `Deserialize` 为带错误码 `E0277`，`new()` 为 `E0599`，私有字段字面量）＋ `running 1 test ... compile ... ok`（`no_run` 正例）：`test result: ok.` |
| G3 | `cargo check --locked --offline -j1 -p qaqh-tools` | `green-check-qaqh-tools.log` | `Checking qaqh-sandbox ... Checking qaqh-tools ... Finished dev profile ... in 2m 19s` |
| G4 | `grep -rn "unwrap_or(true)" core/crates/qaqh-sandbox/src \| wc -l` | — | `0` |
| G5 | `wc -l core/crates/qaqh-sandbox/src/preflight.rs core/crates/qaqh-tools/src/workspace/authorization.rs` | — | `680`（基线 1035，净减 355）、`1186`（未改） |

**证明不可伪造的类型层证据**：`enforcement.rs:51-81` 的 4 段 `compile_fail` doctest 由 G2 实跑通过；正向调用正例（`proof.holds_for(SandboxBackend::WindowsToken)`）由 G2 编译通过。G1 中真实 `run_blocking()` 的用例（本机 Windows 非提权）走完了真实受限令牌/DACL 探针并断言了 `proof.backend() == report.effective_backend`、`proof.run_id() == report.run_id`、`proof.is_current()`、`proof.holds_for(backend)`、`caps.write_isolation_proven(&proof)`。

**本机基线（修改前）**：`cargo test --locked --offline -j1 -p qaqh-sandbox --lib preflight::tests -- --nocapture --test-threads=1` 在旧实现上 2 passed（`baseline-preflight-tests.log`），说明失败并非环境问题而是旧语义（能力误报 / spawn 吞错 / 文件存在性判据）导致。

## 6. 跑了哪些测试

- `qaqh-sandbox` lib 全量单测 42 个：包含迁移后的原 2 个 preflight 测试、新增 `proof_lifecycle_is_bound_to_real_probe_outcomes`、`spawn_failure_fails_closed_and_is_retryable`、2 个平台无关 seccomp 判据测试，以及 crate 原有 capability/sbx_map/win 模块单测；全部通过（`--test-threads=1`，本轮未发现警告）。
- `qaqh-sandbox` 集成测试 `tests/enforcement_proof.rs` 1 个：独立进程验证初始态 fail-closed（A-4）。
- `qaqh-sandbox` doctest：1 正例 + 4 `compile_fail`（类型层不可伪造）。
- `cargo check -p qaqh-tools`：下游编译通过（未跑 qaqh-tools 任何测试；见 §7）。
- 未跑：workspace 全量测试、任何 `--release` 构建、`qaqh-sandbox --test integration`（既有 ProjFS/AppContainer/escape 等重型集成套件不在本切片范围）、Linux 目标编译/运行。

## 7. 未验项（宪法第 13 条）

1. **Linux 实机未验**：本机为 Windows 11，无法运行 `detect_linux`、`bwrap`、Landlock、`#[cfg(target_os="linux")]` 的 `linux_detect_seccomp_agrees_with_real_status_field` 测试及 Linux 集成测试。已验证的是与之共用同一判据函数的平台无关测试（Windows 上跑通伪造 status 文件/解析器边界）；真实 `/proc/self/status` 读取与 Linux 后端选择（`LinuxBubblewrap`/`LinuxLandlockSeccomp`/`ProcessHardening`）待 Linux CI/包 C 实机确认。另注：`Seccomp:` 字段存在只说明内核暴露 seccomp 状态（本进程未装过滤器时为 `0`），不等于已安装 SECCOMP-BPF 过滤器；更深的真实过滤器安装探针属包 C。
2. **qaqh-tools 运行时未验**：只做了 `cargo check -p qaqh-tools`；未重跑 qaqh-tools 单测。行为变化：在 Windows 未跑 preflight 的进程里，`SandboxCapabilities::detect().filesystem_write_isolation` 与 `exec_backend_enforces_write_isolation()` 现在为 `false`，原来依赖它们为 true 的准入测试分支会走审批分支（B2 会把这里改为基于证明的判定，属包 A 后续切片）。
3. **探针 panic 收敛路径未直接注入验证**：`execute_guarded` 的 `catch_unwind` 逻辑已实现但无对应注入测试（spawn 失败路径已注入验证）；`run_blocking` 也复用该封装。
4. **未验证 qaqh-core / UI 层**：仅确认 `SandboxPreflightReport` 字段/类型与 `preflight::{start,status,...}` 公共路径保持不变、`qaqh-core` 引用点未改；未做 `cargo check -p qaqh-core` 或 UI/RPC 真机验证。
5. **Windows 提权（Administrator）场景**：本机为普通用户（`IsAdmin=False`）；elevated 下的 `Failed` 分支由既有逻辑决定，新证明只在 `Completed && filesystem_write_enforced` 时签发，但未在提权环境实测。
6. **Linux 证明行为**：刻意不签发，无 Linux 自动化测试验证 `enforcement_proof() == None` 的实机路径（代码路径由平台无关的 `proof_lifecycle_is_bound_to_real_probe_outcomes` 通过 `finish_run(Completed, LinuxBubblewrap, true, true)` 模拟覆盖）。

## 8. 遗留风险、范围外发现与建议（未擅自扩大）

1. **Linux `Unclassified` 行为变化（需 lead/包 A-B2 与包 C 知晓）**：见 §4.6。Linux 预检没有真实写隔离探针，故不签发证明，B2 按 ADR-0073 会 fail-closed 转审批。若希望保留 Linux 自动放行，应由包 C 在 `execute_linux_preflight` 接入真实写隔离探针并通过 `finish_run(Completed, backend, true, ...)` 让它自然签发；在此之前不能为了体验放宽 `backend_has_live_write_probe`。
2. **`HELPER_ENV` 未并入 `detect_linux`（核实结论）**：`lib.rs:57-86` 的 `configure_from_current_exe()` 先调用 `SandboxCapabilities::detect()`，之后才 `set_var(HELPER_ENV, current)`（:80）；若 `detect_linux` 要求 `HELPER_ENV` 已设置，会形成先有鸡还是先有蛋的循环并误报 Linux 能力。`HELPER_ENV` 是“执行入口是否配置好”的运行时前提，应在 `wrap_command`/`prepare_pty_launch` 的启动路径上 fail-closed；当前 `lib.rs:214-220`、`:347-355` 在 `Auto` 且缺 helper 时静默返回 `backend: None`，以及 `resolve_backend` `Auto` 缺 bwrap/Landlock 时回退 `ProcessHardening`（:462-470），属审计 P0-8 的 Linux 执行层部分/包 C，本切片按要求未改，建议包 C 统一改为拒绝或转审批。
3. **qaqh-tools 仍有布尔消费者（B2 范围）**：`core/crates/qaqh-tools/src/workspace/authorization.rs:323-352`（读 `exec_backend_enforces_write_isolation` 与 `SandboxCapabilities::detect().filesystem_write_isolation` 决定 `exec_class` 自动放行）、`:583-585`（测试辅助）、`:887`（测试）；`core/crates/qaqh-tools/src/permission/permission.rs:159-166`（审批文案警告）；`permission_w3_w7_tests.rs:79`。A0 已让这些布尔在未预检时 fail-closed，但**它们尚不能区分“缓存为真”与“持有证明”**；建议 B2 在准入判定中改用 `preflight::enforcement_proof()` + `holds_for`/`write_isolation_proven`，并更新对应测试。
4. **`win::capability::detect()` 为未被引用的死代码**：本切片已把其硬编码 `true` 改为 fail-closed 缓存，但 `win/mod.rs` 仍导出该模块且全仓 grep 无消费者；建议包 D/E（P3-7）按宪法第 2/8 条接线或物理删除。
5. **证明强度受 preflight 探针质量约束**：审计 P2-11 仍在：`preflight.rs` 的 Windows 探针仍把任意非 0 退出码当作拒绝成功、未实测 `DELETE`/`WRITE_DAC`、使用进程全局 `SetErrorMode`。B1 的证明只保证“当前 preflight 判定通过”，不提升 preflight 本身的强度；包 B 修 P0-5/P2-11 时应同步收紧探针并保持 `Completed` 语义。
6. **UI/序列化报告不是证明**：`qaqh-core/src/v3_bridge/config_account/sandbox.rs` 的 `SandboxPreflightReportView` 仍传 `filesystem_write_enforced` 布尔（其测试直接构造 `Completed + true` 报告）。B10/P1-11（包 D）展示“已实测”时应改用 `preflight::enforcement_proof()` / `is_current()` / `holds_for` 或 `write_isolation_proven`，不能直接信任序列化报告或缓存布尔（本次未改 UI/未改报告字段）。
7. **缓存语义**：`CACHED_WRITE_ISOLATION` 仍是进程内 `AtomicU8`，只在 `finish_run` 终态写入、在每轮开始清 0；它只用于 `SandboxCapabilities::detect()` 的 fail-closed 报告与 `win::capability::detect()`，任何下游都不得用它构造证明（类型系统上也不可行）。
8. **未做 B2/B7/其他包**：`preflight.rs` 的 `execute_linux_preflight` 仍把 `caps.filesystem_write_isolation` 作为预检报告布尔（Linux 能力级），`filesystem_and_network_isolation_enforced()` 等既有 API 语义未改；`authorization.rs` 的 `Unclassified` 放行顺序、敏感路径前置检查、`allow_write` 等均未动，按计划由后续包 A 切片处理。
