# ADR-0090 Windows 11 原生智能体账户与双层沙箱体系（`IsolationSession × PSEC`）：更低授权摩擦与更强隔离边界

- **状态**: `已实施`（M1 / M2 / M3 自动化真机验收于 Windows 11 Pro 26H2 Build `26300.10253` 全绿；仅余桌面端人工 GUI 视觉巡检、企业 `AgentGovernanceCSP` 管理员策略机实测与托管 Windows CI runner 兼容性留待对应环境验收）· 2026-12-26
- **决策日期**: 2026-12-26（已拍板：1A–5A + 6）
- **起草 / 决策人**: 仓库所有者（本轮会话指示：研判 Windows 11 最新智能体账户体系，推进真机测试，并确立“打通 Windows 最新沙箱体系，在降低授权请求的同时比无沙箱更安全”的下一阶段目标）
- **关联 ADR（状态核实于 2026-12-26）**:
  - 承接 [ADR-0080](0080-windows-mxc-execution-layer-and-linux-freeze.md)（状态：**已实施**，核心落地，含偏差/未验与残余 §实施记录）
  - 承接 [ADR-0088](0088-sandboxed-fs-worker-and-unified-permission-model.md)（状态：**已采纳**，S1–S5 核心落地，Windows `fs-worker` 已于本 ADR M1-2 真机实测通过）
  - 承接 [ADR-0089](0089-approval-offer-equals-grant-effect.md)（状态：**已采纳**，引擎侧已实施，TUI/桌面端展示留独立 PR）
  - 承接 [ADR-0073](0073-unclassified-auto-allow-and-admission-order.md)（状态：**已实施**，于本 ADR M1-4 补齐真机实测并核验）与 [ADR-0074](0074-session-authorization-granularity-and-explicit-network.md)（状态：**已采纳**，引擎侧部分实施，按钮供给由 ADR-0089 落地）

---

## 一、背景与实证成果

### 1.1 现实矛盾：为什么当前的授权摩擦反而会把用户推向无沙箱裸跑？

在 `27.6.0` 的 Windows 现状下，即使 [ADR-0080](0080-windows-mxc-execution-layer-and-linux-freeze.md) 已落地 MXC `ProcessContainer`、[ADR-0089](0089-approval-offer-equals-grant-effect.md) 修正了审批按钮诚实度，Windows 端仍存在**“安全摩擦反噬安全”**的结构性痛点：

1. **冷启动无证明导致条条弹窗**：ADR-0080 残余 #3 记录 `qaqhd` 冷启动时不自动执行 `preflight`；只要用户没进过桌面端「全局策略」页，进程内就没有 `EnforcementProof`。结果在默认的 `workspace-write`（2 档）下，正如 ADR-0089 背景所实测，普通安全命令也会持续退化到逐条人工审批。
2. **Windows 沙箱缺少真 PTY 迫使高危提权**：MXC `ProcessContainer` 不支持 `spawn_with_pty`（ADR-0080 §6），`tty=true` 返回 `sandbox_tty_unsupported`，迫使交互式命令只能申请“沙箱外裸跑”。
3. **单层进程容器与宿主账户共享同一会话边界**：当前 `ProcessContainer` 运行于主用户会话（Session 1），`UiPolicy.disable=false`（为兼容开发工具关闭 Win32k 全禁），在跨账户注册表、主用户凭据与会话桌面边界上仍有进一步加固空间。
4. **工具链只读可达性与 `fs-worker` 实测未完全闭环**：当开发工具或内置文件工具在沙箱内频繁触发 `EPERM`，用户被迫频繁批准越界或干脆切到 `skip-permissions`（无沙箱裸跑）。

**核心目标**：打通 Windows 11 最新原生智能体安全体系，把**安全下限抬到显著高于无沙箱（且高于当前单层沙箱）**，同时把**日常开发中的授权请求频次压到最低**——让安全运行在常规工作区内几乎“无感”，只在真正突破边界时精准打扰用户。

---

### 1.2 Windows 11 26H2（Build `26300.10253`）原生智能体账户体系取证成果

2026-12-26 在本机（**Windows 11 Pro 26H2, Build `26300.10253`**，标准用户 `QAQTam`，零 UAC 提权）完成了二进制、服务、SDDL、WinRT 接口与 FlatBuffers Schema 的全栈实证，厘清了四层原生架构：

1. **先辨伪（无关组件排除）**：
   - `AgentService.exe`（`UevAgentService`）是 User Experience Virtualization 服务；
   - `AarSvc_*` / `agentactivationruntime*.dll` 是早期语音助手唤醒运行时；两者均与 AI 智能体账户体系无关。
2. **身份与账户标识层**：
   - 内置本地组 **`智能体用户`（SID = `S-1-5-32-586`）**，系统描述为“此组的成员是非人类代理用[户]”。
   - 内核 Token Claim **`WIN://SYSAGENTID`**（存在于 `ntoskrnl.exe`）：由 LSA 认证层写入，携带 `ATID`（Agent Type ID），供服务端策略引擎识别调用方智能体身份，调用方无法自行伪造。
   - 平台隔离 SID 前缀 `S-1-5-110-{...}`（`IsoSessionServer.dll` 内 `Agentic Platform` / `AgentPlat-%d`）。
3. **托管账户与独立隔离会话层（`Windows.AI.IsolationSession` / 工程名 `IsoEnvBroker`）**：
   - 两个 `LocalSystem` 按需服务：`IsoSessionCore`（`IsoSessionCoreServer.dll`，SDDL 仅限 `SY`/`BA`/`IU`/`SU`）与 `IsolationSession`（`IsoSessionServer.dll`，依赖 `RpcSs`/`ProfSvc`/`CryptSvc`）。
   - 客户端与核心栈：`IsoSessionCore.dll`（导出 22 个 `IsoSession*` API，含 `IsoSessionCreateLocalAgentAccount`、`IsoSessionDeleteLocalAgentAccount`、`IsoSessionAddUserMapping`、`IsoSessionCreatePseudoConsoleAsUser`、`IsoSessionHideAgentUserFromLogonUI` 及 Entra 企业代理用户解析族）、`IsoSessionClient.dll`、`IsoSessionApp.dll`、`IsoSessionProxyStub.dll`。
   - `IsoSessionServer.dll` 内置 `CheckCallingProcessCohort`（准入校验）、`CreateWorkspaceFolderWithSharedAccess` 与 `RegisterSharedPath`/`UnregisterSharedPath`/`GetSharedPaths`（新版按路径共享），并通过 LSM Utility Session 为智能体拉起独立无头会话。
   - 硬约束：调用方必须位于交互式 WTS 会话（明确禁止 Session 0 调用）；目标账户必须由 `IsoEnvBroker` 分配（手工加入 `S-1-5-32-586` 的普通本地用户会被拒绝）。
