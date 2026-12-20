# ADR-0078 沙箱与工具 CI 基线闸门

- **状态**: 已采纳（未实施）
- **决策日期**: 2026-12-20
- **决策人**: 仓库所有者（2026-12-20 会话认可修复路线中的 PR-0"补 CI 测试基线"）
- **来源**: 审计 r2 §五（修复包）、§七（反证测试计划）、§十 B12；`sandbox-test-handoff.md` §1（测试分层）

## 背景

- HEAD `dd83a078` 的 [ci.yml](../../.github/workflows/ci.yml) 对 `qaqh-sandbox` / `qaqh-tools` 两个 crate **零测试引用**；ubuntu-latest runner 也未安装 bubblewrap。审计 r2 的 P0 修复（包 A/B/C/D）与 B12 守卫若没有 CI 执行，"全绿"就只能靠本机口头证明（宪法第 12、13 条）。
- 仓库测试共享进程全局状态，`core/.cargo/config.toml` 已设 `RUST_TEST_THREADS=1`。HEAD 静态统计：`qaqh-sandbox/src` 有 38 个单测、`qaqh-tools/src` 有 465 个可运行单测（`--lib` 实跑口径），此前都不在远端门禁里。
- Windows 的 AppContainer / ProjFS / ACL 集成套件依赖管理员权限或 Windows 可选功能，且正处于可能被整体替换/删除的窗口（包 B/D，审计 §11.5），本轮不接入；Linux 的 helper 集成套件轻量、在 ubuntu-latest 可直接运行，先接为防线。

## 决策

1. 新增 CI job `sandbox-tools-baseline`（matrix：`ubuntu-latest` + `windows-latest`），至少执行：
   - `cargo test --locked -j2 -p qaqh-sandbox --lib -- --test-threads=1`（两端）
   - `cargo test --locked -j2 -p qaqh-tools --lib -- --test-threads=1`（**仅 Linux**；Windows 基线尚有既有红灯，见"基线记录"，消红前不纳入阻塞门禁，由 `pr0-tools-red` 追踪）
2. ubuntu job 安装 `bubblewrap` 后追加
   `cargo test --locked -j2 -p qaqh-sandbox --test integration linux_sandbox -- --test-threads=1 --nocapture`；
   Windows 上不跑该 Linux 专测。
3. 该 job 与既有 job 同级、失败即阻断；**禁止** `continue-on-error`、`#[ignore]` 掩盖新增红灯；已有红灯必须修真绿（宪法第 12 条）。
4. 后续在 `qaqh-sandbox` / `qaqh-tools` 新增的反证测试必须落在可被 CI 执行的测试目标中；Windows L3 套件与 Windows `qaqh-tools` 单测在包 B/D/E 或 `pr0-tools-red` 中消红后按平台接入本 job 或新增 job，并补 ADR。
5. 本轮只做现状基线，不修改业务逻辑；若基线有红灯，在 PR 描述与审计报告中逐条登记并由对应修复包消红。测试健壮性修复（如行尾归一化）若断言不变，可随本基线一并落。

## 被否决方案

- **只在本机跑、不开 CI**：违反宪法第 12/13 条，且 8 GiB 宿主无法跑 Linux 集成。否决。
- **把 `qaqh-sandbox` / `qaqh-tools` 全量集成测试（含 Windows AppContainer / ProjFS）一次性都接进 CI**：依赖管理员 / 可选功能，且相关原语可能整体删除，会制造不稳定红灯并浪费。否决（后续按包接入）。
- **先加 `continue-on-error` 观察**：掩盖红灯，违宪。否决。
- **在 CI 中 `--skip` 掉已知失败用例仍把 Windows `qaqh-tools --lib` 计为门禁**：等同于把红灯藏起来。否决（先不纳入，消红后恢复）。

## 后果

- CI 时长增加（`qaqh-sandbox` 两端单测 + `qaqh-tools` Linux 单测 + Linux 沙箱集成）；换来包 A–D 的核心反证真正可机器验证。
- 基线首跑结果记录于本节"基线记录"；出现既有红灯时按决策 5 登记并消红，不静默放宽断言。
- **已知缺口**：Windows 上 `qaqh-tools --lib` 暂不进门禁（既有红灯见下）；Windows L3（AppContainer / ProjFS / ACL 回收）也仍缺 CI 覆盖。前者由 `pr0-tools-red` 消红后恢复，后者在包 B/D/E 按平台接入并补 ADR。在此之前不得把这类"本机通过"表述为 CI 已验证。

## 基线记录（2026-12-20，本机 Windows 11 Pro 26H2 build 26300.10253）

