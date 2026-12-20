# 包 A（准入层）整包验收报告

日期：2026-12-20 · 分支：`feat/sandbox-pkg-a`（未合 main、未 push）· 基线 main `dd83a078`

## 1. 包 A 范围与切片

| 切片 | 审计条目 | 提交 | 报告 |
|---|---|---|---|
| A0 | P0-8、B1 | `fb3f172b`（+ `b48e8ea9` 报告）；merge `d16f5fe2` | `spike/sandbox-pkg-a/proof-report.md` |
| A1 | P0-1、P0-2、B2 | `16e5a7fa`（+ `0a2ae78c` 报告）；merge `98dc747a` | `admission-report.md` |
| A2a | P0-9、B7 | `aadc94f1`（+ `c9f5fbf6` 报告）；merge `7b2764a1` | `session-report.md` |
| A2b | P1-5 | `171d50fa` | `stdin-report.md` |
| A3 | P1-14、P1-4、P2-5 | `0b5a1ca9`（P1-14，merge `e6a45375`）；`9d1133df`（其余） | `session-report.md` / 本文 |
| 杂项 | 基线健壮性 | `0e00f372`（A2UI CRLF 测试修复 cherry-pick）、`acd50797`（ExecRisk::kind 仅测试） | — |

合计 15 个 commit（含 merge/报告），66 files changed（含各 `spike/sandbox-pkg-a/` 证据与日志）。

## 2. 已实现要点（对照审计）

- **P0-1/P0-2（A1）**：自管理 → 敏感 → 高危 → 证明 → 自动放行的固定顺序；敏感/高危扫描与结构无关，重定向/`$()`/反引号/后台/未闭合引号不再短路；`ReadOnly` 只由 POSIX 白名单正向判定；Windows 非 POSIX 分类器只做提示。`Unclassified` 自动放行只凭 `preflight::enforcement_proof()` 的当前进程有效证明且 `covers_exec(spec)` 解析实际后端。
- **P0-8（A0）**：不可伪造 `EnforcementProof`（无公开构造、无 Default/Serialize/Deserialize）；Windows `unwrap_or(true)` 清零；Linux seccomp 真读 `Seccomp:` 字段；preflight spawn 失败/panic 不再卡 `Running`，能力保持 fail-closed、可重试。Linux 当前无真实写隔离探针 → 不签发证明（fail-closed，包 C 补）。
- **P0-9（A2a）**：`SessionApprovalStore` 整类布尔物理删除；exec 为「完整 trim 命令前缀 + shell + escalated」，write 为具体路径，Net 不进行会话级放行（只 Once）；批准不再隐式改网络策略；trusted_dirs/writable_roots 过滤自管理/skill 及其祖先目录、历史 trusted_folders 加载过滤；MCP 按 server 保留；自管理与 skill 的 reason 前缀守卫保留。
- **P1-14（A3）**：自管理谓词补 `qaqh.db/-wal/-shm`、`security/workspace-hook-trust-v1.json`、`data_dir/workspace/sessions`；exec-only `is_exec_self_administration_path` 使 `sessions_dir` 的 cwd/参数必须审批（保留普通会话数据对文件工具可读的既有契约）。
- **P1-4（A3）**：AutonomousSandbox 拒 skill 文件写入；workspace 未设置时拒写（读保持自由）；自管理/skill 判定对 exec 与文件工具分别覆盖。
- **P2-5（A3）**：`all_within_workspace` 空集返回 false、改用组件级 `path_within_dir`；写工具 trusted 检查加 `!paths.is_empty()`，堵住空集合空真自动放行。
- **P1-5（A2b）**：`ExecSessionManager` 在会话启动时记录 `unconfined = !sandbox_spec.enabled`；owner 限定的 `session_unconfined` 查询；`WorkspaceToolPort::precheck` 对指向 unconfined 会话的 `write_stdin` 将审批升级为 `risk=high`、`level>=3`，reason/consequence 明示目标在 OS 沙箱外；A2a 保证 write_stdin 不被任何会话/持久授权自动替代。

## 3. 验收证据（全部经 `with-cargo-lock.sh`、`-j1`、共享 `CARGO_TARGET_DIR`）

