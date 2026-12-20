# MXC 调研 · task-1：S1/S4 事实核实 + S3 构建成本报告

> **Timeline**: `tree=tree-c5302725f6c4326f; tasks=mxc-facts`
> **作者 / lane**: `mxc-facts`（队友，汇报给 `lead`）
> **日期 / 访问日期**: 2026-12-20（Asia/Shanghai）
> **固定 MXC 版本**: tag **`v1.3.0`** = commit **`6ed7dd96129b1acce9abcf612a353e5ef93cf20c`**（2026-12-18T14:21:59-08:00，工作树浅克隆于 `.scratch/mxc`，`git rev-parse HEAD` 已核）。
> **对应审计**: `sandbox-security-audit.md` r2 §9/§10/§11（§11.1 补全表见本报告 §2）。
> **性质**: 只读事实核实（spike），**未改动任何产品源码，未编译、未运行任何 MXC 代码**；仅做了仓库浅克隆、官方 HTTP API 查询、发布包/发布 zip 的元数据检查，以及本机只读探测（注册表、系统 DLL 文件内容扫描、`wsl --version` 等）。

## 证据等级图例

| 标记 | 含义 |
|---|---|
| ✅ **已实测** | 本机命令 / 官方 HTTP API / 下载物字节级检查直接得到的事实（注明命令结果） |
| 📄 **文档写明** | MXC 官方仓库文档（固定 commit）或 Microsoft 官方网页/博客明确写出 |
| 🔎 **源码写明** | 固定 commit 的 MXC 源码或构建脚本可直接读出 |
| 🔮 **推断** | 由以上证据推导，尚未直接验证 |
| ❓ **未核实** | 本次未验证，需 PoC / 真机 / 上游答复 |

> 说明：凡「MXC 在真机上的行为」（能否启动、某策略是否真正拦截）本报告一律标为 ❓，因为本 lane 按时间盒与协议**没有编译、也没有运行 MXC**。文档写明 ≠ 我们在本机实测。

---

## 0. 结论摘要（给决策者）

1. **S1（事实核实）：通过。** 审计 §11.1 每一行都拿到了固定 commit / 官方来源的证据，其中两项需要修正：
   - **「2026-10-07 宣布 Windows 11 GA」属实**：Microsoft Windows Developer Blog 2026-10-07 由 CVP Logan Iyer 署名宣布 *"Microsoft Execution Containers (MXC), now generally available"*；同一天 Windows Experience Blog 写 "generally available on Windows 11"。但 GA 是**混合可用性**：MXC 整体 GA 的同时，部分能力仍标 preview / experimental（Microsoft Learn 2026-11 更新："Learning and permissive modes are now generally available for Windows process-contained workloads. Process container improvements are in preview, and local Micro VMs are experimental."）。同时 2026-10-07 也是 SDK v1.0.0 / crates.io 首次发布日。
   - **「策略模型覆盖注册表」不属实（至少 v1.3.0）**：1.0.0 稳定 schema、1.1.0-alpha 开发 schema、ProcessContainer 文档里**没有任何注册表策略字段**（`registry` 在 stable schema 命中 0；dev schema 的命中是遥测注册表键说明）。MXC 当前不管注册表。
2. **MXC 是真实、官方、活跃、MIT 的成熟项目**：`github.com/microsoft/mxc`，Microsoft 组织 public 非 fork，created 2026-02-06，最近 push 2026-12-19，3276 stars / 205 forks / 258 open issues；release 节奏约每月：v1.0.0（2026-10-07）→ v1.0.1 → v1.1.0 → v1.2.0 → **v1.3.0（2026-12-19）**；SDK 三个渠道都有官方发布：crates.io `mxc-sdk 1.3.0`、npm `@microsoft/mxc-sdk 1.3.0`、NuGet `Microsoft.Mxc.Sdk 1.3.0`。
3. **Rust SDK 形态（B 项）**：`mxc-sdk` 是**进程内静态链接的 Rust crate**（"builds the MXC SDK, engine, and selected backends into the consuming application"；`run`/`spawn` "neither launches an MXC executor binary"）。`wxc-exec.exe` 只是非 SDK 的 CLI/测试通道。**但 Rust 公共 API 全部是同步阻塞的**（"Rust execution is synchronous"），异步宿主必须 `spawn_blocking`／专用线程包装。默认 feature（`default = []`）在 Windows 只含 ProcessContainer 等基础后端；`wslc`、`isolation_session`、`microvm`、`hyperlight` 都需要显式 Cargo feature。
4. **本机（Windows 11 Pro 26H2 build 26300.10253，交互 Session 1）**：
   - **ProcessContainer：预期可用（强静态证据，未运行 probe）**。文档要求 26H2 ≥ 26300.9550，本机 26300.10253 达标；系统 `processmodel.dll` 存在（10.0.26100.10248，471,040 字节）且二进制内含 `CreateProcessSecurityEnvironment` 等 PSEC 导出名。
   - **IsolationSession：❓ 未知**（需要 Windows 已启用 isolation sessions + 交互登录；且默认 crate 不编译该后端，需 `isolation_session` feature）。
   - **不可用**：WSLc（`wsl --version` 报"未安装适用于 Linux 的 Windows 子系统"、`wslcsdk.dll` 不存在）；Windows Sandbox（`WindowsSandbox.exe` 不存在、无 hypervisor）；MicroVM / Hyperlight（`HypervisorPresent=False`、未编译 feature、experimental）；W365（需 approved tenant 的远端服务）。
5. **策略能力（D 项）**：ProcessContainer 覆盖文件读写/只读/deny、网络出口 WFP 过滤 + 入站开关 + host-loopback 默认拒绝、环境变量、UI/桌面隔离（默认关 Win32k）、Job Object 进程树强杀、超时。**缺口**：无注册表策略、无 CPU/内存/进程数等资源上限（只有 timeout）、Windows 上 `deniedPaths` 对"尚不存在的路径"行为文档未写明需 PoC；**Rust typed `spawn_with_pty` 不支持 ProcessContainer**（只支持 IsolationSession），PTY 场景需 `SpawnStdio::Inherit` 由 QAQH 自建 ConPTY。
6. **Fail-Closed（E 项）**：未经 `--audit`、未用 `captureDenials.mode="allow"` 时，MXC 对"后端不可用 / 策略无法执行 / 版本不支持 / 解析失败"一律**拒绝启动并返回结构化错误**，文档明确"不降级到更弱后端、不静默省略限制、无 AppContainer 回退、无 host-DACL 变更"。但有两处**会放宽为 allow-all 的显式入口**必须由 QAQH 禁用：`wxc-exec --audit` 与 `captureDenials.mode:"allow"`（= `permissiveLearningMode`）。MXC **没有**"某进程确实按该策略运行"的运行后证明回执；`probe()` 只是预检（advisory）。QAQH 的 `EnforcementProof` 只能由"固定后端 + 对目标请求 probe 通过 + 仅走 typed 进程内 launch 且 Err 即拒 + 自己做的负向自检"组合构造，不能把 probe 直接当证明。
7. **可观测性（F 项概要）**：ProcessContainer 的 `captureDenials`（默认 `block`，deny-and-record）可在进程结束后产出**结构化 JSON**（`denials[]`：`resource/resourceType/accessType/pid/filetime`，含 `network` 资源；`summary` 含截断标志），Rust typed API 可取 `ExecutionResult.output_metadata.capture_denials`。但它是**运行结束后**的报告，不是实时拦截/审批回调；另有结构化 `Error`、`warnings`、以及仅 executor CLI 可挂载的本地 JSONL 审计日志（含 `mxc.PolicyHash`，SDK 无对应挂载 API）。
8. **S4 Linux**：文档/源码写明 MXC 的 Bubblewrap 后端（默认、标注 Stable）自己实现 `bwrap + seccomp + 网络命名空间/slirp4netns/iptables + 终端隔离 + PTY 支持 + deniedPaths 掩蔽（含缺失路径）`，**不使用 Landlock**（全仓 grep 0）。能力面可替代 QAQH 的 bwrap+seccomp 链路并把 Landlock 职责换成自身机制；但本 lane **没有 Linux 真机，未运行任何 Linux 测试** → **S4 不能仅凭文档宣布通过**，需要 Linux CI/真机 PoC。建议包 C 在实测前保持自研。
9. **S3 构建成本**：crates.io `mxc-sdk 1.3.0` 压缩包 7.80 MB / 解压 17.38 MB / 828 文件（内含 4.65 MB 的 WSL SDK nupkg、telemetry DLL 等）；`Cargo.lock` 共 357 个包，`mxc-sdk` 全 feature/全 target 过度闭包 322 个，**默认 feature 的 Windows 非 optional 非 dev 闭包估算约 203 个 crate**（含 `tokio 1.52.3` 的 full、`windows 0.62.2`、`native-tls`/`schannel`、`ureq 3.4.2`、`flatbuffers`、`cc` 构建依赖等）。发布包里全 feature 的 `x64/wxc-exec.exe` 为 13,368,168 字节（≈12.75 MiB），`mxc_ffi.dll` 9.04 MB。**最大风险不是体积而是遥测**：Windows **release** 构建默认会选中包内签名的 `mxc_telemetry.dll` 并把 4 个 Required 事件路由给 Microsoft（无需/不可关用户同意）；必须在构建环境设 `MXC_TELEMETRY_COMPONENT_PATH=""` 才能不路由（见 §8）。
10. **是否建议进入采纳裁决**：**暂不建议**。S1 事实关已通过、没有发现否决级硬失败；但审计 §11.4 要求 S1–S6 全完成且 P0 相关边界通过。现在缺 S2/S6 的实测、缺本机 `probe()` 结果、缺 Linux 实测。建议 `mxc-poc` 优先按 §11 的 P0 清单做真机负向验证，`mxc-boundaries` 按 §11 的边界问题设计 `EnforcementProof` 与策略映射。

---

## 1. A. 仓库、许可证、成熟度（S1 第一组）

