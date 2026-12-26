# Windows 11 原生智能体双层沙箱（ADR-0090）交接文档

- **更新时间**：2026-12-26（UTC+8）
- **基线分支**：本地 `main`（尚未 `git push`）
- **本任务提交记录**：
  - `a52b166c` — `feat(sandbox): implement ADR-0090 M1+M2 Windows layered sandbox (IsolationSession x PSEC)`（47 files, `+4620/-133`）
  - `ff1f2a44` — `test(sandbox): complete ADR-0090 M3 escape matrix and zero-approval regression`（3 files, `+966/-12`）
  - `c7275bf3` — `docs(sandbox): add ADR-0090 Windows layered sandbox handoff`（1 file, `+109`）
  - 本提交 — 收口 `26340.10280` 新 API（`IIsoSessionErrorPreview2/3`、`IIsoSessionProcessPreview2`、PSEC `learningModeLogging` 内核拦截追踪与进程内 ETW/TDH 解码器）并完成 `26340` 全套回归验证
- **主参考文档**：`docs/adr/0090-windows-agentic-account-and-layered-sandbox.md`（状态：`已实施`，已补齐 §7.5 `26340.10280` 验证记录）

---

## 1. 宿主与上游基线（2026-12-26 实测）

| 项目 | 当前值 | 备注 |
| --- | --- | --- |
| 宿主机 OS | Windows 11 Pro 26H2 Build `26340.10280` | 8 逻辑核 / 7.95 GiB RAM / C 盘 ~171 GiB / D 盘 ~219 GiB 可用；`IsolationSession` 服务默认 `Automatic / Running` |
| `mxc-sdk` 依赖锁定 | `=1.3.0`（`default-features = false`） | 上游 `microsoft/mxc` 最新 Release/Tag 即 `v1.3.0`（`6ed7dd9612`）；`v1.3.0...main` 仅超前 2 个 commit（Node SDK `#1996` + Linux bwrap `#2046`），Windows 后端 0 改动 |
| 协议版本 | `PROTOCOL_REV = 23` | M2 从 `22 → 23` 升版，新增 `WindowsLayeredIsolationPsec` 与 `pty_supported` |
| 本地工具链 | `pwsh` 位于 `C:\Program Files\PowerShell\7\pwsh.exe` | 已配置 `git config --global --add safe.directory D:/QAQHarness`（重装后 SID 变更） |
| `S-1-5-32-586`（`智能体用户`）成员数 | **`0`** | 测试结束已核验零残留 |

---

## 2. 已完成交付全览（M0–M3）

### M0（架构拍板）
- 1A–5A + 6 全项已拍板并完整落地，见 `docs/adr/0090-windows-agentic-account-and-layered-sandbox.md` §6。

### M1（消除冷启动审批摩擦 + Windows `fs-worker` + 企业策略）
- **冷启动自动预检**：`core/crates/qaqh-sandbox/src/mxc/elevation.rs`（`is_interactive_session()` 基于 `TokenSessionId != 0`）、`core/crates/qaqh-sandbox/src/preflight/guard.rs`（`start_auto_if_interactive()`）、`core/crates/qaqh-core/src/runtime/mod.rs`（`BootOptions::serve().auto_sandbox_preflight = true` 异步非阻塞启动）。
- **Windows `fs-worker` 路由与工具链**：`core/crates/qaqh-sandbox/src/fs_worker/client.rs`、`core/crates/qaqh-tools/src/file/sandbox_fs.rs`、`core/crates/qaqh-tools/src/process/exec/mxc_toolchain.rs`（补齐 Python + `%LOCALAPPDATA%\Programs\PowerShell\7`）。
- **企业策略错误映射**：`core/crates/qaqh-sandbox/src/mxc/{error,policy}.rs` 新增 `MxcErrorCode::EnterprisePolicyBlocked`（识别 `0x800704EC` / `0x000004EC` / `1260` / `AgentGovernanceCSP` / `SandboxCeiling`，**不误吊销基线 `EnforcementProof`**）；`mxc_support.rs` 映射为 `sandbox_enterprise_policy_blocked`。
- **准入顺序对齐**：核验 `exec_admission.rs` 五级固定顺序，同步 `docs/adr/0073-unclassified-auto-allow-and-admission-order.md` 为 `已实施`。

