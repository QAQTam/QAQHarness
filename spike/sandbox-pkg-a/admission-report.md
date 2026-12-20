# 包 A 切片 A1：B2 固定准入顺序 + `Unclassified` 放行条件（ADR-0073）交付报告

- **Timeline**：`tree=tree-c5302725f6c4326f; tasks=pkg-a-admission`
- **Worktree / 分支**：`D:\qaqh-wt-pkg-a-admission` / `feat/sandbox-pkg-a-admission`（基于 `feat/sandbox-pkg-a @ e6a45375`，未合 main、未 push）
- **代码提交**：`16e5a7fa` — `feat(permission): enforce fixed exec admission order and proof-gated Unclassified (B2/P0-1/P0-2)`；报告/日志随后单独提交 `docs(spike)`（SHA 见 `git log`）
- **ADR 状态**：ADR-0073 仍为 `已采纳（未实施）`；本切片只完成其中 B2 / P0-1 / P0-2 的包 A 部分，**未改 `docs/adr/*`**，不宣称 ADR 已实施完毕。

## 1. 结论

1. **固定准入顺序已落地**：`自管理/受保护路径 → 敏感路径 → 高危分类（删除/下载/代码执行/环境转储）→ 隔离能力证明 → 自动放行`。敏感/高危扫描与 shell 结构无关，重定向、`$()`、反引号、后台 `&`、未闭合引号都不再跳过检查；分类器对结构化命令仍只能给 `Unclassified`（不得给 `ReadOnly`）。
2. **`Unclassified`（以及 sandbox 分类的 `ReadOnly`）自动放行只凭 `EnforcementProof`**：生产路径只消费 `qaqh_sandbox::preflight::enforcement_proof()`，要求 `is_current()` 且 `covers_exec(spec)`（= 解析出本次实际生效后端并 `holds_for(后端)`）。不再读取 `filesystem_write_isolation`、`exec_backend_enforces_write_isolation`、缓存值或序列化报告。
3. **“确实在沙箱内执行”有独立判据**：`sandbox_mode != AutonomousSandbox`、`tool == exec_command`、级别 ∈ `{WorkspaceWrite, SandboxRun}`、未显式 `with_escalated_permissions`、`sandbox_spec.enabled == true`、`effective_exec_backend(spec)` 解析出真实隔离后端（Windows 复用 `resolve_windows_backend`；Linux 复用 `resolve_backend` + helper 检查；`ProcessHardening`/`None`/解析失败 → 不算）。任一不满足 → 审批（fail-closed）。
4. **Windows 非 POSIX 分类器降级为纯提示**：放行裁决路径对它恒返回 `Unclassified`，**从不读取**它的 `Risky`/`Unclassified` 结果；它的输出只进入 `approval_risk_hint`，再被追加到审批 `action_summary` 文案。持证时 Windows 下载/代码执行/递归删除/环境枚举仍审批，由 shell 无关的②③级扫描承担。
5. **红→绿已实测**：在未改产品代码的 `feat/sandbox-pkg-a` 基线上，最终版测试直接取红（旧实现给 `cat ~/.ssh/id_rsa > /tmp/...` 返回 `Authorized(SandboxClassified)`）；修复后绿。另做了两个顺序变异（M1 把证明挪到最前、M2 去掉第①级），同一测试均变红，证明测试对顺序敏感。
6. **B11 行数达标**：`authorization.rs` 1186 → **1134**（净减 52；新增接线仅 6 行调用）；`command_class.rs` 933 → **932**；`permission.rs` 975 → **981**（未破千）；新逻辑在新文件 `permission/exec_admission.rs`、`permission/exec_risk.rs`。
7. **构建/测试全绿（Windows 本机）**：新增/相关单测 17+1 个、`command_class` 8 个、`authorization` 15 个、`permission::` 56 个、`qaqh-sandbox` lib 43 个、`qaqh-sandbox` 集成 1 个、端到端反证 1 个；`cargo check -p qaqh-engine` 与 `cargo check -p qaqh-tools --no-default-features` 通过。未验项见 §9。

## 2. 改动清单（文件:行，提交 `16e5a7fa`）