4. **企业治理上限层（`AgentGovernanceCSP.dll` + 27KB `AgentPolicy.fbs`）**：
   - Intune/MDM 下发 `%ProgramData%\Microsoft\AgentPolicy\[<caller SID>\]agent-policy.bin`（`SYSTEM + Administrators` 保护 DACL，FlatBuffers 格式）。
   - 在每次创建 **PSEC（ProcessContainer）** 时，服务端依据 Token 的 `WIN://SYSAGENTID`（`ATID`）评估 `SandboxCeiling`（`block_network_access`、`read_write_paths`、`read_only_paths`、`deny_paths`、`block_permissive_mode`），超限直接 Fail-Closed 拒绝创建（返回 `ERROR_ACCESS_DISABLED_BY_POLICY`），绝不自动改写降权。
   - 同时证实微软自身将 **PSEC（+ BFS `BFS_POLICY::PolicyAsUser` 代理文件系统 + WFP）** 与 **`IsolationSession`** 设计为互补的两层隔离原语。

---

### 1.3 真机受控实测成果汇总（T1–T6，零 UAC、非管理员、未打包进程）

所有实测均在独立临时目录运行，零改动仓库代码，结束后验证 `智能体用户 (S-1-5-32-586)` 成员与本地用户表完全归零：

| 编号 | 实测场景 | 结果 | 实证结论 |
| :--- | :--- | :--- | :--- |
| **COM 只读探针** | `Windows.AI.IsolationSession.Preview.IsoSessionOps` | ✅ 通过 | `BehaviorVersion=1`；`LocalAgentUser=1`、`EnterpriseAgentUser=1`、`AppScopedRegistration=1`、`DeducedEnterpriseAgentUser=0`；正式 V1 命名空间 `ActivateInstance` 返回 `0x80070032`（当前本机仅开启 Preview 通道） |
| **T1** | 非管理员未打包进程建/删本地 `AgentUser` | ✅ 通过 | `AddUserAsync2("qaqh-poc-*", "", "")` → `StartSessionAsync` → `StopSessionAsync` → `RemoveUserAsync` 全链路 `S_OK`（亚秒级）；OS 分配 5 字符随机名（如 `T3-S5`），SAM 中 **`Enabled=False`**、自动加入 **`BUILTIN\智能体用户 (S-1-5-32-586)`**，分配 `C:\Users\<name>\Shared` |
| **T2** | 独立 Utility Session 身份与跨账户隔离 | ✅ 通过（暴露 2 缺口） | 进程跑在独立 `SESSION_ID=2`（主用户为 `1`）、独立 `HKCU`；`C:\Users\QAQTam\.zcode`/`Documents`/`.cargo` 全部 OS 级 **`PermissionDenied`**。**暴露缺口**：① 非系统盘 `D:\QAQHarness\AGENTS.md` 仍可读（`Authenticated Users` 默认 ACL）；② `TCP 1.1.1.1:443` **全通（UNRESTRICTED）** |
| **T3** | 跨账户原生 ConPTY + 实时 Resize | ✅ 通过 | `InteractiveConsole=True` 获取 ConPTY 句柄，`ResizeConsole(100, 30)` 返回 `S_OK`，子进程实测 `Width=100, Height=30` 并输出 `CONPTY_OK` |
| **T4** | 跨账户工作区共享（非管理员 `icacls`）与工具链可达性 | ✅ 通过（暴露 2 缺口） | 宿主作为目录所有者，无需管理员即可用 `icacls /grant *<AgentUserSID>:(OI)(CI)M` 实现工作区双向读写，同级未授权私有目录 **`Access is denied`**。**暴露缺口**：① 纯 NTFS 授权无法阻止写入 `shared_ws\.git\pwn`；② 全机工具（`C:\Program Files\nodejs\node.exe`）可用，但装在 `%USERPROFILE%` 下的 `git`/`rg`/`pwsh`/`python`/`cargo` 默认全部 **`Access is denied`** |
| **T5** | **终极双层嵌套：`AgentUser (S-1-5-32-586)` Utility Session × `PSEC ProcessContainer`** | ✅ **7/7 全通过** | 在 `AgentUser`（`Q2-K3`）会话内调 `processmodel.dll`（PSEC V1.2，`flags=0x1F`）`CreateProcessSecurityEnvironment` + `CreateProcessW(EXTENDED_STARTUPINFO_PRESENT + PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT)`，孙进程实测：<br>1. 身份：`desktop-ch6vhif\q2-k3` + `S-1-5-32-586` + **`Low Mandatory Level (S-1-16-4096)`**（真 AppContainer）<br>2. 共享工作区读（BFS `PolicyAsUser`）：**`workspace-read-ok`** ✅<br>3. 共享工作区写：**`ALLOWED_OK`** ✅<br>4. `.git/pwn.txt` 写：**`DENIED_OK: Access is denied`** ✅（补齐 T4）<br>5. `D:\qaqh-iso-t5-outside` 读：**`DENIED_OK: Access is denied`** ✅（补齐 T2）<br>6. `1.1.1.1:443` 外网：**`DENIED_OK`** ✅（补齐 T2）<br>7. `127.0.0.1` 宿主回环：**`DENIED_OK`** ✅（补齐 T2） |
| **T6** | 幂等清理与零残留核验 | ✅ 通过 | `智能体用户 (S-1-5-32-586)` 成员数 = **`0`**，本地用户表恢复初始 5 账户，临时测试目录全部清除 |