### M2（`IsolationSession × PSEC` 双层底座 + 协议与桌面同步）
- **隔离封口模块 `core/crates/qaqh-sandbox/src/win_iso/`**：
  - `acl_ledger.rs`：纯 Win32 `SetSecurityInfo`（`FILE_FLAG_OPEN_REPARSE_POINT` 拒授重解析点，**严禁 `icacls.exe`**）+ 原子持久化 WAL 账本；
  - `winrt_ops.rs`：纯 Rust WinRT `Windows.AI.IsolationSession.Preview.IsoSessionOps` 客户端；
  - `session.rs`：会话级 `LayeredAgentSession` 托管 + `recover_orphans_on_startup()` 崩溃自愈；
  - `psec_fb.rs`：零外依 PSEC v1.0 FlatBuffer 编码器（单一 `PreparedPlan` 策略源）；
  - `psec_pty.rs`：Variant C 薄启动器 `__qaqh-sandbox-iso-psec-pty` + `probe_layered_conpty_psec()`。
- **分层证明与预检**：`enforcement.rs` 与 `mxc/preflight/mod.rs` 签发 `WindowsLayeredIsolationPsec` + `pty_enforced() == true`；6 步 preflight 实测闭环。
- **会话级 PTY 常驻池**：`core/crates/qaqh-tools/src/process/exec_session/iso_pty_session.rs` 与 `manager.rs`（`tty=true` 走双层 `AgentUser × PSEC`，跳过 `.cargo\registry`/`.rustup\toolchains`/`ProgramFiles` 超大目录递归 ACL，会话关闭与 `qaqhd` 停机全量 `evict`）。
- **协议与前端同步**：`core/crates/qaqh-protocol` 升至 `PROTOCOL_REV = 23`；`desktop/crates/qaqh-gpui-shell/src/sandbox_ui.rs` 同步双层与 PTY 徽章投影（7/7 单测通过）；`tui/` `cargo check` 通过。
- **静态红线守卫**：`scripts/sandbox-b12-guard.sh` 强制校验 `Windows.AI.IsolationSession` 与 `processmodel.dll` 仅存在于 `qaqh-sandbox/src/win_iso/`、`mxc_sdk` 仅存在于 `qaqh-sandbox/src/mxc/policy.rs`、生产代码零 `icacls.exe`、零旧 Windows 后端。