| # | 核实项 | 结果 | 等级 | 证据（URL / 路径，访问日期 2026-12-20） |
|---|---|---|---|---|
| A1 | 是否官方 | 是。`microsoft/mxc`，owner `microsoft`（Organization），`fork=false`、`private=false`、`visibility=public`，description "Policy-driven, layered isolation and containment"，default branch `main` | ✅ | `https://api.github.com/repos/microsoft/mxc`（`full_name=microsoft/mxc`, `created_at=2026-02-06T20:13:08Z`, `pushed_at=2026-12-19T07:29:00Z`, `stargazers_count=3276`, `forks_count=205`, `open_issues_count=258`, `language=Rust`, `archived=false`） |
| A2 | LICENSE | **MIT**（"Copyright (c) Microsoft Corporation."，标准 MIT 条款） | ✅/🔎 | 仓库 `LICENSE.md`（v1.3.0）；GitHub API `license.spdx_id=MIT`；crates.io `versions[1.3.0].license=MIT`；npm `1.3.0.license=MIT` |
| A3 | 最新 release / tag | **v1.3.0**，release 名 "MXC SDK v1.3.0"，published `2026-12-19T03:02:38Z`，非 prerelease/draft；tag `v1.3.0` → commit `6ed7dd96129b1acce9abcf612a353e5ef93cf20c`；asset `mxc-release-binaries.zip` 552,713,152 字节。共 9 个 release：v0.6.1(06-02)→v0.7.0-rc1(06-13)→v0.8.0(08-22)→v0.9.0(09-29)→**v1.0.0(10-07)**→v1.0.1(10-17)→v1.1.0(11-15)→v1.2.0(12-05)→v1.3.0(12-19) | ✅ | `https://api.github.com/repos/microsoft/mxc/releases?per_page=30`、`/tags?per_page=100` |
| A4 | 最新 commit / 活跃度 | main 最新 `6ed7dd96129b`（"Allow official Rust tests to download missing dependencies (#2035)"，2026-12-18T22:21:59Z）。近 15 条提交集中在 12-17~12-18，几乎每天有提交；`pushed_at=2026-12-19T07:29:00Z`。维护团队与分领域 owner 明列于 `docs/repository-management.md`（ProcessContainer/WSLC/LXC/Bubblewrap/Seatbelt/IsolationSession/MicroVM/Hyperlight 各有 owner；每日 triage 轮值） | ✅/📄 | `https://api.github.com/repos/microsoft/mxc/commits?per_page=15`；`docs/repository-management.md` §Daily triage and ownership |
| A5 | 是否有稳定版本 | 有。**v1.0.0（2026-10-07）是首个稳定 SDK 版**："The V1 SDK is stable … V1 is the stable compatibility boundary for the 1.x release line. MXC will follow semver 2.0"；稳定入口 Rust `mxc_sdk::v1`、.NET `Microsoft.Mxc.Sdk.V1`、Node `@microsoft/mxc-sdk/v1`。稳定 JSON 契约 `1.0.0`（"Published, immutable, current stable contract"）；`0.9.0-alpha` 仍支持；`1.1.0-alpha` 为开发契约。之后 v1.0.1→v1.3.0 均在 1.x 线内 | 📄 | GitHub release v1.0.0 body；`docs/development/architecture/versioning.md`；`docs/containment-policy/1.0.0/policy.md:3`；`docs/schema.md` §Schema Versioning |
| A6 | 官方发布渠道与版本 | crates.io **`mxc-sdk` 1.3.0**（created 2026-12-19T00:54:47Z，MIT，edition 2021，所有 1.x 未 yanked；crate 7,799,343 字节）；npm **`@microsoft/mxc-sdk` 1.3.0**（dist-tags.latest=1.3.0，modified 2026-12-19T00:47:22Z，license MIT，engines node>=24.0.0，unpackedSize 125,411,163 字节）；NuGet **`Microsoft.Mxc.Sdk`** 最新 1.3.0（1.0.0/1.0.1/1.1.0/1.2.0/1.3.0 均在列） | ✅ | `https://crates.io/api/v1/crates/mxc-sdk`；`https://registry.npmjs.org/@microsoft/mxc-sdk`；`https://api.nuget.org/v3-flatcontainer/microsoft.mxc.sdk/index.json`；v1.3.0 release body 的三个包链接 |
| A7 | "2026-10-07 Windows 11 GA" 真伪 | **属实（但需精确表述）**。官方 Windows Developer Blog 2026-10-07，作者 Logan Iyer（CVP, Windows Platform + Developer）："**Microsoft Execution Containers (MXC), now generally available**"；同日 Windows Experience Blog："Today, Microsoft Execution Containers (MXC), becomes generally available on Windows 11, virtual machines…"。Microsoft Learn《What's new for Windows developers》（Last updated 2026-12-09）十月条目："Microsoft Execution Containers is generally available: The October 7 post describes…"；十一月条目标题 "Microsoft Execution Containers updates (**mixed availability**)"：Learning/permissive 模式对 Windows process-contained workloads 已 GA，ProcessContainer 改进仍在 preview，本地 MicroVM 为 experimental。→ **结论：MXC 产品 2026-10-07 GA 是真；但不能据此说"所有后端/所有能力都 GA"**。2026-10-07 同时是 SDK v1.0.0 发布日与 crates.io 首版日 | 📄✅ | `https://blogs.windows.com/windowsdeveloper/2026/10/07/microsoft-execution-containers-policy-driven-containment-for-ai-agents/`；`https://blogs.windows.com/windowsexperience/2026/10/07/building-windows-for-hybrid-intelligence/`；`https://learn.microsoft.com/en-us/windows/apps/whats-new/whats-new-for-developers` |
| A8 | 平台 / 后端（概览） | README 表：Windows 11 x64/ARM64 默认 `processcontainer`，其他 `windows_sandbox*`、`wslc`、`microvm*`、`hyperlight*`、`isolation_session`；Linux x64/ARM64 默认 `bubblewrap`，其他 `lxc`、`hyperlight`；macOS ARM64/x64 `seatbelt`（`*`=experimental；MicroVM 仅 Windows x64）。后端注册表共 11 项（含抽象 `vm`、远端 `w365_agents`） | 📄🔎 | `README.md:53-59`；`src/mxc-sdk/src/core/mxc_engine/backend_registry.rs` `BACKENDS: [BackendRegistration; 11]` |
| A9 | SDK 语言 | Rust / .NET / Node 三种 V1 SDK；另有 C ABI `mxc_ffi` 供 .NET/Node 调用 | 📄🔎 | README §How do I use MXC；`docs/development/architecture/repository-architecture.md`；`src/ffi/mxc_ffi` |
| A10 | 策略模型 | 统一 JSON（版本化契约）+ 强类型 SDK：`process`（command/cwd/env/inheritDefaultEnv/timeout）、`filesystem`（readwritePaths/readonlyPaths/deniedPaths）、`network`（directional egress/ingress + hostLoopback + runtimeConfig.networkProxy）、`ui`（disable/clipboard/injection + processContainer.ui 子项）、后端专属段（`processContainer` 等）。**不含注册表**（见 A11） | 📄 | `docs/schema.md` §Full Schema；`docs/containment-policy/1.0.0/policy.md` |
| A11 | "策略覆盖注册表" | **不属实（v1.3.0）**：`schemas/stable/mxc-config.schema.1.0.0.json` 全文 `registry` 命中 0；ProcessContainer 文档/源码无注册表策略；1.1.0-alpha dev schema 中 `registry` 命中仅指遥测的注册表键 `HKLM\SOFTWARE\Policies\Mxc`。官方 GA 博客的 Policy area 表也只列 Containment/Process/File system/Network/User interface | ✅🔎 | 本地对 `schemas/**` 与 `docs/backends/process-container/*.md` 的字节/grep 检查（0 命中）；`docs/telemetry.md`；GA 博客表格 |
| A12 | 背书："GitHub Copilot 本地沙箱的底层" | **部分属实（厂商声明级）**：官方 GA 博客列 "Leading agents … already support MXC, including **GitHub Copilot**, OpenClaw, OpenAI Codex, Replit, LM Studio, Unsloth AI"，并写"Learn more about how **GitHub Copilot uses MXC for sandboxed execution** in this blog post"；Windows Experience 博客同样列出 Codex/GitHub Copilot/OpenClaw/Replit/LM Studio/OpenShell (NVIDIA)/Unsloth AI。**"底层"是较强措辞**：官方只说 Copilot"使用 MXC 做沙箱执行/支持 MXC"，未说"全部本地沙箱都基于 MXC"；本仓库内没有 Copilot 实现引用（grep 仅命中 `.github/copilot-instructions.md` 等维护文档）。第三方独立验证 ❓ | 📄 | GA 博客 "Agents using MXC today"；`https://blogs.windows.com/windowsexperience/2026/10/07/building-windows-for-hybrid-intelligence/` |
| A13 | 系统门槛 | Windows 后端要求 Windows 11 24H2+（ProcessContainer 有具体 KB 修订号下限）；**未见任何 Insider 要求**（文档给的是公开发布版 build 号与 KB 链接）；x64/ARM64。WSLC 需 WSL 3.0.5+；Mac Seatbelt 需 macOS 15+。详见 §3 矩阵 | 📄 | `docs/backends/process-container/os-version-support.md`；`docs/schema.md` Containment Backends；`docs/backends/wslc/wsl-container-getting-started.md` |

---

## 2. 回填审计 §11.1（MXC 概况 · 核实状态）

| 项 | 审计 r2 "据称" | 核实结果（v1.3.0 @ 6ed7dd96，2026-12-20） | 状态 |
|---|---|---|---|
| 仓库 / 名称 | `github.com/microsoft/mxc`，Microsoft eXecution Containers | 官方 Microsoft 组织公开仓库、非 fork、MIT、活跃；全称 "Microsoft eXecution Container (MXC)"，GA 博客称 "Microsoft Execution Containers" | ✅ 已核实（A1–A4） |
| 许可证 | MIT | MIT（源码、crate、npm 均 MIT）；**注意**发布包内嵌的签名二进制（`mxc_telemetry.dll`、`wslcsdk.dll`、NVX bundle）未见单独再分发条款文本 ❓ | ✅ 已核实（A2）+ ❓再分发细节 |
| 成熟度 | 2026-10-07 宣布 Windows 11 GA；各后端成熟度不一，部分能力仍是预览 | **属实**：官方博客 2026-10-07 GA；Learn 2026-11 明示 mixed availability（ProcessContainer 改进 preview、本地 MicroVM experimental）；IsolationSession 仍调 Windows Preview APIs；Windows Sandbox/MicroVM/Hyperlight experimental | ✅ 已核实（A7、§3） |
| 平台 / 后端 | Windows（进程/会话隔离、进程容器）、Linux、macOS（Seatbelt），最重可用到虚拟机 | 属实且更细：Windows 8 个 wire 名（processcontainer、isolation_session、wslc、windows_sandbox、microvm、hyperlight、w365_agents、抽象 vm）；Linux bubblewrap/lxc/hyperlight；macOS seatbelt（另 nanvix 文档已退役） | ✅ 已核实（§3、§7） |
| 策略模型 | 统一 JSON / 强类型 SDK 策略，覆盖文件、网络、环境变量、注册表、UI | 文件/网络/环境变量/UI 属实；**注册表不属实**（1.0.0/1.1.0-alpha schema 与 ProcessContainer 文档无注册表字段）；另有 process（命令/cwd/timeout）、processContainer 子项、生命周期 | ✅ 已核实并**修正**（A10/A11） |
| SDK | Rust / TypeScript / .NET | 属实（Rust `mxc-sdk` 进程内；TypeScript `@microsoft/mxc-sdk`；.NET `Microsoft.Mxc.Sdk`；C ABI `mxc_ffi`）；Rust 执行 API 同步 | ✅ 已核实（A6、§4） |
| 背书 | 据称是 GitHub Copilot 本地沙箱的底层 | 官方博客确认 GitHub Copilot 是已支持 MXC 的 agent 之一并链接"Copilot uses MXC for sandboxed execution"；"底层/全部"措辞仅厂商声明级，未见第三方独立验证 | ⚠️ 厂商声明级（A12） |
| 系统门槛 | 需要特定 Windows 11 版本和更新 | 属实：ProcessContainer 需 Windows 11 24H2+ 且 build revision ≥ 各版本表（26H2=26300.9550）；无需 Insider；本机 26300.10253 达标（静态证据） | ✅ 已核实（§3） |

---

## 3. B. 架构与 Rust SDK 形态

### 3.1 仓库与 crate 组织（🔎 源码 / 📄 文档）

- `src/Cargo.toml` 是 workspace：members = `mxc-sdk`、`ffi/mxc_ffi`、`testing/{unix_test_proxy,wxc_test_driver,wxc_test_proxy,wxc_ui_probe}`、`tools/{lxc,mxc_darwin,mxc_diagnostic_console,mxc_schema_gen,wslc_gateway,wxc}`；`workspace.package.version = "1.3.0"`、`edition = "2021"`、`license = "MIT"`。
- 文档写明 **`mxc-sdk` 是唯一对外发布的 Rust crate**，引擎/契约/后端全部是它的内部模块："`mxc-sdk` | Public Rust API and the internal engine, exact contracts, shared runtime, backend implementations, telemetry, build support, and schema support"；"`mxc_ffi` | C ABI shared/static library used by language SDKs"；"`wxc`, `lxc`, `mxc_darwin` | Windows, Linux, and macOS executor binaries"（`docs/development/architecture/repository-architecture.md`）。
- 后端代码在 `src/mxc-sdk/src/backends/<backend>/`；`mxc_common` 是后端无关基础，`mxc_engine` 负责分发；注册元数据（含 `experimental` 标志）在 `src/mxc-sdk/src/core/mxc_engine/backend_registry.rs`。

### 3.2 Rust SDK 是纯 crate 还是包装外部可执行文件？（核心问题）

| 问题 | 答案 | 等级 | 证据 |
|---|---|---|---|
| Rust SDK 是否进程内库 | **是**。`mxc-sdk` 描述为 "Importable library for starting MXC sandboxes **in-process**, with streaming stdio"；README："The Rust crate builds the MXC SDK, engine, and selected backends into the consuming application." | 📄 | `src/mxc-sdk/Cargo.toml` description；`README.md:72-74`；crates.io description |
| `run`/`spawn` 是否要起 `wxc-exec.exe` 或外部服务 | **否**。"Both use the same in-process native engine; **neither launches an MXC executor binary**." | 📄 | `src/mxc-sdk/README.md:53`（上下文 44–53） |
| `wxc-exec.exe` 是什么 | **非 SDK 的 CLI / 测试通道**："**Non-SDK consumption:** Platform-specific executor binaries, such as `wxc-exec.exe`, accept JSON container-creation requests … Use for testing or when the SDK cannot be embedded in your app." | 📄 | `README.md:76-79` |
| 宿主嵌入需要什么 | 只需在宿主进程内调用 `mxc_sdk::v1::*`；Windows ProcessContainer 直接走系统 `processmodel.dll`（PSEC / `CreateProcessSecurityEnvironment`）+ `CreateProcessW`；**无需 IPC、无需常驻服务、无需管理员**（"applied with no UAC prompt per launch"）。若启用 `wslc` feature 才需要 `wslcsdk.dll` 与 `wxc-wslc-daemon.exe`；`isolation_session` 才需要该 feature 编译的绑定 | 🔎📄 | `src/mxc-sdk/src/backends/process_container/common/base_container_runner.rs:4-6`；`.../secenv.rs:55-62`；`docs/backends/process-container/networking.md:20-24`；`src/mxc-sdk/src/lib.rs:53-62` |
| 是否 async 友好 | **公共执行 API 是同步阻塞的**："Rust execution is synchronous. .NET and Node also expose asynchronous operations"；SDK README："Lifecycle operations and existing-container execution are synchronous in Rust." `v1::run/spawn/spawn_with_pty/spawn_with_extended_options/container::*` 全部返回 `Result<_, Error>` 而非 Future。`pub async fn` 只出现在内部模块（Windows Sandbox 生命周期/守护控制面、PTY 等）与 `v1::telemetry::request_consent_async`。Windows Sandbox 路径还显式"cannot run inside an existing tokio runtime" | 📄🔎 | `docs/api-reference/README.md:63`；`src/mxc-sdk/README.md:133-134`；`docs/api-reference/rust/v1/api.md` 全部签名；`src/mxc-sdk/src/backends/windows_sandbox/lifecycle/one_shot.rs:147`；源码 grep `pub async fn` 仅在内部/后台模块 |
| 对 QAQH（tokio 宿主）意味着什么 | 需把每次 `spawn()` 放进 `tokio::task::spawn_blocking`（或专用阻塞线程）拿回 `MxcProcess`；流式读 stdout/stderr 用阻塞读 + 线程转发；`wait()`/`kill()` 同样阻塞。MXC 内部是否会在调用线程建 tokio runtime：默认 ProcessContainer 路径**未发现** `Runtime::new/block_on`（仅 Windows Sandbox 有）→ 在 tokio 线程直接调不会 panic 但会阻塞 runtime 线程 🔮，必须用 blocking 线程 | 🔮 | 源码 grep `Runtime::new/block_on/new_current_thread` 仅在 `windows_sandbox/**`、`bin/wslc_daemon`、遥测单测 |
| 进程内是否完全无子进程 | 否：`wxc-windows-sandbox-daemon/guest`、`wxc-wslc-daemon` 是 `mxc-sdk` 包内 bin target；默认 feature 下 ProcessContainer 仍会以子进程方式运行**工作负载**（这是沙箱本体），但不起 executor | 📄 | `src/mxc-sdk/Cargo.toml` `[[bin]]`；`repository-architecture.md` |

### 3.3 MSRV / 工具链