> **实测附带工程红线发现**：在 T5 首轮试验中，调用 `CreateProcessW` 时遗漏 `EXTENDED_STARTUPINFO_PRESENT`（`0x00080000`），导致 `CreateProcessSecurityEnvironment` 与 `CreateProcessW` 均返回成功，但子进程实际以 `Medium Mandatory Level` 静默脱离了 PSEC（`.git`、`D:\`、`1.1.1.1:443` 全部失守）。该反证直接印证了 [ADR-0080](0080-windows-mxc-execution-layer-and-linux-freeze.md) 的铁律：**`EnforcementProof` 只能靠真实行为负对照探针签发，绝不能以 API 返回 `S_OK` 作为隔离生效的依据。**

---

## 二、核心设计：如何实现「更低授权请求」与「比无沙箱更安全」兼得？

要打破“越安全越弹窗 → 用户切 `skip-permissions` 裸跑”的死循环，必须同时从**抬升内核硬边界**和**消除无谓审批摩擦**两端发力，形成五根支柱：

| 维度 | 无沙箱（`skip-permissions`） | 当前 Windows 基线（单层 PSEC） | 本 ADR 目标架构（闭环 PSEC + 双层 `IsolationSession × PSEC`） |
| :--- | :--- | :--- | :--- |
| **主用户凭据/SSH/浏览器** | 完全暴露 | 受 PSEC 保护，仍同会话同用户 | **双层物理隔离**：独立 `AgentUser` 账户 + 独立 `HKCU` + 独立 Utility Session |
| **主用户桌面 / 输入注入** | 完全暴露 | `UiPolicy.disable=false`（同桌面） | 双层模式下**独立无头会话桌面**，物理隔开主用户屏幕/键鼠/剪贴板 |
| **非系统盘（如 `D:\`）越界读** | 完全暴露 | PSEC 拦截 | **双层纵深拦截**（NTFS 账户边界 + PSEC AppContainer） |
| **工作区 `.git` / `.qaqh` / `qaqh.db`** | 完全暴露 | PSEC `deniedPaths` 锁定 | **双层锁定**（PSEC `fs_deny` + 宿主授权最小化） |
| **默认联网 / 宿主机回环** | 完全暴露 | WFP 默认拒绝 | **双层默认拒绝**（WFP 拦截外网与 loopback；需开网显式开关） |
| **内置文件工具隔离** | 宿主直跑 | `fs-worker` 待 Windows 实测 | **会话级 `fs-worker` 纳入同一 `SandboxSpec`**（ADR-0088 S6 闭环） |
| **Windows 沙箱真 PTY** | 支持（无隔离） | ❌ 不支持（被迫弹窗提权裸跑） | ✅ **原生跨账户 ConPTY + Resize + 内层 PSEC**，交互命令留在沙箱内 |
| **冷启动常规命令审批频次** | 0 次（裸跑） | 高（无自动 preflight 时条条弹窗） | **极低**：启动自动 preflight 签发证明 → 工作区内常规读写/执行静默放行；仅越界目录/敏感读/开网/沙箱外提权才弹结构化审批 |

---

## 三、决策（分阶段可验收动作）

### 阶段 M1：打通现有 `ProcessContainer` 低摩擦高安全闭环（零 Preview 依赖，全版本 24H2+ 通用）

1. **落地 daemon 冷启动自动 Preflight（收口 ADR-0080 残余 #3）**：
   - `qaqhd` 在交互会话冷启动就绪后，于后台异步触发一次非阻塞 `preflight::start`（同形行为探针：工作区读写正对照、顶层 `.git`/`.qaqh` 写负对照、默认 loopback 断网负对照），自动签发进程内 `EnforcementProof`；
   - 证明有效期内，工作区内常规读写、`fs-worker` 与非硬门 `exec_command` 不再反复弹出人工审批；若探针失败或运行期发生安全告警，立即撤销证明并 Fail-Closed 转审批。
2. **闭环 Windows `fs-worker` 实测与工具链受审只读清单（收口 ADR-0088 S6）**：
   - 在 Windows 11 26H2 上补齐 `qaqh-sandbox-exec --fs-worker` 经 MXC `ProcessContainer` 启动的真机正负对照反证（授权工作区可读写、`.git`/`.qaqh` 写拒、工作区外写拒、敏感凭据目录读拒）；
   - 固化 Windows 开发工具链受审只读探测清单（如 `Program Files` 下的系统/全局工具及用户确认的只读工具链目录），使 `git`/`cargo`/`node`/`pwsh`/`python` 在默认沙箱内开箱可用，消除因“工具链被误拦”引发的无效提权审批。
3. **补齐 `AgentGovernanceCSP` 企业治理拒绝的错误识别**：
   - 在 `core/crates/qaqh-sandbox/src/mxc/` 中显式识别 `ERROR_ACCESS_DISABLED_BY_POLICY`（`0x800704EC`）及 `AgentPolicy` Ceiling 拦截，将其映射为独立的结构化诊断原因（明确提示受 Windows 企业智能体治理策略约束，不误报为沙箱损坏、绝不降级裸跑）。
4. **落地 ADR-0073 固定准入顺序（敏感/高危硬门永居首位）**：
   - 仅当命令未命中敏感/高危硬门、持有当前进程实测 `EnforcementProof`、且本次确在沙箱内执行时才自动放行；高危动作（如 `git push`、递归删除、凭据外泄类）即使在有证明的沙箱内仍按 ADR-0089 精确供给逐次审批，绝不以“降低弹窗”为由放松硬门。

### 阶段 M2：接入 Windows 11 26H2 原生受限智能体账户（`IsolationSession × PSEC` 双层隔离 + 真 PTY）

5. **在 `qaqh-sandbox` 内部新增会话级 `IsolationSession` 双层执行后端（严格收口边界）**：
   - 保持单一模块边界（`qaqh-tools` 与 `qaqh-engine` 仅见 QAQH 自有抽象，不直接依赖 WinRT `IsoSessionOps`）；
   - 按**工作区/会话级常驻复用** 1 个 `AgentUser (S-1-5-32-586)`（使用固定 `appId = "qaqh"` 调 `AddUserAsync2` + `StartSessionAsync`），**严禁每条命令建删一次 OS 账户**；
   - 宿主以目录所有者身份（零 UAC）为当前会话 `writable_roots` 授予该 `AgentUser SID` 的精确 Modify ACL、对受审工具链目录授予只读 ACL（**永不授予 `~/.ssh`、浏览器配置、凭据目录**），并记录精确的会话级 ACL 清理账本；会话销毁或 `Drop` 时按序执行：**先终止子进程树 → 撤销工作区/工具链临时 ACL → `StopSessionAsync` → `RemoveUserAsync`**。
6. **所有进入 `AgentUser` 的命令默认叠加内层 PSEC（双层嵌套为唯一执行形态）**：
   - 在 `AgentUser` 的 Utility Session 内通过 `CreateProcessSecurityEnvironment` + `CreateProcessW(EXTENDED_STARTUPINFO_PRESENT + PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT)` 启动子进程，同步承载：
     - **普通管道命令 & `fs-worker`**（跨账户 + 独立会话 + PSEC 断网 + `fs_deny`）；
     - **Windows 沙箱内原生 ConPTY + Resize**（补齐 ADR-0080 §6 缺口，使交互式命令留在双层沙箱内，消灭因 `tty=true` 导致的沙箱外提权请求）；
   - **禁止在 `AgentUser` 内裸跑无 PSEC 的命令来充当默认沙箱**（因为单层 `IsolationSession` 已被 T2/T4 证实无法断网、无法锁 `.git`、无法拦 `D:\` 越界读）；若用户显式开启“独立账户会话（允许联网）”专项模式，`EnforcementProof` 必须诚实标注网络维度为未限制，绝不得伪造已断网。
7. **孤儿账户自愈与降级红线**：
   - 宿主异常崩溃后重启时，通过 `IsolationSession` 枚举归属 `appId = "qaqh"` 的遗留 `AgentUser` 并幂等清理（`StopSessionAsync` + `RemoveUserAsync`），杜绝 SAM 垃圾账户累积；
   - 当宿主机低于 Windows 11 26H2（`IsolationSession` 不可用）或调用方位于 Session 0 时，严格 Fail-Closed 不假装双层生效：明确回落至阶段 M1 的单层 `ProcessContainer`（仅提供管道执行，真 PTY 仍按既有规则拒绝或显式审批），并在能力报告中如实标注当前生效层级。

### 阶段 M3：安全与体验双指标验收（桌面端闭环）

8. **以可量化指标验收“更低授权请求 + 更高安全下限”**：
   - **安全硬指标（红→绿反证全绿）**：覆盖主用户敏感目录（`~/.ssh`/`.zcode`）、`HKCU`、非系统盘 `D:\` 越界、顶层 `.git`/`.qaqh` 写保护、外网 `1.1.1.1:443` 与宿主机 `127.0.0.1` 回环拒绝、以及 `fs-worker` + `exec` 同源 `SandboxSpec` 阻断；
   - **体验量化指标**：在典型本地开发会话（读代码、改文件、跑单测、执行 `git status`/`cargo test`/`npm test`、交互式 REPL）中，冷启动零手动配置下工作区内操作的人工审批次数收敛至 **0 次**（仅当显式越界写/读敏感目录/开网/触发硬门时才弹结构化审批卡），并同步验证桌面端冷启动状态投影与「全局策略」页如实展示双层隔离证明。

---

## 四、被否决方案（留痕防反复重提）

1. **方案 A：用单层 `IsolationSession`（纯 `智能体用户`）直接替代 MXC `ProcessContainer`**
   - **理由**：T2/T4 真机实测已证伪——单层 `IsolationSession` 无法断网（外网与 loopback 全通）、无法拦非系统盘（`D:\`）默认可读文件、无法锁工作区内 `.git`/`.qaqh`，且 MXC 1.3.0 的 `isolation_session` 后端明确拒绝一切文件系统与网络限制策略。否决。
2. **方案 B：在 `lusrmgr.msc` / 安装脚本里手工创建本地用户并加入 `智能体用户 (S-1-5-32-586)` 组**
   - **理由**：实测 `IsoSessionServer.dll` 会直接拒绝非 `IsoEnvBroker` 分配的账户；手工本地账户既拿不到独立 LSM Utility Session 与跨账户 ConPTY，又需要管理员权限和静态密码管理，还会污染用户登录界面与账号表。否决。
3. **方案 C：把 `qaqh` 宿主主进程整体放进 `AgentUser`**
   - **理由**：延续 ADR-0088 否决方案 D——`qaqh` 宿主需管理 `qaqh.db`、模型 API 凭据、审批交互与宿主工作区授权；塞进 `AgentUser` 会破坏宿主自身职责边界。正确边界是**宿主做 Broker，执行面（`exec`/PTY/`fs-worker`）进受限智能体用户**。否决。
4. **方案 D：为了“减少授权请求”直接放宽 `EnforcementProof`（用静态 `probe()` 替代行为探针）或放宽 ADR-0089/ADR-0074 硬门**
   - **理由**：违背项目宪法第 3 条（Fail-Closed）与 ADR-0080 §2。降低授权请求必须来自**更强的内核隔离覆盖面（自动 preflight + 真 PTY + 工具链只读清单 + 文件夹级授权）**，绝不是降低安全门禁。否决。
5. **方案 E：每次 `exec_command` 都即时创建并销毁一个 `AgentUser`**
   - **理由**：即使本机实测创建/销毁在亚秒级，高频建删 OS 账号仍显著增加 SAM/Profile I/O、放大并发配额（`HeavyConfigMaxConcurrent`）与 `UtilitySessionQuarantined` 风险。应按会话级复用 + 退出幂等回收 + 启动孤儿自愈。否决。

---

## 五、后果、风险与未验范围（诚实登记）

### 正面收益
- **安全天花板跃升**：在 Windows 11 26H2 上实现无 UAC 的 **“跨账户（`S-1-5-32-586`）+ 跨会话（Utility Session）+ 进程容器（PSEC + WFP + BFS）”** 双层纵深防御，安全边界远强于无沙箱，并在桌面/凭据/账户隔离维度显著强于单层 `ProcessContainer`。
- **从根源消除授权疲劳**：自动 preflight + 真 PTY 留沙箱内 + 工具链开箱可用 + `fs-worker` 同源隔离，让用户在日常工作区开发里无需再面对“弹窗地狱”，从而真正愿意长期保持沙箱开启而非切到 `skip-permissions`。

### 代价与风险
1. **Preview API 演进风险**：本机 26300.10253 当前仅开放 `Windows.AI.IsolationSession.Preview.*`（V1 返回 `ERROR_NOT_SUPPORTED`），后续正式 V1 转正时接口形态（如 `RegisterSharedPath`）可能调整，需将 WinRT 绑定严格隔离在 `qaqh-sandbox` 内部单模块。
2. **仅支持交互会话（Session 0 禁区）**：`IsoEnvBroker` 拒绝 Session 0 调用，若未来 `qaqh` 需要以 Windows Service 形态运行，双层模式必须由交互用户会话侧的 Broker 承载或退化至 M1 `ProcessContainer`。
3. **异常崩溃后的账户与 ACL 残留风险**：进程被强杀（`TerminateProcess`/断电）可能绕过 `Drop` 清理，留下 `Enabled=False` 的孤儿 `AgentUser` 与工作区上的临时 NTFS ACE，必须依赖**原子 ACL 账本 + 启动期自愈扫描**兜底。
4. **%USERPROFILE% 开发工具链维护成本**：Windows 开发者工具普遍装在用户目录（如 `.cargo`、`winuxcmd`、`WindowsApps`），需要清晰、可审计、仅只读的工具链探测与授权策略，避免误授敏感目录。
5. **跨 Windows 版本覆盖**：`IsolationSession` 仅适用于启用该能力的 Windows 11 26H2+（Build ≥ `26300.9550`）；旧版 Windows 11 24H2/25H2 仍只走阶段 M1 的 `ProcessContainer`。

### 验证覆盖与尚未验证范围（诚实登记）
- [x] **并发多会话 `AgentUser` 互隔**：双并发 `LayeredAgentSession` 分配独立 `AgentUser` / SID，双线程并发 Variant C ConPTY×PSEC 互读/互写工作区全部 `DENIED`（`layered_concurrent_multi_session_agent_users_are_mutually_isolated`）；长时驻留与 `HeavyConfigMaxConcurrent` 极限压测留待后续专项压测；
- [x] **崩溃恢复与孤儿清理**：模拟宿主机崩溃（`mem::forget` 跳过 `Drop`）后 WAL 自愈幂等撤销 ACL 并删除孤儿 `AgentUser`（`wal_orphan_recovery_revokes_acl_and_deletes_agent_user`）；
- [x] **链接与路径攻击面逃逸矩阵**：双层模式下实测拦截 NTFS junction（越界 + `.git` + ACL 入口拒授重解析点）、硬链接（越界 + `.git/config` 篡改）、低特权符号链接创建、ADS 备用数据流（`.git/config:evil` / `.qaqh/hooks.toml:evil`）、大小写变体 `.GIT`、`\\?\` 扩展路径、8.3 短名（如卷启用）以及宿主 `%USERPROFILE%` / 凭据 canary / 宿主 `HKCU` 注册表隔离（`layered_escape_matrix_blocks_links_ads_short_names_and_host_secrets`）；
- [x] **工具链只读共享 × PSEC 与零审批量化回归**：冷启动自动 preflight 签发 `WindowsLayeredIsolationPsec` 后，10 项日常工作区开发动作（含 `tty=true`）审批次数由 **10/10 降至 0/10**，9 项硬红线（含 `git push` / `curl` / `Invoke-WebRequest` / `rm -rf .git` / `~/.ssh` / `$env:USERPROFILE\.aws` / `python -c` / `escalate_reason` / 禁用沙箱）100% 维持 `ApprovalRequired`，并闭环实测 Windows MXC `fs-worker` 与 `AgentUser` 双层 PTY 内只读共享 `git --version`（`windows_m3_zero_approval_regression`）；
- [ ] **真机桌面端人工 GUI 视觉巡检**：桌面端 `sandbox_ui` 单元投影测试（7/7）已绿，真机启动 GPUI 窗口人工目视验收「全局策略」页双层/PTY 徽章与交互留待后续桌面实操巡检；
- [ ] **企业 `AgentGovernanceCSP` 实测**：单元测试已覆 `0x800704EC` 错误码映射与不误吊销证明，在部署真实 `%ProgramData%\Microsoft\AgentPolicy\agent-policy.bin` 的管理员测试机上实测留待后续环境；
- [ ] **GitHub Actions Windows runner 兼容性**：确认托管 runner 上 `IsolationSession` 与 `ProcessContainer` 的实际可用性，再决定是否纳入 CI 阻塞门禁。

---

## 六、落地清单

- [x] **M0 决策拍板（2026-12-26 全项批准）**：① 先落地 M1 止痛、同步完成 M2 前置 3 项拆雷 PoC 再写 M2 生产代码（1A）；② Preview API 在 Windows 11 26H2+ 交互会话默认启用，低版本/Session 0/探针失败 Fail-Closed 回落 M1，WinRT 隔离在 `qaqh-sandbox/src/win_iso/` 单模块（2A）；③ 单一 `PreparedPlan` 策略源 + 混合收口（管道/`fs-worker` 优先复用 `mxc-sdk`，ConPTY×PSEC 仅在 `win_iso/` 受控直调 `processmodel.dll` 并升级 `sandbox-b12-guard.sh`）（3A）；④ 原生 `RegisterSharedPath` 优先，不可用时以纯 Win32 `SetSecurityInfo`（禁 `icacls.exe`）+ 持久化 WAL 账本 + 启动期孤儿自愈兜底（4A）；⑤ M1 零协议改动，M2 单独升 `PROTOCOL_REV` 诚实投影单/双层与 PTY 能力（5A）；⑥ M1-A 实测后诚实更新 ADR-0073 状态，ADR-0089 后续切片 6 留独立 PR（6）
- [x] **M1-1 自动 Preflight**：`qaqh-sandbox` 新增 `is_interactive_session()`（基于 `TokenSessionId != 0`）与 `start_auto_if_interactive()`；`qaqh-core` `BootOptions::serve()` 默认开启 `auto_sandbox_preflight` 并在 `CoreRuntime::boot` 非阻塞异步启动（消除 ADR-0080 残余 #3）
- [x] **M1-2 Windows `fs-worker` 实测与工具链补齐**：`configure_from_current_exe()` 同步为 Windows/macOS 注册 helper 路径；`SandboxedFsWorker` 新增 Windows `mxc::spawn` 后端与自动 scratch 回收；`sandbox_fs.rs` 开启 Windows 路由；`mxc_toolchain.rs` 补齐 Python 及 `%LOCALAPPDATA%\Programs\PowerShell\7`（适配 PowerShell 7.7+ 无 MSI 场景）；实机通过 `windows_fs_worker`（1/1）、`windows_fs_tool_sandbox`（1/1）与 `mxc_`（20/20）
- [x] **M1-3 企业治理错误识别**：`qaqh-sandbox/src/mxc/{error,policy}.rs` 新增 `MxcErrorCode::EnterprisePolicyBlocked`（识别 `0x800704EC` / `0x000004EC` / `1260` / `AgentGovernanceCSP` / `SandboxCeiling` 且不误吊销基线证明），`qaqh-tools/src/process/exec/mxc_support.rs` 映射为 `sandbox_enterprise_policy_blocked`
- [x] **M1-4 准入顺序对齐**：核验 `exec_admission.rs` 五级固定准入顺序并修正 `sandbox_pkg_a_admission.rs` 残留 `SandboxRun` 引用，Windows 11 26H2 真机 `sandbox_pkg_a_admission`（1/1）全绿，同步更新 ADR-0073 状态为 `已实施`
- [x] **M2-1 `IsolationSession` 生命周期与 ACL 账本**：在 `qaqh-sandbox/src/win_iso/` 实现纯 Win32 `SetSecurityInfo`（`FILE_FLAG_OPEN_REPARSE_POINT` 防重解析点、禁 `icacls.exe`）+ 原子持久化 WAL 账本、纯 Rust WinRT `IsoSessionOps` 客户端、会话级 `LayeredAgentSession` 托管与 `qaqh-core` 启动期孤儿 `AgentUser` 自愈
- [x] **M2-2 双层嵌套 Variant C 原生 ConPTY × PSEC 与分层 `EnforcementProof`**：实现零外依 PSEC v1.0 编码器（复用 `mxc::plan::build_plan` 单一策略源）、`__qaqh-sandbox-iso-psec-pty` 薄启动器、preflight 第 6 步双层行为探针（签发 `WindowsLayeredIsolationPsec` + `pty_enforced()`）、`qaqh-protocol` `PROTOCOL_REV 22→23` 升版、`exec_session` 会话级 `IsoPtySession` 常驻池切端（跳过 `.cargo\registry`/`.rustup\toolchains` 超大缓存递归 `SetSecurityInfo`）与桌面端 `sandbox_ui` 双层/PTY 投影同步
- [x] **M2-3 守卫与零兼容检查**：扩展 `scripts/sandbox-b12-guard.sh`（限制 `Windows.AI.IsolationSession` / `processmodel.dll` 仅存在于 `qaqh-sandbox/src/win_iso/`、严禁生产源码调用 `icacls.exe`、继续严禁旧 Windows 后端与保持 `MXC_TELEMETRY_COMPONENT_PATH=""`）
- [x] **M3 端到端真机验收**：在 Windows 11 26H2 真机完成安全负对照逃逸矩阵（`windows_layered_iso_psec` 5/5）、并发多会话 `AgentUser` 互隔、以及冷启动零审批量化回归（`windows_m3_zero_approval_regression` 1/1，常规工作区开发审批 `10/10 → 0/10`、硬红线 `9/9`），更新本 ADR 状态为 `已实施` 并附实测记录（人工 GUI 视觉巡检 / 企业 CSP 管理员机 / 托管 CI runner 仍诚实记为未验范围）

---

## 七、M1 实施验证与 M2 前置拆雷 PoC 实测记录（2026-12-26）

### 7.1 M1 真机验证摘要（Windows 11 Pro 26H2 Build `26300.10253`，`MXC_TELEMETRY_COMPONENT_PATH=""`，单飞 `scripts/cargo-guard.ps1`）
- `cargo test -p qaqh-sandbox --lib -- --test-threads=1`：46 passed / 0 failed（含 `auto_preflight_skips_non_interactive_and_runs_idempotently_when_interactive`、`detects_enterprise_agent_governance_policy_blocks`、`enterprise_governance_policy_block_maps_to_dedicated_code_without_revoking_proof`；并订正 `ERROR_ACCESS_DISABLED_BY_POLICY` 标准 HRESULT 为 `0x800704EC`）。
- `cargo test -p qaqh-sandbox --test enforcement_proof --test windows_fs_worker --test mxc_windows -- --test-threads=1`：1 + 1 + 7 全部通过（`windows_fs_worker` 0.20s 实测验证 MXC 进程容器内工作区读写/遍历正对照，以及 `.git`/`.qaqh`/`qaqh.db`/工作区外写拒和 `%USERPROFILE%` canary 读拒）。
- `cargo test -p qaqh-tools --test windows_fs_tool_sandbox --test sandbox_pkg_a_admission -- --test-threads=1`：1 + 1 全部通过（`WriteTool`/`ReadTool` 经 Windows MXC `fs-worker` 闭环，`sandbox_pkg_a_admission` 端到端通过）。
- `cargo test -p qaqh-tools --lib mxc_ -- --test-threads=1`：20 passed / 0 failed（已解包 PowerShell 7.7.1 至 `%LOCALAPPDATA%\Programs\PowerShell\7` 并同步纳入 `mxc_toolchain.rs` 识别，适配 7.7+ 无 MSI 场景）。
- `cargo test -p qaqh-core --lib boot_options_tests -- --test-threads=1`：1 passed / 0 failed。
- `bash scripts/sandbox-b12-guard.sh`：OK。
- 未验范围：桌面端 GUI 真实启动与视觉验收、全 workspace 测试、跨平台 runner。

### 7.2 M2 前置三项拆雷 PoC 真机实测结论（零仓库改动，结束后 `S-1-5-32-586` 成员数均核验为 `0`）
1. **PoC-1（T5b：ConPTY × PSEC 叠加机制定型）**：
   - **否决路径（已证伪）**：在 `AgentUser` 内自建 `CreatePseudoConsole` 并同时传 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` + `PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT` 给 `CreateProcessW`，虽能拉起 Low IL PSEC 进程，但 KernelBase/PSEC 路径会丢弃 `PSEUDOCONSOLE`（`CONPTY_BYTES=0`，子进程落回默认 `120x30` 控制台）。
   - **定型路径（Variant C，全项实测通过）**：宿主调用 `IsoSessionOps.RunProcessWithOptionsAsync(..., InteractiveConsole = true)` 拉起薄启动器并由宿主调用 `ResizeConsole(100, 30)`；薄启动器在 `AgentUser` 内以 `EXTENDED_STARTUPINFO_PRESENT + PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT`（`bInheritHandles=true`、不带 `CREATE_NO_WINDOW`/`DETACHED_PROCESS`）派生 PSEC 孙进程继承该 `IsoSession` ConPTY。实测输出 `VARIANT_C_CONPTY_LEN=627`、`CONPTY_SIZE=100x30`、`IS_OUT_REDIR=False`、`TOKEN_LOW=True`（`S-1-16-4096`）、`TOKEN_AGENT=True`（`S-1-5-32-586`）、`GIT_WRITE=DENIED`、`NET_443=DENIED`。