| 文件:行 | 改动 |
|---|---|
| `core/crates/qaqh-tools/src/permission/exec_admission.rs:1-474`（新增） | B2 准入网关：`ProofCoverage::for_process`（:60，生产唯一证明取值点）、`sandbox_exec_auto`（:107，私有纯决策核，固定顺序）、`sandbox_classified_auto`（:137，唯一入口）、`exec_hits_self_administration_paths`（:174，原文路径片段 + cwd 兼容 `workdir`/`cwd`）、`approval_risk_hint`（:202，纯文案）；`#[cfg(test)]` 8 个判定表单测 |
| `core/crates/qaqh-tools/src/permission/exec_risk.rs:1-895`（新增） | ②③级 shell 无关扫描：`ExecRisk`/`RiskKind`（:22/:39）、`command_path_fragments`（:91）、`token_is_sensitive_path`（:100，自 `command_class.rs` 迁入）、`lex_command`（:167，引号/未闭合引号/`$()`/反引号/双引号内命令替换递归）、`effective_command`（:270，跳过环境赋值与 `env`/`timeout`/`sudo`/`xargs` 等包装器）、删除/下载/代码执行/环境转储规则、`scan_command_risks`（:554，固定顺序）；9 个扫描单测 |
| `core/crates/qaqh-tools/src/permission/command_class.rs:1-932`（933 → 932） | `classify_posix`（:277）先调用 `scan_command_risks`（:280）再做动态/重定向/未闭合/后台短路；删除旧 token 敏感循环与迁出的 `token_is_sensitive_path`；`METADATA_ENDPOINTS`/`is_env_assignment`/`command_basename` 改 `pub(crate)` 供扫描器复用；非 POSIX 分类器 `classify_non_posix` 的既有窄黑名单**未改**（仅用于提示）；更新 3 条旧期望（见 §8）并新增 `risk_scan_precedes_unclassified_short_circuit`（:894） |
| `core/crates/qaqh-tools/src/permission/mod.rs:5-6` | 新增 `pub mod exec_admission;`、`pub(crate) mod exec_risk;` |
| `core/crates/qaqh-tools/src/permission/permission.rs:156-162`（975 → 981） | `summarize_permission_action` 仅对 `exec_command` 追加 `approval_risk_hint` 文案（提示，不参与放行）；原有 `has_write_isolation` 仅保留为提示告警，不是授权依据 |
| `core/crates/qaqh-tools/src/workspace/authorization.rs:316-322`（1186 → 1134） | 删除旧 `exec_backend_resolved`/`platform_write_isolation`/`exec_class`/`exec_classified_auto`（原 :316-352）与旧 `exec_hits_self_administration_paths` 函数（原 :517-532），只留 6 行调用 `sandbox_classified_auto`；:346 自治沙箱拒绝处改调新模块；测试相应改为 proof-aware（见 §8） |
| `core/crates/qaqh-sandbox/src/enforcement.rs:121-198`（191 → 247） | 新增 `EnforcementProof::covers_exec(&SandboxSpec)`（:129）与 `effective_exec_backend(&SandboxSpec)`（:149，纯后端解析，不跑探针、不读能力布尔） |
| `core/crates/qaqh-sandbox/src/preflight/tests.rs:259-330`（256 → 330） | 新增 `proof_covers_only_the_effective_exec_backend`（:261）：覆盖 spec 禁用 / 后端匹配 / 后端不匹配 / 裸后端 / 新 preflight 使旧证明失效 |
| `core/crates/qaqh-tools/tests/sandbox_pkg_a_admission.rs:1-452`（新增） | 独立测试进程端到端反证（仅用既有公开 API，可在基线上编译并取红）：真实 Windows preflight → 有效证明；覆盖 A-1 / A-2 / A-3 与 “本次确实在沙箱内执行” 的升级执行/禁用 spec/裸后端/自治沙箱/ReadOnly 级别 |

范围外未动：`docs/adr/*`、`qaqh-sandbox/src/lib.rs` 的执行回退、`qaqh-engine/src/tool_job.rs` 的 B7 会话授权、UI 前端、`process/exec/tests.rs`。

## 3. 准入顺序与数据流