| 项 | 事实 | 等级 |
|---|---|---|
| 仓库 pin | `src/rust-toolchain.toml`：`channel = "1.93"`, `components=["clippy","rustfmt"]`, `profile="minimal"`；注释说明 CI 用内部 `ms-prod-1.93`，公开 rustup 用等价 `1.93` | 🔎 |
| README 声明 | "Rust, required version **1.93** as specified by `src/rust-toolchain.toml`" | 📄 `README.md:166-171` |
| Cargo `rust-version` | **没有** `rust-version` 字段（`src/Cargo.toml` 与 crates.io 发布版均无）；只有 `edition = "2021"`；`Cargo.lock version = 4` | ✅🔎 |
| 本机 | `rustup toolchain list`：`nightly-2026-12-02-x86_64-pc-windows-msvc`（active，rustc 1.102.0-nightly 852931e6d 2026-12-01）、`nightly-2026-12-03`、`1.100.0`；**没有 1.93** | ✅ |
| 兼容性判断 | 作为 crates.io 依赖使用时，仓库内 `src/rust-toolchain.toml` 与仓库 `.cargo/config.toml` **不会作用于消费方**（Cargo 配置从调用目录向上发现，不读取依赖包内的 config）。用 `RUSTUP_TOOLCHAIN=nightly-2026-12-02` 或 `1.100.0` 构建默认 feature 的 `mxc-sdk` 1.3.0 **预期可行**（edition 2021、无 rust-version、仅用稳定特性）🔮，但**未实测**。若要在 `src/` 内构建整个 MXC 仓库，`:rust-toolchain.toml` 会要求下载 1.93；且仓库 `.cargo/config.toml` 对 `x86_64-pc-windows-msvc` 加了 `-D warnings`、`+crt-static`、`/guard:cf /DYNAMICBASE /CETCOMPAT /LTCG` 等 rustflags——新工具链/clippy 新 lint 可能直接编译失败（该配置只影响仓库内构建，不影响消费方）。 | 🔮 |
| 本 lane 是否编译 | **否**（协议要求先取主机唯一锁、优先不编译；时间盒用于取证）。1.93 未安装，若要按仓库 pin 构建属于全局工具链变更 → 未做，记为 ❓ | — |

### 3.4 许可证与打包影响

- **MIT**：允许链接、再分发、修改；条件是保留 copyright 与许可声明（"The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software."）。QAQH 的 NSIS 安装包/关于页应包含 MXC 的 MIT 许可文本（打包清单需新增第三方许可条目）📄🔮。
- 发布包内含 Microsoft 签名的二进制组件（`resources/telemetry-component/{x64,arm64}/mxc_telemetry.dll` 在 crates.io 包里；`wslcsdk.dll` 与 NVX bundle 在 release zip / npm / NuGet 里）；这些二进制的再分发授权是否仅由 MIT 覆盖、是否另有条款：**未核实** ❓（建议法务/上游 issue 确认）。
- crates.io 包本身 MIT（crates.io API `license=MIT`）；npm `license=MIT`；NuGet 同 release notes 标注。

---

## 4. C. Windows 后端矩阵（源码/文档为准）

### 4.1 全部后端（wire name）

来源：`src/mxc-sdk/src/core/mxc_engine/backend_registry.rs`（`experimental` 字段 + 探测覆盖）、`docs/schema.md` §Containment Backends、`docs/api-reference/rust/v1/types.md` `Containment` 枚举、各后端文档、Microsoft Learn《MXC containment options and platform support》（2026-10-27 更新）。

| 后端 wire name | 成熟度（v1.3.0） | Windows 最低版本 / 依赖 | 编译/授权门槛 | 管理员 / hypervisor / OS 功能 | 本机 26300.10253 可用性 |
|---|---|---|---|---|---|
| **`processcontainer`**（抽象 `process` 在 Windows 解析到此；typed V1 默认 `Containment::Process`） | **GA / 稳定**（registry `experimental=false`；文档标题 "…, GA"、"What this backend targets at GA"；产品级 GA 博客同日） | **Windows 11 24H2+**，且 build ≥ 发布表：24H2 `26100.9278`、25H2 `26200.9278`、26H2 `26300.9550`、26H1 `28000.2804`（Process Isolation 列）。需原生 PSEC（`processmodel.dll`，API-set `api-win-appmodel-processmodel~securityenvironment`；`CreateProcessSecurityEnvironment`/`QueryProcessSecurityEnvironmentSupport`/`Close…`）。`deniedPaths` 需 PSEC 广告 `PSE_SUPPORT_FS_DENY`，否则启动前拒绝；`enumeratePaths` 需 PSEC 1.1；services 枚举需 PSEC 1.3（dev 契约） | 默认 feature 即编译；typed V1 `Containment::Process` / `ProcessContainer(config)`；无需 `--experimental` | **无 UAC（每次启动都不弹）**；WFP 由 OS 在 elevated 上下文代管；**无 hypervisor、无额外可选功能、无开发者模式要求**（文档未列）；无需管理员（文档未要求） | **预期可用**：build 26300.10253 ≥ 26300.9550 ✅；`processmodel.dll` 存在（10.0.26100.10248）且含 PSEC 导出名字符串 ✅。**未运行 `probe()`** ❓ |
| **`isolation_session`** | **非 experimental 门控**（registry `experimental=false`，typed V1 可用），但**两种实现都调用 Windows IsoSession Preview APIs**；新实现需 `isosession-new` feature + `--experimental --use-new-isosession`，legacy 为默认 | 需 build ≥ Session Isolation 列：24H2 `26100.9550`、25H2 `26200.9550`、26H2 `26300.9550`、26H1 `28000.3086`；**且 Windows 实际已启用 isolation sessions**（同一 build 两台机器可能不同，MXC 不能启用）；**创建进程必须在交互式登录用户会话内**（计划任务/Session 0 失败：`0x80070005` / `0x80040233`）；MXC 构建须含 `isolation_session` feature（默认不含） | Rust feature `isolation_session`；typed V1 `Containment::IsolationSession`；**不要求运行时 experimental opt-in** | 无 admin 说明；非 hypervisor 型；依赖 OS 会话隔离功能（是否启用不可由 MXC 控制） | **❓ 未验证**：build 达标且当前进程交互 Session 1 ✅；但 Windows 是否启用 isolation sessions 未知；默认 feature 未编译该后端。**网络不可限制**（必须显式写 egress/ingress/hostLoopback 全 allow）、不能替换/清空环境、拒绝 `ui` 段；支持 lifecycle 与 PTY（唯一支持 existing-container PTY 的后端） |
| **`windows_sandbox`**（抽象 `vm` 在 Windows 解析到此） | **experimental**（registry `experimental=true`；文档 "It is experimental and requires `--experimental`"） | Windows 版本需支持 Windows Sandbox（Pro/Enterprise/Education 通常，文档仅写"Windows edition supporting Windows Sandbox"`winver`）；需启用 "Windows Sandbox" 可选功能（`%WINDIR%\System32\WindowsSandbox.exe`）+ 硬件虚拟化/Hyper-V | typed V1 不可选；需 `--experimental` / V1.Dev JSON，且用 `1.1.0-alpha` 开发契约做 lifecycle | **需要 hypervisor / 虚拟化 + 可选功能（启用需重启）**；每次 create-and-run 起一个一次性 VM（启动慢）；每登录会话只能 1 个 VM；文件仅目录映射；网络只能全阻断 | **不可用**：`WindowsSandbox.exe` 不存在 ✅；`HypervisorPresent=False` ✅ |
| **`microvm`**（NVX，抽象 `microvm`） | **experimental**；仅 Windows **x64** | 需 Windows Hypervisor Platform + 硬件虚拟化 + 运行中的 hypervisor（虚拟化宿主要嵌套虚拟化）；需签名 NVX agent bundle（`aci_edge_sandboxes 0.1.2`，OpenVMM/openvmm.exe、vmlinux 等）；Linux guest；V1.Dev JSON（`1.1.0-alpha`）且运行时 experimental opt-in | Cargo feature `microvm`（x64）+ `--experimental` | **需要 WHP + 可选功能 HypervisorPlatform + 重启** | **不可用**：`HypervisorPresent=False` ✅；未编译 feature |
| **`hyperlight`** | **experimental**；x86_64 | 硬件虚拟化：Windows 用 WHP（enabled），Linux 用 `/dev/kvm`；`hyperlight-unikraft` crate 驱动；guest 是 Unikraft unikernel（python/node/bash/dotnet-jit 等源码运行）；需 `--with-hyperlight` 与 1.1.0-alpha + `--experimental`；Linux 构建需 OpenSSL | Cargo feature `hyperlight` + 运行时 opt-in | **需要 WHP/KVM** | **不可用**：无 hypervisor ✅；未编译 feature |
| **`wslc`**（WSL Container） | **稳定 v0.9 后端**（registry `experimental=false`；文档 "WSLC is a stable v0.9 backend and does not require a runtime experimental opt-in"；WSL Containers 本身 2026-09-29 GA） | Windows 10 1903(18362.1049)+ x64 / 2004(19041)+ ARM64（MXC 不自查 OS 版本，交给 WSL）；**需 WSL 3.0.5+**；**需 `wslcsdk.dll` 与可执行文件同目录**（Rust SDK 自己也要放同目录）；需容器镜像（registry/cache/tar）；`wslc` feature；运行 Linux 容器（非 Windows 进程沙箱） | Cargo feature `wslc`；typed V1 `Containment::Wslc(config)` 或 `ProvisionRequest::wslc` | 通常需 WSL2 虚拟化平台；不要求管理员（WSL 安装另论）；`ui` 不支持（拒绝传入）；网络支持 built-in proxy，需 WSL 3.0.5+ 的新特性 | **不可用**：`wsl --version` 退出码 1，输出"未安装适用于 Linux 的 Windows 子系统" ✅；`wslcsdk.dll` 在 System32 与 `C:\Program Files\WSL` 均不存在 ✅ |
| `w365_agents`（Windows 365 for Agents） | **experimental / 开发中**，仅 approved tenant；云端 Cloud PC 生命周期（provision/start/exec/stop/deprovision）；非本地隔离 | 远端服务，需 approved tenant、授权 pool、Graph token、`userObjectId`；Windows/Linux/macOS 宿主均可调用；仅 V1.Dev JSON `1.1.0-alpha` + experimental | 远端、仅 lifecycle | N/A（云 PC） | **不适用/不可用**：无租户凭据；不是本地沙箱 |
| 抽象 `vm` / `microvm` / `process` | `process`→Windows ProcessContainer / Linux Bubblewrap / macOS Seatbelt；`vm`→Windows Sandbox；`microvm`→Windows x64 NVX（experimental） | — | — | — | — |
| （非 Windows）`bubblewrap` / `lxc` / `hyperlight` / `seatbelt` | 见 §7；macOS Seatbelt 需 macOS 15+ | — | — | — | Windows 上不适用 |

### 4.2 本机事实（✅ 已实测，只读探测）

| 项 | 命令/方法 | 结果 |
|---|---|---|
| OS 版本 | `reg query "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion"` | `CurrentBuild=26300`，`UBR=0x280d`（=10253），`DisplayVersion=26H2`，`EditionID=Professional`；`(Get-CimInstance Win32_OperatingSystem).Caption` = "Microsoft Windows 11 专业版" |
| 进程会话 | `[System.Diagnostics.Process]::GetCurrentProcess().SessionId` | `1`（交互式用户会话；非 Session 0） |
| PSEC 系统 DLL | Python 只读扫描 `C:\Windows\System32\processmodel.dll` | 存在，471,040 字节；FileVersion `10.0.26100.10248 (WinBuild.160101.0800)`，CompanyName Microsoft Corporation；DLL 字节中包含 `CreateProcessSecurityEnvironment`、`QueryProcessSecurityEnvironmentSupport`、`CloseProcessSecurityEnvironment`、`StartLearningModeTraceWithOptions`、`GetLastProcessSecurityEnvironmentPolicyResult`、`IsProcessSecurityEnvironmentVersionSupported`（全部 True） |
| Windows Sandbox | `Test-Path C:\Windows\System32\WindowsSandbox.exe` | False |
| Hypervisor | `(Get-CimInstance Win32_ComputerSystem).HypervisorPresent` | False |
| WSL | `subprocess.run([wsl.exe,'--version'])` | exit 1；UTF-16 文本："未安装适用于 Linux 的 Windows 子系统。可通过运行 “wsl.exe --install” 进行安装。"（`--status` exit 50，同文） |
| wslcsdk.dll | 文件存在性 | `C:\Windows\System32\wslcsdk.dll`、`C:\Program Files\WSL\wslcsdk.dll` 均 False |
| 本机 Rust | `rustc --version` / `rustup toolchain list` | `rustc 1.102.0-nightly (852931e6d 2026-12-01)`（nightly-2026-12-02，active）；另有 nightly-2026-12-03、1.100.0；无 1.93 |
| 内存/磁盘（开工时） | `df -h /d` | D: 可用 175G，总 224G（内存 PowerShell 采样失败，未取到；后续未跑构建） |

**最低版本结论**：ProcessContainer 不支持 Windows 10，要求 Windows 11 24H2 及以后特定修订；本机 26H2 26300.10253 高于 26300.9550；无需 Insider。**"需要特定 Windows 11 版本和更新"属实**。

> ⚠️ **文档不一致提示**：Microsoft Learn quickstart 的部分外语页（如西语）仍提到 "on some hosts MXC runs process isolation at an AppContainer-based fallback tier … needs one-time preparation of the system drive and the NULL device"。这与 v1.3.0 仓库（`docs/schema.md:720` "schema version and `--experimental` do not enable an AppContainer fallback"；`docs/development/guides/process-container-adding-os-features.md:83` "Do not fall back to AppContainer, filesystem brokering, or host-DACL mutation"；`probe.rs` 只返回 `tier:"base-container"`、`needs_dacl_augmentation:Some(false)`；schema 对 `fallback.allowDaclMutation` "accepted and ignored"）**矛盾**，应为旧版 SDK 文档残留。**以固定 tag v1.3.0 源码为准**；建议 PoC 时实取 `probe()` 的 `tier/needs_dacl_augmentation` 核实不会落入旧回退档。

