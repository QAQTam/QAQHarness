# ADR-0078 沙箱与工具 CI 基线闸门

- **状态**: 已采纳（未实施）
- **决策日期**: 2026-12-20
- **决策人**: 仓库所有者（2026-12-20 会话认可修复路线中的 PR-0"补 CI 测试基线"）
- **来源**: 审计 r2 §五（修复包）、§七（反证测试计划）、§十 B12；`sandbox-test-handoff.md` §1（测试分层）

## 背景

- HEAD `dd83a078` 的 [ci.yml](../../.github/workflows/ci.yml) 对 `qaqh-sandbox` / `qaqh-tools` 两个 crate **零测试引用**；ubuntu-latest runner 也未安装 bubblewrap。审计 r2 的 P0 修复（包 A/B/C/D）与 B12 守卫若没有 CI 执行，"全绿"就只能靠本机口头证明（宪法第 12、13 条）。
- 仓库测试共享进程全局状态，`core/.cargo/config.toml` 已设 `RUST_TEST_THREADS=1`。HEAD 静态统计：`qaqh-sandbox/src` 有 38 个单测、`qaqh-tools/src` 有 517 个单测，此前都不在远端门禁里。
- Windows 的 AppContainer / ProjFS / ACL 集成套件依赖管理员权限或 Windows 可选功能，且正处于可能被整体替换/删除的窗口（包 B/D，审计 §11.5），本轮不接入；Linux 的 helper 集成套件轻量、在 ubuntu-latest 可直接运行，先接为防线。

## 决策

1. 新增 CI job `sandbox-tools-baseline`（matrix：`ubuntu-latest` + `windows-latest`），至少执行：
   - `cargo test --locked -j2 -p qaqh-sandbox --lib -- --test-threads=1`
   - `cargo test --locked -j2 -p qaqh-tools --lib -- --test-threads=1`
2. ubuntu job 安装 `bubblewrap` 后追加
   `cargo test --locked -j2 -p qaqh-sandbox --test integration linux_sandbox -- --test-threads=1 --nocapture`；
   Windows 上不跑该 Linux 专测。
3. 该 job 与既有 job 同级、失败即阻断；**禁止** `continue-on-error`、`#[ignore]` 掩盖新增红灯；已有红灯必须修真绿（宪法第 12 条）。
4. 后续在 `qaqh-sandbox` / `qaqh-tools` 新增的反证测试必须落在可被 CI 执行的测试目标中；Windows L3 套件在包 B/D/E 中按平台接入本 job 或新增 job，并补 ADR。
5. 本轮只做现状基线，不修改业务逻辑；若基线有红灯，在 PR 描述与审计报告中逐条登记并由对应修复包消红。

## 被否决方案

- **只在本机跑、不开 CI**：违反宪法第 12/13 条，且 8 GiB 宿主无法跑 Linux 集成。否决。
- **把 `qaqh-sandbox` / `qaqh-tools` 全量集成测试（含 Windows AppContainer / ProjFS）一次性都接进 CI**：依赖管理员 / 可选功能，且相关原语可能整体删除，会制造不稳定红灯并浪费。否决（后续按包接入）。
- **先加 `continue-on-error` 观察**：掩盖红灯，违宪。否决。

## 后果

- CI 时长增加（两个 crate 的单元测试 + Linux 沙箱集成）；换来包 A–D 的核心反证真正可机器验证。
- 基线首跑结果记录于 PR 与本节"基线记录"；出现既有红灯时按决策 5 登记并消红，不静默放宽断言。
- Windows L3（AppContainer / ProjFS / ACL 回收）目前仍缺 CI 覆盖，这是已知缺口，由包 B/D 的测试接入补齐；在此之前不得把 Windows L3 的"本机通过"表述为 CI 已验证。

## 基线记录（待补 / 2026-12-20）

- `qaqh-sandbox --lib`（本机 Windows 11 build 26300，`cargo test --locked --offline -j1 -p qaqh-sandbox --lib`，共享 `CARGO_TARGET_DIR=D:/QAQHarness/core/target`）：**38 passed，0 failed，0 ignored**（冷编译 1m56s）。
- `qaqh-tools --lib`（同一 Windows 环境）：**既有红灯，未通过**。
  - 全量运行到 `process::exec::tests::pwsh_captured_utf8_child_output_survives_oem_host` 时测试进程异常终止（exit `0xe06d7363`），此前 286 项通过；单独运行该用例可复现断言失败：嵌套 `pwsh` 访问 `\\.\pipe\LOCAL\dotnet_<guid>` 被拒（`Access to the path ... is denied`），期望输出未出现。同脚本脱离测试 harness 手动运行可以通过，提示与 QAQH exec 的最小环境或本机 PowerShell 7.7.1（Microsoft Store 版）的交互有关，**根因尚未定位**。
  - 加 `--skip pwsh_captured_utf8_child_output_survives_oem_host` 继续：334 项通过后在 `workspace::a2ui::tests::bundled_qaqh_a2ui_skill_example_compiles_cleanly` 失败（"qaqh-a2ui SKILL.md must contain a ```json example"）。原因是 `git worktree add` 的 Windows checkout 把 `text=auto` 的 SKILL.md 写成 CRLF，而测试对 `include_str!` 内容按 LF 的 ```` ```json\n ```` 精确查找（主工作树该文件是 LF）。这是 checkout 行尾敏感，不是业务逻辑断言；CI 上是否复现待首次运行确认。
  - 以上红灯均为 **主分支既存问题**，不是本 PR 引入；在修复前，本 job 在 Windows 上不会全绿。不得用 `#[ignore]` / 放宽断言 / `continue-on-error` 掩盖，须按决策 5 由后续小修或包 A 消红并在审计登记。
- Linux `linux_sandbox` 集成与 `qaqh-tools --lib` on ubuntu：本机无 Linux 环境，交 ubuntu-latest CI 首跑确认。