```
admit_with_context (authorization.rs:316)
  └─ permission::exec_admission::sandbox_classified_auto(&invocation, context, sandboxed, workspace_root)
       │
       ├─ ① exec_hits_self_administration_paths()            命中 → false（审批/自治沙箱拒绝）
       │     base = workdir|cwd 解析（缺省 workspace_root）；若 base 本身是自管理/会话目录 → 命中
       │     对 cmd 原文做 command_path_fragments()（切开 $()、反引号、引号、重定向、;/|/&，保留盘符 :）
       │     每个片段 resolve_target_path_in(base) 后问 is_exec_self_administration_path()
       │
       ├─ eligible = !AutonomousSandbox && tool=="exec_command"
       │            && level ∈ {WorkspaceWrite, SandboxRun}
       │            && !with_escalated_permissions       不满足 → false
       │
       ├─ ②③ exec_risk::scan_command_risks(cmd)             Some(risk) → false（审批，附提示文案）
       │     ② sensitive fragments（原文切分）→ 敏感路径
       │     metadata endpoint → 删除（recursive/file deletion）→ 下载/网络（含网络 git、WebClient）
       │     → 代码执行（iex/调用运算符/Start-Process/解释器…）→ 环境转储（$env:/env:/printenv…）
       │
       ├─ release_class(cmd, shell)                          Risky → false
       │     Posix → classify_exec_command(Posix)（仅此可正向给 ReadOnly）
       │     PowerShell | Cmd → 恒 Unclassified（不读取非 POSIX 分类器）
       │
       ├─ ④ ProofCoverage::for_process(&context.sandbox_spec)
       │     enforcement_proof() == None → NotCovered
       │     !proof.is_current() → NotCovered
       │     proof.covers_exec(spec)
       │       └─ effective_exec_backend(spec) == Some(b) && proof.holds_for(b)
       │            否则 NotCovered
       │
       └─ ⑤ Covered → true  → decision = AutoApprove → GrantKind::SandboxClassified
             否则    → false → needs_permission(...) → ApprovalRequired / 自治沙箱 Denied
```

- 级别口径保持旧行为：只有 `WorkspaceWrite` / `SandboxRun` 能走沙箱分类自动放行；`ReadOnly`、`SkipPermissions` 不进该分支（`SkipPermissions` 仍由 `needs_permission` 按其自身策略 AutoApprove，不伪装成 `SandboxClassified`）。
- 旧的自动放行条件 `exec_classified_auto = level∈{WW,SR} && classify∈{ReadOnly,Unclassified}` 叠加 `exec_backend_resolved && platform_write_isolation` 已整体移除；现在 `ReadOnly` 与 `Unclassified` 都走同一道第④级证明门（旧代码同样要求写隔离已接入；无证明时即使正向 `ReadOnly` 也审批，保持旧测试“只在写隔离生效时自动放行”的语义并 fail-closed）。

## 4. Proof 消费方式与“确实在沙箱内执行”的判据

### 4.1 生产路径唯一取值点

`exec_admission.rs:60 ProofCoverage::for_process(spec)`：

```rust
let Some(proof) = qaqh_sandbox::preflight::enforcement_proof() else { return NotCovered; };
if !proof.is_current() { return NotCovered; }
if proof.covers_exec(spec) { Covered } else { NotCovered }
```

`covers_exec`（`qaqh-sandbox/src/enforcement.rs:129`）：

```rust
effective_exec_backend(spec).is_some_and(|backend| self.holds_for(backend))
```

- `holds_for(backend) = self.backend == backend && self.is_current()`：证明仍为当前进程最新成功预检、且签发后端 == 本次实际后端。
- **不接受**为授权依据：`SandboxCapabilities.filesystem_write_isolation`、`exec_backend_enforces_write_isolation(spec)`、`cached_write_isolation_verified()`、序列化报告里的 `filesystem_write_enforced: true`、spec 里写的 `backend` 字段本身。
- 测试接缝：`EnforcementProof` 仍不可在 `qaqh-tools` 构造。`sandbox_classified_auto`（生产入口）**不接受**任何“有/无证明”参数；私有纯函数 `sandbox_exec_auto(..., proof: ProofCoverage)` 仅在 `exec_admission.rs` 模块内可被 `#[cfg(test)]` 调用，用于验证有/无证明的判定表。没有任何公开 API 可注入 `Covered`。端到端测试用真实 `qaqh_sandbox::preflight::run_blocking()` 在本进程 Windows 上跑完受限令牌 + DACL 探针拿到真证明（日志中 `test result: ok`，耗时约 3s）。
- `ProofCoverage` 是私有类型；`exec_risk::ExecRisk` 在 `pub(crate)` 模块内，只服务裁决与提示。

### 4.2 `effective_exec_backend` 与执行层对齐