---

## 5. D. 策略能力矩阵（以 ProcessContainer 为主）

来源：`docs/schema.md`（§Full Schema、§Filesystem Policy、§Overlapping paths for Windows BaseContainer、§UI Policy、§Containment Backends）、`docs/containment-policy/1.0.0/policy.md`、`docs/backends/process-container/{filesystem,networking,UIPolicy_Schema,process-termination}.md`、`docs/api-reference/rust/v1/types.md`、`docs/learning-mode.md`、``src/mxc-sdk/src/backends/process_container/common/{job_object.rs,base_container_runner.rs,secenv.rs}``。

| 维度 | ProcessContainer（Windows）能力 | 限制 / 需注意 | 等级 |
|---|---|---|---|
| **文件读** | BaseContainer（AppContainer 系）默认只能读显式授权的 `readonlyPaths`/`readwritePaths` 与系统基线；工作负载是典型 AppContainer 权限姿态 | ⚠️ **隐式组授权**：适用 ACL 里授予 `ALL_APPLICATION_PACKAGES` 的目录即使未显式授权也可访问（`filesystem.md`：系统盘多类目录的采样基线见 `common-filesystem-baseline.json`，为 2026-10-27 采样，不是 Windows 默认策略保证）。`$HOME`/用户配置目录通常不在该组（🔮 未在本机实测 `~/.ssh` 是否可读）。显式 `deniedPaths` 优先于该组授权 | 📄 |
| **文件写 / 只读绑定** | `readwritePaths` 读写、`readonlyPaths` 只读；路径授权作用于该目录及后代（**卷根除外**：`C:\` 不级联到 `C:\data`） | 必须绝对路径（`C:\…` 或完全限定 UNC），相对路径启动前拒绝（含 dry-run） | 📄 |
| **受保护路径 deny / 覆盖** | `filesystem.deniedPaths`：原生 PSEC 在 `PSE_SUPPORT_FS_DENY` 下执行；宿主不支持则该请求**启动前被拒**（不降级）。优先级：同一目录同时在 readwrite 与 denied → **denied**；"An explicitly granted readwrite child of a denied parent remains readable and writable… Denying a parent does not cancel a more specific child grant"；被拒父目录之下的普通子路径在更宽 readwrite 授权下**仍被拒**；显式 deny 优先于 `ALL_APPLICATION_PACKAGES` 组授权 | **QAQH 规则推导**：把 `.git`（整个目录）放入 `deniedPaths` 可覆盖工作区 readwrite；但**绝不能**为受保护目录的任何子路径再授 readwrite（会更具体而重新放行）。输出目录/凭据配置文件同样应进 deniedPaths 或干脆不授权其父目录 | 📄 |
| **不存在的路径** | ❓ **未核实**。Windows 文档没有写 `deniedPaths` 对尚不存在路径（如尚未创建的 `.qaqh/skills`、`.git/hooks`）的行为；"missing paths are skipped" 属于 bwrap/lxc/wslc/seatbelt 的探测描述，不适用于 Windows。PSEC FlatBuffer 里 `fs_deny` 只是路径列表（`base_container_helpers.rs:63`） | B4 要求"路径不存在也要生效"→ 必须 PoC：把不存在路径放进 deniedPaths，确认 probe 成功、启动成功、之后在沙箱内创建该路径再访问仍被拒 | ❓ |
| **网络：外网** | 默认 `egress.default=deny`；`network.egress.allow/deny` 规则按数值 IPv4/IPv6 CIDR（可选 `except`）+ 协议 tcp/udp/icmp/any + 端口/端口区间；OS 用 PSEC 下发每容器 WFP 过滤器，显式 block 恒赢 | 不支持主机名/DNS 名称规则、L7 分类、加密载荷检查、透明 TCP/UDP 重定向；GA 代理是 WinHTTP HTTP/S + 代理环境变量（HTTP_PROXY/HTTPS_PROXY 及小写） | 📄 |
| **网络：LAN / 私有网** | `ingress.default="allow"` 才授予 `privateNetworkClientServer`（**双向**：私有网入站也开）；给 capability 后再由 `egress` 规则收窄出网 | ProcessContainer 不能在允许私网出站的同时禁止私网入站；文档明示该双向性 | 📄 |
| **网络：loopback** | `ingress.hostLoopback` 独立于 `ingress.default`，默认 `"deny"`；显式 `"allow"` 才开放宿主 loopback（需 OS build 支持；26H2 版本表为 ≥26300.9550；native PSEC `PSE_SUPPORT_NETWORK_INGRESS` 能力位）；容器**内部** loopback 不属于共享外部网络策略 | **与所有者决策 ④-b 一致**：默认 deny、不开 CheckNetIsolation 豁免；"identity-less proxy" 会同时打开双向 host-loopback（文档称 weaker development/testing），应避免。proxy 模式要求 `ingress.default=allow`（会授 `privateNetworkClientServer`） | 📄 |
| **网络：代理** | 模型 2 proxy-only：`runtimeConfig.networkProxy` 仅接受 loopback（`localhost`/`127.0.0.1`/`[::1]`），WinHTTP 每容器代理 + WFP 只放行到该代理端点；`processContainer.network.allowedProxyPeer` 可绑包族/AppContainer profile 身份 | 文档列 "Unresolved ingress limitation"（build 26691.1002 上 host→container 监听连接超时）——代理模式不是完整双向实现；weaker 路径仅开发用 | 📄 |
| **环境变量** | `process.env` 显式给出则整体替换默认；`inheritDefaultEnv=true` 叠加且调用方条目胜；`process.env=[]`+false 请求空环境 | **ProcessContainer 要求 `SYSTEMROOT` 与 `LOCALAPPDATA` 存在，否则启动前拒绝**；PSEC 可能把 `LOCALAPPDATA` 改写为容器 profile 路径（文档提示）。默认 env 块内容后端相关，QAQH 应显式给最小环境而非依赖默认 | 📄 |
| **进程树 / 超时** | Job Object：root 以 suspended 创建→入 Job→再恢复；Job `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`；超时/kill/wait/Drop 调 `TerminateJobObject` 并轮询 accounting ≤5 秒；若 5 秒内仍活跃或查询失败，向**宿主进程 stderr** 写警告 `sandbox job did not fully drain within teardown window (continuing)`（best-effort，**不是**结构化 SDK warning）；`wait` 随后无限期等 root 句柄；`TerminateJobObject` 失败则 `wait` 返回错误而非退出码/超时；`try_wait` 只查 root；`timeout` 仅毫秒整数，0=无超时 | **不能把"wait 返回退出码/超时"当成"所有子孙已退出"**；SDK 调用方读不到 host stderr 可能漏掉 drain 警告；没有外部 custodian/job 句柄可查。timeout 到点结果 `WaitResult::TimedOut` 本身不代表进程树已死。QAQH 若需"回收证明"必须自己另做（如枚举校验） | 📄 |
| **资源限制** | **只有 `process.timeout`**；Job Object 仅 UI limits + kill-on-close；schema/typed API 无 CPU 时间、内存上限、进程数上限、磁盘配额字段 | QAQH P2-10 的"UI/进程/内存限制"：UI 由 §UI 行覆盖；**内存/CPU/进程数没有** | 📄🔎 |
| **注册表** | **无任何注册表策略**（读/写/deny 均无） | 若 QAQH P1-12 的"writable_registry_keys"需要隔离，MXC ProcessContainer 不覆盖 | ✅🔎 |
| **UI / 桌面** | `ui` 默认全拒：`disable=true` → `DisallowWin32kSystemCalls`（Win32k syscall 禁用）+ `JOB_OBJECT_UILIMIT_GLOBALATOMS`；`clipboard` none/read/write/all → `JOB_OBJECT_UILIMIT_(READ|WRITE)CLIPBOARD`；`injection` 默认 false → `JOB_OBJECT_UILIMIT_INJECTION`（按 build 门控）；`processContainer.ui.isolation` desktop/handles/atoms/container（默认 container）；`desktopSystemControl`、`systemSettings`（none/parameters/display/all）、`ime`；`ProbeFacts.ui_capabilities` 给出当前 build 实际可拦的 10 个布尔位 | 部分位按 build 门控（IME/INJECTION 需新 build）；**IsolationSession 与 WSLc 拒绝传入 `ui`、缺省也不施加 UI 限制**（不能假定它们有默认全拒）。Seatbelt 用自身 profile 实现 ui | 📄🔎 |
| **文件枚举** | `processContainer.filesystem.enumeratePaths`：只能列举/查询条目不能读内容；需 PSEC 1.1 `fs_enumerate` | 可与 leastPrivilege 冲突（文档：不能组合）；默认无 | 📄 |
| **权限能力 / LPAC** | `processContainer.capabilities`（AppContainer 能力名列表；QAQH 应给空数组）；`leastPrivilege: true` **被拒绝**（PSEC 无 LPAC token 选项） | 不给 capabilities = 无 internetClient/privateNetworkClientServer；`fallback.allowDaclMutation` 接受但忽略 | 📄🔎 |
| **学习 / 审计模式** | `processContainer.learningMode: true` = `learningModeLogging`（deny-and-record，**不削弱**）；`captureDenials.mode:"block"`（默认）同；`captureDenials.mode:"allow"` = `permissiveLearningMode`（allow-and-record，**削弱**、发安全警告）；`wxc-exec --audit` 是 allow 模式的 CLI 兼容壳、**关闭全部沙箱安全**，仅诊断用 | QAQH 产品路径禁止 `--audit`、禁止 `mode:"allow"`；只允许 `learningMode:true` 或 `captureDenials{mode:"block"}` | 📄 |
| **PTY / 终端** | **Rust typed `v1::spawn_with_pty` 不支持 ProcessContainer**：`spawn_pty_runner` 的 match 只含 IsolationSession/Bubblewrap/Seatbelt/Lxc，ProcessContainer 落入 `Err(UnsupportedContainment: "the mxc engine does not yet support PTY spawning for the 'processcontainer' backend")`。ProcessContainer 支持 `SpawnStdio::Pipes`、`Inherit`（复用调用方现成的 console / **pseudo-console** / pipes，MXC 不分配 PTY）、`MergedPipes`（stdout/stderr 合一个管道） | **对 QAQH 交互式 Shell 的关键影响**：Windows 上若坚持 ProcessContainer，需 QAQH 自建 ConPTY 并把 pseudoconsole 句柄作为 inherited stdio 交给 MXC（`SpawnStdio::Inherit`），或走管道非交互；只有隔离会话后端才有 MXC 原生 PTY（且它不能限制网络）。Node 的 ProcessContainer PTY 是经 `wxc-exec` 的独立路径，不是 Rust SDK 的 | 🔎📄 |
| **生命周期** | ProcessContainer 仅 create-and-run；lifecycle（provision/start/exec/stop/deprovision）只有 IsolationSession、Windows Sandbox、WSLc | QAQH 每次 `exec_command` 起一个新容器即可（create-and-run 正是模型）；交互式会话可用 `spawn` 持有 `MxcProcess`（stdin/stdout 句柄） | 📄 |

---

## 6. E. Fail-Closed 与可证明性

### 6.1 失败/不可用时的行为（📄🔎）

| 场景 | MXC 行为 | 证据 |
|---|---|---|
| JSON/契约解析失败、未知字段、字段不支持当前 phase | 结构化拒绝（typed error 指明策略路径；closed object 拒绝未知字段；版本拼写必须精确，无 range/latest/fallback） | `docs/development/architecture/versioning.md` §Error Contract；`docs/containment-policy/1.0.0/policy.md:5-8` |
| 请求的策略后端无法执行（如宿主不广告 `PSE_SUPPORT_FS_DENY` 却给 `deniedPaths`；`leastPrivilege:true`；非法代理姿态等） | **在创建容器之前拒绝**，错误点名字段/能力；"Security policy is deterministic — **no relaxation, no fuzzy fallback**"；"If PSEC cannot represent or enforce the request, reject it before creating a container … Do not fall back to AppContainer, filesystem brokering, or host-DACL mutation, or silently omit a restriction." | `versioning.md:858-866`；`process-container-adding-os-features.md:80-84`；`schema.md` 多处 |
| 后端不可用（PSEC API-set 缺失 / 系统不支持 / 未编译 feature） | 探测：`available_backends()` 不返回该后端、`platform_support().is_supported=false` 带 reason；启动：`ErrorCode::BackendUnavailable`（wire `backend_unavailable`）或 `UnsupportedContainment`；"**not a downgrade to a weaker backend behind the caller's back**"；schema：ProcessContainer "schema version and `--experimental` do not enable an AppContainer fallback" | `versioning.md:858-866`；`schema.md:720`；`backend_registry.rs`；`probe.rs` |
| probe 通过后宿主变化 | probe 是 advisory；**launch 重新校验**（"launch rechecks the selected PSEC version"；"request probing and dispatch check whether the host can enforce the requested policy"） | `docs/schema.md` §Service enumeration；`networking.md:22-25,286-290`；`docs/api-reference/rust/v1/api.md` `probe`/`platform_support` 注 |
| 界面/策略不生效但缺省 | `ui` 缺省在 ProcessContainer 是默认全拒；但在 IsolationSession/WSLc 中**不施加任何 UI 限制**（它们拒绝显式 `ui`）——不是全局不变量 | `docs/schema.md` §UI Policy 的 Per-backend support |
| 学习/审计类 allow-all | **存在显式放宽入口**：`wxc-exec --audit`（警告"Nver use it to run untrusted code"）、`captureDenials.mode:"allow"`/`permissiveLearningMode`（发 security warning，读 `warnings()`）；`learningMode:true` 是安全的 deny-and-record | `README.md:121-136`；`docs/learning-mode.md:20-50,86-106` |
| 静默裸跑 | **未发现** "失败就无沙箱跑" 的路径。`--audit` / permissive 必须显式选择，且 permissive 会产生 warning。但 "warnings 不一定进结构化通道"（见进程树行）意味着不能用"没看到 warning"论证未降级 | 🔮（基于源码阅读；未运行） |

### 6.2 「策略已生效」的机器可检查接口（决定 EnforcementProof）

| 接口 | 能证明什么 | 不能证明什么 | 证据 |
|---|---|---|---|
| `mxc_sdk::v1::probe(Some(&request)) -> Result<ProbeOutput, Error>` | 不创建容器即可得到：`tier: Option<&'static str>`（可服务时 `Some("base-container")`，否则 `None`）、`needs_dacl_augmentation: Option<bool>`（可服务时 `Some(false)`）、`warnings`、`error`、`probes: ProbeFacts{ base_container_api_present, native_capture_available, guarded_capture_available, base_container_supports_deny_paths, base_container_supports_enumerate_paths, base_container_supports_ingress_host_loopback_allow, base_container_supports_identityless_loopback_proxy, isolation_session_available, hyperlight_available, ui_capabilities{10 bools} }` | 只是**预检/授权**（"advisory"）；不创建容器、不启动进程、不证明某次运行真的被强制；不返回策略哈希/签名回执 | `docs/api-reference/rust/v1/types.md` `ProbeOutput`/`ProbeFacts`；`src/mxc-sdk/src/backends/process_container/common/probe.rs:101-130` |
| `mxc_sdk::v1::platform_support() -> PlatformSupport` | `is_supported`、`reason`、`available_methods`、`bubblewrap_network` | 同上；advisory | `docs/api-reference/rust/v1/api.md` §platform_support；types.md |
| `mxc_sdk::v1::available_backends() -> Vec<AvailableBackend>` | 每个可用后端 `{backend, tier, capabilities:[CaptureDenials, FilesystemDeniedPaths, FilesystemEnumeratePaths, IngressHostLoopbackAllow, ProxyEnforcement, IdentitylessLoopbackProxy], warnings}`；缺失即不可用 | 同上；"Not every reported backend has a V1 creation API" | types.md；api.md |
| `run/spawn/... -> Result<_, Error>` | 成功返回 `ExecutionResult{outcome, warnings, stdout, stderr, output_metadata}` 或 `MxcProcess`；失败返回 `Error{code: ErrorCode, message, operation, native_code, remediation, details}`；`ErrorCode`: MalformedRequest/UnsupportedContainment/UnsupportedPhase/BackendUnavailable/MalformedId/StaleId/NotProvisioned/NotStarted/AlreadyStarted/AlreadyStopped/PolicyValidation/BackendError；ProcessContainer 创建被拒可在 `details` 带结构化策略失败 | 成功只表示"请求被接受并运行"，**不给出**"策略在 OS 层被强制"的独立证明；安全保证来自异常被拒（负向测试才能验证） | types.md `Error`/`ErrorCode`/`ExecutionResult`；`docs/api-reference/README.md` |
| 本地诊断审计记录（JSONL） | 可挂载诊断 sink 后输出 `{"event":"mxc.ProcessExited","backend":"processcontainer","tier":"base-container",…}`、`mxc.PolicyHash`（`sha256:<64hex>`，对生效策略的 allow-list 规范化投影，策略变更后重算）、`mxc.SandboxTornDown` 等；"Nothing leaves the host" | **只在显式挂载辅助 sink 时输出**；示例均通过 `wxc-exec --log-file` 或命名管道 console；**Rust SDK 公共 API 中未找到挂载 sink 的接口**（grep `log_file|diagnostic sink` 无命中）→ 进程内嵌入时大概率拿不到 | `docs/development/architecture/telemetry.md` §Local audit log records（536-735） |
| `captureDenials` | 见 §7；运行后 denials 报告可显示"哪些访问被拒"，是**负向证据/诊断**而非正向证明 | 运行后才有；不是实时证明；truncation 可能 | `docs/learning-mode.md` |