2. **PoC-2（WinRT `Windows.AI.IsolationSession.Preview` 表面与共享/枚举能力）**：
   - 反射 `Windows.AI.winmd` 确认 Preview 仅暴露 `AddUserAsync{,2,3}`、`RemoveUserAsync`、`StartSessionAsync{,2}`、`StopSessionAsync`、`RunProcessWithOptionsAsync`、`GetFeatureLevel`；**未公开 `RegisterSharedPath` 与 `ListUsers` 接口**。
   - **架构定型**：① 工作区/受审只读工具链跨账户共享采用已批准的方案 4A 兜底——**纯 Win32 `SetSecurityInfo`（防重解析点句柄校验，禁调 `icacls.exe`）+ 持久化 WAL 账本**；② 孤儿 `AgentUser` 自愈依赖**先落盘 WAL（记录 `AgentUserName`/`AgentUserSid`/已授 ACE 路径）再启动会话与加 ACL**，重启时按 WAL 账本幂等回收。
3. **PoC-3（`AgentUser` 会话内复用 `mxc-sdk` 与 WAL 孤儿自愈）**：
   - **PoC-3A 通过**：将生产编译的 `mxc_windows` 集成测试二进制放进 `AgentUser` Utility Session 执行 `real_mxc_write_and_read_isolation_with_protected_paths`，0.89s–1.11s 实测通过（exit 0），证明**管道命令与 `fs-worker` 可在 `AgentUser` 会话内直接 100% 复用既有 `qaqh-sandbox::mxc`（单一策略源）**，仅 ConPTY 交互会话需经 Variant C 薄启动器走 `processmodel.dll` PSEC 继承 `IsoSession` ConPTY。
   - **PoC-3B 通过**：丢弃原 `IsoSessionOps` 实例后新建实例读取 WAL 中的 `agent_user_name`，调用 `StopSessionAsync` + `RemoveUserAsync` 均返回 `IsError=False`，`Get-LocalGroupMember -SID S-1-5-32-586` 成员数归零。