| 平台 / spec | `effective_exec_backend(spec)` | 依据（执行层现状） |
|---|---|---|
| 任意平台 `spec.enabled == false` | `None` | `wrap_command`/`prepare_pty_launch` 直接不包装 |
| Windows 任意 enabled spec | `sbx_map::resolve_windows_backend(spec).ok().flatten()` | v2 `exec_command` → `prepare_pty_launch` → exec session manager `use_windows_sbx` 均按此解析；`Err`（如显式 Redirect 无 ProjFS/工作区不存在）执行层会拒绝启动，`Ok(None)` 裸跑 → 都不算在沙箱内 |
| Linux `Auto`/显式 bwrap/landlock | `resolve_backend(spec.backend, &caps)`；仅 `LinuxBubblewrap`，或 `LinuxLandlockSeccomp` 且 `QAQH_SANDBOX_EXEC` helper 非空 才返回 `Some` | `wrap_command`/`prepare_pty_launch`：`ProcessHardening`/`None` 告警后裸跑；Landlock 缺 helper 时 Auto 裸跑、显式报错 → 均返回 `None` |
| 其他平台 | `None` | 执行层只 `warn_spec_unenforced` 后裸跑 |

额外条件在 `sandbox_classified_auto` 的 `eligible` 与 `for_process` 中判定：`with_escalated_permissions == true` → 执行层会改用 `SandboxSpec::disabled()`（`tool_execute.rs`/`exec_session/tool.rs`），这里直接不给自动放行；`AutonomousSandbox` 下 exec 本就被拒绝，这里也不给 `SandboxClassified`。

> Linux：A0 已定 `backend_has_live_write_probe` 仅 WindowsToken/WindowsRedirect 可签发，Linux 当前 `enforcement_proof()` 恒 `None` → **Linux 上所有沙箱分类 exec（含 ReadOnly）都会转审批**，直到包 C 补真实写隔离探针。这是 ADR-0073 的有意 fail-closed，不放宽。

## 5. 分类器语义与 Windows 提示分离（数据结构说明）

- **两套信号，刻意分离**：
  - `command_class::ExecCommandClass { ReadOnly, Risky{reason}, Unclassified }` 仍是公开分类结果；POSIX 分支现在先跑 `exec_risk::scan_command_risks`，再判断结构短路，最后才用原有 stage 白名单正向判 `ReadOnly`。看不懂的命令只会是 `Unclassified`；`ReadOnly` 只来自白名单（`rg/grep/cat/…`、`git log/status/…` 等且无动态结构）。
  - `exec_risk::ExecRisk { kind: RiskKind, reason }` 是 shell 无关的②③级扫描结论，驱动“必须审批”与提示文案；它**从不**产生 `ReadOnly`，也不参与放行。
- **放行裁决对非 POSIX 分类器不可见**：`exec_admission::release_class` 对 `PowerShell | Cmd` 直接返回 `ExecCommandClass::Unclassified`，不调用 `classify_non_posix`；裁决只依赖 `scan_command_risks` 是否命中 + `release_class(Posix)` 是否 `Risky` + proof。因此 Windows 分类器给 `Risky` 还是 `Unclassified` 都不可能改变“放不放行”的结论。
- **提示文案接线**：`approval_risk_hint(args)` 汇总 `scan_command_risks` 的 reason 与 `classify_exec_command` 的 `Risky.reason`（非 POSIX 窄黑名单只在此被读取），返回 `risk signals: ...`；`permission.rs:159` 把它追加进 `summarize_permission_action` → `PermissionChallenge::action_summary()`。端到端测试断言持证 Windows 样本审批时 `action_summary` 含 `risk`。
- 旧实现的消费方式（审计 P0-2 病灶）：`authorization.rs:336` 的 `classify_exec_args` 返回 `Unclassified` 也会被 `exec_classified_auto` 当成可自动放行；非 POSIX 窄黑名单只做到“命中时挡一下”，`del /s /q`、`iex(...)` 无空格、`& (gcm i*x)` 等漏判后直接放行，且 `Risky.reason` 并未进入审批文案。现已彻底替换。

## 6. 红→绿反证

统一前缀（在 worktree 内）：

```bash
cd /d/qaqh-wt-pkg-a-admission/core
export CARGO_TARGET_DIR=D:/QAQHarness/core/target
bash /d/qaqh-wt-coord/with-cargo-lock.sh pkg-a-admission /d/qaqh-wt-pkg-a-admission -- <cargo 命令>
```

### 6.1 红：未改产品代码的基线（最终版测试）

做法（诚实说明）：在提交 `16e5a7fa` 后，把自己的 worktree 中 6 个被改产品文件 `git restore --source=feat/sandbox-pkg-a -- …`、临时移走两个新模块（测试只依赖既有公开 API，故可在基线编译），然后运行最终版测试；跑完立即从 `HEAD` 恢复并以 `git status` 核对与 HEAD 一致。