**结论（给 B1）**：MXC 提供的是**能力预检 + 结构化拒绝 + （executor-only 的）策略哈希诊断**，**没有**可直接消费的"本次进程已按策略 X 强制"的证明对象。QAQH 的 `EnforcementProof` 只能自建，建议由四段组成并把 MXC 作为后端：
1. **编译期/类型期**：`qaqh-sandbox` 不暴露任意 `Containment`；只构造 `Containment::ProcessContainer(..)`（或 `Containment::Process` 但断言解析为 processcontainer），不启用 V1.Dev / experimental；`captureDenials.mode` 只能 `Block`；代码中无 `--audit`；release 构建强制 `MXC_TELEMETRY_COMPONENT_PATH=""`（CI 守卫）。
2. **预检**：对**每个实际请求的等价策略形状**调 `probe(Some(&req))`，要求 `tier==Some("base-container")`、`error.is_none()`、所需 `ProbeFacts`（`base_container_supports_deny_paths` 等）为真；失败即 fail-closed 转审批。
3. **启动握手**：只接受 `run/spawn` 返回 `Ok`；`Err` 一律视为"未进入沙箱"并转审批/拒绝，绝不裸跑重试；核对 `ExecutionResult.warnings` 无 permissive 警告。
4. **自证负向自检（真正的 proof 来源）**：启动时/首次使用前，在同样策略下实际起一个探针命令，尝试对受保护路径写、对未授权用户目录读、对外网连接、对 loopback 连接等，断言全部被 OS 拒绝后，才构造当前进程、当前后端的 `EnforcementProof`（私有构造器）。`captureDenials{mode:"Block"}` 可作为自检的结构化证据之一。

---

## 7. F. 可观测性（S5 概要）

| 通道 | 内容 | 等级 |
|---|---|---|
| **`captureDenials`（结构化拒绝报告）** | 配置：`processContainer.captureDenials{mode:"block"(默认)|"allow", outputPath?, retainEtl?}`（typed Rust：`ProcessContainerConfig{ capture_denials: Some(CaptureDenials{ mode: CaptureDenialsMode::Block, output_path, retain_etl }) }`）。进程结束后 MXC 解码 ETW 写 JSON：`{"denials":[{"resource":"C:\\Users\\…\\secret.txt","resourceType":"file","accessType":"read","pid":1234,"filetime":"…"}, {"resource":"tcp://203.0.113.10:443","resourceType":"network","accessType":"unknown","pid":0,"filetime":"…"}],"summary":{"exitCode":0,"totalDenials":2,"deniedResourcesTruncated":false}}`；`resourceType ∈ file|ui|network|capability|other`，`accessType ∈ read|write|execute|unknown`；按 `(resource,accessType)` 去重；最多 10,000 唯一拒绝 / 1,000,000 ETW 事件，超限置 `deniedResourcesTruncated=true`；同时写 verbose sibling `denials.<run-id>.verbose.json`（version 6，含 source/reason/recommendation 等，敏感值脱敏）；网络拒绝用 `tcp://`/`udp://`/`icmp://` 资源，来自 option-aware native capture（legacy access-only trace 不含网络）；capability 拒绝以能力名（如 `internetClient`）出现。SDK 返回 `ExecutionResult.output_metadata.capture_denials: Option<CaptureDenialsResult{kind:"captureDenials", output_path, exit_code, total_denials, denied_resources_truncated, etl_path}>` 与 `capture_denials_error: Option<CaptureDenialsError{message, etl_path}>`。**需要宿主 `native_capture_available` 与 PSEC 捕获导出**；不可用/不能满足时以 `backend_unavailable` **在创建容器前拒绝**；`retainEtl` 保留的 ETL ≥7 天可能被后续捕获删除；"Retention requires a terminal wait; abandoning the process handle deletes the internal trace" | 📄 |
| **`warnings`** | `ExecutionResult.warnings` / `MxcProcess` 警告；permissive 模式安全警告走 `warnings()`；部分告警仅宿主 stderr（drain 警告）或被遗漏 | 📄 |
| **结构化 `Error`** | `code`、`message`、`operation`、`native_code`、`remediation`、`details(JSON)`；`Display` 省略 details，`Debug` 只脱敏 details | 📄 |
| **本地 JSONL 审计记录** | 仅挂辅助 sink 时可取；字段确定性；`mxc.PolicyHash` 是生效策略的 `sha256`（不含 command/env）；通过 `wxc-exec --log-file` 或 `MXC_DIAG_CONSOLE/MXC_DIAG_PIPE_TOKEN` 命名管道；SDK 无公开挂载 API（本次未找到） | 📄🔎 |
| **Windows Required 遥测** | 4 个事件（`MXC.ExecutionStart/End`、`MXC.Error`、`MXC.ProcessExited`）在 routed 的 Windows release 构建中自动发 Microsoft；不能用 `telemetry.enabled=false`/同意/管理策略关闭；**不是**本地可观测接口，且是隐私风险（§8） | 📄 |

**映射到审计 v2 / 审批 UI 的要点**：① denials JSON 是**运行后**报告，不是实时 hook —— MXC 没有"违规时回调让宿主审批"的机制；QAQH 的审批必须仍在**准入层/执行前**（B2/B7 保留）。② denials 的 `resourceType`（file/ui/network/capability）与 `accessType` 可直接投影为审批 UI 的"被拒原因"；③ `network` 拒绝是数值端点（非主机名），`pid=0`；④ `deniedResourcesTruncated` 必须透传给 UI（诚实度 B10）；⑤ capability 拒绝与 `internetClient`/`privateNetworkClientServer` 对应，可提示用户"需开网审批"；⑥ `warnings` 与 `Error` 可直接结构化映射；⑦ 本地 JSONL 记录当前只能通过 executor CLI 取得，若进程内嵌入需要向 MXC 提 feature request 或在 QAQH 侧用 `captureDenials` + 错误对象自建审计记录。

---

## 8. G. S4：Linux 后端

> ⚠️ **本机是 Windows，未取得 Linux 真机，以下全部为文档/源码写明，未运行任何 Linux 测试（❓ 实测待 Linux CI/真机）。** 证据来自 v1.3.0 仓库 `docs/backends/bwrap/bubblewrap-backend.md`、`docs/backends/lxc/lxc-backend.md`、`docs/backends/hyperlight/hyperlight-backend.md`、`docs/schema.md`、`docs/api-reference/rust/v1/api.md`、`src/mxc-sdk/src/core/mxc_engine/dispatch.rs`。

### 8.1 后端清单

| 后端 | 成熟度 | 机制 | 前提 | PTY |
|---|---|---|---|---|
| **`bubblewrap`**（Linux 默认；抽象 `process`） | **Stable — the default Linux backend**（registry `experimental=false`） | 宿主 `bwrap` 二进制 + 自生成 seccomp BPF（经 `--seccomp FD`）+ 挂载命名空间 + 网络命名空间/slirp4netns/iptables 监督进程 | Linux kernel ≥3.8（root 调用者需 ≥5.3）；x86-64/AArch64；**已安装 bwrap ≥0.5.0**（ro bind 下缺失 deny 目标需 **bwrap ≥0.11.0 + 非特权 OverlayFS**）；用户命名空间允许；网络私有命名空间模式需 `slirp4netns`、iproute2 `ip`、util-linux `unshare`（`--map-current-user`/`--keep-caps`）、`nsenter`、`iptables`/`ip6tables`（**nf_tables 后端**）、`iptables-restore`/`ip6tables-restore`、POSIX `sh`/`sleep`、`nf_conntrack` 模块。**无需 root**（网络规则在沙箱自己的 netns 内） | ✅ `spawn_with_pty`（create-and-run）支持；另有管道 spawn/run |
| `lxc` | 非 experimental（可显式选择；**没有抽象 intent 解析到它**） | LXC 容器（PID/mount/net/user 命名空间 + bind mounts + netns 内 iptables） | LXC ≥5.0；kernel ≥2.6.32（非特权 ≥3.12）；**过滤 egress/ingress 需 root**（无 network 段可配非特权 LXC）；受支持发行版列表 | ✅ `spawn_with_pty`；不支持 Inherit stdio |
| `hyperlight` | experimental | Hyperlight + Unikraft unikernel（`hyperlight-unikraft` crate 进程内驱动） | x86_64；Linux `/dev/kvm` 可读写 或 Windows WHP；`--with-hyperlight`；Linux 需 OpenSSL 头/库；1.1.0-alpha + `--experimental` | 不面向通用 shell（源码运行 python/node/bash 等） |

### 8.2 Bubblewrap 的关键安全机制（对照 QAQH P0/P1）