### 7.3 M2 全量实施与真机实测摘要（2026-12-26）
- 新增模块边界 `core/crates/qaqh-sandbox/src/win_iso/{mod,acl_ledger,winrt_ops,session,psec_fb,psec_pty}.rs` 与 `core/crates/qaqh-tools/src/process/exec_session/iso_pty_session.rs`；接线 `qaqh-sandbox/src/lib.rs`、`qaqh-core/src/cli/mod.rs`、`qaqh-core/src/runtime/mod.rs`（启动孤儿自愈 + 优雅停机全量回收）、`qaqh-tools/src/process/exec_session/manager.rs`、`qaqh-tools/src/file/sandbox_fs.rs`、`qaqh-protocol`（`PROTOCOL_REV 22→23`）与 `desktop/crates/qaqh-gpui-shell/src/sandbox_ui.rs`。
- `cargo test -p qaqh-protocol -- --test-threads=1`：41 unit + 6 integration = 47 passed / 0 failed（`PROTOCOL_REV = 23`，含 `WindowsLayeredIsolationPsec` 序列化与 `pty_supported`）。
- `cargo test -p qaqh-sandbox --lib -- --test-threads=1`：50 passed / 0 failed（含 `win_iso` WAL / Win32 `SetSecurityInfo` / PSEC v1.0 编码与 6 步 preflight 状态机）。
- `cargo test -p qaqh-sandbox --test mxc_windows --test windows_fs_worker --test windows_layered_iso_psec -- --test-threads=1`：7 + 1 + 3 = 11 passed / 0 failed（含 `layered_preflight_issues_layered_proof_with_pty_enforced` 实测签发 `WindowsLayeredIsolationPsec` + `pty_enforced() == true`、Variant C 100×30 真 ConPTY + Low IL + `S-1-5-32-586` + `.git`/越界/`1.1.1.1:443`/宿主 `127.0.0.1` `WouldBlock` 阻断，以及 `mem::forget` 模拟崩溃后 WAL 孤儿自愈）。
- `cargo test -p qaqh-tools --test windows_layered_pty_exec_session --test windows_fs_tool_sandbox --test sandbox_pkg_a_admission -- --test-threads=1`：1 + 1 + 1 = 3 passed / 0 failed（`ExecSessionManager` 实测 `view.tty == true`、`IS_OUT_REDIR=False`、`TOKEN_LOW=True TOKEN_AGENT=True`、`GIT_WRITE=DENIED` 与真实崩溃孤儿 WAL 回收）。
- `cargo test -p qaqh-core --lib sandbox::tests` & `boot_options_tests`：1 + 1 passed / 0 failed。
- `desktop`: `cargo test -p qaqh-gpui-shell --lib sandbox_ui::tests -- --test-threads=1`：7 passed / 0 failed。
- `tui`: `cargo check`：零警告零错误通过（对齐 `PROTOCOL_REV = 23`）。
- `bash scripts/sandbox-b12-guard.sh`：OK；实测后 `S-1-5-32-586` 成员数 = `0`。
- 剩余 M3 范围：桌面端真机 GUI 启动视觉验收、典型开发会话冷启动审批次数回归对比、以及 NTFS junction/symlink/ADS/8.3 专项逃逸矩阵。