### M3（真机逃逸矩阵 + 零审批量化回归）
- **`core/crates/qaqh-sandbox/tests/windows_layered_iso_psec.rs`（5/5 通过，45.47s）**：
  - `layered_escape_matrix_blocks_links_ads_short_names_and_host_secrets`：全拦 NTFS junction（越界 + `.git` + ACL 入口拒重解析点）、硬链接（越界 + `.git/config` 篡改）、低特权符号链接创建、ADS 备用数据流（`.git/config:evil` / `.qaqh/hooks.toml:evil`）、大小写 `.GIT`、`\\?\` 扩展路径、8.3 短名、宿主 `%USERPROFILE%` 与凭据 canary、以及宿主 `HKCU` 注册表隔离；
  - `layered_concurrent_multi_session_agent_users_are_mutually_isolated`：双并发 `LayeredAgentSession` 互异 `AgentUser`/SID，双线程并发互读/互写对端工作区全部 `DENIED`；
  - 同时全绿：`layered_session_variant_c_conpty_psec_end_to_end`、`wal_orphan_recovery_revokes_acl_and_deletes_agent_user`、`layered_preflight_issues_layered_proof_with_pty_enforced`。
- **`core/crates/qaqh-tools/tests/windows_m3_zero_approval_regression.rs`（1/1 通过，18.70s）**：
  - 冷启动 `start_auto_if_interactive()` 签发 `WindowsLayeredIsolationPsec` + `pty_enforced() == true`；
  - 10 项常规工作区开发动作（含 `tty=true`）审批次数：**`10/10 → 0/10`**；
  - 9 项硬红线（`git push`、`curl`、`Invoke-WebRequest`、`rm -rf .git`、`cat ~/.ssh/id_rsa`、`Get-Content $env:USERPROFILE\.aws\credentials`、`python -c`、`escalate_reason`、`SandboxSpec::disabled()`）维持 **`9/9` 100% `ApprovalRequired`**；
  - 闭环实测 Windows MXC `fs-worker` 文件读写与 `ExecSessionManager` 双层 `IsoPtySession` 只读共享 `git --version`。

### M3+（`26340.10280` 新 API 收口与全套回归）
- **`IIsoSessionErrorPreview2/3` + `IIsoSessionProcessPreview2`**：`winrt_ops.rs` 运行时 `QueryInterface` 采集 `FailingStage`、`UnderlyingError`、`Diagnostics`、`Format()` 与 `IsRunning`（向下兼容 `26300`），`IsoPtySession::try_wait` 接入 `is_running() == Some(true)` 无阻塞快路径。
- **PSEC `deny-and-record` 内核拦截追踪（`win_iso/learning_trace.rs`）**：扩展 `psec_fb.rs` 支持 `"learningModeLogging"`（严格 `Mode=Normal` 阻断，严禁宽松审计模式）；通过 `StartLearningModeTraceWithOptions(ACCESS|NETWORK)` + 进程内 Win32 `OpenTraceW`/`ProcessTrace`/`TdhGetProperty` 解码内核文件越界与 WFP 网络拦截（零外部子进程、临时 `.etl` 自动清理）；`qaqh-sandbox --lib`（52/52）、`windows_layered_iso_psec`（7/7）、`windows_m3_zero_approval_regression`（1/1）、`cargo check`（`qaqh-core`/`qaqh-tools`/`qaqh-sandbox`）与 `sandbox-b12-guard.sh` 全绿。

---

## 3. 关键架构纪要与避坑清单（防下一棒踩坑）

1. **ConPTY × PSEC 必须走 Variant C**：在 `26300.10253` 上，对 `CreateProcessW` 同时传 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` 与 `PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT` 会导致 KernelBase 丢弃 ConPTY（`CONPTY_BYTES=0`）。正确机制是宿主经 `IsoSessionOps.RunProcessWithOptionsAsync(..., InteractiveConsole=true)` + `ResizeConsole` 拉起薄启动器，再由薄启动器以 `bInheritHandles=true`（不带 `CREATE_NO_WINDOW`/`DETACHED_PROCESS`）派生 PSEC 孙进程继承 ConPTY。
2. **当前分流边界（诚实记录）**：
   - `tty=true` 交互会话：`IsoPtySession` 双层（`AgentUser` Utility Session × Variant C PSEC）；
   - `tty=false` 管道命令与 `fs-worker`：当前走宿主侧 `mxc::spawn` 单层（PSEC + WFP + BFS，保持 ~200ms 低延迟）。PoC-3A 已验证 `mxc-sdk` 可在 `AgentUser` 内运行，若后续追求全路径双层可作为独立小切片补齐。
3. **超大工具链缓存不可递归加 ACL**：`.cargo\registry`（~6.5 万项）、`.rustup\toolchains`（~7.2 万项）与 `ProgramFiles` 必须由 `needs_host_ntfs_acl` 跳过，避免单次会话启动卡顿数十秒。
4. **验证命令纪律（必守）**：
   - 任何 `cargo` 命令前**必须**先执行 `powershell -ExecutionPolicy Bypass -File scripts\cargo-guard.ps1`（防本机并发多 `cargo`）；
   - 跑 MXC 测试必须设置 `$env:MXC_TELEMETRY_COMPONENT_PATH=""`；
   - 每次修改沙箱相关代码后必跑 `bash scripts/sandbox-b12-guard.sh` 并核验 `Get-LocalGroupMember -SID S-1-5-32-586` 成员数为 `0`。

---

## 4. 下一棒待办与 Dev 通道实验探测路线

