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

- `qaqh-sandbox --lib`（本机 Windows，`cargo test --locked --offline -j1 -p qaqh-sandbox --lib`，共享 `CARGO_TARGET_DIR=D:/QAQHarness/core/target`）：运行中/待回填。
- `qaqh-tools --lib`（本机 Windows）：待跑。
- Linux `linux_sandbox` 集成：本机无 Linux 环境，交 ubuntu-latest CI 首跑确认。