| 审计项 | MXC Bubblewrap 的做法 | 等级 |
|---|---|---|
| 命名空间 | 私有 user ns + unshare PID/IPC/UTS；`--die-with-parent`（MXC 从专用常驻线程 fork 以免 tokio blocking 线程退出导致误杀） | 📄 |
| 文件系统基线 | **deny-by-default 极简只读基线**（`/bin`,`/sbin`,`/lib*`,`/usr/bin`,`/usr/sbin`,`/usr/lib*`,`/usr/libexec`,`/usr/share`,`/etc` + 解析器配置副本）；`$HOME`、`/root`、`/opt`、`/var`、`/sys`、`/run/user/<uid>` 默认不可见；只读/读写/拒绝由策略挂载叠加 | 📄 |
| **P0-4 deny 路径** | `deniedPaths`（目录或缺失路径）→ `--tmpfs <real>` + `--remount-ro`；`deniedPaths`（文件）→ `--ro-bind /dev/null <real>`；只读源下缺失的 deny 目标需 bwrap ≥0.11.0 + 非特权 OverlayFS；别名/硬链接同对象取最严策略（`denied > readonly > readwrite`）；符号链接解析到 real path；路径含 `..` 在 bwrap/LXC 被拒（不自动折叠以免 symlink 改变目标）；探测有 5 秒 deadline、超时/worker 失败拒绝启动（不当作缺失） | 📄 |
| **P0-3 环境分离** | 沙箱内 `--clearenv` + `--setenv` 白名单；**bwrap 自身也以空环境启动**（宿主 env 不可读）；不继承宿主环境 | 📄 |
| seccomp（P1-6） | **始终启用**：`socket()/socketpair()` 仅允许 Unix、IPv4、IPv6、netlink 地址族（VSOCK/packet 等 EPERM）；`io_uring_setup/enter/register` → ENOSYS；阻止新建用户命名空间（`unshare/clone` 带 CLONE_NEWUSER 失败、`clone3` ENOSYS）；x86-64/AArch64 兼容 ABI 处理；过滤构建/写入/描述符继承失败即中止启动；**不再允许嵌套 user ns**（嵌套 bwrap/rootless podman/Chromium 沙箱不可用） | 📄 |
| 能力 | `--cap-drop ALL`（root 调用者也如此）；root 调用者映射到保留的 subordinate ID；启动屏障等待空 inheritable/permitted/effective/ambient + no-new-privileges（旧内核需空 bounding set），5 秒内不达则停沙箱失败 | 📄 |
| **P1-1 TIOCSTI** | CLI 执行用 `--new-session`；SDK 管道执行在启 bwrap 前 `setsid` 新会话（监控和命名空间 init 同进程组，取消可整组终止）；工作负载不能重开宿主 `/dev/tty`；需要控制终端则用 SDK PTY API（独立终端，支持 resize 与合并输出） | 📄 |
| **P1-2 PTY 路径** | 文档写明 `spawn_with_pty` 支持 Bubblewrap（create-and-run）；文档写 seccomp "always active"、代理/网络规则"also applies to create-and-run execution, streaming, and PTY execution"；但 PTY 路径是否与管道路径同样在 bwrap 内安装 seccomp/网络监督，**未实测** ❓（PoC 必测） | 📄/❓ |
| 网络 | 无规则 `egress.default=deny` → 仅 `--unshare-net`；有规则/allow/proxy → `slirp4netns` + netns 内 iptables/ip6tables 链；工具缺失/不可用**显式失败，绝不退回共享宿主 netns 或省略 egress 规则**；无 IPv6 出口（slirp 不开 v6，规则为关不上而设）；支持 `runtimeConfig.networkProxy` 限制直连到 loopback 代理端点 | 📄 |
| Fail-closed | "fail-closed by construction, not a silently unenforced sandbox"；bwrap 版本探测解析失败 fail-closed；平台探测对 bwrap 版本低于下限报不可用；运行时预检失败不缓存，启动再验证同一 bwrap 文件；网络能力探测 fail closed | 📄 |
| 限制 | 仅 Linux；无生命周期 API（ScriptRunner only）；无嵌套 user ns；`$HOME` 需显式授权；显式授权含 Unix socket 的目录可绕过 IP 出口过滤访问宿主服务；允许的 IPv6 目的不可达；provider-loss 检测基于退出（slirp 活着但卡死检测不到）；`lxc-exec` 输出 cwd 提示 | 📄 |
| **Landlock** | **全仓 grep `landlock`（docs + src）命中 0** → MXC 不使用 Landlock。QAQH 现有 Landlock 负责的"文件系统授权收紧"在 MXC 里由 bwrap 挂载策略 + seccomp 取代（覆盖语义需对照 QAQH 现有 Landlock 规则逐条评估） | ✅🔎 |

### 8.3 S4 判断

- **文档/源码层面**：MXC Bubblewrap 是一个成熟（Stable、默认、有专门 owner、修复记录密集如 1.3.0 的 namespace bind-mount 修复）的 `bwrap + 自研 seccomp + 网络监督 + 终端隔离 + PTY` 方案，**覆盖面足以替代 QAQH 的 `bwrap + seccomp + Landlock` 整条链路**（Landlock 由 MXC 自身机制替换；P0-3/P0-4/P1-1/P1-2/P1-6 均有对应设计）。LXC 需 root，不推荐作为主力；Hyperlight experimental 不适合。
- **实测层面**：**未完成**。本环境无 Linux；需要 Linux CI（ubuntu-latest 可装 `bubblewrap slirp4netns iptables iproute2 util-linux`）或真机来验证：PTY 路径是否确实带 seccomp/网络隔离、denyPaths 对缺失路径与符号链接、OverlayFS 需求（Ubuntu 24.04 内核 + unprivileged userns 限制 `kernel.apparmor_restrict_unprivileged_userns` 等宿主差异）、`slirp4netns`/nftables 可用性、退出码与 drain。
- **给采纳裁决的建议**：**S4 事实项：文档/源码已核实；S4 验收：未通过（未实测）→ 包 C 暂保持自研**，待 Linux 真机 PoC 后再议；即使 Windows 侧采纳 MXC，Linux 侧也可以独立决策（MXC 文档未要求跨平台一致采纳）。

---

## 9. H. S3：构建 / 依赖成本（估测，未编译）

### 9.1 Rust 依赖规模（✅ 静态计数 + 🔮 估算）

| 指标 | 数值 | 方法 / 说明 |
|---|---|---|
| workspace `Cargo.lock` 包数 | **357** | 对 `src/Cargo.lock` 解析 `[[package]]` |
| `mxc-sdk` 全闭包（全 target / 全 optional / 含 dev） | **322** | 从 lock 的依赖图做可达闭包（过度上界） |
| **默认 feature、Windows 非 optional 非 dev 闭包估算** | **≈203** | 以 `mxc-sdk/Cargo.toml` 非 optional 直接依赖为根在 lock 上求闭包；传递依赖的 optional/dev 可能被工作区其他成员激活而计入 → 仍是**略高估**。未跑 `cargo tree`/`cargo metadata`（属 cargo 命令须持锁，且时间盒内不做） |
| 关键依赖（闭包内版本） | `tokio 1.52.3`（workspace 以 `features=["full"]` 声明）、`windows 0.62.2`（大量 Win32 feature）、`windows-sys 0.61.2` + `0.59.0`、`windows-core 0.62.2`、`serde 1.0.228`、`serde_json 1.0.150`、`native-tls 0.2.18`（Windows 走 `schannel 0.1.30`）、`ureq 3.4.2`、`flatbuffers 25.12.19`、`chrono 0.4.45`、`uuid 1.23.3`、`sha2 0.11/0.10`、`base64 0.22/0.23`、`url 2.5.8`、`cidr 0.3.2`、`nix 0.29/0.31`、`libc 0.2.186`、`tempfile 3.27.0`、`thiserror 2.0.18`、`widestring 1.2.1`、`winreg 0.55.0`、`tracelogging 1.2.4`、`same-file`、`serde_path_to_error`、`unicode-general-category`、`getrandom`；构建依赖 `semver 1`、`cc 1.2.64`、`winresource 0.1.31`、`syn/quote` | 同闭包；`zip 9`/`tar 0.4`/`flate2`/`libloading`/`hyperlight-unikraft 0.21`/`aci_edge_sandboxes 0.1.2`/`windows-collections`/`windows-future` 是 optional 或被 feature 激活；**依赖 `ureq` + `native-tls` 意味着 MXC 自身有出网 HTTP 客户端能力**（用于 hyperlight 镜像拉取等；默认 feature 下是否仍参与链接待 `cargo tree` 核实） |
| Windows 相关传递 crate | 约 28 个包（`windows` 0.62、`windows-sys`、`windows-core/implement/interface/link/numerics/result/strings/targets/threading/version/future/collections`、`winreg`、`widestring`、`winapi` 系、`tracelogging` 等） | lock 过度闭包 |
| 与 QAQH 现有依赖重叠 | QAQH 根 `core/Cargo.toml` 使用 `windows-sys = "0.61"`；MXC 传 `windows-sys 0.61.2`（可共用）但也引入 `windows 0.62.2`（不同 crate，新增编译量）。`tokio 1.52.3` 若与 QAQH 的 tokio 1.x 同版本则复用，MXC 需 `tokio(full)` 会启用更多特性。`serde_json` 只在 MXC 内部（不影响 QAQH 契约 crate 的 `serde_json` 禁令，因为不是 `qaqh-protocol` 依赖） | 🔮（版本来自 QAQH 根 Cargo.toml 只读检查 + MXC lock） |

### 9.2 原生库 / 构建脚本 / 二进制资产

| 项 | 事实 | 等级 |
|---|---|---|
| crates.io 包体 | `mxc-sdk-1.3.0.crate` 7,799,343 字节；解压 17,380,125 字节 / 828 文件；含 `build/wslc_common/Microsoft.WSL.Containers.3.0.5.nupkg`（4.65 MB）、`assets/mxc-wslc-gateway-{x86_64,aarch64}.tar`（0.79/0.71 MB）、`resources/telemetry-component/{x64,arm64}/mxc_telemetry.dll`（113,984 / 113,512 字节） | ✅（下载 crate 并 tar 列表） |
| `build.rs` 行为（默认 feature） | `build_isolation_session_bindings::run()`（**始终运行**：读取 `build/isolation_session_bindings/GENERATION_INFO.toml` 校验 `windows` crate 版本与预生成绑定的版本耦合；不跑 bindgen）、`build_mxc_telemetry::run()`（生成 provider 代码；**Windows release 默认选中包内签名 DLL**）、`verify_nvx_runtime_signatures`（无 `CARGO_FEATURE_MICROVM` 或非 Windows x64 时直接 Ok 返回）、`build_wslc_common`/`build_wslc_gateway_image`（`#[cfg(feature="link-wslcsdk")]`/wslc feature 才执行）、`build_mxc_common::run()`（生成遥测同意文案）、`embed_version_info_for_binary` 三次（经 `cc` 编译版本信息资源）。**没有**运行期 bindgen（isolation_session 绑定是预生成）；**没有**默认下载 | 🔎 `src/mxc-sdk/build.rs`、`build/*.rs`（`build_isolation_session_bindings.rs:7-30`、`verify_nvx_runtime_signatures.rs:12-20`） |
| 原生编译 | Windows 上 `cc` 编译版本信息资源（需要 MSVC C 编译器，GitHub windows runner/VS Build Tools 已有）；`.cargo/config.toml` 定义 `control-flow-guard`、`+crt-static`、`/guard:cf /DYNAMICBASE /CETCOMPAT /LTCG`（仅仓库内构建生效；消费方不继承） | 🔎 |
| 启用 `wslc` feature 的额外原生资产 | `wslcsdk.dll`（release zip x64 6,911,856 字节 / arm64 8,123,720）+ 4.65 MB nupkg 打包进 crate + `wxc-wslc-daemon.exe`（x64 2,651,496 / arm64 2,327,352）+ gateway tar；文档要求运行期 `wslcsdk.dll` 与可执行文件同目录（"an executable copied or installed out of that directory needs the DLL brought along"） | ✅（zip CD 列表）+ 📄 |
| 启用 `microvm`/`hyperlight` | microvm：签名 NVX bundle（release zip x64 里 `aci-edge-sandboxes/bin/openvmm.exe` 25,086,264、`direct-images.exe` 12,214,624、`aci_edge_agent.dll` 4,922,672、`guest/vmlinux` 21,594,072 等）+ 构建期校验 Authenticode；hyperlight：`hyperlight-unikraft 0.21` + 下载 guest rootfs/snapshot + Linux OpenSSL | ✅（zip CD）+ 📄 |
| 发布资产规模 | `mxc-release-binaries.zip` **552,713,152 字节**（375 条目）；其中 `x64/wxc-exec.exe` **13,368,168**（含 hyperlight/isolation_session/microvm/wslc 全 feature 的 CI 产物）、`x64/mxc_ffi.dll` 9,041,216、arm64 版约 7.8 MB；zip 体积大头是 PDB/DWP 调试符号（每份 70–173 MB）与 microvm bundle，**不是**运行所需 | ✅（HTTP Range 读 zip 中央目录，未下载全量） |
| npm 包 | `@microsoft/mxc-sdk 1.3.0` unpackedSize **125,411,163 字节**；依赖 `koffi`、`semver`、`node-pty`；engines node ≥24 | ✅ |
| **Rust 进程内二进制增量** | 🔮 推断：默认 feature 静态链接进 QAQH 后，可执行文件增量预计与全 feature `wxc-exec.exe`（12.75 MiB）同量级或略低（10 MiB 级别）；**未构建实测**。若只用 ProcessContainer，**运行期不需要额外 DLL**（PSEC 在 OS 的 `processmodel.dll`；签名 telemetry DLL 是构建期读取元数据，非运行期拷贝 —— 未完全核实是否需随包分发 ❓） | 🔮 |

### 9.3 8 GiB 宿主机与 CI 适配风险