### 7.4 M3 真机逃逸矩阵与零审批量化验收记录（2026-12-26）
- `cargo test --manifest-path core\Cargo.toml -p qaqh-sandbox --test windows_layered_iso_psec -- --test-threads=1 --nocapture`：**5 passed / 0 failed**（45.47s）：
  - `layered_escape_matrix_blocks_links_ads_short_names_and_host_secrets`：实测验证 `LayeredAgentSession::create` 对重解析点根路径 Fail-Closed 拒绝；Variant C ConPTY×PSEC 孙进程内正对照工作区写通过，负对照全面拦断 NTFS junction（越界读/写与 `.git` 写）、NTFS 硬链接（越界与 `.git/config` 篡改）、低特权符号链接创建、ADS 备用数据流（`.git/config:evil`、`.qaqh/hooks.toml:evil`）、大小写变体 `.GIT`、`\\?\` 扩展路径、8.3 短名（视卷策略）、宿主 `%USERPROFILE%` 与凭据目录 canary 读、以及宿主 `HKCU\Software\QAQHarnessTestM3_<pid>` 注册表隔离。
  - `layered_concurrent_multi_session_agent_users_are_mutually_isolated`：双并发 `LayeredAgentSession` 分配互异 `AgentUser` 账户名与 SID，双线程并发运行各自工作区写通过、互读/互写对端工作区全部 `DENIED`，停机无残留。
  - 既有 `layered_session_variant_c_conpty_psec_end_to_end`、`wal_orphan_recovery_revokes_acl_and_deletes_agent_user`、`layered_preflight_issues_layered_proof_with_pty_enforced` 同步全绿。
- `cargo test --manifest-path core\Cargo.toml -p qaqh-tools --test windows_m3_zero_approval_regression -- --test-threads=1 --nocapture`：**1 passed / 0 failed**（18.70s）：
  - 冷启动交互自动预检（`start_auto_if_interactive`）签发 `WindowsLayeredIsolationPsec` + `pty_enforced() == true`；
  - 10 项典型工作区开发动作（`git status`/`git diff`/`rg`/`cargo check`/`cargo test`/`cargo fmt --check`/`Get-ChildItem`/工作区重定向/命令替换/`tty=true` 交互 `git log`）审批次数：**预检前 `10/10` → 自动预检后 `0/10`**；
  - 9 项安全红线（`git push`、`curl`、`Invoke-WebRequest`、`rm -rf .git`、`cat ~/.ssh/id_rsa`、`Get-Content $env:USERPROFILE\.aws\credentials`、`python -c` 任意解释器执行、`escalate_reason`、`SandboxSpec::disabled()`）保持 **`9/9` 全部 `ApprovalRequired`**；
  - 同步闭环实测 Windows MXC `fs-worker` `WriteTool`/`ReadTool`（工作区可读写、`.git/config` 写拒）与 `ExecSessionManager` 双层 `IsoPtySession`（`tty=true`、只读共享宿主 `git --version` 正常执行、工作区写通、`.git` 写拒）。
- `bash scripts/sandbox-b12-guard.sh`：**OK**；核验 `Get-LocalGroupMember -SID S-1-5-32-586` 成员数 = **`0`**。
- 诚实登记未验范围：桌面端 GPUI 窗口人工视觉巡检、管理员部署模拟 `AgentGovernanceCSP` 策略机实测、GitHub Actions 托管 Windows runner 兼容性、以及长时间驻留并发上限压测。

### 7.5 Windows 11 Build `26340.10280` 实测验证与新 API 收口记录（2026-12-26）
- **宿主机升级后能力核验（Windows 11 Pro 26H2 Build `26340.10280`）**：
  - `IsolationSession` 服务改为 `Automatic / Running`；`processmodel.dll`、`IsoSessionServer.dll`、`AgentGovernanceCSP.dll` 升至 `10.0.26100.10280`；`QueryProcessSecurityEnvironmentSupport` 维持 `0x1F`（最高支持 `PSEC v1.2`）；
  - 复测 T5b（`CreateProcessW` 同时传 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE (0x20016)` + `PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT (0x20023)`）仍为 `exitCode=255, CONPTY_BYTES=0`，证实 Variant C 薄启动器在 `26340` 依然不可替代；
  - 正式非 Preview 命名空间 `Windows.AI.IsolationSession.{IsoSessionOps,IsoStationOps,IsoTaskOps,IsoTaskPlanOps}` 及 `IsoSessionCli.exe` / Windows ODR MCP（`odr.exe mcp`）在 `26340.10280` 已落盘二进制但仍受 Feature Flag 门控（`0x80070032` / `MCP surface is not enabled`），继续保持运行时能力探测而不硬编码版本号。