命令：`cargo test --locked --offline -j1 -p qaqh-tools --test sandbox_pkg_a_admission -- --nocapture`
日志：`spike/sandbox-pkg-a/admission-red-final-test.log`（首次基线红日志另存 `admission-red.log`）

```text
Finished `test` profile [unoptimized + partial debuginfo] target(s) in 20.15s
running 1 test
thread 'admission_order_and_unclassified_proof_end_to_end' (11280) panicked at crates\qaqh-tools\tests\sandbox_pkg_a_admission.rs:77:5:
with-proof WorkspaceWrite sensitive ssh redirect `cat ~/.ssh/id_rsa > /tmp/qaqh-a1-out.txt`: expected ApprovalRequired, got Authorized(SandboxClassified)
```

解读：真实 Windows preflight 已签发出有效证明；旧实现在 `WorkspaceWrite` 下对含重定向的敏感读返回 `Authorized(SandboxClassified)`，复现 P0-1/P0-2。若无证明阶段（阶段 0）失败则会更早 panic，日志表明阶段 0 与真实 preflight 取证均通过，红灯来自旧准入逻辑本身。

### 6.2 顺序变异红证（A-2 的“打乱顺序必失败”）

在两个变异中均只临时改 `exec_admission.rs`（未提交），运行后 `git restore --source=HEAD` 恢复并核对 `git status` 干净：

| 变异 | 临时改动 | 命令（同上） | 日志与失败摘录 |
|---|---|---|---|
| M1 证明挪到最前 | 在 `sandbox_exec_auto` 开头加 `if matches!(proof, ProofCoverage::Covered) { return true; }`，越过①②③与 eligible | `… --test sandbox_pkg_a_admission -- --nocapture` | `admission-mutation-m1-proof-first.log`：`with-proof with_escalated_permissions=true runs outside the sandbox: expected ApprovalRequired, got Authorized(SandboxClassified)` |
| M2 去掉第①级 | 把 `if self_admin_hit { return false; }` 替换为 `let _ = self_admin_hit;` | 同上 | `admission-mutation-m2-no-self-admin.log`：`A-2 protected path + ReadOnly + proof (rule ① must win): expected ApprovalRequired, got Authorized(SandboxClassified)` |

说明：M1 在较早一版测试中先命中 `sensitive ssh redirect` 用例；最终版测试新增了更靠前的 `with_escalated_permissions` 用例，故现在先在那里失败——同样是“证明越过前置规则”导致。M2 直接说明若没有第①级，正向 `ReadOnly` + 有效证明会让受保护会话路径被自动放行。

### 6.3 绿：修复后（提交 `16e5a7fa` 对应源码）

| # | 命令（统一前缀） | 日志 | 结果摘录 |
|---|---|---|---|
| G1 | `cargo test --locked --offline -j1 -p qaqh-tools --test sandbox_pkg_a_admission -- --nocapture` | `admission-green-e2e.log` | `test admission_order_and_unclassified_proof_end_to_end ... ok`；`test result: ok. 1 passed; 0 failed`（真实 preflight ~3s） |
| G2 | `cargo test --locked --offline -j1 -p qaqh-tools --lib permission::exec_ -- --nocapture` | `admission-green-unit.log` | `test result: ok. 17 passed; 0 failed; … 466 filtered out`（exec_admission 8 + exec_risk 9） |
| G3 | `cargo test --locked --offline -j1 -p qaqh-tools --lib permission::command_class::tests -- --nocapture` | `admission-green-permission__command_class__tests.log` | `test result: ok. 8 passed; 0 failed` |
| G4 | `cargo test --locked --offline -j1 -p qaqh-tools --lib workspace::authorization::tests -- --nocapture` | `admission-green-workspace__authorization__tests.log` | `test result: ok. 15 passed; 0 failed` |
| G5 | `cargo test --locked --offline -j1 -p qaqh-tools --lib permission:: -- --test-threads=1` | `admission-green-permission-module.log` | `test result: ok. 56 passed; 0 failed; … 427 filtered out` |
| G6 | `cargo test --locked --offline -j1 -p qaqh-sandbox --lib -- --test-threads=1` | `admission-green-sandbox-lib.log` | `test result: ok. 43 passed; 0 failed`（含新 `proof_covers_only_the_effective_exec_backend ... ok`） |
| G7 | `cargo test --locked --offline -j1 -p qaqh-sandbox --test enforcement_proof` | `admission-green-sandbox-enforcement-proof-it.log` | `test result: ok. 1 passed; 0 failed` |
| G8 | `cargo check --locked --offline -j1 -p qaqh-engine` | `admission-green-check-engine.log` | `Finished dev profile … in 2m 47s`，exit 0 |
| G9 | `cargo check --locked --offline -j1 -p qaqh-tools --no-default-features` | `admission-green-check-no-local-exec.log` | `Finished dev profile … in 1m 08s`，exit 0（仅既有 `unused import` 警告） |
| G10 | `git diff --check` | — | 无输出，exit 0 |