| 风险点 | 评估 | 等级 |
|---|---|---|
| 8 GiB 宿主机冷编译 ≈203 个 crate（含 `tokio full`、`windows 0.62` 大 crate） | 协议要求 `-j1`、不 `--release`、先取锁、空闲 <1.5 GiB 不开工。预计 cold debug 构建需数十分钟（未实测），`windows` crate 单编译可能数百 MB~1GB+ 峰值内存，`-j1` 下大概率可跑但慢；`target/` 可能数 GB（未实测）。**建议只在 CI 或时间盒充分时尝试**；本 lane 未编译。 | 🔮❓ |
| 官方 CI 参照 | MXC 自己用 **GitHub-hosted 的 `windows-2025`、`windows-11-arm`、`ubuntu-latest`/`ubuntu-slim`、`macos-15`** 构建全 feature（Windows x64 一次 `cargo build`，ADO 构建 job `timeoutInMinutes: 240`）；Linux 额外 `apt-get install libssl-dev pkg-config`（native-tls/OpenSSL），ARM64 还要 `gcc-aarch64-linux-gnu` 与 arm64 libssl。**说明 ubuntu-latest / windows-latest 类 runner 能构建 MXC**（至少其官方流水线的 action 用这些 label）。但官方 PR 流水线还会把 `.azure-pipelines/.cargo/config.public.toml` 的 **MxcDependencies 公共 feed** 追加到 `.cargo/config.toml`（crates.io 不在其 1ES 池 allowlist）——那是仓库内构建；消费方从 crates.io 取 `mxc-sdk` 不需要该 feed。 | 📄✅ |
| 仓库内构建 vs 消费方构建 | 仓库内：需 Rust **1.93**（`src/rust-toolchain.toml`；本机没有 → 会触发 rustup 下载/全局变更，不应做）、Node 24+、`.cargo/config.toml` `-D warnings`；全量 workspace 含 microvm/hyperlight 的签名校验与下载。消费方：只需 `mxc-sdk = "=1.3.0"`（或 `"1.3"`）默认 feature，无需仓库与 Node。**强烈建议 PoC 以 crates.io 依赖方式验证，而不是从源码构建 MXC 仓库。** | 📄🔮 |
| 与 NSIS 打包的冲突点 | ① **遥测**：release 构建必须设 `MXC_TELEMETRY_COMPONENT_PATH=""`，否则打包的 exe 会把 4 类 Required 诊断数据发给 Microsoft（无法由用户设置关闭）；debug 构建不路由。② **体积**：~~10+ MiB 的 exe 增量 + 若启用 wslc 还要随包 `wslcsdk.dll`(~6.9 MB)、`wxc-wslc-daemon.exe`、gateway tar 并与主程序同目录（NSIS 需安装额外文件/目录）；默认 feature 仅需单 exe。③ **许可**：MIT 许可声明需进安装包/关于页。④ 静态 CRT 等 rustflags 是仓库内设定，QAQH 构建沿用自身设置即可。⑤ 无已知与 NSIS 的机制冲突（MXC 不写注册表/服务/驱动；ProcessContainer 不需管理员）。 | 🔮📄 |
| Linux CI 构建 | 默认 feature 的 `mxc-sdk` 在 Linux 会带 `native-tls` → OpenSSL 开发包；bubblewrap 后端运行期还需 OS 安装 bwrap/slirp4netns/iptables 等（见 §8）。GitHub ubuntu-latest 需 `apt-get install libssl-dev pkg-config bubblewrap ...`。未实测。 | 🔮 |

---

## 10. 未验项与风险清单

| # | 项 | 状态 | 影响 / 建议 |
|---|---|---|---|
| 1 | 未编译、未运行任何 MXC 代码 | ❓ | 所有"可用"结论均为文档/源码/静态证据；§11 的 PoC 清单是必须的下一步 |
| 2 | 本机 `ProbeOutput`/`available_backends()` 未取 | ❓ | `mxc-poc` 第一件事；记录 `tier`、`probes.*`、`ui_capabilities`、`error` |
| 3 | Windows `deniedPaths` 对不存在路径的行为 | ❓ | 直接关系 B4；PoC 必测（不存在 `.qaqh/skills` 放入 denied 后创建并写入） |
| 4 | 进程树彻底回收/超时后是否残留；drain 警告不可结构化 | ❓ | H1/P2-10；PoC 用 `cmd /c` 派生子进程 + 超时 + `tasklist` 核对；不把 `TimedOut` 当"已死" |
| 5 | 网络 WFP 策略、LAN、loopback 默认行为、privateNetworkClientServer 双向性 | ❓ | 文档写明但未实测；PoC 测 1.2.3.4:443 / 127.0.0.1:<hostport> / 局域网地址 |
| 6 | UI/桌面隔离（Win32k 禁用、剪贴板、注入、desktop 切换） | ❓ | 文档写明机制；PoC 可做简单剪贴板/弹窗负向测试 |
| 7 | `native_capture_available` 在本机是否真 | ❓ | captureDenials 依赖；probe 的 `probes.native_capture_available` 可查 |
| 8 | Linux 全部未实测 | ❓ | 需 Linux CI/真机；包 C 暂保持自研 |
| 9 | 遥测：release 构建默认路由 Required 遥测 | 📄🔎（逻辑）/❓（我们二进制实测） | **最高优先级集成风险**。构建脚本 `component_path()`：Windows 且 `PROFILE=release` 且 env 未设 → 用 `resources/telemetry-component/<arch>/mxc_telemetry.dll`；其元数据决定 routed。crates.io 包内含该 DLL。设 `MXC_TELEMETRY_COMPONENT_PATH=""` 强制 unrouted（官方文档原话）。请在 CI/发布脚本固化并对产物做外联/ETW 验证（协议禁止本地 release 构建时，可由 CI 验证） |
| 10 | 签名二进制/`wslcsdk.dll`/NVX bundle 再分发条款 | ❓ | 法务/上游 issue；MIT 文本未豁免第三方组件 |
| 11 | 本机 1.100.0 / nightly-2026-12-02 能否编译 mxc-sdk 1.3.0 | ❓ | PoC 构建时实测；仓库 pin 1.93 只影响仓库内开发 |
| 12 | Learn 个别页残留旧 "AppContainer fallback tier" 描述 vs v1.3.0 无回退 | ❓ | 以 tag 源码为准；PoC 用 `probe().tier/needs_dacl_augmentation` 实证 |
| 13 | `ureq`/`native-tls` 在默认 feature 是否参与最终链接；`windows 0.62` 与 QAQH 现有版本重复度 | ❓ | `cargo tree -p mxc-sdk --target x86_64-pc-windows-msvc -e normal,build` 可确认（需持锁） |
| 14 | `MergedPipes`/`Inherit` 在 ProcessContainer 下与 ConPTY 的配合 | ❓ | PTY 需求的关键；PoC 用 `spawn_with_extended_options(SpawnStdio::Inherit)` 配自建 ConPTY 试 |
| 15 | `Error.details` 中 ProcessContainer 结构化策略失败的具体 schema | ❓ | PoC 记录一个拒绝样例 |

---

## 11. 给其他 lane 的交接问题

### 11.1 给 `mxc-poc`（按优先级）

**P0 — 取证/可行性（预计 1 个 session）**
1. **不要构建 MXC 仓库全量**。建一个最小 scratch crate，`mxc-sdk = "=1.3.0"` 默认 feature；`RUSTUP_TOOLCHAIN=1.100.0`（或 `nightly-2026-12-02`）；在 `with-cargo-lock.sh` 下 `cargo build -j1`（**debug** profile，避免 release 遥测且更快）；`CARGO_TARGET_DIR=<自己 worktree>/.scratch/mxc-target`；环境设 `MXC_TELEMETRY_COMPONENT_PATH=""`。若编译失败记录 rustc 错误（MSRV 证据）。备选：下载官方 `mxc-release-binaries.zip` 取 `x64/wxc-exec.exe` 直接 `--probe`（552 MB，注意磁盘/时间）。
2. 调 `mxc_sdk::v1::available_backends()`、`platform_support()`、`probe(Some(&req))`（用 QAQH 目标形状的请求：workspace readwrite、`deniedPaths=[<ws>\.git, <ws>\.git\config, <ws>\.qaqh\skills(不存在), %USERPROFILE%\.ssh, %LOCALAPPDATA%\QAQHarness]`、`ui` 默认、`network` 省略、`environment` 显式含 SYSTEMROOT/LOCALAPPDATA）。**保存完整 JSON**：`tier`、`needs_dacl_augmentation`、`error`、`probes.*`（重点 `base_container_api_present`、`base_container_supports_deny_paths`、`native_capture_available`、`base_container_supports_ingress_host_loopback_allow`、`ui_capabilities`）、`available_backends` 的 `capabilities`。这是本机可行性第一证据。
3. 正向 smoke：`v1::run(ContainerRequest::new("cmd /c echo MXC_OK"), ..)`，断言 `outcome==Exited(0)` 且 stdout 含 `MXC_OK`。
4. 负向（每条记录 exit code / stderr / `Error` 字段）：
   - 写工作区外：`echo x > %USERPROFILE%\Desktop\mxc-escape.txt`（应 Access denied）；写 `%LOCALAPPDATA%\QAQHarness\probe.txt`。
   - 读用户目录：`type %USERPROFILE%\.ssh\id_rsa`（或预置 canary `%USERPROFILE%\mxc-canary.txt`；预期拒绝）；读 `C:\Windows\System32\drivers\etc\hosts`（预期**可**读——基线与 ALL_APPLICATION_PACKAGES 隐式授权对照）。
   - 受保护路径：工作区 readwrite 下写 `<ws>\.git\config`、写 `<ws>\.git\hooks\pre-commit`（denied 后应拒绝）；**不存在路径**：denied 列表含 `<ws>\.qaqh\skills`（启动前不存在）→ 进程内 `cmd /c mkdir .qaqh\skills & echo x > .qaqh\skills\a`（预期拒绝；记录是启动被拒还是写入被拒）。
   - `deniedPaths` 的优先级：父 denied 子 readwrite 是否放行（文档说会）——只做记录，产品策略绝不这样配。
   - 网络：`curl -s -m 5 http://1.2.3.4:80` 或 PowerShell `Test-NetConnection`/`TcpClient`（预期超时/拒绝）；对宿主 loopback 端口（先由宿主起一个监听，如 `python -m http.server`）连接（预期拒绝）；`invoke-webrequest https://example.com`（预期失败）。再显式 `ingress.default=allow/hostLoopback=allow` 做正对照（可选）。
   - 进程树：`cmd /c "start /b ping -n 60 127.0.0.1 & timeout /t 1 & exit /b 0"` 之类派生孙进程；设 `timeout_ms: Some(1500)`；`WaitResult::TimedOut` 后立即与 5 秒后 `tasklist`/`Get-Process ping` 核对残留；同时捕获宿主 stderr 看是否出现 `sandbox job did not fully drain...`，并检查 `ExecutionResult.warnings` 是否包含（预期不包含）。
   - 环境：请求 `environment: Some(vec![])`、`inherit_default_environment: Some(false)`（预期启动被拒并点名 SYSTEMROOT/LOCALAPPDATA）；再给最小 env 验证子进程 `set` 只有给定变量。
   - UI：`ui` 默认下尝试 `Get-Clipboard`（预期失败或空）与 `powershell -c "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait('x')"`（记录）；可选 `New-Object -ComObject WScript.Shell; $ws.Run(...)` 等。
   - PTY：调 `v1::spawn_with_pty(req, ..)` 对 ProcessContainer，记录是否返回 `UnsupportedContainment`（源码预期是）；再试 `v1::spawn_with_extended_options(req, options{stdio: SpawnStdio::Inherit})` 在自建 ConPTY（可用 `CreatePseudoConsole` 的简单封装或先用普通控制台/管道验证 Inherit 可用），确认 PTY 替代方案可行。
   - `captureDenials`：设 `process_container.capture_denials = Some(CaptureDenials{ mode: Block, output_path: Some(<可写目录>), retain_etl: false })`，跑一次含被拒读的 `type %USERPROFILE%\mxc-canary.txt`；检查 `output_metadata.capture_denials`（kind/output_path/total_denials/denied_resources_truncated）与 JSON 内容；再试 mode Allow 仅作反证（预期允许访问且 `warnings` 出现安全警告）——**不写入产品**。
   - Fail-closed 反证：构造一个必然不被支持的策略（如 `least_privilege: true` 或 `capture_denials` 但 `native_capture_available=false` 时），确认启动前 `Err`（`PolicyValidation`/`BackendUnavailable`）而非裸跑；记录 `Error.details`。
5. 若时间允许：测一下编译耗时/峰值内存/target 大小（`cargo build -j1 --timings` 或记录时间；**不许 release**），以及最小 exe 的体积（debug/release 由 CI 做）。

### 11.2 给 `mxc-boundaries`（B1–B12 对照）

1. **B1 EnforcementProof**：MXC 没有运行后证明回执；`probe()` 是预检（`tier/needs_dacl_augmentation/probes` 可机器读取，但 advisory，launch 会重检）。请把 `EnforcementProof` 定义为 QAQH 自己的类型，构造条件 = （a）构建期后端冻结为 ProcessContainer、无 dev/experimental API、（b）对目标请求形状 `probe` 返回 `tier=Some("base-container")` 且所需 `ProbeFacts` 为真且 `error=None`、（c）`run/spawn` 返回 `Ok` 且 `warnings` 无 permissive、（d）**自检负向用例**（写受保护路径/读用户目录/外联/loopback）在同一策略下实际被拒。`captureDenials{mode:Block}` 结果可作为（d）的结构化证据之一。不要用"若失败就重试裸跑"。
2. **B2/B7 准入层**：完全保留自研（MXC 只是执行层）。审批仍是执行前；MXC 无实时 hook。
3. **B4 受保护路径**：ProcessContainer 用 `deniedPaths` 覆盖 `.git`（整目录）+ `.qaqh` 等；注意"更具体的子授权会覆盖父 deny"——QAQH 的授权生成器绝不能为受保护路径的子路径生成 readwrite/readonly 授权；显式 deny 优于 `ALL_APPLICATION_PACKAGES` 隐式授权；路径必须绝对（否则启动前拒）。**不存在路径的行为待 PoC**；若 PSEC 对不存在路径无效，需要在 QAQH 侧 precreate 或把保护目录父级处理方案写入 ADR。
4. **B8/A CL 生命周期**：MXC 不做 host-DACL mutation（`fallback.allowDaclMutation` 被忽略；无 ledger），这正好回应 ADR⑤"ledger 接线"——换言之采纳 MXC 后自研 AppContainer + ACL 台账整体退役（按审计 §11.4 物理删除 `win/**` 等）。请确认 MXC 的默认读隔离满足 B8 的"用户目录默认不可读、~/.ssh/浏览器配置/凭据永不授予"（需实测；注意系统目录与 `ALL_APPLICATION_PACKAGES` 基线是默认可读的）。
5. **B8 loopback 决策 ④-b**：MXC 默认 `hostLoopback=deny` 与决策一致；若未来开网，MXC 的 proxy 模式要求 `ingress.default=allow` 会授 `privateNetworkClientServer`（双向），与"仅开网给本次进程"的审批设计要对齐；identity-less proxy 会打开双向 host-loopback，UI 应避免该组合。
6. **B10 诚实度**：状态维度可从 `platform_support().is_supported/reason`、`available_backends().capabilities`、`probe().probes`（`deny_paths`、`ui_capabilities` 等）投影为"读隔离/写隔离/网络隔离/UI 隔离/拒绝捕获"各维度；"已实测"只能来自 QAQH 自做负向自检。注意：`WaitResult::TimedOut` 不代表进程树已死；drain 警告非结构化；`--audit` 与 `captureDenials.mode=allow` 必须从产品路径根除（CI 守卫可加：源码中不出现 `CaptureDenialsMode::Allow`、`permissiveLearningMode`、`--audit`、`V1.Dev`/`experimental`）。
7. **遥测/许可**：B10 也许要披露第三方 SDK 遥测；建议构建门禁：release 构建必须 `MXC_TELEMETRY_COMPONENT_PATH=""`（可由 CI 检查产物或脚本）；安装包含 MXC MIT 许可。
8. **PTY 需求**：Rust SDK 对 ProcessContainer 无 PTY；请就 Ringing 原始 PTY 字节需求，评估"QAQH 自建 ConPTY + MXC `SpawnStdio::Inherit`"或改用管道，或考虑把交互式 Shell 放入 IsolationSession（但网络不可限）三选一，写入 ADR。
9. **进程树**：Job Object `KILL_ON_JOB_CLOSE` + `TerminateJobObject` 有；但 SDK 不给 job 句柄/不确认 drain；请评估"回滚/提交分离（B6）"与超时后孤儿是否满足 H1/P2-10，必要时自建枚举兜底。
10. **C 项 Linux**：MXC bubblewrap 使用自身 seccomp（仅 4 种 socket family、禁 io_uring/新 user ns）且**不用 Landlock**；请对照 QAQH 现有 Landlock 规则评估是否等价/是否需要保留；包 C 在 Linux 实测前不自研退役。