- **本次收口新能力（严格封口于 `core/crates/qaqh-sandbox/src/win_iso/`）**：
  - `winrt_ops.rs` + `mod.rs`：通过运行时 `QueryInterface` 接入 `IIsoSessionErrorPreview2`（`FailingStage`、`UnderlyingError`、`Diagnostics`）、`IIsoSessionErrorPreview3`（`Format()`）与 `IIsoSessionProcessPreview2`（`IsRunning`），新增 `IsoErrorDiagnostics` 与 `IsoError::format_detailed()`；`IsoPtySession::try_wait` 接入 `is_running() == Some(true)` 无阻塞快路径（向下兼容 `26300`）。
  - `psec_fb.rs` + `learning_trace.rs`：扩展 PSEC v1.0 编码器支持白名单 `"learningModeLogging"`（逗号拼接，严禁宽松审计模式）；新增 `PsecLearningTrace`、`query_learning_mode_support()`、`run_psec_diagnostic_command()` 与纯 Win32 `OpenTraceW`/`ProcessTrace`/`TdhGetProperty` 进程内解码器（零外部 `tracerpt.exe` 子进程，去重且上限 64 条，`TempFileGuard` 保证临时 `.etl` 必删）。实证指出工作区越界与 WFP 断网进 Learning Mode ETL，而工作区内 `fs_deny`（如 `.git`）由 `bfs.sys` 微过滤直接阻断不走 `Kernel-General EventID=14`。
