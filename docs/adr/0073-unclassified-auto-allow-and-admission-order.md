# ADR-0073 `Unclassified` 自动放行条件与固定准入顺序

- **状态**: 已实施（2026-12-26 核验补记：`exec_admission.rs` 五级固定准入顺序 + `EnforcementProof` 单一权威 + `qaqhd` 冷启动自动 preflight 已落地并通过 Windows 11 26H2 `sandbox_pkg_a_admission` 与 `qaqh-sandbox` 实测）
- **决策日期**: 2026-12-20
- **决策人**: 仓库所有者（审计 r2 §9 决策①；修复路线于 2026-12-20 会话确认）
- **来源**: [sandbox-security-audit.md](../../sandbox-security-audit.md) r2 §6-1、§9、§10 B1/B2；`sandbox-test-handoff.md` A-1/A-2
- **关联条目**: P0-1、P0-2、P0-8、P0-9（与 ADR-0074 配套）

## 背景

以 HEAD `dd83a078` 的源码为准：

- `core/crates/qaqh-tools/src/permission/command_class.rs:277-284`：POSIX 分类器遇到 `$()`、反引号、重定向 `<`/`>`、后台 `&`、未闭合引号时，在执行任何敏感路径/高危检查之前直接返回 `Unclassified`。
- `core/crates/qaqh-tools/src/workspace/authorization.rs:340-352`：`WorkspaceWrite` 与 `SandboxRun` 下，`ReadOnly | Unclassified` 均可自动放行（只额外检查自管理路径）。
- `core/crates/qaqh-sandbox/src/capability.rs:87-88`：写隔离自检缺失时使用 `cached_write_isolation_verified().unwrap_or(true)`，把"未验证"当成"已验证"。
- 三者叠加（再叠加 Windows 无读/网隔离与 Linux 不执行 deny 规则），模型生成的普通命令即可无审批读到 `~/.ssh/id_rsa` 或执行任意 PowerShell 代码（审计 r2 P0-1 / P0-2 / P0-8 的静态核实结论）。

## 决策

1. 准入判定顺序固定为：**自管理/受保护路径 → 敏感路径 → 高危分类（删除 / 下载 / 代码执行 / 环境转储）→ 隔离能力证明 → 自动放行**。敏感与高危检查必须先于一切 `Unclassified` 短路执行。
2. `Unclassified` 自动放行仅当**同时**满足：
   - (a) 当前后端持有通过 B1 的 `EnforcementProof`（同进程 preflight 实测通过后才能构造；私有构造器，不提供 `Default` / `Deserialize`，不得以 `unwrap_or*` 消费缓存）；
   - (b) 本次调用确实在沙箱中执行。
   任一条件不满足即进入审批（fail-closed）。
3. 分类器对无法理解的命令只能返回 `Unclassified`，不得返回 `ReadOnly`；`ReadOnly` 只能由白名单正向判定。
4. Windows 非 POSIX 分类器仅用于生成审批界面的风险提示文案，不参与放行决策。
5. `qaqh-sandbox/src` 中 `unwrap_or(true)` 消费能力缓存的出现次数清零；新增 CI 守卫（B12），并附红→绿反证。

## 被否决方案

- **`WorkspaceWrite` 只放行 `ReadOnly`（不自动放行 `Unclassified`）**：会大幅增加审批弹窗、造成审批疲劳，且与 Codex 等"沙箱兜底"实践不符；仅在证明存在时自动放行即可兼顾。否决。
- **继续补 PowerShell / Cmd 黑名单作为修复**：变形空间无限（`del /s /q` 被首参 `-` 识别跳过、`iex(New-Object ...)` 无空格分词绕过、`certutil` / `bitsadmin` / `python -c` 等），补不完；黑名单只用于文案提示。否决（审计 r2 批注）。
- **将 `Unclassified` 直接归为 `ReadOnly`**：等于默认放行未知命令。否决。

## 后果

- 包 A 必须先落 B1 `EnforcementProof` 与 `capability.rs` fail-closed，再改分类与放行顺序；Windows 未通过 preflight 时 `Unclassified` 命令全部进审批，这是预期代价。
- `authorization.rs` 当前 1186 行、`command_class.rs` 933 行、`permission.rs` 953 行，受 B11 净行数管制；新逻辑进新子模块，仅允许 ≤10 行接线，避免突破 1000 行。
- 本 ADR 已在 `qaqh-tools::permission::exec_admission` 与 `qaqh-sandbox::{enforcement,preflight}` 落地，并随 ADR-0090 M1-A 补齐 `qaqhd` 冷启动自动 preflight；Windows 11 26H2 实测通过 `cargo test -p qaqh-tools --test sandbox_pkg_a_admission`（1/1）与 `cargo test -p qaqh-sandbox --lib`（46/46）。