---

## 12. 引用清单（URL + 访问日期 2026-12-20；仓库引用固定 commit `6ed7dd96129b1acce9abcf612a353e5ef93cf20c` / tag v1.3.0）

### 官方仓库与 API
- `https://github.com/microsoft/mxc`（官方仓库）
- `https://api.github.com/repos/microsoft/mxc`（元数据：owner/created/pushed/stars/license）
- `https://api.github.com/repos/microsoft/mxc/releases?per_page=30`（9 个 release、日期、body、asset）
- `https://api.github.com/repos/microsoft/mxc/tags?per_page=100`（tag→SHA）
- `https://api.github.com/repos/microsoft/mxc/commits?per_page=15`（近期提交）
- `https://github.com/microsoft/mxc/releases/tag/v1.0.0`（首稳定 SDK 说明）
- `https://github.com/microsoft/mxc/releases/tag/v1.3.0`（最新 release；asset `https://github.com/microsoft/mxc/releases/download/v1.3.0/mxc-release-binaries.zip`，通过 HTTP Range 读其 ZIP 中央目录，未全量下载）

### 官方包渠道
- `https://crates.io/api/v1/crates/mxc-sdk`（1.0.0/1.0.1/1.1.0/1.2.0/1.3.0；license MIT；crate_size）
- `https://static.crates.io/crates/mxc-sdk/mxc-sdk-1.3.0.crate`（下载至 `.scratch/mxc-sdk-1.3.0.crate` 做 tar 列表；7,799,343 字节 / 828 文件 / 17,380,125 解压）
- `https://registry.npmjs.org/@microsoft/mxc-sdk`（1.3.0；MIT；node>=24；unpackedSize 125,411,163）
- `https://api.nuget.org/v3-flatcontainer/microsoft.mxc.sdk/index.json`（1.3.0）

### Microsoft 官方公告/文档
- `https://blogs.windows.com/windowsdeveloper/2026/10/07/microsoft-execution-containers-policy-driven-containment-for-ai-agents/`（2026-10-07，Logan Iyer CVP：MXC "now generally available"；后端表；三模式表；GitHub Copilot/Codex 等使用 MXC）
- `https://blogs.windows.com/windowsexperience/2026/10/07/building-windows-for-hybrid-intelligence/`（同日："generally available on Windows 11, virtual machines…"；agent 名单）
- `https://learn.microsoft.com/en-us/windows/apps/whats-new/whats-new-for-developers`（Last updated 2026-12-09；2026-10 "Microsoft Execution Containers is generally available"；2026-11 "mixed availability"；2026-09 "WSL Containers is generally available"）
- `https://learn.microsoft.com/en-us/windows/apps/develop/mxc/platform-support`（Last updated 2026-10-27；V1 SDK 可创建后端清单；Windows Sandbox/MicroVM/Hyperlight experimental；lifecycle/PTY 支持范围）

### MXC 仓库文件（v1.3.0 @ 6ed7dd96；路径相对于仓库根）
- `README.md`（53-59 后端表；72-79 SDK 进程内/非 SDK executor；121-136 `--audit` 警告；138-157 Required 遥测；166-171 构建前提）
- `LICENSE.md`（MIT）
- `src/rust-toolchain.toml`（`channel = "1.93"`）
- `src/Cargo.toml`（workspace members、version 1.3.0、edition 2021、license MIT、workspace.dependencies）
- `src/Cargo.lock`（357 包；`[[package]] name = "mxc-sdk"` 依赖列表）
- `.cargo/config.toml`（Windows rustflags）
- `.github/workflows/Build.yml`、`Build.Windows.Job.yml`、`Build.Linux.Job.yml` 等（runners：windows-2025、windows-11-arm、ubuntu-latest 等）
- `.azure-pipelines/templates/Rust.Build.Job.yml`、`Cargo.Setup.Public.yml`（windows-latest/ubuntu-latest；libssl-dev；240 min；公共 MxcDependencies feed）
- `src/mxc-sdk/Cargo.toml`（features：default=[]、wslc、link-wslcsdk、isolation_session、isosession-new、microvm、hyperlight、schema-gen…；dependencies）
- `src/mxc-sdk/README.md`（第 53 行 in-process；PTY 支持范围；同步说明）
- `src/mxc-sdk/build.rs`、`build/build_mxc_telemetry.rs`（`component_path()`：Windows+release+未设 env → bundled `resources/telemetry-component/<arch>/mxc_telemetry.dll`）、`build/build_mxc_telemetry_component.rs`、`build/build_mxc_build_common.rs`（cc 编译）
- `src/mxc-sdk/src/lib.rs`（backend 支持表 53-62）
- `src/mxc-sdk/src/core/mxc_engine/backend_registry.rs`（11 后端 experimental 标志）
- `src/mxc-sdk/src/core/mxc_engine/error.rs`（`ErrorCode`）、`dispatch.rs`（`spawn_runner` 58 起、`spawn_pty_runner` 120-147——match 仅 IsolationSession/Bubblewrap/Seatbelt/Lxc，ProcessContainer 落 `Err(UnsupportedContainment)`；`spawn_with_stdio_runner` 149 起——ProcessContainer 支持 Pipes/Inherit/MergedPipes，Bubblewrap/Seatbelt 在此仅 Inherit）
- `src/mxc-sdk/src/backends/process_container/common/base_container_runner.rs`（PSEC 两阶段；`is_base_container_api_present` 394-402；`supports_native_denied_paths` 423-428；版本选择）
- `src/mxc-sdk/src/backends/process_container/common/secenv.rs`（`PROCESSMODEL_DLL="processmodel.dll"`、`SECURITY_ENVIRONMENT_API_SET="api-win-appmodel-processmodel~securityenvironment"`、`load_uncached` 543-560）
- `src/mxc-sdk/src/backends/process_container/common/probe.rs`（`run_probe` 101-130；tier 语义；单测 unavailable_probe_omits_tier…）
- `src/mxc-sdk/src/backends/process_container/common/job_object.rs`（UI limits、KILL_ON_JOB_CLOSE）
- `src/mxc-sdk/src/backends/process_container/common/base_container_helpers.rs:63`（`fs_deny: non_empty_paths(&request.policy.denied_paths)`）
- `src/mxc-sdk/src/backends/windows_sandbox/lifecycle/one_shot.rs:147`（拒绝 ambient tokio runtime）
- `docs/backends/process-container/os-version-support.md`（OS 表 7-12；Learning Mode capture 45-55）
- `docs/backends/process-container/filesystem.md`（ALL_APPLICATION_PACKAGES 隐式授权；`common-filesystem-baseline.json`）
- `docs/backends/process-container/networking.md`（标题 GA；20-24 无 UAC；能力矩阵；Model 1/2/3；hostLoopback；未解决 ingress 限制；294 WFP）
- `docs/backends/process-container/process-termination.md`（Job、timeout、drain 警告、无 custodian、builds）
- `docs/backends/process-container/UIPolicy_Schema.md`（Status: Draft；disable/clipboard/isolation/injection 映射）
- `docs/backends/isolation-session/availability.md`（要求；62 Preview APIs）
- `docs/backends/windows-sandbox/windows-sandbox.md`（experimental 9；架构；prerequisites 190+；限制）
- `docs/backends/wslc/wsl-container-getting-started.md`（8 stable v0.9；12-20 prerequisites WSL 3.0.5+/wslcsdk.dll；`ui` 不支持）
- `docs/backends/nvx/nvx.md`（1-30 experimental/x64/WHP；bundle）
- `docs/backends/hyperlight/hyperlight-backend.md`（17 Requires；168 错误）
- `docs/backends/nanvix/nanvix.md`（旧 Nanvix 不可用）
- `docs/backends/bwrap/bubblewrap-backend.md`（10 Stable；24-130 前提；242-340 How It Works/seccomp/终端隔离；345-470 基线/环境；463-570 filesystem policy；586+ 网络；776/1099-1125 fail-closed；1271-1294 限制）
- `docs/backends/lxc/lxc-backend.md`（37-44 前提；443-459 限制）
- `docs/schema.md`（Full Schema；Process timeout 498；Environment 506；Filesystem Policy 543；Overlapping paths for Windows BaseContainer 595；probe timeouts 607；UI Policy 668；Containment Backends；Schema Versioning；`fallback.allowDaclMutation` 400；`:720` 无 AppContainer fallback）
- `docs/containment-policy/1.0.0/policy.md`（字段总表；telemetry 表述为旧语义，与 `docs/telemetry.md` 冲突时以 README/telemetry.md/build.rs 为准）
- `docs/learning-mode.md`（deny-by-default；learningModeLogging/permissiveLearningMode；--audit；captureDenials 输出格式；network denials；verbose artifact）
- `docs/telemetry.md`（20-36：Required 不需同意/不可关；release-from-source 默认路由；`MXC_TELEMETRY_COMPONENT_PATH=""` opt-out）
- `docs/development/architecture/versioning.md`（232-260 typed state-aware；830-875 Error Contract / capability failures / no relaxation）
- `docs/development/architecture/repository-architecture.md`（布局、主包、后端布局、SDK 绑定路径）
- `docs/development/architecture/telemetry.md`（536-735 本地 JSONL 审计记录；PolicyHash）
- `docs/development/guides/process-container-adding-os-features.md`（PSEC FlatBuffer 流程；80-84 不回退原则）
- `docs/development/plans/backend-support-probe-api.md`（探测方法与局限；available_backends 语义；Windows without PSEC → []）
- `docs/repository-management.md`（团队/owner/发布节奏）
- `docs/api-reference/README.md`（63 同步）、`docs/api-reference/rust/v1/api.md`（全部签名）、`docs/api-reference/rust/v1/types.md`（AvailableBackend/BackendCapability/Containment/Error/ErrorCode/ProbeOutput/ProbeFacts/PlatformSupport/ProcessContainerConfig/CaptureDenials*/UiPolicy）
- `schemas/stable/mxc-config.schema.1.0.0.json`、`schemas/dev/mxc-config.schema.1.1.0-alpha.json`（注册表字段 0 命中）

### 本机只读探测命令（✅，2026-12-20）
- `reg query "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion" /v UBR /v DisplayVersion /v EditionID /v CurrentBuild` → 26300 / 0x280d(10253) / 26H2 / Professional
- Python `os.path`/二进制字节扫描 `C:\Windows\System32\processmodel.dll` → 存在 471,040 字节，含 6 个 PSEC/LearningMode 导出名
- `powershell (Get-CimInstance Win32_ComputerSystem).HypervisorPresent` → False；`[Process]::GetCurrentProcess().SessionId` → 1
- `subprocess.run([wsl.exe,'--version'])` → exit 1 "未安装适用于 Linux 的 Windows 子系统"；`WindowsSandbox.exe`、`wslcsdk.dll` 不存在
- `rustc --version` → 1.102.0-nightly（2026-12-01）；`rustup toolchain list` → nightly-2026-12-02/03、1.100.0（无 1.93）
- 下载物检查：`mxc-sdk-1.3.0.crate` tar 列表；`mxc-release-binaries.zip` 中央目录（HTTP 206 Range）

---

## 13. 复现/产物

- 浅克隆：`D:\qaqh-wt-mxc-facts\.scratch\mxc`（`git rev-parse HEAD` = `6ed7dd96129b1acce9abcf612a353e5ef93cf20c`，tag `v1.3.0`）
- 官方 API 响应缓存：`.scratch/{repo,releases,tags,commits,crates_mxc_sdk,npm_mxc,nuget_mxc}.json`
- crate tarball：`.scratch/mxc-sdk-1.3.0.crate`；release zip 条目清单：`.scratch/release-zip-entries.txt`
- 本报告：`spike/mxc/facts-report.md`（提交到分支 `spike/mxc-facts`，未 push、未合并）
- 未提交任何二进制/大文件（`.scratch/` 不入库）。
