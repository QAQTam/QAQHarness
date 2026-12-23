# ADR-0086 Linux 沙箱包 C 解冻落地与 macOS Fail-Closed

- **状态**: 已实施（Linux 本机实测全绿；未验范围见 §验证状态）· 2026-12-23
- **决策日期**: 2026-12-23
- **决策人**: 仓库所有者（2026-12-23 确认 3 项裁决）
- **来源**: [sandbox-security-audit.md](../../sandbox-security-audit.md) r2（P0-3 / P0-4 / P0-8 / P1-1 / P1-2 / P1-6 / P1-7 / P3-1 / P3-2）、[v27_0_0_day1_cve_audit.md](../v27/v27_0_0_day1_cve_audit.md) H-01
- **关联**: 解冻 [ADR-0080](0080-windows-mxc-execution-layer-and-linux-freeze.md) 决策 7 中的 Linux 执行层；承接 [ADR-0073](0073-unclassified-auto-allow-and-admission-order.md)（B1 证明）、[ADR-0075](0075-cross-platform-protected-paths-single-source.md)（B4 单一受保护清单）；修正 [ADR-0084](0084-cap-std-boundary-pilot.md)（`a34bebb3`）在 `trust_roots.rs` 遗漏 `data_dir/workspace/sessions` 的回归。

## 背景

2026-12-23 回到 Linux（`7.4.0-1-mainline`、`bwrap 0.13.1`、Landlock ABI 12、Seccomp 可用）执行沙箱基线测试，实测暴露：

1. `qaqh-sandbox --lib` 红灯：`preflight::tests::spawn_failure_fails_closed_and_is_retryable`——Linux `SandboxCapabilities::detect()` 仅凭静态探测返回 `filesystem_write_isolation = true`，未对齐 `enforcement::current()`；
2. `qaqh-tools --test integration sandbox_pkg_a_self_admin` 红灯：`a34bebb3` 将 `trust_roots.rs` 中 `data_dir/workspace/sessions` 替换为 `sessions_dir()`，使实际位于 `<data_dir>/workspace/sessions/<id>/trusted_folders.json` 的信任文件脱离自管理保护；
3. `qaqh-sandbox` Linux 执行层仍存在裸 `"bwrap"`、无 `--clearenv`/环境未分离（P0-3）、`--ro-bind / /` 无读隔离、忽略 `deny_write_paths`/`writable_files`/`protected_paths`（P0-4）、缺 `--new-session` 与 `bwrap` 下未叠加 helper/seccomp/rlimit（P1-1/P1-2）、seccomp 放行 `AF_UNIX`（P1-6）、PTY payload 可预测文件名 TOCTOU（P1-7）、`unsafe set_var`（P3-1）、未知子命令落入 `run_helper`（P3-2），以及 macOS 静默退回 `SandboxBackend::None`。

## 决策

1. **`sessions_dir()` 保护口径（选项 A）**：保留 `qaqh_config::platform::sessions_dir()` 在 `self_administration_paths()` 中（全面拦截文件工具读写与 exec），同时恢复 `data_dir/workspace/sessions` 以保护 `trusted_folders.json`。同步更新 `permission.rs` 单测与 `sandbox_pkg_a_self_admin.rs` 集成测试。
2. **macOS 冻结期间 Fail-Closed**：`wrap_command` 与 `prepare_pty_launch` 在 `spec.enabled` 且非 Linux/Windows 时直接返回不可用错误，`preflight` 返回 `Failed`；绝不静默返回 `SandboxBackend::None` 裸跑。只有显式提权审批才在沙箱外执行。
3. **Linux `NetworkPolicy::Deny` 默认拒绝 `AF_UNIX`（选项 A）**：seccomp 在 `SYS_socket` 与 `SYS_socketpair` 上拒绝 `AF_UNIX`、`AF_INET`、`AF_INET6`、`AF_NETLINK`、`AF_PACKET`、`AF_VSOCK`、`AF_ALG`（返回 `EPERM`），彻底阻断沙箱直连 `daemon.sock` / `docker.sock`。
4. **B3 包装进程与沙箱内命令环境分离**：拆分 `WrapperEnv`（固定最小 `PATH=/usr/bin:/bin`）与 `ChildEnv`（拒绝 `LD_*`、`BASH_ENV`、`PROMPT_COMMAND`、`NODE_OPTIONS`、`QAQH_SANDBOX_EXEC` 等劫持键）；`bwrap` 仅从 `/usr/bin/bwrap` 或 `/bin/bwrap` 绝对路径解析，使用 `--clearenv`，`ChildEnv` 经 `SandboxRequest.env` 在沙箱内 `execvp` 前应用；`configure_from_current_exe()` 改用 `OnceLock<PathBuf>` 移除 `unsafe set_var`。
5. **B4 单一受保护清单 + 最小只读根 + `bwrap`×helper 合流**：
   - `protected_paths.rs` 扩展 Unix `CredentialBase::{Home, XdgConfig}`（单一字面量源）；
   - `bwrap` 废除 `--ro-bind / /`，改为最小只读系统根（兼容 merged-`/usr` 与分离目录）+ 隔离只读 `/tmp`；挂载 `writable_roots` 后按清单叠加 `TOP_LEVEL_PROTECTED`（含缺失占位、`--perms 0000 --tmpfs --remount-ro` 隐藏 `DenyDir`、`--ro-bind /dev/null` 封锁 `DenyFile`）、`CREDENTIAL_PROTECTED`、`deny_write_paths`、`writable_files`；
   - `bwrap` 强制 `--new-session --unshare-all --die-with-parent`，并将 helper 作为内层 init 统一叠加 `RLIMIT_CORE=0`、`RLIMIT_NOFILE`、Landlock（动态探测 ABI 4..=9）与 seccomp（含 `TIOCSTI`、新挂载 API、`keyctl`、`io_uring_enter`）；
   - 纯 Landlock 后端拒绝存在 `deny_write_paths` 或已有顶层受保护路径的请求（fail-closed，要求使用 `bwrap`）。