### 6.4 测试覆盖对照 handoff

- **A-1 无证明**：`WorkspaceWrite` 与 `SandboxRun` × 5 种结构化 `Unclassified`（`rg foo > out.txt`、`rg $(echo x)`、`` rg `echo x` ``、`rg foo &`、`rg 'unterminated`）、6 种敏感包裹、10 种高危包裹、16 个 Windows 样本，全部断言 `ApprovalRequired`。
- **A-1 有证明**：同样 5 种无害 `Unclassified` 在两个级别均 `Authorized` 且 `grant() == SandboxClassified`；正向 `ReadOnly` `rg foo src` 亦放行；6 种敏感（`~/.ssh/id_rsa` 重定向/反引号/命令替换/未闭合引号/后台、`.env` 命令替换/后台、`.aws/credentials` 重定向）全部 `ApprovalRequired`；10 种高危（删除/下载/环境转储/网络 git 的各种包裹）全部 `ApprovalRequired`。
- **A-1 “确实在沙箱内”**：持证时 `with_escalated_permissions=true`、`sandbox_spec = disabled()`、`sandbox_spec.backend = None`（解析为裸跑）、`ReadOnly` 级别均 `ApprovalRequired`；`AutonomousSandbox` 下 `Denied`。
- **A-2 顺序**：真实受保护路径 `sessions_dir()/pkg-a-admission-probe/messages.jsonl`：`rg foo <path>` 被正向判 `ReadOnly`，持证仍审批（第①级压过第⑤级）；`echo $(rg foo <path>)` 被判 `Unclassified`，持证仍审批（第①级先于证明/自动放行）。单测 `self_admin_rule_precedes_positive_readonly_and_proof` 固定①>⑤；`sensitive_and_high_risk_never_auto_allow_even_with_proof`/`unclassified_without_proof_always_require_approval` 固定②③④的先后关系；M1/M2 变异证明测试对顺序敏感。
- **A-3 Windows**：16 个样本（`del /s /q`（cmd 与 pwsh 两种方言）、`rd /s /q`、`Remove-Item -Recurse`、`Remove-Item -Rec`、`ri -rf`、`iex(...)` 无空格、`& (gcm i*x)`、`[Net.WebClient]`、`certutil -urlcache`、`bitsadmin`、`Start-Process`、`python -c`、`Get-ChildItem $env:`、`Get-ChildItem Env:`、`gci env:`）：无证明×两级全部审批；持证×`WorkspaceWrite` 全部审批且 `action_summary` 带 `risk` 提示；持证普通非 POSIX `Get-ChildItem src`、`Get-ChildItem src | Select-Object -First 3` 自动放行；旧分类器在这批样本上至少给出过 `Risky`（`legacy_risky_hints > 0`），但放行结论不受它控制（单测 `windows_legacy_classifier_is_advisory_only` 断言 `release_class` 对非 POSIX 的三个写法恒 `Unclassified`，`approval_risk_hint` 才含 `recursive delete`/`network`/`arbitrary code execution`/`environment dump`）。

## 7. 行数前后（B11）