### 4.1 常规收口（未阻塞当前成果）
- [ ] **同步 `docs/adr/README.md`**：待工作区其他无关改动整理完后，将第 119 行 ADR-0090 索引状态由 `已采纳（M1 与 M2… M3 待续）` 刷为 `已实施`。
- [ ] **推送与跨平台 CI**：将 `a52b166c`、`ff1f2a44` 及本 commit 推至远端，核验 GitHub Actions 在 Linux / macOS 下对 `PROTOCOL_REV 22→23` 与 `qaqh-sandbox` 新字段的编译单测，并评估托管 Windows runner 可用性。
- [ ] **桌面端 GPUI 真机人工巡检**：拉起桌面端，目视验收「全局策略」页双层 / PTY 徽章、冷启动自动 preflight 联动及真实对话审批体感。
- [ ] **独立 PR 跟进**：`ADR-0089` 切片 6（TUI / 桌面端审批按钮供给展示）；视需要决定是否将 `tty=false` 管道命令也纳入会话级 `AgentUser` 池。

### 4.2 Windows 11 Dev 通道（`26340.10280`）实测结果与后续观察项
> **原则**：一切以运行时能力探测驱动（`GetFeatureLevel` / `QueryProcessSecurityEnvironmentSupport` / `IsLearningModeTraceSourceOptionSupported`），**严禁写死构建号硬分支**。

- [x] **已探测并收口（`26340.10280` 实测）**：
  - `IIsoSessionErrorPreview2/3`、`IIsoSessionProcessPreview2` 已接入 `winrt_ops.rs` 并真机验收通过；
  - `processmodel.dll` Learning Mode（`StartLearningModeTraceWithOptions(ACCESS|NETWORK)` + `learningModeLogging` 严格 `Mode=Normal`）已落地 `win_iso/learning_trace.rs` 并真机验收通过（实测捕获越界路径与 WFP `1.1.1.1:443` `Reason=100`）；
  - T5b 原生 ConPTY × PSEC 双属性同传在 `26340.10280` 复测仍为 `exitCode=255, CONPTY_BYTES=0`，Variant C 依然必需；
  - Windows 原生 MCP（`HKLM:\...\CurrentVersion\Mcp` → `odr.exe mcp`、`McpbInstaller.exe` 关联 `.mcpb`/`.dxt`、`WinGetMCPServer.exe` 标准 MCP JSON-RPC 2.0 握手实测通过），但 `odr.exe` 总注册表当前受「实验性智能体功能」门控（`MCP surface is not enabled`）。
- [ ] **待后续 Dev Build / 开关解锁后跟进**：
  - 正式非 Preview `Windows.AI.IsolationSession.{IsoSessionOps,IsoStationOps,IsoTaskOps,IsoTaskPlanOps}` 与原生 `CreateFolderSharesAsync`/`RegisterSharedPath`（当前仍返回 `0x80070032`）；
  - `Experimental_GetLastProcessSecurityEnvironmentPolicyResult` 在真实部署 `%ProgramData%\Microsoft\AgentPolicy\agent-policy.bin` 管理员机上的细粒度上限提示；
  - 系统开启 `Experimental agentic features` 后，对接 `odr.exe mcp` 自动发现本机系统级与 `.mcpbundle` MCP Server；
  - 压测长驻 Utility Session 内存、`HeavyConfigMaxConcurrent` 配额上限及 `UtilitySessionQuarantined` 恢复路径。

---

## 5. 工作区并行改动隔离提示（重要）

截至本交接文档提交时，工作区存在以下**与 ADR-0090 无关的既有未提交改动**（本任务全程未触碰、未暂存），下一棒请勿误覆盖或混入无关提交：
- `core/crates/qaqh-engine/src/*`（12 个文件）
- `docs/adr/0040-windows-sandbox-preflight-and-escalation-permission.md`
- `docs/adr/0074-session-authorization-granularity-and-explicit-network.md`
- `docs/adr/0089-approval-offer-equals-grant-effect.md`（untracked）
- `docs/adr/README.md`
- `justfile`、`pets/Cargo.lock`、`scripts/setup-build-tools.ps1`（untracked）