- `cargo test --locked --offline -j1 -p qaqh-sandbox --lib --test enforcement_proof` → 43 passed（lib）+ 1 passed。
- `cargo test --locked --offline -j1 -p qaqh-tools --lib`（仅 skip 两项与包 A 无关的既存红灯）→ **482 passed, 0 failed**；`workspace::authorization::tests` 16、`permission::permission::tests` 10、新增 integration `sandbox_pkg_a_self_admin` 2 全过。
- `cargo test --locked --offline -j1 -p qaqh-engine --lib tool_job:: -- --test-threads=1 --skip settlement_failure_tests` → **36 passed**（含 A-5 16 条、P1-5 2 条）。
- `cargo check -p qaqh-tools -p qaqh-engine` 无新增 warning；`cargo check -p qaqh-engine --no-default-features` 通过；`cargo check -p qaqh-core` 通过（见 `final-review.log`）。
- 红→绿/变异证据见各切片报告（A-4 未预检能力、A-1/A-2/A-3 证明门、A-5 13 条基线红、A-6 P1-5 关闭升级逻辑的变异红）。

### B11 / gate-10 行数核对（对 main）

| 文件 | main | 现分支 |
|---|---:|---:|
| `qaqh-sandbox/src/preflight.rs` | 1035 | 680 |
| `qaqh-tools/src/workspace/authorization.rs` | 1186 | 1175 |
| `qaqh-tools/src/permission/command_class.rs` | 933 | 932 |
| `qaqh-tools/src/permission/permission.rs` | 953 | 958 |
| `qaqh-engine/src/tool_job.rs` | 745 | 723 |
| `qaqh-engine/src/tool_dispatch.rs` | 678 | 678 |
| `qaqh-engine/src/tool_execute.rs` | 351 | 348 |
| `qaqh-tools/src/process/exec_session/manager.rs`（生产行） | 1565 | 1565（`owner_session_id` 与 `session_unconfined` 移入新 `manager/scope.rs`） |

新增生产文件：`enforcement.rs` 191、`preflight/guard.rs` 381、`exec_admission.rs` 495、`session_grants.rs` 468、`approval_trust.rs` 233、`trust_roots.rs` 103、`manager/scope.rs` ~30（均 <600）；`exec_risk.rs` 896 行但首个 `#[cfg(test)]` 前的 production_lines 仅 51（gate-10 用 `production_lines`），测试类文件均以 `_tests.rs` 结尾被 gate-10 跳过。

## 4. 未验 / 残余（诚实声明）

- **协议/UI 未做**：没有新增「显式开网」独立勾选/字段；Net 的 Session/Persistent 授权被禁用（每次 Once）。P1-5 的「提权审批」通过现有 `PermissionRequestView` 的 risk/level/reason/consequence 表达，未新增专用 UI 控件。→ 后续协议/UI 切片。
- Linux 实机未验（本机 Windows）；Linux 证明恒 None、Unclassified 转审批是设计内 fail-closed；`effective_exec_backend` Linux 分支只经代码审查。
- 未跑全仓测试（仅上述定向 + 三个 crate check）；`qaqh-core`/desktop UI 真实交互未验。
- 既有基线失败（与本包无关，未修）：
  1. `qaqh-engine` `tool_job::settlement_failure_tests::execute_preserves_v2_failure_card_from_tool_execute`（A2a 在基线复现，尚未归因）；
  2. `qaqh-tools` `pwsh_captured_utf8_child_output_survives_oem_host`（WindowsToken × .NET 11 命名管道，候选新发现）；
  3. `qaqh-tools` `workspace::v2::tests::web_fetch_declares_network_host_and_fails_closed_on_bad_args`（实现/测试漂移）。
- 会话授权残余（A2a 报告 §10）：前缀允许同前缀追加纯字面量参数、未绑定 workdir/env；扫描器为启发式；普通外部路径的父目录文件夹信任保留原语义（仅自管理/skill 及祖先过滤）；历史磁盘旧 trusted 条目仅加载时过滤、不清理；`SkipPermissions` 仍可自动放行（全局选择）。
- 包 A **尚未合 main、未 push、未开 PR**；ADR-0073/0074 状态仍为 `已采纳（未实施）`，待所有者决定合入窗口与剩余取舍（MXC 五项）。

## 5. 建议下一步

1. 所有者复核本分支验收并决定是否合入 / 开 PR；
2. 处理 3 项既有基线红与 MXC 五项取舍；
3. 包 C（Linux 执行面）/ 包 B/D（Windows，等 MXC 裁决）尚未启动。