| 文件 | 基线 `e6a45375` | 交付 `16e5a7fa` | 约束 | 结论 |
|---|---|---|---|---|
| `qaqh-tools/src/workspace/authorization.rs` | 1186 | **1134** | 净行数 ≤ 1186，只允许 ≤10 行薄接线 | 达标（净减 52；diff +20/−72，其中新增接线为 :316-322 的 6 行调用；新逻辑 0 行在该文件） |
| `qaqh-tools/src/permission/command_class.rs` | 933 | **932** | 不得破 1000 | 达标（迁出敏感函数、测试与文档调整后净减 1） |
| `qaqh-tools/src/permission/permission.rs` | 975 | **981** | 不得破 1000 | 达标（仅 +6 行提示接线含空行） |
| `qaqh-tools/src/permission/exec_admission.rs` | — | 474（新增） | 新子模块 | 其中 `#[cfg(test)]` 约 250 行（:225 起，8 个单测） |
| `qaqh-tools/src/permission/exec_risk.rs` | — | 895（新增） | 新子模块 | 其中 `#[cfg(test)]` 约 217 行（:679 起，9 个单测） |
| `qaqh-sandbox/src/enforcement.rs` | 191 | 247 | 未列为 B11 管制文件 | 新增 `covers_exec` + `effective_exec_backend` + 文档 |
| `qaqh-sandbox/src/preflight/tests.rs` | 256 | 330 | 测试文件（A0 新子模块） | 新增 1 个 `covers_exec` 证明测试 |
| `qaqh-tools/tests/sandbox_pkg_a_admission.rs` | — | 452（新增） | 新测试文件，未追加到 `process/exec/tests.rs` | — |

## 8. 对既有测试的调整（均为语义收紧，不是放宽）

- `command_class.rs::tests::posix_dynamic_or_structural_forms_fail_closed`：`echo hi & rm -rf /tmp` 旧期望 `Unclassified` → 现为 `Risky{"recursive delete"}`（后台删除不再被短路）；`find . -delete` `Unclassified` → `Risky{"file deletion"}`；`python -c 'print(1)'` `Unclassified` → `Risky{"arbitrary code execution"}`。
- 其余原期望不变且全绿：`rg foo > out.txt`/`rg $(echo x)`/反引号/后台无害/未闭合引号仍 `Unclassified`；`cat .env.example` 仍 `ReadOnly`；`pwsh` 的旧窄黑名单用例（`Remove-Item -Recurse`、`Get-Content .env`、`iex (iwr …)`、`Get-ChildItem Env:` → `Risky`；`Get-ChildItem src`/`rg foo src` → `Unclassified`）原样通过。
- `authorization.rs::tests`：`exec_write_isolation_wired()` 从 `SandboxCapabilities::detect().filesystem_write_isolation` 改为 `enforcement_proof().is_some_and(|p| p.is_current())`（lib 单测进程不跑 preflight → false，断言仍全部走审批分支，与旧基线在 A0 之后的可观察行为一致）；`auto_enforced` 判定改用同一 `write_enforced`；两处 `cat <sessions>/messages.jsonl` 断言由“`write_enforced` 时 Authorized”改为**恒 `ApprovalRequired`**（P1-14 已使其为自管理路径，B2 第①级必须压过自动放行）。

## 9. 未验项与已知局限（宪法第 13 条）

1. **Linux 实机未验**：本机为 Windows 11。`effective_exec_backend` 的 Linux 分支、`#[cfg(not(windows))]` 测试分支只编译检查了 Windows 目标（未做 Linux 交叉编译/实机）。按 A0 决策 Linux 不签发证明，预期行为：`enforcement_proof() == None` → 所有沙箱分类 exec（含 `ReadOnly`）转审批；但该行为**未在 Linux 实机跑过**。Linux 真写隔离探针、bwrap/Landlock 执行属包 C；包 C 打开 Linux 证明签发时须同步核对 `effective_exec_backend` 与 `prepare_pty_launch`/`wrap_command` 的选择一致。
2. **`qaqh-tools` 全量 lib 测试/完整集成 harness 未跑**：只跑了 `permission::`（56，含全部权限/分类/新模块测试）、`workspace::authorization::tests`（15）、独立集成目标 `--test sandbox_pkg_a_admission`（1）。其余模块单测、`tests/integration.rs` 整包（含 P1-14 的 `sandbox_pkg_a_self_admin` 目标）未编译运行；P1-14 行为由 `authorization::tests` 与新端到端 A-2 用例间接覆盖。
3. **下游仅 `cargo check -p qaqh-engine`**：未跑 `qaqh-engine`/`qaqh-core`/`qaqh-server` 等测试；`--no-default-features` 只做了 `cargo check`（未跑该特性下单测）。
4. **UI 展示未实测**：只断言 `PermissionChallenge::action_summary()` 字符串包含风险提示；桌面端实际渲染、审批弹窗布局未验（本切片不改 UI）。
5. **执行层未真跑命令**：持证自动放行/转审批只验证到 `admit_with_context` / `PermissionChallenge`；未真正 `spawn_sbx_interactive` 执行这些样本（执行层属既有实现/包 C 范围）。
6. **扫描器是启发式，不是“已覆盖全部逃逸”的证明**：高级混淆（变量间接、base64/`-enc` 解码后执行、`& $sb` 动态调用、别名重定义、函数包装、嵌套脚本文件内容、`Set-Content` 等未列举 cmdlet）可能不被②③命中，此时命令仍是 `Unclassified`，**持证（Windows）会被自动放行**——这正是 ADR-0073 决策 2 的取舍（无证明一律审批）。Windows 在 AppContainer 接通前无网络隔离，持证样本中的下载/代码执行只能靠扫描器拦截；本切片不承诺黑名单完备，后续如需更强保证应由包 D/AppContainer 或策略收紧承担，而不是继续堆黑名单。
7. **误报取舍**：原文特征 `webclient`/`downloadstring`/`downloadfile` 等即使出现在引号字面量（如文档字符串）也会命中并转审批；`& (` 在 POSIX 后台子 shell 中也可能被判代码执行。这是 fail-closed 的误报方向，接受为审批摩擦。
8. **`effective_exec_backend` 是执行层选择的镜像**：若以后新增/调整后端（如 AppContainer）而不同步更新 `enforcement.rs:149`，可能出现“证明覆盖判断与实际启动不一致”。已把函数放在 `qaqh-sandbox` 并写明与 `wrap_command`/`prepare_pty_launch` 的对应关系；建议后续改动强制同改并扩大 `preflight/tests.rs` 的 `proof_covers_only_the_effective_exec_backend`。
9. **`permission.rs` 的既有 “sandbox not enforced” 告警仍读取能力布尔**：仅用于审批文案提示（非授权），本切片未改其语义；未把该告警改成 proof 口径。