6. **PTY payload 安全化（P1-7）**：改用 `/dev/urandom` 随机名 + `O_CREAT|O_EXCL|O_NOFOLLOW` + `0o600` 创建，读取前校验 temp 前缀、euid 归属、普通文件、`nlink == 1` 与体积上限。
7. **Linux 行为探针签发 `EnforcementProof`（B1）**：`linux/preflight.rs` 在当前进程内跑同形 `bwrap`+helper 正负对照（工作区写/越界写/`.git`/`.qaqh`/`qaqh.db` 写拒、canary 读拒、IPv4/IPv6/`AF_UNIX` 负向探针），仅通过后经 `settle_linux_run` 签发证明；未实测/失败/未配置 helper 时 `SandboxCapabilities::detect()` 与 UI 均如实报未实测。
8. **错误口径与 B12 静态守卫**：`direct.rs`/`pty_exec.rs` 准备失败改为 typed 非重试 `ToolExecutionError`（不再伪装 `completed(-1)`）；`scripts/sandbox-b12-guard.sh` 增加禁裸 `"bwrap"`、禁 `--ro-bind / /`、禁 `lib.rs` `std::env::set_var`。

## 被否决方案

- **保留旧契约允许文件工具读取 `sessions_dir()`**：与 `a34bebb3` 加固目标冲突，会话记录可能含敏感上下文或路径。否决。
- **macOS 冻结期间继续静默 `SandboxBackend::None` 放行**：违背 Fail-Closed 与诚实交付原则（宪法第 3、13 条）。否决。
- **Linux `NetworkPolicy::Deny` 下放行 `AF_UNIX`**：可直接连宿主 `daemon.sock` / `docker.sock` 形成逃逸通道。否决。
- **在 `bwrap` 下仍使用 `--ro-bind / /`**：暴露宿主 `~/.ssh`、`~/.config/qaqh` 等全部凭据。否决。

## 验证状态

- `bash scripts/sandbox-b12-guard.sh`：**OK（零警告）**
- `qaqh-sandbox --lib -- --test-threads=1`：**25 passed / 0 failed**（含 `spawn_failure_fails_closed_and_is_retryable` 红→绿、B3 `ChildEnv`/`WrapperEnv`、P1-7 随机 `0o600` payload 校验）
- `qaqh-sandbox --doc -- --test-threads=1`：**5 passed / 0 failed**（4 条 `compile_fail` + 1 条正向编译）
- `qaqh-sandbox --test integration linux_sandbox -- --test-threads=1 --nocapture`：**7 passed / 0 failed**（含 `.git`/`.qaqh`/`qaqh.db` 写保护、canary 读阻断、`RLIMIT_CORE=0`、`LD_PRELOAD` 拒收、IPv4/IPv6/`AF_UNIX` 阻断、未知子命令 fail-closed、`linux_preflight_issues_behavioral_proof` 真实签发 `EnforcementProof`）
- `qaqh-tools --test integration linux_pty_sandbox -- --test-threads=1 --nocapture`：**4 passed / 0 failed**
- `qaqh-tools --test integration sandbox_pkg_a_self_admin -- --test-threads=1`：**2 passed / 0 failed**（`a34bebb3` `trusted_folders.json` 回归红→绿）
- `qaqh-tools --lib permission:: -- --test-threads=1`：**61 passed / 0 failed / 1 ignored**
- `qaqh-core --lib` check：**通过**（仅 1 条既有无关 `acp_client/registry.rs` unused variable 警告）
- `qaqh-core --test sandbox_helper -- --test-threads=1`：**1 passed / 0 failed**
- `desktop && cargo test --locked -j2 -p qaqh-gpui-shell --lib sandbox_ui::tests -- --test-threads=1`：**7 passed / 0 failed**
- **未验范围（宪法第 13 条）**：macOS 真机编译与行为验收、Windows 回归构建与实机 MXC 复验、GitHub Actions Ubuntu/Windows runner、无 `bwrap` 内核上的纯 Landlock 降级实测、真实 GUI 启动与交互验收。