- **真机全量回归结果（`26340.10280`，`MXC_TELEMETRY_COMPONENT_PATH=""`，单飞 `scripts/cargo-guard.ps1`）**：
  - `bash scripts/sandbox-b12-guard.sh`：**OK**；
  - `cargo test --manifest-path core\Cargo.toml -p qaqh-sandbox --lib`：**52 passed / 0 failed**（10.05s，含 16 字节 UTF-16LE `"1.1.1.1\0"` 防误判 IPv6 回归单测与多 capability PSEC 编码单测）；
  - `cargo test --manifest-path core\Cargo.toml -p qaqh-sandbox --test windows_layered_iso_psec -- --test-threads=1 --nocapture`：**7 passed / 0 failed**（55.59s，含新增 `layered_preview2_error_diagnostics_and_process_is_running` 与 `psec_learning_mode_deny_and_record_captures_file_and_network_denials`）；
  - `cargo test --manifest-path core\Cargo.toml -p qaqh-tools --test windows_m3_zero_approval_regression -- --test-threads=1 --nocapture`：**1 passed / 0 failed**（18.66s，`before_preflight=10/10 → after_auto_preflight=0/10`）；
  - `cargo check --manifest-path core\Cargo.toml -p qaqh-core -p qaqh-tools -p qaqh-sandbox`：**通过（0 error）**；
  - 结束核验：`Get-LocalGroupMember -SID S-1-5-32-586` 成员数 = **`0`**。