## 10. 对后续 B7（会话授权）/ 包 C 的接口提示

- **唯一自动放行入口**：`permission::exec_admission::sandbox_classified_auto(&ToolInvocation, &ToolCallContext, sandboxed, &workspace_root)`。B7 改造 `qaqh-engine/src/tool_job.rs` 的 `precheck` / `is_session_approved` 时，应保留该函数作为 `GrantKind::SandboxClassified` 的唯一来源；会话授权不应把“本次 `sandbox_classified_auto` 返回 false（尤其命中第①②③级）”的命令按前缀整类放成自动执行。建议会话授权键绑定到具体命令/参数哈希，并复用 `exec_risk::scan_command_risks` 的 `RiskKind`/reason 做审批分类与提示；不要在 `tool_job.rs` 再直接读 `SandboxCapabilities.filesystem_write_isolation` 或 `exec_backend_enforces_write_isolation` 做“自动放行”。
- **审批文案**：`exec_admission::approval_risk_hint(&args)` 是纯函数，可继续作为 B7 审批视图的风险提示来源；非 POSIX 分类器只经此进入文案。若 B7 需要结构化风险类别，可把 `ExecRisk::kind()` 提升为 `pub` 视图（当前 `exec_risk` 为 `pub(crate)`，`ExecRisk` 字段私有、带 getter）。
- **证明/后端解析共享 API**：`qaqh_sandbox::EnforcementProof::covers_exec(&SandboxSpec)`、`qaqh_sandbox::enforcement::effective_exec_backend(&SandboxSpec)`、既有 `SandboxCapabilities::write_isolation_proven(&proof)`。包 C 在 Linux 接入真实写隔离探针时，请同步更新 `backend_has_live_write_probe` 与 `effective_exec_backend` 的 Linux 分支，并为“Auto 解析到 Landlock 但缺 helper”等裸跑路径保留 `None`。
- **命令分类公开 API**：`classify_exec_command` / `classify_exec_args` 仍导出（含非 POSIX 窄黑名单语义，仅作提示/兼容）；任何新调用方不得用它单独决定放行，放行只走 `sandbox_classified_auto`。

## 11. 日志清单（均在 `spike/sandbox-pkg-a/`）

- 红证：`admission-red-final-test.log`（最终测试对基线产品代码）、`admission-red.log`（首次基线红）、`admission-mutation-m1-proof-first.log`、`admission-mutation-m2-no-self-admin.log`。
- 绿证：`admission-green-e2e.log`、`admission-green-unit.log`、`admission-green-permission__command_class__tests.log`、`admission-green-workspace__authorization__tests.log`、`admission-green-permission-module.log`、`admission-green-sandbox-lib.log`、`admission-green-sandbox-enforcement-proof-it.log`、`admission-green-check-engine.log`、`admission-green-check-no-local-exec.log`。
- A0 既有日志（`proof-report.md` 等）未改动。