- `qaqh-sandbox --lib`（`cargo test --locked --offline -j1 -p qaqh-sandbox --lib`，共享 `CARGO_TARGET_DIR=D:/QAQHarness/core/target`）：**38 passed，0 failed，0 ignored**（冷编译 1m56s）。
- `qaqh-tools --lib`（同一环境，465 项）：**3 项既有红灯**，其余 462 项在跳过这 3 项后全绿（`test result: ok. 462 passed; 0 failed; 0 ignored`）。逐项登记：
  1. `process::exec::tests::pwsh_captured_utf8_child_output_survives_oem_host` —— **产品兼容性缺陷**（非测试问题）。测试经 `make_ctx → SandboxSpec::workspace_write → resolve_windows_backend → WindowsToken` 在受限令牌沙箱内运行；嵌套 `pwsh` 访问 `\\.\pipe\LOCAL\dotnet_<guid>` 被拒（`Access to the path ... is denied`），测试进程以 `0xe06d7363` 收尾。同一嵌套脚本在沙箱外手工运行成功；该 pipe 名与 [dotnet/runtime PR #125643](https://github.com/dotnet/runtime/pull/125643) 给 .NET 11 的 Windows 子进程 stdout/stderr 父端引入的异步命名管道一致（本机 PowerShell 7.7.1）。判定：WindowsToken 受限令牌与 .NET 11 命名管道不兼容；待 Windows 后端替换（MXC/AppContainer）或专门修复后复验。**未修，不得忽略。**
  2. `workspace::authorization::tests::exec_cwd_in_session_dir_blocks_auto_approve_even_for_relative_reads` —— 审计 **P1-14**（自管理路径守卫漏 `sessions_dir()` 等）。已在包 A 切片 `feat/sandbox-pkg-a-misc` 修复并验证（commit `0b5a1ca9`）：新增 `is_exec_self_administration_path` 供 exec 守卫使用（保留既有"普通会话数据可读"契约），自管理谓词补 `qaqh.db/-wal/-shm`、`security/workspace-hook-trust-v1.json`、`data_dir/workspace/sessions`。**尚未合入 PR-0 分支**（属包 A）。
  3. `workspace::v2::tests::web_fetch_declares_network_host_and_fails_closed_on_bad_args` —— 既有实现/测试漂移（非沙箱）：缺 `url` 时实现返回 `field_violation`，测试期望 `resource_missing`。未修、未判定哪边是预期；不属本次审计范围，交后续小修。
- 另：`workspace::a2ui::tests::bundled_qaqh_a2ui_skill_example_compiles_cleanly` 在 Windows CRLF 检出下失败（SKILL.md 被 `text=auto` 检出为 CRLF，测试按 LF 查 ```` ```json\n ````）。**已在 PR-0 修复**（`9a48539a`：先归一化 `\r\n`→`\n` 再解析围栏，断言不变）；红→绿已实测。
- Linux `linux_sandbox` 集成与 `qaqh-tools --lib` on ubuntu：本机无 Linux 环境，交 ubuntu-latest CI 首跑确认。

## 第二阶段 Windows MXC 复验（2026-12-21，ADR-0080）

- Windows 11 Pro 26H2 build 26300.10253 上，`qaqh-tools --lib` 在 MXC 后端下 **501 passed / 0 failed / 0 ignored**（`--test-threads=1`，约 66s）；`qaqh-sandbox --lib` **37 passed**，`qaqh-sandbox --test mxc_windows` **7 passed**（真实 MXC），`enforcement_proof` **1 passed**。原先的 `pwsh_captured_utf8_child_output_survives_oem_host` 失败随受令牌/ProjFS 后端删除而转绿；`web_fetch` 用例中缺 `url` 的旧期望 `resource_missing` 与当前严格参数解码的 `field_violation` 对齐（同测试同时断言 `ErrorDetail::FieldViolation`），不再是红灯。
- 已在 `sandbox-tools-baseline` job 增加 `scripts/sandbox-b12-guard.sh`（B12 静态守卫）与全 workflow `MXC_TELEMETRY_COMPONENT_PATH=""`。**尚未恢复 Windows `qaqh-tools --lib` 阻塞门禁**：GitHub-hosted `windows-latest` 是否具备 MXC ProcessContainer 所需 Windows 11 24H2+/PSEC 能力尚未验证；真实 MXC 测试目前以本机 Windows 11 26H2 证据为准，待具备 MXC 的 runner 验证后再按本 ADR 决策 4 接入。不得把 Linux CI 通过表述为 Windows MXC CI 已验证。
