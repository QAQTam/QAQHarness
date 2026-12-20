# MXC 边界审查报告 · task-3（B1–B12 映射、Fail-Closed 与 S2/S5 集成设计）

> **Timeline**：`tree=tree-c5302725f6c4326f; tasks=mxc-boundaries`
> **作者**：队友 `mxc-boundaries`（独立边界审查，不替代 `mxc-facts` 的 S1/S4 与 `mxc-poc` 的实测）
> **日期**：2026-12-20（Asia/Shanghai）
> **审查对象**：`github.com/microsoft/mxc` @ `6ed7dd96129b1acce9abcf612a353e5ef93cf20c`（tag **v1.3.0**，commit 日期 2026-12-18，release 发布 2026-12-19）
> **本机**：Windows 11 Pro 26H2 `10.0.26300.10253`（`cmd /c ver` 只读确认；满足文档 26H2 ProcessContainer ≥ `26300.9550`）
> **审计基线**：`D:\QAQHarness\sandbox-security-audit.md` r2 §9/§10/§11；`D:\QAQHarness\sandbox-test-handoff.md`
> **方法**：只读文档/源码 + 上游仓内测试脚本/配置 + GitHub 公开元数据/issue；**未编译、未运行任何 MXC 代码**。

## 证据等级图例

| 标记 | 含义 |
|---|---|
| 📄 | MXC 官方文档在固定 commit 写明（已读原文） |
| 🔎 | MXC 源码在固定 commit 写明（已读对应文件/行） |
| 🧪 | 上游仓内测试脚本/配置表达的预期行为（已读，但**未在本机执行**） |
| 🌐 | GitHub/OSV/crates.io 公开元数据或公开 issue（他人报告，**未由本团队复现**） |
| 🏠 | QAQHarness 源码事实（本 worktree 只读核对） |
| 🔮 | 本报告推断/设计建议 |
| ❓ | 未核实，必须由 `mxc-poc` 实证 |

---

## 0. 结论摘要（给决策者的一页）

### 0.1 总体结论：**待实证；有条件倾向采纳 MXC 作为 Windows 执行层，但现在不能签署采纳，也不能否决**

- **没有发现“文档/源码层面注定不可用”的硬失败**：MXC 的 `mxc-sdk`（MIT，纯 Rust crate，进程内嵌入）在 Windows 提供 PSEC/BaseContainer 的原生读/写/网络/UI/Job 隔离原语，默认网络全 deny（含 host loopback）、默认 UI 全禁、默认不授予工作区外读写、PSEC 不修改宿主 DACL；策略不能被后端执行时在创建容器前拒绝，不降级到弱后端。这覆盖了审计 §11.2 所说“Windows 内核层”的绝大部分，也直接消掉了 ACL 台账、Token 平面、私有桌面、ProjFS 回调等旧代码。
- **但 §11.4 门槛远未满足**：S2/S6 全部未实测；且截至 v1.3.0，上游有一组**与 B4/B6/H1 直接冲突的开放 issue**（见 0.3），其中任何一条在本机成立就足以把结论翻成“否决”或要求所有者显式接受风险。当前正确姿势是**先做最小阻断级实证，再裁决定案**。
- **即使采纳，MXC 也只替代执行层**：准入顺序（B2）、授权最小化（B7）、`EnforcementProof`（B1）、诚实度状态机（B10）、路径规范化（B5）、审计/审批投影（S5）**必须由 QAQHarness 自留并自研**；MXC 不提供“策略已强制执行”的回执，`probe()` 只是静态兼容性预检。MXC 也不提供 Windows 事务式写回（无 overlay/COW/discard-merge），且其进程内 Rust API 对 ProcessContainer **没有 PTY**。

### 0.2 最强证据（支持 MXC 可用性）

1. **进程内同步 SDK，现有阻塞执行模型天然适配**：官方 “Rust execution is synchronous”（`docs/api-reference/README.md:63`）；`MxcProcess` 底层 trait `SandboxProcess: Send`（`src/mxc-sdk/src/core/mxc_common/sandbox_process.rs:149`），而 QAQHarness 的 `exec_command`/`write_stdin` 已经在 `spawn_blocking` 里跑（`core/crates/qaqh-tools/src/process/v2.rs:104,143`；`qaqh-tool-core/src/v2/spec.rs:18-34`）。无需触碰中央同步 `Mutex<AgentRegistry>`。
2. **默认安全姿态与 ADR④/④-b 对齐**：网络 `egress.default`/`ingress.default`/`ingress.hostLoopback` 省略即 `deny`（`docs/containment-policy/1.0.0/policy.md:69-72`；`docs/backends/process-container/networking.md:237-264`）；无 capability 即无 `internetClient`/`privateNetworkClientServer`；`ingress.default=deny` 不授予 `privateNetworkClientServer`；host loopback 默认拒绝（与 ④-b 一致）；`fallback.allowDaclMutation` 被接受但忽略，PSEC 不改 DACL（`policy.md:44`；`probe.rs:20`）；`leastPrivilege:true` 被拒（`base_container_runner.rs:487-490`），等价落实 ④-c“v1 不用 LPAC”。
3. **受保护路径的原语存在且有上游回归意图**：`readwritePaths` / `readonlyPaths` / `deniedPaths`；`deniedPaths` 仅在 PSEC 广告 `PSE_SUPPORT_FS_DENY` 时执行、否则**启动前拒绝**（`docs/schema.md:575-577`；`base_container_runner.rs:536-538`）。上游文件系统矩阵测试明确期望：RW 父 + RO 子 → 子可读不可写/删；RO 父 + RW 子 → 子可读写；同路径 RW+denied → denied；指向未授权目标的 junction/symlink 读取被拒（`tests/scripts/run_processcontainer_filesystem_matrix_test.ps1:146-185,213-229`）。上游 e2e 配置专门覆盖“工作区 RW 下 `.git` 缺失时创建被拒”“`.GiT` 大小写变体被拒”“已存在 `.git/config` 覆写被拒、父目录可写”（`tests/configs/processcontainer_git_denied_missing.json`、`..._casevariation.json`、`..._existing.json`）。**注意：这些是测试脚本的期望，不是本机结果。**
4. **失败即拒绝的结构化错误**：创建被拒可返回 `Error{code,message,operation,native_code,remediation,details}`，`ErrorCode` 含 `MalformedRequest/UnsupportedContainment/BackendUnavailable/PolicyValidation/BackendError` 等（`docs/api-reference/rust/v1/types.md:177-246`）；`docs/containment-policy/1.0.0/policy.md:11-16,153-154` 明确“schema 有效但后端不能执行仍会被拒 / 不支持策略被拒而非静默应用”。这满足 B1/B12 对“库/后端失败不得裸跑”的下限（正常 typed 路径、非 audit 模式）。
5. **可选的结构化拒绝报告**：`captureDenials`（block 模式，deny-and-record）在运行结束后输出 JSON `denials[]{resource,resourceType,accessType,pid,filetime}` + `summary{exitCode,totalDenials,deniedResourcesTruncated}`（`docs/learning-mode.md:190-262`），并通过 `ExecutionResult.output_metadata.capture_denials` 暴露（types.md:532-542）。可映射审计 v2，但它是**运行后报告**、非实时审批 hook，且强制依赖 `native_capture_available`。

### 0.3 最大风险与证据（足以翻转结论）

| # | 风险 | 证据（公开 issue / 上游材料） | 影响边界 | 裁决含义 |
|---|---|---|---|---|
| R1 | **容器内启动子进程可能被拒（Access denied）**，v1.2.0 / Windows 26300.9818；v1.3.0 发布说明未提修复，issue 仍 OPEN（创建 2026-12-07） | 🌐 [microsoft/mxc#1950](https://github.com/microsoft/mxc/issues/1950)；本机同属 26300 分支 | B8/S6 可用性；若成立 `cargo`/`node`/`git`/嵌套 shell 全废 | **阻断级**：先测 `cmd /c cmd /c echo`、`cmd /c cargo --version` |
| R2 | **RW 授权内的“嵌套只读路径”可被改名祖先目录绕过**（Windows 上改名授权根被拒，但改名根内持有 RO 子的普通子目录成功，随后写入 RO 路径成功）；OPEN（2026-11-19，最近更新 2026-12-16） | 🌐 [microsoft/mxc#1822](https://github.com/microsoft/mxc/issues/1822) | B4（P0 相关）：嵌套受保护路径（如 `pkg/.git`、只读子目录 `.husky`）；根级 `.git` 是否受同等影响未明 | 若 QAQH 必须保护非根级路径或放开嵌套可写根 → 可能硬失败 |
| R3 | **尚不存在目标的 grants（readonly/readwrite）在 24H2–26H2 静默无效**，无错误无警告；OPEN（2026-12-08） | 🌐 [microsoft/mxc#1965](https://github.com/microsoft/mxc/issues/1965) | B4：缺失的受保护路径若用 `readonlyPaths` 保护则无效；`writable_files` 指向尚不存在文件亦无效 | 设计规避：缺失保护路径用 `deniedPaths`（父目录存在）或预创建占位；PoC 必验 |
| R4 | **MXC 不提供事务写回**；ProcessContainer 是 create-and-run、直写宿主；lifecycle 只覆盖 IsolationSession/WSLc；且 **MXC BaseContainer 与 ProjFS 的冷嵌套读在 26300.10251 失败（ENOENT）**，OPEN（2026-12-13） | 📄 `policy.md:156-170`；🔎 `sandbox.rs`/`dispatch.rs`；🌐 [microsoft/mxc#1994](https://github.com/microsoft/mxc/issues/1994) | B6：采纳即**失去** discard/merge 回滚语义；保留 ProjFS 与 MXC 组合基本不可行 | 需所有者明确接受“沙箱=写隔离，不是事务回滚”；否则不能采纳 |
| R5 | **进程树回收无确认**：timeout/kill 调 `TerminateJobObject` 后最多 poll 5s；未排空只向宿主 stderr 打 best-effort 警告（非结构化、SDK 取不到）；`TimedOut` 不代表子孙已退出；无 job 句柄/后代计数 API | 📄 `docs/backends/process-container/process-termination.md` 全文；🔎 `job_object.rs:113,241,371-430` | B6/H1/S2：超时/取消后可能有孤儿 | PoC 必测；若残留且无法确认 → 视为未满足 H1 |
| R6 | **长驻宿主资源泄漏（OPEN）**：每个 PSEC 环境泄漏一条 lowbox-number 项，约 64K 后创建失败需重启（#1486）；每次文件系统授权泄漏 bfs.sys 分页池（#1487）；“程序再启动程序”的沙箱在交互会话永不释放（#1840） | 🌐 [#1486](https://github.com/microsoft/mxc/issues/1486)、[#1487](https://github.com/microsoft/mxc/issues/1487)、[#1840](https://github.com/microsoft/mxc/issues/1840)（均 OPEN，2026-10 ~ 11 创建） | 长驻 daemon 稳定性；失败时只能 fail-closed 转审批 | 运营风险；需评估命令量级/是否等待上游修复 |
| R7 | **安全放宽开关就在 typed SDK 里**：`ProcessContainerConfig.capture_denials.mode = CaptureDenialsMode::Allow` 直接映射 `permissiveLearningMode`（allow-all），`--audit` 同理；同时 Windows release 构建默认路由 4 个 Required 遥测事件 | 🔎 `config_parser.rs:1552-1635`；`configs/process_container.rs:45-58`；`policy.rs:1529,1579-1602`；📄 `docs/telemetry.md`；🔎 `build_mxc_telemetry.rs:33-64` | B11/B12：必须新增 CI 守卫与发布检查；隐私合规 | 不是否决项，但不设守卫 = 不可接受 |
| R8 | **隐式 `ALL_APPLICATION_PACKAGES` ACL 基线**：系统目录/个别目录即使未显式授权也可读；显式 `deniedPaths` 才覆盖它；且放行子授权可覆盖父 deny | 📄 `docs/backends/process-container/filesystem.md:15-30`；`docs/schema.md:587-605` | B4/B8 读隔离：`~/.ssh`/浏览器配置/凭据目录须显式进 `deniedPaths`（而不是只靠“没授权”） | 设计必须包含显式 deny 凭据目录；PoC 实证 |
| R9 | **工具链兼容性 OPEN issue**：RW 内创建硬链接被拒（#1949，pnpm/LanceDB 等 link-then-rename 工具）；普通命名管道只能 `LOCAL\`（#1706，影响 MSBuild 并行等）；旧版 MSYS2/Git Bash 曾在容器内无法初始化（#1061 已因 Git for Windows 2.98.0-rc0 关闭）；MCP/Python asyncio 曾因容器内 loopback 被阻断而挂起（#1261 已关闭，November KB 声称修复，但 12 月评论称 26300.10251 上仍可复现另一方向） | 🌐 [#1949](https://github.com/microsoft/mxc/issues/1949)、[#1706](https://github.com/microsoft/mxc/issues/1706)、[#1061](https://github.com/microsoft/mxc/issues/1061)、[#1261](https://github.com/microsoft/mxc/issues/1261) | S6 工具链可用性 | 需要 PoC 跑 cargo/node/git/python（含 asyncio、pnpm 若适用） |
| R10 | **Rust 进程内对 ProcessContainer 无 PTY**；`SpawnStdio::Inherit` 并不是“注入任意 ConPTY 句柄”的 API，而是复用调用方进程自己的标准句柄 | 🔎 `dispatch.rs:133-146`；🔎 `base_container_runner.rs:668-671,761-763,857-878` | S3：真正 ConPTY 交互沙箱需外部 helper/executor 方案；当前 Windows 沙箱会话本就是管道，故是“不新增”而非“能力回退” | 取决于产品是否把 ConPTY 沙箱列为硬需求 |
| R11 | **项目年轻**：仓库 2026-02-06 创建，v1.0.0 2026-10-07 首发，现在 v1.3.0（约 2.5 个月 5 个版本），258 open issues；公开安全公告/OSV 查询为空（截至 2026-12-20）不代表无漏洞；曾有一条 NUL `containerId` 身份碰撞 issue #1621（2026-10-30 报，2026-11-12 关闭，早于 v1.3.0） | 🌐 GitHub API、crates.io API、[#1621](https://github.com/microsoft/mxc/issues/1621) | 版本漂移、回归、供应链 | 精确锁 `=1.3.0`，升级必须重跑 preflight/对抗日；不设 `container_name` 来自用户输入 |

### 0.4 对审计 §11.1 的回填/修正（边界相关部分）

| 审计 §11.1 “据称” | 核实结果 |
|---|---|
| 策略模型“覆盖文件、网络、环境变量、注册表、UI” | **“注册表”不属实（v1.3.0）**：稳定策略 1.0.0 与 typed Rust API **没有任何注册表策略字段**；`docs/learning-mode.md` 提到 registry key 只是学习模式可记录的 OS 资源类型，不可配置。审计需回填；QAQH 不得宣称注册表隔离由 MXC 提供。 |
| “Windows 11 GA” | 按 `mxc-facts` 报告：2026-10-07 整体 GA 属实，但为混合可用性（ProcessContainer 改进 preview、MicroVM experimental、IsolationSession 仍用 Windows Preview API）。本报告只依赖 ProcessContainer + PSEC 这一条路径。 |
| “Rust SDK … 策略覆盖” | `mxc-sdk` 是进程内 crate（"builds the MXC SDK, engine, and selected backends into the consuming application"），但 **Rust 公共执行 API 全部同步阻塞**。 |
| “PTY 支持” | 更正 `mxc-facts` 摘要中的“仅 IsolationSession 支持”：源码 `spawn_pty_runner` 支持 **IsolationSession、Bubblewrap、LXC、Seatbelt**；**ProcessContainer 明确不支持**（见 §3.2）。 |
| 审计 §11.4 “采纳则同窗口删除 ProjFS/win/**” | 边界审查同意方向，但需新增“**B6 失去回滚语义**”的所有者决策记录；且 `win/nt.rs` 的路径规范化属于 B5，不是随目录删除的“旧原语”，必须以新模块保留并收紧。 |

---

## 1. 审查基线与证据口径

- **源码快照**：`D:\qaqh-wt-mxc-boundaries\.scratch\mxc-src`（`git clone --depth 1`，`HEAD=6ed7dd96129b1acce9abcf612a353e5ef93cf20c`，未提交、不随报告提交）。
- **文档/源码引用**均为上述 commit 的相对路径；行号以该 commit 为准。
- **公开元数据（访问日期 2026-12-20）**：GitHub repo `microsoft/mxc`：MIT、public、非 archived、created 2026-02-06、pushed 2026-12-19、3276 stars、205 forks、258 open issues；releases：v1.0.0（2026-10-07）、v1.0.1、v1.1.0、v1.2.0、v1.3.0（2026-12-19 03:02Z）；GitHub security advisories 列表 `[]`；OSV `crates.io/mxc-sdk` 查询 `{}`；crates.io `mxc-sdk` 1.3.0（首次发布 2026-10-06，总下载 90,544，共 5 个版本）。
- **上游自有回归材料**（未在本机跑）：`tests/configs/processcontainer_git_denied_{missing,existing,casevariation}.json`、`tests/configs/processcontainer_filesystem_readonly_test.json`、`tests/configs/processcontainer_denied_outside_grants.json`、`tests/scripts/run_processcontainer_filesystem_matrix_test.ps1`、`tests/scripts/run_test_configs.ps1`。
- **公开 issue**：只读标题/正文/状态，未做任何漏洞利用；所有 issue 结论都是“他人报告，待本机复现”。
- **本机 QAQHarness 源码**：只读 `D:\QAQHarness` 的 worktree 快照 `dd83a078`（与 `D:\qaqh-wt-mxc-boundaries` 同树），未改产品源码。

---

## 2. B1–B12 矩阵

### 2.0 总表

| 边界 | MXC 提供的原语 | 满足度 | QAQHarness 必须保留/实现 | 主要证据 | 主要风险 |
|---|---|---|---|---|---|
| **B1 EnforcementProof** | `platform_support`/`available_backends`/`probe`（静态、advisory）、`validate_*`（dry-run）、`run/spawn` 的结构化 Err、`warnings`、可选 `captureDenials` 报告；**无执行后强制回执/策略哈希的 SDK API** | ❌ 不提供证明；🟡 组合方案可满足 | 密封 `EnforcementProof` 类型 + 同进程行为探针 + 状态机 + 仅以其为闸门 | api.md:50-61,63-73,224-231；types.md:544-601,914-924；probe.rs:101-150 | 静态 probe 通过 ≠ 实际强制（#1965 静默无效；#785 probe 忽略 capture）；把 probe 当证明 = 重犯 P0-8 |
| **B2 准入顺序** | 无（不涉及命令语义） | ❌ 必须自留 | 包 A 全部：固定顺序、`Unclassified` 仅白名单外返回、Windows 分类器只做文案；MXC 只接收“已决定执行”的计划 | audit §10 B2 | 若把 MXC 默认 deny 当准入，敏感路径/高危检查仍缺失 |
| **B3 环境分离** | 显式环境块；`environment:None` = 当前用户 profile 默认块；`inherit_default_environment=true` 叠加；显式 env 整体替换；缺 `SYSTEMROOT`/`LOCALAPPDATA` 拒启动 | 🟡 原语可用，不代做策略 | 两个不同类型环境（包装/外部 executor vs 沙箱内）；最小环境白名单；Windows 键大小写无关去重、后写胜；始终显式传 env（不依赖默认块） | base_container_runner.rs:104-143,925-935；environment.rs:42-137；schema.md:506-538 | 默认块取自用户 profile（不是 QAQH 进程 env，但仍含用户级变量/PATH）；重复键未去重；`inherit=true` 可带回默认变量 |
| **B4 受保护路径** | `readwritePaths`/`readonlyPaths`/`deniedPaths`；嵌套 RO/RW 优先级；显式 deny 覆盖 `ALL_APPLICATION_PACKAGES`；原生 `PSE_SUPPORT_FS_DENY` 否则拒启动 | 🟡 原语够，但有开放缺陷 + 必须由 QAQH 生成安全策略 | 跨平台单一清单（新模块）；路径投影规则（现存→RO 或 deny；缺失→deny/占位，不能只靠 RO）；授权过滤（不授受保护路径子路径；deny 不得是任何授权的祖先）；显式 deny 凭据目录；规范化后的绝对路径 | schema.md:543-606；filesystem.md:15-30；base_container_runner.rs:466-470,536-538；上游矩阵脚本；issues #1822/#1965/#1995 | 嵌套 RO 被祖先改名绕过；缺失目标 RO 无效；`deny` 不压更具体子授权；隐式组读权限 |
| **B5 路径规范化** | 仅拒绝相对策略路径；`..` 拒绝只适用于 bwrap/LXC；Windows 不替 QAQH 做 `.`/`..`/8.3/ADS/`\\.\`/`\\?\GLOBALROOT` 安全规范化 | ❌ 不替代 | 新跨平台 `protected_paths.rs`/`path_policy.rs`：拒绝而非折叠；组件级包含判断；空集合不包含；策略路径只用已验证绝对路径 newtype；`Unresolved` = 拒绝执行 | schema.md:553-557,579-585；base_container_runner.rs:549-566,568-583（filesystem_path_rejection） | 删除 `win/nt.rs` 时把唯一的规范化函数一起删掉 = 回归 P0-7 |
| **B6 回滚/提交** | **无 overlay/COW/discard-merge**；ProcessContainer 直写宿主、create-and-run；lifecycle 仅 IsolationSession/WSLc；`clear_policy_on_exit` 只是策略生命周期 | ❌ 不提供；采纳即接受失去回滚 | 删除 `SbxInteractiveSession.turn/merge/settle` 与 `projfs/redirect`；所有产品文案/协议去掉“沙箱内写入可回滚/合并”；B6 的 Drop/merge 条款因无 merge 而空集；或由所有者决定保留 ProjFS 层（风险高） | policy.md:156-170；types.md:263-276,600-610；state_aware_sdk.rs:409-418；policy/exact/v1_0.rs:300-306；issue #1994 | 失去用户可见回滚语义；MXC+ProjFS 冷读失败 #1994；两套隔离叠加复杂度 |
| **B7 授权最小化** | 无（只有 per-request 策略） | ❌ 必须自留 | 会话授权只到命令前缀/具体路径；开网=审批界面独立勾选→本次请求 `NetworkPolicy::Allow`；批准不得改 `NetworkPolicy`；写 `trusted_dirs` 前过 B4 清单；`write_stdin` 按目标会话等级审批 | audit §10 B7；policy.md:69-72（默认 deny） | 审批/会话层若被删，MXC 的 per-request 默认 deny 不能替代；开网走 proxy 模式会授予双向私网能力，不应作为默认“开网”实现 |
| **B8 Windows AppContainer 接通** | ProcessContainer（PSEC/BaseContainer）：读隔离、写策略、WFP 网络 + capability、hostLoopback 默认 deny、UI 限制/Win32k 禁用、Job 树终止；不改宿主 DACL、无 ledger、无回退弱后端 | 🟡→✅（原语面）；❓ 本机实测 | 新 `SandboxBackend::WindowsProcessContainer`（或等价）唯一 Windows 后端；失败即转审批；凭据目录显式 deny；删除旧后端 + ledger；ConPTY 另案 | networking.md:20-57,237-264；policy.md:44,116-121,128-135；schema.md:668-699；UIPolicy_Schema.md:1-66；probe.rs:16-30；issues #1950/#1486/#1487/#1840 | 子进程创建 #1950；内核/池泄漏；工具兼容（#1949/#1706/#1061/#1261）；ConPTY 非原生；无资源上限；无注册表策略 |
| **B9 FFI 边界** | MXC 自带全部 Win32 FFI（在 QAQH 进程内）；QAQH 不再写 token/ACL/ProjFS 回调 | ✅（旧代码删除即消灭相关缺陷）；🟡 新依赖的 FFI 风险转移给上游 | 剩余自有 Win32 代码（ConPTY/探针 helper）仍守 B9；不为 MXC 新增 `extern "system"` 回调；审计/升级时关注上游内存安全修复 | 旧代码见 `qaqh-sandbox/src/win/*` | 进程内第三方 unsafe 代码扩大 TCB；无法在时间盒内独立审计 MXC FFI |
| **B10 诚实度** | 结构化 `Error`/`ErrorCode`/warnings；`WaitResult`；可选 captureDenials；**无证明**；drain 警告非结构化 | 🟡 需 QAQH 状态机与协议投影 | 五态 + 读/写/网维度全部取自 `EnforcementProof`；MXC 静态能力仅可出现在“自检中/失败详情”；超时文案不宣称树已退出；错误码→状态映射表 | types.md:177-262,532-542,914-935；process-termination.md；docs/learning-mode.md | 任何直接用 `platform_support().is_supported` / probe 成功 / Warning 为空来显示“已实测”都是 P1-11 复发 |
| **B11 代码规模** | 不适用（外部 crate 不计入本仓 God-file） | ✅ 可实现 | 新逻辑全部进新模块 `qaqh-sandbox/src/mxc/**`、`protected_paths.rs`、`qaqh-tools/.../mxc_*.rs`；大文件 ≤10 行接线；`preflight.rs` 薄转发；删除 `projfs.rs` 等使净行数下降 | audit §10 B11；本仓行数 | 若把策略生成/证明写进 `preflight.rs`/`authorization.rs`/`execution.rs` 会直接违规 |
| **B12 CI 守卫** | 不适用 | 🟡 需重写/新增 | 保留 6 条旧守卫、Token 守卫升级为“自研 Windows 标识符 = 0”、新增 MXC 专项守卫（见 §2.13） | audit §10 B12 | `captureDenialsMode::Allow`/`--audit`/`v1::dev`/`Containment::Process`/`SpawnStdio::Inherit`/`environment:None` 等必须机器封杀 |

### 2.1 B1 能力证明单一权威

**MXC 能给的（📄🔎）**

- `v1::platform_support() -> PlatformSupport{is_supported, reason, available_methods, bubblewrap_network}`：判断“本机至少有一个可用后端”，**不能**证明 ProcessContainer 可用或本次被强制（`core/mxc_engine/platform.rs:178-229`；`api.md:207-221`）。
- `v1::available_backends() -> Vec<AvailableBackend{backend,tier,capabilities,warnings}>`：advisory；官方明说“不保证后续 launch 成功”“不是每个报告的后端都有 V1 创建 API”（`api.md:54-55,63-73`）。
- `v1::probe(Some(&req)) -> ProbeOutput{tier, needs_dacl_augmentation, warnings, probes: ProbeFacts, error}`：仅 Windows；源码注释“Report native host-capability serviceability **without creating a container**. This does not replace launch-time environment, network, or PSEC-version validation.”（`backends/process_container/common/probe.rs:101-103`）；`tier = Some("base-container")` 仅在 `can_backend_service_request` 为真（`:118-120`）。`ProbeFacts` 含 `base_container_api_present`、`base_container_supports_deny_paths`、`base_container_supports_enumerate_paths`、`base_container_supports_ingress_host_loopback_allow`、`base_container_supports_identityless_loopback_proxy`、`native_capture_available`、`ui_capabilities{10 bools}`（`probe.rs:35-64`）。**它不启动进程、不返回策略哈希/签名/执行回执。**
- `v1::container::validate_*`：dry-run 结构/策略/后端支持校验，返回 `ValidationResult{warnings}`，不执行（`api.md:56-61,146-205`；`types.md:914-924`）。
- `run/spawn`：`Ok` 只表示“请求被接受并运行”；`ExecutionResult{outcome, warnings, stdout, stderr, output_metadata}` 无额外强制证明字段（`types.md:248-262`；`sandbox.rs:255-457`）。Windows ProcessContainer 创建被拒时 `Error.details` 可带结构化策略失败（`types.md:200-203`；`policy_failures.rs:29-119`）。
- 本地 JSONL 诊断审计（含 `mxc.PolicyHash`）是 executor/诊断 sink 通道；Rust 公共 SDK 未发现挂载 API（`mxc-facts` §6.2 已核；本报告未再独立复核该条）。
- 存在显式放宽：`captureDenials.mode=Allow` / `permissiveLearningMode` → 发 `*** SECURITY WARNING ***` 到 `warnings()`（`docs/learning-mode.md:20-50,84-86`；`environment.rs:13-23`）；`--audit` 仅 CLI/`dev`（`config_parser.rs:1560-1578`）。**“没有看到安全警告”不能证明未被放宽**：`Error::Display` 省略 details，drain 警告不进 SDK warnings。

**结论**：MXC **没有** B1 意义上的机器可检查“策略已强制执行”回执。因此 `EnforcementProof` 只能由 QAQHarness 自己签发，且其权威来源必须是**同进程、同一 MXC 策略形状下的负向行为自检**（OS 实际拒绝），不是 `probe()` 的布尔值。

**建议的证明构造（🔮，全部条件缺一不可）**

1. **类型期**：`EnforcementProof` 定义在 `qaqh-sandbox/src/mxc/proof.rs`，所有字段私有，**不实现** `Default`/`Deserialize`/`Clone`/公开构造；构造函数 `pub(in crate::mxc::preflight) fn issue(...)` 仅 preflight 模块可调用。对外只给 `&EnforcementProof` 与只读维度查询。证明绑定：`backend = MxcProcessContainer`、`mxc_sdk_version = "1.3.0"`、`template_hash`（策略模板序列化的 SHA-256）、`host_build`、`issued_at`、三个维度 `Verified{observed_at}`/`NotVerified{reason}`。模板/版本变化 ⇒ 旧证明不可用。
2. **静态前置（不是证明本身）**：对生产策略模板（与真实请求同形的 `ContainerRequest`）调 `probe(Some(&template))`：要求 `tier==Some("base-container")`、`error.is_none()`、`needs_dacl_augmentation==Some(false)`、`probes.base_container_api_present`、`probes.base_container_supports_deny_paths`（模板使用 deniedPaths 时必需）、`probes.native_capture_available`（仅当启用 capture 时必需）。任一不满足 → 自检**失败**，不得进入行为探针，不得签发证明。
3. **行为探针（真正的证明来源）**：用与生产完全相同的 `Containment::ProcessContainer(config)`、UI 策略、网络策略模板，由 `v1::run`（进程内同步引擎）在当前 QAQH 进程里实际创建 PSEC 容器，运行 QAQH 固定的探针命令（绝对路径系统程序或受控 helper，不接受用户输入/用户环境）：
   - **写维度**：① 正对照：向授权可写根内 canary 写入成功；② 负对照：向工作区外 canary、向 `deniedPaths` 中的受保护 canary（含一个“启动时不存在、沙箱内尝试创建”的受保护路径）写入必须失败，且**宿主侧核对** canary 内容未变/未创建；③ 不能把“任意非 0 退出”当拒绝成功（P2-11 教训）：正对照失败、命令找不到、超时都判自检失败；拒绝判定优先看宿主侧状态 + MXC/OS 的 access-denied 信号。
   - **读维度**：① 正对照：读授权工作区文件成功；② 负对照：读 `%USERPROFILE%` 下 QAQH 预置的 canary（放在未被授权的用户目录，如 `~/.qaqh-preflight-canary`）与一个显式 `deniedPaths` 凭据形 canary 必须失败，输出不得包含 canary 内容；③ 记录“系统目录可读是基线，不属于读隔离失败”。
   - **网维度**：QAQH 在宿主 127.0.0.1 起一次性监听端口，探针在默认 deny 策略下连接必须失败；再尝试一个可控外部目标（若实验室无外网，只能证明 loopback/私网，须在证明中如实标注“公网未实测”而不是假装通过）；正对照可在 `egress.default=allow` 的独立测试请求里验证同一探针能连上（证明探针本身有效）。若宿主环境无法建立有意义的负向网测试（例如监听起不来），网维度记 `NotVerified`，整体为“降级”，不得显示“网已实测”。
   - 探针本身不得触发 `captureDenials`/learning mode（避免“捕获时临时加 `internetClient`”等副作用）；证明阶段用最干净的最小策略形状。
4. **签发与消费**：仅当三个维度均 `Verified` 才 `issue` 完整证明；随后写入进程级不可变槽（`OnceLock<Arc<ProofState>>` 或 `RwLock`，新状态对象不可变）；`cached_proof() -> Option<&'static EnforcementProof>`。`Unclassified` 自动放行与 UI“已实测”**只接受该引用**；`exec_backend_enforces_write_isolation` 改为“证明存在 && 本次 launch plan 明确走 MXC && 非提权”。`cached_write_isolation_verified() -> Option<bool>` 应删除或改为返回证明引用，绝不允许任何 `unwrap_or*` 消费。
5. **运行期失效**：真实 `spawn/run` 返回 `BackendUnavailable`/`PolicyValidation`/`MalformedRequest`/`UnsupportedContainment`/`BackendError`，或 `warnings()` 出现 permissive/安全警告 → 该次不进入沙箱（转审批），并把证明标为失效/失败，后续需重新自检；**禁止降级重试裸跑**。

**满足度**：MXC 原语 ❌；QAQH 组合方案可使 B1 🟡→满足（前提是上面第 3 步真做，并有红→绿测试证明“未跑自检/自检失败时 `capabilities().write_enforced == false` 且 Unclassified 不自动放行”）。

**风险**：静态 `probe` 在 #1965（缺失目标授权静默无效）场景下会报 `tier=base-container`；若 QAQH 把 probe 当证明，就重演 P0-8。行为探针必须覆盖“缺失目标/嵌套只读”等实际策略形状。

### 2.2 B2 准入顺序

- **MXC 原语**：无业务语义。ProcessContainer 只对已提交请求做 OS 级强制；它不知道命令文本、敏感路径、会话授权或风险分类。
- **满足度**：❌ 完全不替代。
- **QAQH 必须保留**：审计 B2 全部——顺序固定为“自管理/受保护路径 → 敏感路径 → 高危分类（删除/下载/代码执行/环境转储）→ 能力证明 → 自动放行”；分类器对无法正向判定的命令只能返回 `Unclassified`；Windows 非 POSIX 分类器只生成风险文案，不参与放行。`Unclassified` 自动放行仅在持有 B1 证明且本次调用实际被 MXC 沙箱接走时成立；否则转审批。准入层输出应是“已授权执行决策 + 沙箱规格”，MXC 策略生成器只消费这个决策，不反向影响准入结论。
- **证据**：审计 §10 B2、ADR①；MXC 无对应 API。
- **风险**：把 `probe()`/`available_backends()` 的结果写成 `Unclassified` 放行条件，或因为“MXC 默认 deny”而删减敏感路径/高危检查，都是 P0-1/P0-2 复发。

### 2.3 B3 包装进程与沙箱内命令的环境分离

- **MXC 原语（🔎📄）**：
  - Rust 进程内路径没有 `bwrap`/helper 包装进程；`BaseContainerRunner::spawn_base` 调 `build_child_env_block(request)`，显式构造 Unicode 环境块传给 `CreateProcessW`。
  - `request.env == None` → `create_default_env_entries()`：`CreateEnvironmentBlock(GetCurrentProcess() token, false)` 得到**用户 profile 默认块**（源码注释：“clean default user profile block (never the wxc-exec process's own variables)”）。它不是 QAQH 进程被修改后的 env，但也不是 QAQH 的最小环境；含用户级变量/PATH。
  - `Some(supplied)` 且 `inherit_default_env=true` → `build_inherited_entries`：默认块 + supplied，supplied 胜（大小写不敏感匹配）。`Some(supplied)` 且 false → `build_explicit_entries`：**只用 supplied，MXC 不加任何东西**（即使空）。
  - ProcessContainer 要求环境块含 `SYSTEMROOT` 与 `LOCALAPPDATA`，缺失（包括 `[]`）**启动前拒绝**；PSEC 可能把 `LOCALAPPDATA` 换成容器 profile 路径（`schema.md:523-533`）。`encode_env_block` 按大写排序但**不按大小写去重**。
  - `ExecutionRequest.env` 在 typed `ContainerRequest.environment: Option<Vec<(String,String)>>`；`inherit_default_environment: Option<bool>`。
- **MXC 原语**：🟡 有“完全替换”的显式 env 机制和结构化启动拒绝，可作为沙箱内命令环境的执行载体；不提供 QAQH 的两类型模型/白名单/去重规则。
- **QAQH 必须保留**：
  1. B3 的两个不同类型（包装进程 env vs 沙箱内命令 env）继续存在。进程内 MXC 路径没有包装进程，因此只构造沙箱内 env；若走外部 `wxc-exec`（PTY 备选）或 QAQH helper，则包装进程 env 仍由固定白名单单独生成，调用方 env 只能进入 `ContainerRequest.environment`（沙箱内），且不得通过包装进程环境注入。
  2. 策略生成器**始终** `environment: Some(vec![...])` 且 `inherit_default_environment: Some(false)`，绝不传 `None`/`Some(empty)` 给 PSEC（空会被拒；`None` 会带回用户 profile 默认块）。最小集合至少含 `SYSTEMROOT`、`LOCALAPPDATA`、`COMSPEC`、`PATHEXT`、`PATH`（受控值）、`TEMP`/`TMP`（指向 QAQH 每会话 scratch 且该 scratch 进入 `readwritePaths`）、`USERPROFILE`/`HOME`（如仍采用 scratch-home 设计；PoC 验证工具可用性）。修 P2-4：大小写无关去重、后写胜出，单测固定；`LD_*`/`BASH_ENV`/`NODE_OPTIONS`/`QAQH_SANDBOX_EXEC` 等不得透传（Windows 上重点 `PATH`、`PATHEXT`、`COMSPEC`、`PROMPT`、`PSModulePath` 等可被用于劫持）。
  3. `TEMP`/`HOME` 的 scratch 目录必须同时出现在 MXC `readwritePaths`，否则进程写临时文件被拒（与新默认 profile `LOCALAPPDATA` 的交互需 PoC）。
  4. Linux bwrap 的 `--clearenv`/绝对路径/独立 argv 构造仍属包 C，不因 MXC 改变。
- **证据**：`base_container_runner.rs:104-143,925-935`；`environment.rs:42-137`；`docs/schema.md:506-538`；typed 字段 `types.md:123-145`。
- **风险**：默认块来自用户 profile 的注册表环境（可能含用户级 token/代理/路径），不等于 QAQH 控制的最小集合；`inherit=true` 会把它们带进沙箱。显式 env 不去重会导致 Windows 环境块大小写重复键行为不确定，破坏“后写胜出”。

### 2.4 B4 受保护路径单一来源

**MXC 原语（📄🔎🧪）**

- 三个列表：`readwritePaths`（读写，目录及后代，**卷根不级联**）、`readonlyPaths`（只读）、`deniedPaths`（完全拒绝访问；读/列举也拒绝）。`docs/schema.md:543-606`、`docs/backends/process-container/filesystem.md:15-30`、`docs/containment-policy/1.0.0/policy.md:57-59`。
- Windows 必须绝对路径；相对路径（含 `C:secret.txt`、`\secret.txt`）在 runner 与 probe 都拒绝（`base_container_runner.rs:549-585`；`schema.md:579-585`）。
- 优先级：
  - 同一路径同时在 readwrite 与 denied → **denied**；同时 readwrite+readonly → readonly；readonly+denied → denied；readwrite+enumerate → enumerate（`config_parser.rs:1144-1212`；`types.md:263-276`）。
  - **父 denied 下被显式授予的更具体子路径仍可读写/只读**：“An explicitly granted readwrite child of a denied parent remains readable and writable… Denying a parent does not cancel a more specific child grant.”（`schema.md:595-605`；上游矩阵 `denied-parent-readonly-child` 期望 `rw-deny\denied\ro\seed.txt` 可读，`:159-166`）。
  - `readwrite-parent-readonly-child`（RW 父 + RO 子）：上游矩阵期望子目录内可读、写/删被拒（`:152-158`）。**这回答了“MXC 能否表达只读覆盖”：按上游回归意图可以（只读子路径可收窄 RW 父）**，但见下方开放缺陷。
  - 显式 `deniedPaths` 覆盖 `ALL_APPLICATION_PACKAGES` 组授予的访问（`filesystem.md:20-25`）。
- 缺失路径：Windows `normalize_filesystem_paths_with` 对三个列表的缺失路径只打 `WARNING ... does not exist on the host; the backend may fail at mount time`，仍原样下发 PSEC（`config_parser.rs:1208-1224`；`base_container_helpers.rs:63` 把 `denied_paths` 放进 `fs_deny`）。上游 e2e 配置期望缺失 `.git` 在 RW 根下不可创建（`processcontainer_git_denied_missing.json`）、大小写变体 `.GiT` 也不可创建（`..._casevariation.json`）、已有 `.git/config` 不可写但父目录可写（`..._existing.json`）。**但**：上游矩阵的 `absent-targets-under-readonly-parent` 用例期望“只读父下授权的新文件/新目录可创建”（`:206-212`），而公开 issue #1965 报告该用例语义在 26100/26200/26300 上**静默无效**（grants 不生效、请求不报错），仅 28000/pre 上通过。即：在 26H2 上，**`readonlyPaths` 指向尚不存在路径不会起保护作用；`readwritePaths` 指向尚不存在目标也不会生效**。`deniedPaths` 对缺失目标的语义有上游配置用例支持（父目录必须存在），但本机未跑。
- 重解析点：上游矩阵 `reparse-points-to-unlisted-targets` 期望 RW 目录内指向未列出目标的 junction 读取被拒（`:213-220`）；这是 MXC/PSEC 自带的路径解析检查，比旧 ProjFS 回调安全模型强，但 QAQH 仍需 B5 自己拒绝畸形策略路径。
- 默认服务调用拒绝：`PSE_SUPPORT_FS_DENY` 不广告时任何带 `deniedPaths` 的请求由 `can_backend_service_request` 返回 `DeniedPathsUnsupported`，runner/probe 均拒（`base_container_runner.rs:466-470,536-538`；`base_container_runner.rs:4188-4360` 测试）；`ProbeFacts.base_container_supports_deny_paths` 可读。

**满足度**：🟡 部分满足（原语覆盖“只读覆盖、deny 优先（同路径/对组授权）、缺失路径占位、子路径再授权语义”的设计意图，但存在开放缺陷，且必须由 QAQH 生成不触发弱点的策略）。

**QAQHarness 必须保留/实现**

1. **单一清单**（B4 要求）：新 `qaqh-sandbox/src/protected_paths.rs`（不依赖 MXC 类型，Linux/Windows 共同编译），至少含 `.git`（整体，或至少 config/hooks/HEAD/refs/info）、`.qaqh/`（含 skills、信任文件）、`qaqh.db`、`trusted_folders.json`、`workspace-hook-trust-v1.json`、`sessions_dir()`。**清单生成完全不看 `exists()`**；`exists()` 只能出现在投影阶段且只能让保护更强（缺失 → denied/占位），不能导致“不保护”。
2. **策略投影（🔮 建议规则）**：
   - 对每个受保护路径 P（规范化后）：若 P 在任一会授予可写性的根内（工作区/`trusted_dirs`/`writable_roots`/`writable_files`/scratch）：
     - P **存在**且业务需要读（如 `.git`）：放 `readonly_paths`（只读覆盖）；P 不存在：**不能只放 `readonly_paths`**（#1965 静默无效）。优先放 `denied_paths`（上游缺失 `.git` 用例支持其拦住创建；需 PoC 确认父目录存在时有效）；若希望 `.git` 创建后仍可读，可预创建空占位目录再放 `readonly_paths`（B4 的“precreate 占位”），但创建空 `.git` 可能改变工具行为，须评审。
     - 若 P 是“即使存在也不允许读”的凭据/受保护目录（`.ssh`、浏览器配置、凭据目录、`qaqh.db` 等）：直接 `denied_paths`。
   - **授权过滤**（必须，安全关键）：任何 `readwrite_paths`/`readonly_paths`/`writable_files`/scratch 授权都不得等于或位于某个受保护/deny 路径之下（否则更具体子授权会重新放行：`schema.md:600-605`、矩阵 `denied-parent-readonly-child`）。同理，`denied_paths` 不得成为任何授权路径的祖先（若必须 deny 一个父目录，就不能同时授予其子目录）。
   - 显式 deny 凭据目录：`%USERPROFILE%\.ssh`、浏览器配置目录（Chrome/Edge/Firefox profile）、Windows 凭据目录（`%APPDATA%\Microsoft\Credentials`、`%LOCALAPPDATA%\Microsoft\Credentials`、`%APPDATA%\Microsoft\Protect`、`%USERPROFILE%\.aws`、`.kube`、`.docker` 等由 QAQH 单一凭据清单维护）——仅当这些路径存在才放 `denied_paths`（缺失路径不会被授予，且容器无法创建它们）；存在时显式 deny 覆盖 `ALL_APPLICATION_PACKAGES` 隐式授权。**不要**因为“它们不在授权列表里”就假设绝对不可读（见 R8）。
   - 所有列表用 B5 验证过的绝对路径；去重/大小写不敏感归并；对 `readwritePaths` 的卷根不做级联假设（`schema.md:651-666`）。
   - **改名绕过规避（针对 #1822）**：最稳妥的范围是只允许“直接位于可写根之下的受保护路径”为只读（`.git`/`.qaqh` 在 workspace 根下；Windows 拒绝改名授权根本身），且策略生成器拒绝任何“受保护路径的祖先目录位于可写根内”的嵌套形态（例如 `<ws>/pkg/.git`、`writable_roots` 含 workspace 子目录同时保护其下路径、或可写根是 workspace 祖先）。若产品必须支持嵌套仓库保护，则需把该形态列为**硬失败候选**，等待上游 #1822 修复或改用 `deniedPaths` 整目录拒绝（牺牲 git 读）。PoC 必须按 #1822 复现改名链并确认根级 `.git` 本身是否可被改名/删除。
3. **单一来源与 Linux 共用**：Linux 的 `--ro-bind`/`--tmpfs`（包 C）与 Windows MXC 投影都从同一 `protected_paths.rs` 派生；投影差异封装在各自后端，不允许在 Linux/MXC 模块里各自硬编码 `.git`/`.qaqh` 字面量（B12 守卫）。
4. 严禁使用 MXC 的 `available_tools_policy` / `user_profile_policy` / `temporary_files_policy` 作为 QAQH 的授权来源：`available_tools_policy` 在找到 `pwsh.exe` 时会给 `PSReadLine` 历史目录读写（`api.md:75-84`）；`temporary_files_policy` 会给宿主 TEMP 读写（共享临时目录）；`user_profile_policy` 会给 `%LOCALAPPDATA%\Programs\*` 只读（`policy.rs:458-489,496-...`）。QAQH 只用自己配置声明的工具链只读目录 + 自己创建的每会话 scratch 可写目录。

**风险**：除 R1/R2/R3/R8 外，#1995 表明只要对卷根授了 `readonlyPaths`，被 deny 目录自身的属性仍可读（内容仍拒）；因此不要在策略里加卷根只读授权（除非 #1109 类“用户目录下 workspace 需卷根只读才能正常解析”在本机成立——届时需要在可用性与信息泄露间权衡并记录）。PoC 必测普通用户目录下的工作区是否需要卷根授权。

### 2.5 B5 路径规范化 fail-closed

- **MXC 原语**：仅对策略路径检查绝对性（拒绝相对路径，含盘符相对/根相对；`base_container_runner.rs:549-585`）；`..` 段拒绝只写在 bwrap/LXC（`schema.md:553-557`）；Windows 不承诺 `.`/`..`/8.3 短名/`\\.\`/`\\?\GLOBALROOT`/ADS(`:`)/盘符相对路径的拒绝或规范化。MXC 的访问时路径匹配（见 #1822）不能替代 QAQH 规划期规范化。
- **满足度**：❌ 不替代。
- **QAQH 必须保留**：B5 全部——`.``..`、8.3 短名、`\\.\`、`\\?\GLOBALROOT`、ADS、盘符相对路径一律返回 `Err`（不尝试修正）；包含关系只按组件比较，禁止字符串前缀；`paths` 为空集合 = 不在范围内；解析 `Unresolved` 唯一结果是拒绝执行（禁止回退 inplace）。实现落点从 `win/nt.rs` 迁到新的跨平台/Windows 共用模块（建议 `qaqh-sandbox/src/path_policy.rs` 或 `mxc/paths.rs`），并成为策略生成器、`workspace_rel`、`writable_files` 归类、`trusted_dirs` 过滤的唯一入口。
- **证据**：`schema.md:553-557,579-585`；`base_container_runner.rs:549-585`；审计 P0-7/P1-13/B5。
- **风险**：删除 `qaqh-sandbox/src/win/**` 时把 `nt.rs` 一起当旧原语删掉，P0-7 立刻回归；策略路径由字符串拼接产生而不经过新 newtype = 绕过 B5。

### 2.6 B6 回滚与提交分离

- **MXC 原语**：**没有** overlay/COW/快照/diff/写回 API。ProcessContainer 只有 create-and-run 的 `run`/`spawn`/`spawn_extended`；容器内写直接落在宿主授权路径。1.0.0 的 `provision/start/exec/stop/deprovision` **只支持 IsolationSession 与 WSLc**（`docs/containment-policy/1.0.0/policy.md:156-170`；`docs/container-lifecycle.md:48-70`）。`FilesystemPolicy.clear_policy_on_exit`（`types.md:263-276`；`policy.rs:541`）在 typed 生命周期路径被拒绝（`state_aware_sdk.rs:409-418`），一次性路径映射为 `lifecycle.preservePolicy = !clear`（`policy/exact/v1_0.rs:300-306`）——只是**策略生命周期**，不是文件回滚。`IsolationSession` 是另一 Windows 会话/用户（且不能限网、Preview API），`WSLc` 是 Linux 容器，都不是 QAQH 工作区事务写回。
- **满足度**：❌ 不提供。采纳 MXC ⇒ B6 的 `discard`/`merge` 机制无对象可作用。
- **如果用它替代 ProjFS redirect 会失去什么**：
  1. 会话内写入立即可见（包括半成品、失败命令的部分写入）；没有“只有正常退出+显式确认才落盘”；
  2. 没有 kill/超时/panic/Drop 时自动丢弃；
  3. 没有 `turn.diff()`/`overlay_diff`/`skipped_deletions`/删除需确认（ADR-0004）这些产品语义与审计事件；
  4. 旧 P1-8（Drop 也 merge）、P0-6（merge 沿 junction/symlink/硬链接逃逸）、P2-3/P2-9/P1-10（ProjFS 回调 panic/时间常量/吞错）随代码删除而**消失**（不是修复后保留）。
- **还能否保留 ProjFS？** MXC BaseContainer 进程读 ProjFS 虚拟根时，冷嵌套文件在祖先占位符未物化时返回 ENOENT（ENOENT 而非访问拒绝），26300.10251 / SDK 1.2.0 复现、issue #1994 OPEN（2026-12-13）。这直接说明“保留 ProjFS 视图 + MXC 进程”在本机同一 26300 分支上存在互操作缺陷；即使修好，#1822 类改名绕过与 ProjFS 自身 P0-6 修复仍需叠加。🔮 **不建议在采纳 MXC 的同时保留 QAQH ProjFS 层**。
- **建议**：若采纳 MXC ⇒ 同一窗口物理删除 `win/projfs.rs`、`win/redirect.rs`、`SbxInteractiveSession.turn/merge`、`redirect_guard.rs` 及相应测试/事件/审计字段；在 ADR 中明确记录被否决的“保留 ProjFS 回滚”方案及理由（MXC 无 COW；#1994 互操作失败；零双后端的复杂度）。B6 的条款改写为“不存在 merge；所有写入实时生效；UI/文档不得再承诺回滚”。
- **风险/决策点**：这是产品语义取舍，不是纯技术。如果所有者认为“沙箱写入可回滚/异常退出自动丢弃”是硬产品需求 → MXC（v1.3.0）单独**不满足 B6**，结论应为“否决”或“等 MXC 提供 overlay/COW/state-aware writeback 后再议”。若所有者接受“MXC 沙箱=写隔离而非事务”，则本项不构成硬失败，但必须写入 ADR 并由所有者签批。

### 2.7 B7 授权最小化

- **MXC 原语**：只有 per-request 的 `NetworkPolicy` / `FilesystemPolicy` 等；没有会话、审批、用户勾选、前缀授权概念。每次 `run/spawn` 都重新给完整策略（天然满足“开网只作用于本次进程”，但策略由 QAQH 生成）。
- **满足度**：❌ 不替代。
- **QAQH 必须保留**：B7 全部——会话授权粒度只到“命令前缀”或“具体路径”，删除 `allow_escalated_exec`/`allow_write` 类整类布尔；批准动作不得隐式修改 `NetworkPolicy`，开网只来自审批界面显式独立勾选；写 `trusted_dirs`/`writable_roots` 前过 B4 清单；交互会话携带自身提权等级，`write_stdin` 按目标会话等级审批。
- **MXC 映射（🔮）**：
  - 默认/未勾选开网 → `NetworkPolicy { egress: Some(NetworkEgressPolicy{ default: Some(Deny), allow: None, deny: None }), ingress: Some(NetworkIngressPolicy{ default: Some(Deny), host_loopback: Some(Deny) }), runtime_config: None }`；不要传 `runtime_config.network_proxy`（proxy 模式要求 `ingress.default=allow` → 授予双向 `privateNetworkClientServer`；identity-less proxy 还会打开双向 host-loopback，`networking.md:82-182`）。
  - 用户显式勾选“本次允许访问外网” → `egress.default = Allow`、`ingress.default = Deny`、`hostLoopback = Deny`（对应能力矩阵仅 `internetClient`，`networking.md:43-48`）；若产品还要允许局域网，必须单独选项并明示会授予双向 `privateNetworkClientServer`（ProcessContainer 无法“私网出站允许、入站拒绝”，`networking.md:37-41,296-300`）。
  - `capabilities` 永远传空 `Vec::new()`；网络能力只由上面的 `NetworkPolicy` 推导，绝不让用户/模型输入进 `capabilities` 字符串。
- **风险**：若把“会话授权”实现成把 `NetworkAction::Allow` 写入会话状态并在后续请求自动复用，就重演 P0-9；应保持“每次请求重新由显式本次勾选/许可的会话范围推导”。

### 2.8 B8 Windows AppContainer 接通（MXC ProcessContainer 替代后的真实能力）

**生产后端的重新定义**：Windows 上线沙箱 = **MXC `Containment::ProcessContainer`（PSEC BaseContainer，AppContainer 血统的 OS 强制）**，由 `mxc-sdk = "=1.3.0"`（`default-features = false`）在 QAQH 进程内创建；不再有 `WindowsToken`/`WindowsRedirect`/自研 AppContainer。Windows 上 `SandboxBackend::Auto` 只解析到 MXC ProcessContainer；解析失败/不可用 → fail-closed 转审批。

**能力集**

- 默认无 capability；`NetworkPolicy` 决定是否 `internetClient`/`privateNetworkClientServer`/`networkLoopback`（`networking.md:20-57`）。默认全 deny；loopback 默认 deny → 与所有者 ④-b 一致（不做 `CheckNetIsolation`）。
- `egress.default=allow` 只带 `internetClient`；`ingress.default=allow` 才带 `privateNetworkClientServer`（双向）；host loopback 单独 `ingress.hostLoopback`。不提供主机名/DNS 规则（数值 CIDR/端口），不提供 L7 检查（`networking.md:266-279`）——QAQH 的“开网”= 允许外网 egress，不做域名白名单；如未来需要域名级策略不在 v1。
- `leastPrivilege` 被 ProcessContainer 拒绝（`base_container_runner.rs:487-490`；`docs/learning-mode.md:157-163`）→ 与 ④-c“v1 不用 LPAC”一致，但 QAQH 不应把它当作“已启用 LPAC”。

**读隔离**

- 显式 `readonlyPaths`/`readwritePaths` 之外，只有系统基线与 `ALL_APPLICATION_PACKAGES` 隐式组授权的目录可读（`filesystem.md`）；用户目录（`%USERPROFILE%` 下自定义文件）默认不可读。**但隐式组授权不可由“不在我们的授权列表”推断为零**：对敏感目录（`.ssh`、浏览器配置、凭据目录）必须显式放 `deniedPaths`，利用“显式 deny 优先于组授权”（`filesystem.md:20-25`）。
- 工作区、配置声明的工具链只读目录、每会话 scratch 可写目录通过显式列表授权；凭据目录永不授予，且尽量显式 deny。

**ACL 生命周期**

- PSEC 不改宿主 DACL：`probe.rs:20` 注释“native PSEC never augments DACLs”；`needs_dacl_augmentation` 在可服务时恒 `Some(false)`（`probe.rs:119`）；`policy.md:44` “`fallback.allowDaclMutation` accepted for compatibility and ignored. Windows ProcessContainer uses native PSEC only.” 源码中 `SetNamedSecurityInfoW` 等仅用于 MXC 自管的受保护捕获目录（`filesystem_security.rs`），不用于用户工作区授权。
- ⇒ QAQH 的 `win/acl.rs`、`sidstore` ledger、`revoke_ace`、启动自愈回收、ADR⑤“ledger 必须选接线”全部**随旧后端退役**：MXC 路径不存在需要回收的宿主 ACE（策略生命周期由 OS/容器对象持有）。ADR⑤ 需改写为“采纳 MXC ⇒ 不再有宿主 ACL 台账；原决策被取代”。仍要保留的诚实声明：应验证本机 MXC 没有遗留 ACL 改动（PoC 可对比快照）。

**UI/桌面隔离**

- `UiPolicy{disable:true, clipboard:None, allow_input_injection:false}` 默认全拒（`types.md:897-912`）；`disable=true` 映射为 Win32k 系统调用禁用（不能建窗/GDI/`NtUser*`/`NtGdi*`）+ Job UI 限制（`schema.md:677-686`）；`processContainer.ui` 有 `isolation: Container|Desktop|Handles|Atoms`、`desktopSystemControl`、`systemSettings`、`ime`。旧 `win/desktop.rs` 私有桌面被替代；不再有 QAQH 自己创建的 HDESK 生命周期。
- ⚠️ `docs/backends/process-container/UIPolicy_Schema.md` 头部仍标 “Status: Draft — for review”，但 1.0.0 稳定策略已包含 `ui` 段并在 ProcessContainer 实现（`policy.md:116-121`；`schema.md:668-699`）；以稳定策略与 PoC 为准。UI 限制的 build 门控见 `ProbeFacts.ui_capabilities`。
- Win32k 禁用对常见 CLI 工具链的影响未验证（R9）；PoC 必须实测 cargo/node/git/python 是否仍可运行，若不可用需评估是否允许 `ui.disable=false`（削弱桌面隔离，需 ADR；默认不建议）。

**进程树**

- Job Object 在 root 创建为 suspended 后立即 assign，再 resume；`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`（`base_container_runner.rs` 注释与 `job_object.rs:241`）；root 的所有后代（root 入 Job 之后创建的）都在 Job 内；未设置 `BREAKAWAY_OK`/`SILENT_BREAKAWAY_OK`（`job_object.rs` 仅 `KILL_ON_JOB_CLOSE`，🔎 已 grep）。timeout/kill/kill_for_timeout/wait/Drop 调 `TerminateJobObject` 并 poll job accounting 最多 5 秒（`JOB_EMPTY_WAIT_TIMEOUT = 5s`，`job_object.rs:113,371-430`）；未排空或查询失败只写宿主 stderr 警告（**非 SDK 结构化 warning**）；随后 wait/Drop 等 root 句柄无期限（除非 TerminateJobObject 失败）。`try_wait` 只看 root，不杀后代。没有 job handle/后代计数 API。
- ⇒ H1 的“树能被终止”有原语，但“能确认全排空/无孤儿”不成立。QAQH 不能把 `TimedOut` 当已退出，也不能声称“已回收全部子进程”；PoC 决定实际残留概率。若需更强保证，只能另做独立验证或接受风险（见 R5）。

**不可用时**

- 与其他后端零回退：`BackendUnavailable`/`PolicyValidation`/`UnsupportedContainment` → 本次不进入沙箱，所有执行（含普通命令）转**逐条提权审批**；审批视图必须标注“此命令将在沙箱外运行”（与审计 §10 B8 loopback 决策同款文案）。禁止回退到自研后端/仅写隔离/ProjFS/无沙箱重试。只有用户显式批准后才可在沙箱外执行（这是“转审批”，不是自动回退）。

**缺口（MXC 不提供，需记录不改）**

- 注册表策略：无字段（`mxc-facts` §0/§5 与本节一致）；不宣称注册表隔离。
- 资源上限：只有 `process.timeout`；无 CPU 时间/内存/进程数/磁盘配额（`types.md:123-145` `ContainerRequest.timeout_ms`；`types.md:982-1000` `ProcessContainerConfig` 无资源字段；Job 只配 UI limits + kill-on-close）。旧后端也没有，不构成回退；记为后续能力（上游 feature request #1498 OPEN）。
- 长驻资源泄漏：#1486/#1487/#1840 OPEN（R6）。

### 2.9 B9 FFI 边界

- 删除 `qaqh-sandbox/src/win/**` 后，QAQH 不再拥有 token/ACL/Desktop/Job/ProjFS 的 `extern "system"` 回调和裸 Win32 句柄封装；B9 原文的 `catch_unwind`、RAII 句柄类型、变长结构检查随代码一起消失。这块风险**转移**给 MXC（以 MIT crate 形式链接进 QAQH 进程，执行大量 `unsafe` Win32/PSEC FFI）。
- 仍需守 B9 的 QAQH 代码：保留下来的 ConPTY 封装（`crate::pty` 若走外部 executor 方案）、preflight 探针 helper（若用 Win32 起监听/读文件）、`qaqh-sandbox-exec` Linux 路径不受影响。
- **不新增** QAQH 侧提供给 MXC 的 `extern "system"` 回调；不用 MXC 的 `dev` raw JSON/FFI。升级 MXC 时把上游 CHANGELOG/安全修复纳入评审；在威胁模型里明确“MXC 是 TCB 一部分”。

### 2.10 B10 诚实度

**状态机（🔮 建议，全部以 `EnforcementProof` 为唯一权威）**

| 状态 | 触发 | UI 语义 |
|---|---|---|
| `未自检` (`Idle`) | 进程启动后尚未完成自检；**查询状态不得偷偷启动自检**（现 `preflight::status()` 在 Idle 时会调用 `start(false)`，需改） | 灰色“未自检”；不得显示“已实测”；`Unclassified` 转审批 |
| `自检中` (`Running`) | 后台/显式自检运行中 | 进度；仍不得显示已实测；`Unclassified` 转审批 |
| `已实测` (`Verified`) | 持有完整证明，三维度均 `Verified` | 分别列出“读：已实测 / 写：已实测 / 网：已实测”；`Unclassified` 可按 ADR① 放行（见 B1/B2 条件） |
| `失败` (`Failed`) | 静态 probe 失败、自检探针启动失败/正对照失败、真实启动返回后端/策略错误、线程启动失败（不得 `.ok()` 吞掉） | 红色；显示 `ErrorCode`/`native_code`/`remediation` 的脱敏投影；所有执行转审批 |
| `降级` (`Degraded{missing}`) | 证明只覆盖部分维度（例如网无法建立负向测试、capture 不可用导致某项未验） | 列出缺失维度；即使写/读已实测，也必须显示“网：未实测”；`Unclassified` 是否放行按更保守策略（建议仅三维全验才放行） |

**MXC 信号 → 状态/文案映射**

| MXC 信号 | 归类 | QAQH 处理 |
|---|---|---|
| `platform_support().is_supported == false` / `reason` | 后端不可用（自检失败） | `Failed`；展示 reason；转审批。`is_supported == true` **不等于** ProcessContainer 可用（可能只是其他后端），不能作为实测 |
| `probe()`：`tier == None` / `error.is_some()` / 所需 `ProbeFacts` 为 false | 静态前置失败 | `Failed`；展示 `error`、缺失事实名；不跑行为探针、不签发证明 |
| `probe()` 成功 | 仅“可进入行为自检” | `Running` 继续；绝不显示已实测 |
| 行为探针正/负对照全部符合 | 签发维度证明 | 三维全过才 `Verified`；否则 `Degraded`/`Failed` |
| `ErrorCode::BackendUnavailable` / `UnsupportedContainment` | 后端不可用/containment 不支持 | 本次不进入沙箱 → 转审批；证明失效→`Failed`；UI 明确“未在沙箱中运行” |
| `ErrorCode::MalformedRequest` / `PolicyValidation` | 请求/策略被 MXC 拒绝（未创建容器） | 内部缺陷或策略不支持；记录脱敏 `Error`（code/message/operation/native_code/remediation/`details` 摘要）；转审批；证明失效→`Failed`。**绝不因为被拒就重试无沙箱** |
| `ErrorCode::BackendError` | 后端启动/运行失败 | `Failed`；不得伪装成命令退出码；转审批 |
| `ErrorCode::{MalformedId,StaleId,NotProvisioned,NotStarted,AlreadyStarted,AlreadyStopped}`、`UnsupportedPhase` | 生命周期/ID 错误 | QAQH 不走 typed 生命周期（ProcessContainer 只 create-and-run）；若出现即编程错误，记 `Failed` |
| `Ok(ExecutionResult{outcome: Exited(code), warnings, ...})` | 根进程已退出 | 正常结果；`warnings` 原样进入审计（脱敏），安全类 warning 触发 `Failed`/告警 |
| `WaitResult::TimedOut` | 等待超时；launch 已请求 Job 终止并 poll ≤5s | 输出 `timed_out=true`；文案“已超时，已请求终止进程树（回收未确认）”；不得写“已终止全部子进程”；若后续无法确认，审计记录 `unknown_drain`。**不要**依赖 SDK `warnings` 判断 drain，因为失败只在宿主 stderr |
| `MxcProcess::kill()`/Drop 失败（io::Error） | 结束失败 | 审计为 `termination_failed`；不能声称已清理 |
| `warnings()` 含 permissive/audit 安全告警 | 策略被放宽（不应发生于产品路径） | 立即 `Failed` 并阻止自动放行；高优先级告警（B12 守卫应让它不可达） |
| `output_metadata.capture_denials`：`Some(ok)` | 运行后拒绝报告 | 审计 `denials_captured`，`denied_resources_truncated` 透传；`Some(error)` 记 `denials_capture_failed`（不影响已发生的隔离，但 UI 需说明拒绝明细不可得） |
| `Error::Display` / `Debug` | 不完整/脱敏细节 | 记录时用结构化字段并脱敏路径/秘密；不要只存 `Display` |

**UI/协议必须改的点**：`qaqh-protocol` 的 `SandboxPreflightReportView` 目前只有 `filesystem_write_enforced` / `network_isolation_enforced` 两个 bool 与 `effective_backend`（`core/crates/qaqh-protocol/src/config.rs:376-403`）；B10 要求增加**读维度**与降级缺失列表，并让 UI（`desktop/crates/qaqh-gpui-shell/src/sandbox_ui.rs:266-295` 现为“写隔离：已实测/未生效”“网络隔离：已启用/未启用”）只投影证明状态。这是 Ringing V3 契约变更，需按协议冻结流程；不能在 UI 里用 MXC 布尔值拼文案。

### 2.11 B11 代码规模

- 新增代码全部独立成模块：
  - `core/crates/qaqh-sandbox/src/protected_paths.rs`（跨平台单一清单）
  - `core/crates/qaqh-sandbox/src/mxc/{mod.rs,policy.rs,proof.rs,preflight.rs,error.rs,exec.rs}`（`#[cfg(windows)]`）
  - `core/crates/qaqh-tools/src/process/exec/mxc_exec.rs`、`mxc_session.rs`（新）
- 对 `B11` 管制文件只允许薄接线（≤10 行）：`preflight.rs`（委托 `mxc::preflight`；删除旧 Windows 探针步骤后可净减）、`authorization.rs`/`execution.rs`（把 `cached_write_isolation_verified().unwrap_or(...)` 改为 `cached_proof()` 查询）、`audit/v2.rs`（新增枚举/字段若必须，放子模块并在大文件 ≤10 行接线）。`permission.rs`、`command_class.rs` 不因 MXC 增长；`projfs.rs` 整文件删除（885 行）。
- `Cargo.toml`：`qaqh-sandbox` 的 Windows target 依赖增加 `mxc-sdk = { version = "=1.3.0", default-features = false, optional = true }`，`host` feature 启用 `dep:mxc-sdk`；不得启用 `wslc`/`isolation_session`/`microvm`/`hyperlight`/`isosession-new`/`test-support`。

### 2.12 B12 CI 守卫汇总（重写版）

**保留/更新旧守卫**

| 守卫 | 新条件 |
|---|---|
| fail-open | `qaqh-sandbox/src` 生产代码中 `unwrap_or(true)` = 0；新增：`cached_proof` 的返回值不得被 `unwrap_or*` 消费（`rg 'cached_proof\(\).*unwrap_or'` = 0）；`is_ok_and(|\|_\| true)` 之类对后端可用性的默认真也不允许 |
| 整类授权 | `allow_escalated_exec` / `allow_write` 布尔字段 = 0（准入层包 A 负责） |
| 受保护清单 | 受保护路径字面量（`.git`、`.qaqh`、`qaqh.db`、`trusted_folders.json`、`workspace-hook-trust-v1.json`）只出现在 `protected_paths.rs` 的单一常量表（出现次数 = 1 个模块；测试可豁免） |
| 大文件 | B11 文件净行数 ≤ 基线；`projfs.rs` 删除后不得新增近阈值文件 |
| Drop 提交 | 若 ProjFS 删除则 `impl Drop` 里 `merge(` = 0 自然成立；保留守卫并新增“生产代码无 `turn.merge`/`settle_after_exit`” |
| 裸包装程序 | `"bwrap"` 裸字面量 = 0（包 C）；外部 `wxc-exec` 若被采用只能以启动时解析缓存的绝对路径出现（同 B3 规则） |
| 自研 Windows 后端处决 | `WindowsToken`、`WindowsRedirect`、`win::token`、`win::acl`、`win::projfs`、`win::redirect`、`win::sidstore`、`win::appcontainer`、`win::desktop`、`win::spawn`、`sbx_bypass`、`SbxInteractiveSession`、`redirect_guard`、`AppContainer` 标识符在生产代码 = 0（升级审计 §11.4 的“Token 后端处决”） |
| 无回退 | 测试固定：`probe` 失败/`probe.tier==None`/`spawn` 返回 `BackendUnavailable`/`PolicyValidation` 时，Windows 沙箱执行路径**只有**“拒绝/转审批”一个出口；不存在任何无沙箱的自动重试；不存在对旧后端的引用 |

**新增 MXC 专项守卫（🔮 建议）**

| 守卫 | 条件（生产代码，测试可 `#[cfg(test)]` 豁免） |
|---|---|
| 单一 MXC 门面 | 仅 `qaqh-sandbox/src/mxc/**`（及 `qaqh-tools` 的薄适配模块）可 `use mxc_sdk`；`rg 'mxc_sdk'` 命中文件 ∈ 白名单；`mxc_sdk` 只出现在 `[target.'cfg(windows)'.dependencies]` 且 `default-features = false`、精确 `=1.3.0` |
| 禁放宽开关 | `CaptureDenialsMode::Allow`、`permissiveLearningMode`、`"--audit"`、`learning_mode: true`、`capture_denials`（若产品不启用捕获）、`ProcessContainerConfig { .. }` 字面量中任何非默认放宽字段 = 0；`v1::dev`/`experimental`/`isosession` 等 = 0 |
| 仅显式后端 | `Containment::ProcessContainer` 只能由 `mxc::policy` 构造；`Containment::Process`、`Containment::IsolationSession`、`Containment::Wslc`、`Containment::Bubblewrap`、`Containment::Lxc`、`Containment::Seatbelt` = 0（禁止“默认 intent”带来的解析漂移） |
| 网络能力单源 | 字面量 `internetClient`、`privateNetworkClientServer`、`networkLoopback` 只出现在 `mxc::policy::network`（count=1 模块）；`capabilities: Vec::new()` 固定空；`NetworkAction::Allow` 只出现在同一网络映射函数；`runtime_config`/`network_proxy`/`allowed_proxy_peer` = 0 |
| 环境不裸奔 | 策略生成器中 `environment: None`、`inherit_default_environment: Some(true)`、`inherit_default_environment: None` = 0；`environment: Some(...)`、`inherit_default_environment: Some(false)` 必须出现；单测固定大小写无关去重后写胜 |
| 策略路径已规范化 | 所有 `readwrite_paths`/`readonly_paths`/`denied_paths` 的值只能来自 `VerifiedAbsPath`（newtype 私有构造，仅 `path_policy` 规范化函数可产）；字面量原始字符串不得直接进入列表 |
| 只用 detailed wait | 生产代码禁止 `MxcProcess::wait(`、`wait_with_output(`、`try_wait(`（非 detailed）；必须 `wait_detailed`/`wait_with_output_detailed`/`try_wait_detailed`，保留结构化 `ErrorCode` |
| 禁 Inherit/PTY 误用 | `SpawnStdio::Inherit`、`spawn_with_pty`、`MxcPtyProcess` 在生产代码 = 0（除非 ADR 批准外部 helper 方案且只在新模块出现）；`take_native_stdio` = 0（doc(hidden)） |
| 禁辅助授权器 | `available_tools_policy`、`user_profile_policy`、`temporary_files_policy` = 0 |
| 禁宿主 ACL 残留 | `SetNamedSecurityInfo`/`SetEntriesInAcl`/`icacls` 等出现在 `qaqh-sandbox/src` 生产代码 = 0（旧 `win/acl.rs` 删除后） |
| 遥测发布检查 | 发布 CI 构建环境 `MXC_TELEMETRY_COMPONENT_PATH=""`（或在 `.cargo/config.toml [env]` 固定空值并由 CI 断言）；CI 检查 release 产物不引用/不加载 `mxc_telemetry.dll`（或由所有者签批隐私披露后显式豁免此条并写 ADR）；安装包附 MXC MIT 许可 |
| 依赖锁定/特性 | `Cargo.lock` 中 `mxc-sdk == 1.3.0`；`cargo tree` 断言未启用 `wslc`/`isolation_session`/`microvm`/`hyperlight`；非 Windows target 的 `qaqh-sandbox` 依赖树不含 `mxc-sdk`（目标条件依赖） |
| 证明不泄构造 | 编译期测试/`trybuild`：外部模块无法构造 `EnforcementProof`；`EnforcementProof` 不实现 `Default`/`Deserialize`；`#[serde(skip)]` 等不适用 |

所有守卫须按宪法第 12 条给红→绿证据（先故意违规一次变红，再修复/删除变绿）。旧 `Token 后端处决` 守卫的“删除前红”证据可作为新守卫“自研 Windows 标识符 = 0”的红灯基线。

---

## 3. S3 集成形态深挖

### 3.1 纯 async 可行性（宪法 §6）

| 问题 | 结论 | 证据 |
|---|---|---|
| Rust SDK 是 async 吗？ | **不是，全部同步阻塞**。`run/spawn/spawn_with_pty/spawn_with_extended_options/provision/start/...` 都是 `pub fn`（非 `async fn`）；官方：“Rust execution is synchronous. .NET and Node also expose asynchronous operations.” | 📄 `docs/api-reference/README.md:63`；`docs/container-lifecycle.md:37`；`docs/api-reference/rust/v1/api.md:63-416` |
| 能放进 `spawn_blocking` 吗？ | **能**。`MxcProcess { inner: Box<dyn SandboxProcess> }`，trait `SandboxProcess: Send` ⇒ `MxcProcess: Send`；`take_stdin -> Option<Box<dyn Write + Send>>`、`take_stdout/stderr -> Option<Box<dyn Read + Send>>`。`spawn()` 本身只是创建进程/句柄后返回，真正的阻塞在 `wait*`/读流/写流；均可在专用阻塞线程运行。 | 🔎 `sandbox_process.rs:149`；`sandbox.rs:263-457`；`types.md:313-357` |
| QAQH 现有执行模型是否已兼容？ | **是**。`ExecCommandTool::run`、`WriteStdinTool::run` 都包在 `qaqh_tool_core::v2::spawn_blocking_tool`（内部 `tokio::task::spawn_blocking`）；`direct.rs`/`pty_exec.rs`/`sbx_bypass.rs` 本身就是同步代码。MXC 调用直接替换 `sbx_bypass::sbx_exec` 的阻塞体即可。 | 🏠 `qaqh-tools/src/process/v2.rs:104,143`；`qaqh-tool-core/src/v2/spec.rs:18-34` |
| 会不会碰中央同步 `Mutex<AgentRegistry>`？ | 不会。MXC 适配层只需 `SandboxSpec`/策略/输出回调，不接触 engine 的 `AgentRegistry`。`qaqh-sandbox` 现有 preflight 用 `Mutex<SandboxPreflightReport>`，新证明状态用不可变 `Arc` + `OnceLock`/短锁，不跨 await 持锁；异步侧用 `spawn_blocking` + `tokio::sync::mpsc/oneshot` 收进度/结果。 | 🔮 设计；🏠 现有 `qaqh-sandbox/src/preflight.rs:62,201-260` |
| 取消/超时如何做？ | MXC `process.timeout`（毫秒）可在请求里设；宿主侧取消（QAQH `cancel: AtomicBool`）通过控制任务轮询/调用 `MxcProcess::kill()`；不要在 async 线程直接阻塞 `wait`。`kill()`/timeout 的回收限制见 B6/B10。 | 🔎 `types.md:313-357`；📄 process-termination.md |
| 流式输出？ | `spawn` 后 `take_stdout/take_stderr` 是普通阻塞 `Read` 管道（独立）；可在专用阻塞线程泵到现有 `PipePump`/`ExecProgressSender`/Ringing `Replaceable` 流。`MergedPipes`（ProcessContainer 支持）把 stdout/stderr 合一个管道（`take_stdout()` 读，`take_stderr()` 为 `None`），但会丢失流区分；建议保留分开管道 + QAQH 侧各自泵。`wait_with_output` 在内部起两个读线程并发捕获，适合非流式。 | 🔎 `sandbox.rs:313-457,460-520`；`types.md:792-818` |
| 错误保真？ | 用 `wait_detailed`/`wait_with_output_detailed`/`try_wait_detailed`；老的 `wait()`/`wait_with_output()` 只给 message-only `io::Error`，会丢 `ErrorCode/native_code/operation/remediation/details`。CI 守卫禁用非 detailed 版本。 | 🔎 `sandbox.rs:401-457`；`mxc-sdk/README.md` “detailed wait methods” 段 |
| 预检/自检线程？ | MXC 同步调用放在 QAQH 自建命名线程；`std::thread::Builder::spawn(...).ok()` 吞错必须改为把失败写入状态机（现状 P0-8 问题之一）。自检结果用 `oneshot`/`watch` 通知 async 侧；`probe()` 与行为探针都在同一阻塞工作线程完成。 | 🏠 `preflight.rs:249-259`；🔮 |

**结论**：纯 async 集成**可行且低成本**——不是因为 MXC 异步，而是因为 QAQH 已经把命令执行放在 blocking 线程池；适配层保持同步、在边界用 `spawn_blocking`。不碰 `Mutex<AgentRegistry>`。

### 3.2 PTY 与原始字节直通

- **Rust typed `spawn_with_pty`**：`spawn_pty_runner` 的 `match` 只分派 `IsolationSession`、`Bubblewrap`、`Lxc`、`Seatbelt`；其他后端（含 ProcessContainer）返回 `UnsupportedContainment`（“the mxc engine does not yet support PTY spawning for the 'processcontainer' backend”）。`MxcPtyProcess` 虽公开，ProcessContainer 不可达。`docs/api-reference/rust/v1/api.md:24-30` 也写 “Create-and-run PTY support covers IsolationSession, Bubblewrap, LXC, and Seatbelt direct execution.” 🔎📄
- **.NET**：`SpawnWithPty` 对 ProcessContainer 启动前拒绝（process-termination.md 明确）。**Node**：workaround 是 `node-pty` 启动外部 `wxc-exec.exe --config-env`，请求 JSON 走环境变量 `MXC_CONFIG_BASE64`；返回 `wxc-exec` 退出码，`wait().timedOut` 对 executor 超时不置真（process-termination.md；`sdk/node/src/bindings/process-container-pty.ts:154-215`）。这是 Node 专属实现，Rust 不能直接用。
- **`SpawnStdio::Inherit` 的真相**：`BaseContainerRunner` 中 `let pipe_mode = capture || !std::io::stdout().is_terminal() || !std::io::stderr().is_terminal();`（`base_container_runner.rs:761-763`）。`Inherit` 时 `capture=false`：若 QAQH 进程自身 stdout/stderr 不是终端（守护进程常态）→ 仍走 `pipe_mode` 的“passthrough”，把**本进程的** `GetStdHandle(STD_INPUT/OUTPUT/ERROR_HANDLE)` 当子进程 stdio（`:857-878`），不是把调用方传入的 ConPTY 句柄交给 MXC；若本进程是终端 → `pipe_mode=false`，子进程继承父 console（`:668-671` 注释），也不是“每会话一个 ConPTY”。MXC 不分配 PTY，`Inherit` 没有句柄参数。
- **与 QAQH 现状对比**：Windows 上启用沙箱的交互式 exec session 走 `spawn_sbx_interactive`，返回 `std::fs::File` 的 stdin/stdout/stderr（`SbxInteractiveSession`，`ProcessControl::Sbx`），本来就是**管道而非 ConPTY**；非沙箱/`prepare_pty_launch` 的 tty 路径才用 `crate::pty::spawn_pty`。因此：
  - MXC `spawn`（pipes）+ `take_stdin/out/err` 可**保持现有 Windows 沙箱交互会话能力**（管道会话、可写 stdin、流式输出），不是回退。
  - 若目标包含“沙箱内真正 ConPTY、VT 序列/窗口尺寸/控制台信号、原始 PTY 字节直喂终端”（Ringing 初心）：Rust 进程内 MXC 目前**做不到**。
- **可选路线（🔮，需 PoC）**

| 路线 | 做法 | 优点 | 代价/风险 |
|---|---|---|---|
| A（推荐 v1） | MXC `spawn` 管道 stdio；沙箱交互会话继续 QAQH 自有的非 PTY 流式会话模型（与现状一致）；PTY 交互继续仅用于非沙箱/提权会话 | 最少代码、零额外进程；满足当前沙箱会话语义 | 沙箱内 `isatty=false`，全屏 TUI/需要 console 的程序降级；Ringing 的“原始 PTY 字节”只对非沙箱 PTY 会话成立，文档需诚实 |
| B（外部 executor） | QAQH 自建 ConPTY，把 `wxc-exec.exe`（v1.3.0 配套）作为 ConPTY 子进程起；请求 JSON 用 `MXC_CONFIG_BASE64` 环境变量传入（Node 同款）；`wxc-exec` 的 stdio 即 ConPTY，PSEC 子进程继承 | 现成受支持模式（Node 在用）；保持沙箱+PTY | 需分发额外 ~13 MB 的可执行（全 feature 12.75 MiB；需校验签名/版本与 mxc-sdk 一致）；wrapper 进程是沙箱外启动器（需 B3 环境分离/绝对路径）；退出码混合了 executor 失败与命令退出码，超时语义需自解析；遥测/许可随二进制 |
| C（自有 helper + Inherit） | QAQH 启动一个自有 helper 进程，其 stdin/stdout/stderr 绑定每会话 ConPTY；helper 内调 MXC `spawn_with_extended_options(Inherit)`，让 PSEC 子进程继承 helper 的 ConPTY 句柄 | 不依赖 Node/wxc-exec；请求策略仍在 QAQH 代码 | helper 也要打包/签名且必须在沙箱外被信任执行；多一层进程/退出码/超时/回收；`Inherit` 仍受 `is_terminal()` 判定影响（helper 的 stdout 是 ConPTY → 终端，走 console-sharing 分支），未验证 PSEC 子进程在 ConPTY 下是否正常（PoC） |
| D（不推荐） | 保留自研 ConPTY + Job/桌面沙箱或把 tty 路径留作裸跑 | — | 与“零双后端”冲突；裸跑 P0-8 |

**PoC 必验**：① Rust `spawn_with_pty` on ProcessContainer 返回 `UnsupportedContainment`；② `spawn` 管道会话 stdin/stdout/stderr 可用、Ctrl-C 语义（管道无 console 信号，需写 stdin/终止）；③ 若选 B/C：ConPTY 下运行 `cmd.exe`/PowerShell、resize、Ctrl-C、原始 VT 字节无改写、退出码/超时、且内部文件写隔离真实生效（防“executor 没进沙箱”）；④ `SpawnStdio::MergedPipes` 是否适合 QAQH 输出合并。

### 3.3 依赖体积与 8 GiB 构建影响（定性）

- `mxc-sdk 1.3.0` Windows 默认 feature 的闭包：`mxc-facts` 估算 **≈203 个 crate**（lock 解析上界；含 `tokio full`、`windows 0.62.2`（QAQH 已有 0.62.2 但 feature 集更大）、`native-tls`/`schannel`、`ureq`、`flatbuffers`、`tracelogging`、`widestring`、`cidr`、`winreg`、`cc` 构建依赖等）；其中不少与 QAQH 已有依赖版本重叠/可统一，但仍有可观新增。
- 源码：crates.io 包 7.8 MB 压缩 / 17.4 MB 解压 / 828 文件（含 4.65 MB WSL SDK nupkg 与 telemetry DLL 等未启用资产）；Rust 源码约 24.8 万行（本报告统计 `src/mxc-sdk/src` 不含测试）。只在 Windows 目标编译，Linux CI 不受影响（target 条件依赖）。
- 二进制：默认 feature 静态链接进 QAQH 可执行体；官方全 feature `wxc-exec.exe` 12.75 MiB 可作量级参考，QAQH 增量预计 ~10 MiB 量级（未构建实测）。
- 8 GiB 宿主机：协议要求 `-j1`、不 `--release`、先持唯一锁。冷编译数百 crate（其中 `windows` 大 crate）预计**数十分钟**、`target/` 数 GB、峰值内存偏高（-j1 下大概率可过但慢）；建议只在 CI 或充足时间盒内做；本 lane 未编译。现有锁/内存纪律必须继续。
- 构建脚本：默认 feature 不下载、不跑 bindgen（预生成绑定）；`cc` 编版本资源；Windows release 构建 `build_mxc_telemetry.rs:38-64` 会在 `PROFILE=release` 且 env 未设时选中包内签名 `mxc_telemetry.dll` 路由遥测——**必须在 release 构建设 `MXC_TELEMETRY_COMPONENT_PATH=""`**（debug 默认不路由）。
- 依赖许可：MXC MIT；传递依赖（native-tls/OpenSSL 等）许可需在打包前复核（未审）。
- 版本漂移：`mxc-sdk` 从 1.0.0 到 1.3.0 约 2.5 个月；1.0.1 改过 loopback 可达性、1.3.0 改过遥测行为/Node PTY 环境变量传参；虽 v1 承诺 semver，行为默认值仍可能变 ⇒ 精确 `=1.3.0` + 锁文件 + 升级时重跑本报告相关 PoC 与 preflight 对抗日。

---

## 4. S5 可观测性深挖

### 4.1 MXC 能拿到的通道

| 通道 | 结构化？ | 时机 | 用途 | 限制 |
|---|---|---|---|---|
| `Error{code, message, operation, native_code, remediation, details}` | 是（`details` JSON） | 启动/等待失败 | 区分后端不可用/策略被拒/内部错误/运行失败；`details` 可含 Windows ProcessContainer 结构化策略失败项（`PolicyFailures`：format_version/results[]/failure_class/reason/action/resource_kind/value_kind/flags/requested_value/required_value/resource，`policy_failures.rs:29-119`） | `message` 可能含路径，需脱敏；`Display` 省略 details；`Debug` 只脱敏 details；非 exhaustive |
| `warnings: Vec<String>` | 否（自由文本） | `MxcProcess::warnings()`/`ExecutionResult.warnings` | permissive 安全警告、不可承接的网络规则、部分清理失败 | drain 警告**不在** SDK warnings（只进宿主 stderr，best-effort）；不能用“warnings 为空”证明无降级 |
| `WaitResult::{Exited(i32),TimedOut}`/`try_wait_detailed` | 半结构化 | 结束/轮询 | 退出码/超时 | `TimedOut` ≠ 树已退出；`Exited` 只代表 root signaled（不保证 drain 零活跃）；`try_wait` 只返回 `Some(code)` |
| `captureDenials`（block） | 是 | **运行结束后** | 拒绝明细（文件/网络/capability/ui）、截断标志、ETL 路径 | 需 `native_capture_available`（否则启动前 `BackendUnavailable`）；要显式在策略里开（`capture_denials: Some(CaptureDenials{mode: Block,..})`）；最多 10,000 唯一拒绝/1,000,000 ETW 事件，超限 `deniedResourcesTruncated=true`；`denied_resources_truncated` 必须透传；ETL 保留 ≥7 天可能被删；`retainEtl` 需终止等待，丢弃进程句柄会删内部 trace；`mode:Allow` 必须禁用；网络明细在 legacy access-only trace 中不存在；capture+直接 egress 会临时加 `internetClient`（仍由 WFP 表决定放行） |
| 本地 JSONL 诊断（`mxc.PolicyHash`、`mxc.ProcessExited` 等） | 是 | 实时到文件/管道 | 策略哈希、后端归因 | 仅 executor/`--log-file`/命名管道；Rust 公共 API 未发现挂载；**不纳入设计依赖**（除非上游提供 API） |
| Windows Required 遥测 | 是（发 Microsoft） | 自动 | 非本地可观测 | 隐私风险；必须由构建环境去路由（或所有者签批披露） |

### 4.2 映射到审计 v2（`qaqh.audit/v2`）

现状（🏠）：`AuditKind::{ToolIntent, ToolCall, ToolRejected}`、`TerminalState::{Rejected, Skipped{cause_call_id}, Succeeded, Failed{stage,code}, Cancelled, Indeterminate{reason}}`，记录链式 hash（`core/crates/qaqh-tools/src/workspace/audit/v2.rs:35-42,208-252`）；大文件受 B11 管制。

**建议（🔮）**：不把 MXC 文本直接塞进 `reason`；新增独立子模块 `workspace/audit/sandbox.rs`（新文件，不增 `v2.rs` 行数），并在 `AuditKind` 加一个 `SandboxEvent` 变体（大文件内 ≤10 行接线），记录类型化 payload：

```text
SandboxEvent {
  kind: ProofIssued | ProofFailed | ProofInvalidated | ProofDegraded
      | LaunchRejected | LaunchFailed | RunStarted | RunExited | RunTimedOut
      | TerminateRequested | DenialReport | Warning,
  backend: "mxc_processcontainer",
  mxc_version: "1.3.0",
  error: Option<{ code: ErrorCode-as-str, operation, native_code, retryable: false, remediation_hash }>,
  exit_code: Option<i32>,
  timed_out: bool,
  tree_drain: Unknown,                    // 永不写 "confirmed"（SDK 无该信号）
  denials: Option<{ total: usize, truncated: bool, etl_kept: bool }>,
  warning_kinds: Vec<Security|Operational>, // 由白名单映射，不透传原始文本到结构化字段
  correlation: { tool_call_id, session_id, turn_id, policy_template_hash, proof_id }
}
```

- 详细 `denials[]` 大列表可外置到现有大输出/blob 引用（Ringing 大输出外置原则），审计只存摘要与引用路径；如必须内联，先按现有 `redact_text` 对 `resource` 脱敏，再限制条数，并保留 `deniedResourcesTruncated` 标志。
- 既有 `ToolRejected`/`TerminalState::Failed{stage,code}` 仍由准入层/工具层写；S5 的 MXC 事件是执行后的补充事实，不替代准入审计。`cause_call_id` 关联由 `tool_call_id` 承担。
- 审计事件中的 `operation/native_code` 来自 MXC `Error`，不要只存 `Display`。
- `captureDenials` 默认关闭还是开启？建议：产品默认不启用（避免强制 `native_capture_available`、避免 capture 带来的额外能力/性能/ETL 留存副作用与崩溃面）；提供显式“诊断/取证”开关，只在 `mode: Block` 下启用；若宿主不支持，明确报“拒绝捕获不可用”，不静默关。

### 4.3 映射到审批视图（View-Ready）与拒绝通知

- **执行前审批视图**（仍由 QAQH 准入层生成）：展示 `EnforcementProof` 状态（未自检/自检中/已实测各维度/失败/降级缺失维度）、本次策略摘要（可写根、只读工具链目录、受保护路径只读或拒绝、网络=Deny/Allow、是否在沙箱外）、证据来源（本机行为自检时间/策略模板哈希）。MXC 的 `ProbeFacts`（如 `ui_capabilities`）只能在“自检详情”里展示，不能直接作为“已实测”标题。
- **拒绝通知**：MXC **没有**实时“违规→回调宿主审批”的 hook；拒绝在执行中以 OS `ACCESS_DENIED` 体现，审批只能在执行前做（B2/B7 保留）。运行后的拒绝明细仅在启用 `captureDenials(Block)` 且 `native_capture_available` 时可得；未启用时 QAQH 只能沿用现有启发式（退出码+stderr access denied 文本）给提示，并应在文案中不声称“精确列出所有被拒访问”。`deniedResourcesTruncated=true` 必须原样显示“明细已截断”。
- **结构化拒绝类别**（来自 capture 报告）：`resourceType=file|network|capability|ui|other`、`accessType=read|write|execute|unknown`；`capability` 资源如 `internetClient` 可提示“需要开网审批”；`network` 资源为数值端点（`tcp://ip:port`，`pid=0`，非主机名）；`filetime` 为十进制字符串。
- **降级/未知**：SDK 拿不到 drain 结果，审批/结果视图对超时只显示“已超时，回收未确认”；`warnings` 文本不直接展示给模型/前端原样（需分类与脱敏）。

---

## 5. 集成架构草图（🔮 若采纳）

```text
┌─────────────────────────────────────────────────────────────────────────────┐
│ qaqh-tools 执行入口（现有阻塞模型）                                             │
│  exec_command → spawn_blocking_tool ───────────────┐                          │
│  write_stdin  → spawn_blocking_tool                │                         │
│  exec_session(manager) / pty_exec                  ▼                         │
│  ┌──────────────────────────────────────────────────────────────────────┐   │
│  │ 准入/授权层（包 A，QAQH 完全自留；MXC 不参与）                           │   │
│  │  B2 固定顺序：受保护/敏感路径 → 高危分类 → 能力证明 → 自动放行             │   │
│  │  B7 会话授权（前缀/具体路径）、开网显式独立勾选、write_stdin 分级审批        │   │
│  │  生产 SandboxSpec{enabled, backend=WindowsProcessContainer, ...}        │   │
│  └───────────────┬──────────────────────────────────────────────────────┘   │
│                  │ 仅消费 Option<&EnforcementProof>（B1）                     │
└──────────────────┼──────────────────────────────────────────────────────────┘
                   ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│ qaqh-sandbox（新模块，Windows #[cfg]；std 同步）                              │
│  protected_paths.rs  ← 唯一跨平台受保护清单（B4/B5 单一来源）                  │
│  path_policy.rs      ← 新规范化（拒绝 . .. 8.3 ADS \\.\ GLOBALROOT…）         │
│  mxc::policy         ← 唯一策略生成/闭包（SandboxSpec + 清单 + 显式网络许可）   │
│        → 密封 MxcLaunchPlan{ ContainerRequest（仅此模块可构造/消费） }         │
│  mxc::error          ← ErrorCode/details → QAQH 类型化错误（脱敏）             │
│  mxc::proof          ← EnforcementProof（私有字段/私有构造；按值/只读引用）     │
│  mxc::preflight      ← 静态 probe(模板) + 进程内 v1::run 行为探针 → 状态机      │
│  mxc::exec           ← spawn(MxcProcess) / run_blocking / session（pipes）     │
│        │ 进程内调用 mxc-sdk =1.3.0（default-features=false，仅 Windows）       │
│        ▼                                                                     │
│  mxc_sdk::v1::{probe, run, spawn}  ──►  PSEC / BaseContainer (OS 强制)        │
│        │ 管道字节 / 退出码 / WaitResult / Error / warnings / 可选 denials      │
└────────┼────────────────────────────────────────────────────────────────────┘
         ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│ 结果投影与留痕（QAQH 自留）                                                    │
│  qaqh-tools ExecOutput / ExecProgressSender / Ringing V3 流式事件            │
│  workspace/audit/sandbox.rs → qaqh.audit/v2（SandboxEvent，脱敏、截断标志）    │
│  qaqh-protocol 审批视图 + 沙箱状态视图（读/写/网维度 + 失败/降级原因）          │
│  UI 只投影 EnforcementProof 状态；超时文案“回收未确认”                          │
└─────────────────────────────────────────────────────────────────────────────┘

失败路径（唯一）：probe 失败 / 自检失败 / Mxc Err / 证明缺失
   → 本次不进入沙箱 → 逐条提权审批（显式“沙箱外运行”）→ 用户拒绝则终止
   → 无旧后端回退、无 ProjFS 回退、无裸跑重试
```

**关键设计约束**

1. **策略生成器是唯一能命名 `mxc_sdk` 类型的地方**（`mxc::policy` + `mxc::exec` + `mxc::preflight`）；`ContainerRequest` 从不在其他模块出现；`MxcLaunchPlan` 私有字段，由准入后携带的 `SandboxSpec` 一次性生成。
2. **证明与策略解耦**：证明证明“这套模板形状在本机当前进程下能强制”；每次真实请求仍需通过 `probe`/启动失败路径（不重试裸跑）；策略模板 hash 与证明绑定。
3. **线程模型**：exec 前阻塞工作线程（现有 `spawn_blocking`）内完成 `probe`（可缓存的静态事实）+ `spawn`；`MxcProcess` 归阻塞工作线程所有；stdout/stderr 各起阻塞读线程 → `tokio::sync::mpsc` → 现有 progress/Ringing；stdin 由阻塞写线程消费 channel；取消→`kill()`（需 &mut，经控制 channel 发给拥有者）；wait 在拥有者线程；全程不跨 await 持有同步锁。
4. **会话模型**：`SbxInteractiveSession` 替换为 `MxcSession`（持有 `MxcProcess` + stdin writer + 读线程 join/取消），`ProcessControl::Mxc(...)`；`Drop` 只做终止/清理（`kill` 请求），不做任何“提交”；会话关闭后无 merge。
5. **证据层**：`mxc::preflight` 自检不依赖用户工作区真实 `.git`（用自建探针根目录），避免在用户目录创建/修改东西；生产策略仍需对实际路径的 `deniedPaths` 做启动前校验；若某类目标路径形态无法安全自检（例如缺失路径），仍以静态 `ProbeFacts` + 单元/集成对抗日兜底，并在状态中标明。
6. **Linux**：`protected_paths.rs` 同时服务包 C；MXC Bubblewrap 链路是否替换自研由 S4 Linux 实测另裁（`mxc-facts` 建议实测前保持自研）。

---

## 6. 旧 Windows 后端删除清单（若采纳；零双后端，同一窗口）

> 依据审计 §11.4 与宪法第 2/3 条：MXC 验收通过后物理删除，不留兼容层、不留 fallback。以下行号/行数为当前 worktree（`dd83a078`）实测，供 PR 预算。

### 6.1 整文件删除

| 路径（`core/crates/qaqh-sandbox/` 或 `core/crates/qaqh-tools/` 下） | 行数 | 能力去向 |
|---|---:|---|
| `qaqh-sandbox/src/win/mod.rs` 及整个 `win/**`：`token.rs`(274)、`acl.rs`(753)、`desktop.rs`(87)、`spawn.rs`(427)、`projfs.rs`(885)、`redirect.rs`(262)、`policy.rs`(245)、`sid.rs`(105)、`sidstore.rs`(174)、`appcontainer.rs`(148)、`capability.rs`(26)、`env.rs`(31)、`events.rs`(77)、`console.rs`(59)、`feedback.rs`(164)、`acceptance.rs`(302)、`nt.rs`(169) | ~4,100 | 读写/网络/UI/Job → MXC ProcessContainer；DACL/Token/Desktop/ProjFS/ledger → 不再需要；**`nt.rs` 路径规范化逻辑必须先在 `path_policy.rs` 重建并收紧（B5），不是删除需求** |
| `qaqh-sandbox/src/sbx_map.rs` | 164 | 策略映射 → `mxc/policy.rs`（新）；旧 `WindowsToken/WindowsRedirect` 解析删除 |
| `qaqh-tools/src/process/exec/sbx_bypass.rs` | 807 | `sbx_exec` → `mxc_exec.rs`（新）；`SbxInteractiveSession` → `mxc_session.rs`（新，管道会话） |
| `qaqh-tools/src/process/exec/redirect_guard.rs` | 46 | 随 ProjFS turn 删除 |
| `qaqh-sandbox/tests/integration.rs` 中的 Windows 模块：`appcontainer.rs`(238)、`escape_probe.rs`(85)、`hardening.rs`(463)、`projfs.rs`(262)、`redirect.rs`(329)、`registry.rs`(123)、`spike.rs`(31)、`probe-src/probe.rs`(207) | ~1,738 | 改为 S6 的“策略 → MXC 行为”集成反证套件（新文件），旧原语单测随代码删除（审计 §11.5） |
| `qaqh-tools/src/process/exec/tests.rs` 中 `sbx_bypass_*` 等 Windows 专用用例（如 `:1493`） | 部分 | 删除并迁移为 MXC 适配器单测；不要继续往 2061 行大测试文件追加 |

### 6.2 部分改写/删除能力

| 位置 | 处理 |
|---|---|
| `qaqh-config/src/policy.rs:147-162` `SandboxBackend` | 删除 `WindowsToken`、`WindowsRedirect`（不加 serde alias/兼容变体；持久化配置里的旧值将反序列化失败 = fail-closed，ADR 记迁移说明）；新增唯一显式变体（建议 `WindowsProcessContainer`）或仅保留 `Auto` 在 Windows 解析到 MXC；`NetworkPolicy` 保留。 |
| `qaqh-sandbox/src/capability.rs:80-120` Windows 分支 | 删除 `cached_write_isolation_verified().unwrap_or(true)`、ProjFS/Token 选择；`SandboxCapabilities{backend, filesystem_write_isolation, network_isolation, ...}` 改为由 `EnforcementProof`/自检状态派生（`write`/`read`/`network` 维度）；不要用 MXC `is_supported` 直接填 bool。 |
| `qaqh-sandbox/src/preflight.rs` | 保留 `SandboxPreflightState/Report` 外形与 V3 转发入口，内部改为薄委托 `mxc::preflight`；删除 `execute_windows_preflight`、旧 Windows 步骤、`CACHED_WRITE_ISOLATION`；`status()` 不得自动 start；线程 spawn `.ok()` 必须写失败状态；新逻辑 ≤10 行接线（B11）。 |
| `qaqh-sandbox/src/lib.rs` Windows 分支（`wrap_command`/`prepare_pty_launch`/`exec_backend_enforces_write_isolation`/`filesystem_and_network_isolation_enforced`） | 删除 Token/Redirect/ProjFS 分支；`wrap_command` 不再适用于 Windows 沙箱（MXC 不包装 `Command`），改为显式 MXC 执行入口；`prepare_pty_launch` Windows 沙箱分支删除（MXC 走 `mxc::exec`）；`helper_main` 保留 Linux 路径；`qaqh-sandbox-exec` 继续服务 Linux。 |
| `qaqh-sandbox/src/lib.rs` `SandboxDenialReason`/`classify_denial`/`record_denial_if_any`（`:521-620`） | 脱敏工具 `redact_text` 可保留；拒绝原因从旧 `win::feedback` 文案迁移为 MXC 结构化 `Error`/denials + 现有启发式；`record_denial_if_any` 的 `WindowsToken` 硬编码（P3-3）随删除消失。 |
| `qaqh-sandbox/Cargo.toml` Windows 依赖 | `windows` crate 大幅缩减（移除 `Win32_Storage_ProjectedFileSystem`、`Win32_System_StationsAndDesktops`、`Win32_System_JobObjects`、`Win32_System_Registry`、`Win32_Security_Isolation` 等仅旧后端使用的 feature；保留/按需新增 `mxc-sdk` Windows 依赖）；`hex` 仅 ledger 用可移除；确认 `libc`/`landlock` Linux 依赖不变。 |
| `qaqh-tools/src/process/exec/direct.rs`（703 行）`sbx_exec` 分派（:99） | Windows 分支改为调用 `mxc_exec`；保持 ≤10 行接线（新逻辑在新文件）。非 Windows 路径不动。 |
| `qaqh-tools/src/process/exec/pty_exec.rs`（321 行）与 `exec_session/manager.rs` `ProcessControl::Sbx` | 沙箱 PTY 路径不得再裸跑；Windows `spec.enabled` 时一律走 MXC 管道会话（或 ADR 批准的 ConPTY+外部 executor 路线）；未授予沙箱的提权会话维持现有非沙箱 PTY。 |
| `qaqh-tools/src/process/exec_session/tool.rs`（:222 `prepare_pty_launch`） | 沙箱分支替换为 MXC 会话请求；参数/环境仍由 QAQH B3 层生成。 |
| `qaqh-core/src/v3_bridge/config_account/sandbox.rs`、`qaqh-protocol/src/config.rs:376-403`、`desktop/.../sandbox_ui.rs:266-295` | 证明状态/读维度/降级列表的协议与 UI 投影更新（B10）；不能只保留两个 bool。 |
| `qaqh-sandbox/src/protocol.rs`（10 行）/Linux helper | 保留（包 C 仍用）；不属 Windows 删除。 |

### 6.3 MXC 后端“接住”的能力对照

| 旧能力 | 接住者 | 备注 |
|---|---|---|
| restricted token / cap SID 写隔离 | PSEC 文件系统策略（readwrite/readonly/deny） | 不再改 DACL；无 ledger/自愈 |
| AppContainer（半成品）读写网能力 | ProcessContainer（PSEC） | 不再有 `win/appcontainer.rs`；LPAC v1 仍不用 |
| 私有 Desktop（`HDESK`） | `ui.disable=true`（Win32k 禁用）+ Job UI limits；可选 `processContainer.ui.isolation=Desktop` 等 | 不是同名机制，但覆盖“逃逸桌面/窗口站/剪贴板/注入”的攻击面；PoC 做 S6 反证 |
| Job 终止树 | MXC 内部 Job（KILL_ON_JOB_CLOSE + TerminateJobObject） | 无句柄暴露；drain 未确认见 R5 |
| ProjFS redirect 写回/discard/merge | **无人接住**（有意失去） | 见 B6；#1994 说明不能简单保留 |
| ACL ledger/启动自愈 | 不再需要 | ADR⑤ 改写；旧磁盘残留可不读（零兼容） |
| `win/feedback.rs` 友好拒绝文案 | MXC `Error` + 可选 `captureDenials` 报告 + QAQH 新映射 | 不直接暴露原始 `message` 中未脱敏路径 |
| 仅写隔离模式 / 无后端回退 | **禁止**；不可用即 fail-closed 转审批 | 与审计 ④-a/B8 一致 |
| ConPTY（原本 Windows 沙箱就没有） | Rust 进程内 MXC 也没有；沙箱会话保持 pipes | 需要真 ConPTY 时走外部 helper/executor（B3 环境分离、B12 裸路径守卫仍适用） |

---

## 7. 硬失败项候选与 mxc-poc 必验清单

### 7.1 硬失败候选（任一成立 ⇒ 不建议采纳 MXC，回退审计原包 D 自研路线并按否决留痕）

| ID | 判定条件（本机实测） | 对应边界 | 证据/现状 | 若成立的处置 |
|---|---|---|---|---|
| H-1 | 本机 `probe(Some(&生产模板))` 不返回 `tier=Some("base-container")`/`error.is_some()`/`base_container_supports_deny_paths=false`，或 `v1::run` 连 `cmd /c echo MXC_OK` 都无法在计时常数内正常退出 | S2/S3/B1/B8 | 文档达标（26300.10253 ≥ 26300.9550）；非预期 | 否决（系统门槛/PSEC 不满足） |
| H-2 | **容器内子进程启动失败**（`cmd /c cmd /c echo` 或 `cmd /c cargo --version` 返回 Access denied），且无可用环境/策略修正 | S6/B8 | 公开 #1950 OPEN（v1.2.0/26300.9818）；v1.3.0 未提修复 | 否决（无法跑开发工具）；等上游修复后重评 |
| H-3 | 根级受保护路径（现有或缺失的 `.git`/`.qaqh`）在“RW 工作区 + readonly/denied 覆盖”下可被写入/删除/改名/重建，或缺失目标只能用 `deniedPaths` 也拦不住，或必须 deny 整目录导致 `git status/diff/log` 不可用且所有者不接受 | B4（P0 相关） | 上游矩阵期望安全；#1965 缺失 grants 无效；#1822 改名绕过；我们的 PoC 未跑 | 否决，或所有者明确接受“`.git` 完全不可读/功能受限”的降级方案并写 ADR（不建议） |
| H-4 | 超时/kill/Drop 后子孙进程实际存活并持续运行（枚举到残留）且无法在 QAQH 侧可靠收敛；或 `TimedOut` 后根/子进程卡住到不可接受时长 | B6/H1/S2 | 文档：TerminateJobObject + ≤5s poll，无确认；#1486/#1487/#1840 泄漏 | 视为不满足 H1（P0 相邻）；否决或要求上游修复/提供可确认 API |
| H-5 | 默认 deny 网络下仍能连宿主 loopback 或外网；或默认策略下能读预置在未授权用户目录/显式 deny 目录的 canary；或写工作区外/受保护 canary 成功 | B4/B8/B10/S2 | 文档声称阻止；PoC 必须负向实证（#1965 类静默无效是前例） | 硬失败：拒绝采纳（P0 级） |
| H-6 | 启动被拒/策略不支持时 MXC 仍以无沙箱/弱化策略执行（静默降级），或 QAQH 只能在适配层自行发现（没有结构化 Err） | B1/B12 | 文档/源码声称启动前拒绝；未实测 | 硬失败：否决 |
| H-7 | 所有者认定“异常退出自动丢弃/merge 提交”是必须保留的产品语义，同时不接受保留 ProjFS 层的高风险 | B6 | MXC 无 COW；#1994 | 不采纳（当前形态），记录 MXC 缺 overlay/writeback |
| H-8 | 工具链（cargo/node/git/python/asyncio/pnpm/MSBuild 中产品承诺支持者）在 `ui.disable=true` + 默认 deny 网络下普遍无法运行，且无合理的策略放宽（不能以关闭读/写/网隔离换可用性） | S6/B8 | #1949/#1706/#1061/#1261（部分已关闭/取决于版本） | 不满足上线可用性：暂缓/否决，待上游或产品缩窄承诺（如只支持特定工具链） |

### 7.2 `mxc-poc` 必验清单（在 `mxc-facts` §11.1 之上的边界增量；按优先级）

> 所有测试用 crates.io `mxc-sdk = "=1.3.0"` 默认 feature、debug profile、独立 target、`MXC_TELEMETRY_COMPONENT_PATH=""`、持主机锁 `-j1`；不要构建 MXC 仓库全量。每条记录：完整策略 JSON、`probe` 输出、exit code、stdout/stderr、`Error` 字段、宿主侧文件/进程核对结果。

**P0（阻断级，决定可否继续）**

1. **H-1/H-2 冒烟 + 子进程链**：`v1::run(cmd /c echo MXC_OK)`；`cmd /c C:\Windows\System32\cmd.exe /c echo CHILD_OK`；`cmd /c cargo --version`、`cmd /c node --version`、`cmd /c git --version`（用真实绝对路径 + 最小 env）。记录是否 Access denied；同时导出 `probe` 全部 `ProbeFacts` 与 `available_backends`。
2. **B4 受保护路径矩阵（真实工作区布局，用户目录下）**：
   - 工作区 `C:\Users\<user>\probe-ws`（验证用户 profile 路径是否需要卷根只读；#1109）与 `C:\temp\probe-ws` 各一套。
   - 现有 `.git/config`、`.git/hooks/` 存在：
     - 配置 A：RW=ws，RO=`ws\.git` → 写 `config`/`hooks\pre-commit`、删/改名 `.git`、改名 `.git` 为 `.git-old` 后重建、在 `ws\sub` 下放 `sub\.git` 并尝试改名 `sub`（复现 #1822）；
     - 配置 B：RW=ws，denied=`ws\.git` → 读 `.git/config`（预期拒绝）、写、删、改名 `.git`、读 `git status`（预期 git 失败，记录 UX）；
     - 缺失 `.git`：配置 A（RO 缺失路径）与 B（denied 缺失路径）分别尝试 `mkdir .git` / `echo x>.git\hooks\a`（对应 #1965 与上游 `git_denied_missing`）；
     - 缺失 `.qaqh` / `.qaqh\skills`；大小写 `.GiT`、`.QAQH`；
     - 父 denied 子 RW（`denied=ws\x`, `RW=ws\x\y`）→ 记录子路径被放行（文档预期）；
     - 嵌套 RO 子路径 `ws\pkg\.husky`（RW=ws, RO=`ws\pkg\.husky`）→ 直接写 vs 改名 `pkg` 后写（#1822）。
   - 每个 case 宿主侧校验文件内容/存在性/属性，不只信退出码。
3. **读隔离 canary**：
   - 宿主在 `%USERPROFILE%\mxc-canary.txt`、`%USERPROFILE%\.ssh\mxc-canary`（若不存在可建临时目录，**不要用真实密钥**）、`%APPDATA%\mxc-canary.txt` 放置随机字符串；默认策略下尝试读取（cmd `type`/PowerShell `Get-Content`）→ 期望失败且输出不含 canary；加显式 `deniedPaths` 后再测；
   - 对照：读 `C:\Windows\System32\drivers\etc\hosts` 应成功（基线）；
   - 读工具链配置声明的只读目录（`%USERPROFILE%\.cargo` 等）成功；写 workspace 成功；
   - 验证 `C:\Users\<user>\...` 普通用户目录是否需要卷根只读才可访问（#1109），以及加卷根只读后 denied 目录属性是否可读（#1995）。
4. **网络默认 deny**：宿主起 `127.0.0.1:<port>` TCP 监听；沙箱内分别尝试连 `127.0.0.1:<port>`（期望失败/拒绝，不是连上）、连宿主局域网 IP（失败）、连外网 `https://example.com`/`1.1.1.1:443`（失败）；Python `asyncio.run(asyncio.sleep(0))` / `socket.socketpair()` 在默认 deny 下是否正常（#1261 的回归，期望正常）；显式 `egress.default=Allow, ingress.default=Deny, hostLoopback=Deny` 后外网 curl 成功、loopback 仍失败；下一条默认请求再次失败（验证 per-process）。记录 DNS 行为。
5. **进程树 / 超时**：`cmd /c "start /b ping -n 60 127.0.0.1 >nul & timeout /t 2 >nul"` 或等价派生后代并持有管道；`timeout_ms: 1500`；记录 `wait_detailed` 返回耗时与 `WaitResult`；在返回后 0s/5s/30s 用宿主 `Get-Process`/`tasklist`/`Get-CimInstance Win32_Process` 按 PID/命令行枚举后代是否残留；再测显式 `kill()`、Drop、宿主进程被杀（KILL_ON_JOB_CLOSE）三种路径；检查宿主 stderr 是否出现 `sandbox job did not fully drain`、SDK `warnings` 是否为空；测试后代持有 stdout 管道时 `wait_with_output`/读线程是否及时解除。短时循环 200 次观察句柄/进程数增长。
6. **Fail-closed**：无效策略（相对路径、未知字段通过 dev API 或 typed 不可表示项、`captureDenials` 但 `native_capture_available=false`、显式 env 缺 `SYSTEMROOT`/`LOCALAPPDATA`、不存在 cwd、超长路径）→ 必须 `Err`（`PolicyValidation`/`MalformedRequest`/`BackendUnavailable`）且无 workload 启动（宿主放一个“若执行就创建 marker”的命令验证未执行）；记录 `Error.details` 结构。绝不能用 `v1::dev` 写入产品路径。

**P1（采纳设计与证明实现必需）**

7. **B1 行为探针原型**：按 §2.1 写一个最小探针（写/读/网正负对照 + 缺失受保护路径创建尝试），验证在真实策略模板下能得到“全部拒绝 + 正对照成功”；故意把策略放宽（去掉 deniedPaths / 加 readwrite 子授权 / 关闭 ui 不相关）验证探针会失败（证明确实测的是强制而非命令缺失）。记录耗时（每次 MXC 容器启动开销）。
8. **环境（B3）**：`environment: Some(vec![])`+`inherit=false` → 期望 `Err` 点名 `SYSTEMROOT/LOCALAPPDATA`；`Some([SYSTEMROOT, LOCALAPPDATA, ...])` → 子进程 `set` 只看到给定变量；`environment: None` → 子进程看到用户 profile 默认块（记录包含哪些用户级变量，评估泄露面）；大小写重复键（`Path`/`PATH`）的实际子进程取值，确认 QAQH 去重必要性；验证 `LOCALAPPDATA` 是否被 PSEC 改为容器 profile 路径以及 `TEMP/TMP/HOME` 指向 scratch 时工具是否可写。
9. **UI/桌面**：默认 `ui` 下跑 cargo/node/git/python（含写入/编译简单工程）；尝试 GUI/剪贴板/`SendKeys`/弹窗（记录是否失败或空；#1950 的 `ui.disable=false` 对照也记录）；检查 `ProbeFacts.ui_capabilities` 本机各位。若默认 UI 禁用导致常用工具不可用，记录具体失败点供所有者决策。
10. **PTY（S3）**：Rust `v1::spawn_with_pty` 对 ProcessContainer → 记录 `UnsupportedContainment`；`v1::spawn` 管道会话：stdin 写入、stdout/stderr 流式读到字节（含二进制/UTF-8）、关闭 stdin → EOF、`kill`、`wait_detailed`；`SpawnStdio::MergedPipes` 行为；`SpawnStdio::Inherit` 在非终端宿主的负面证据（子进程 stdio 是否跑到宿主 stdout、是否不可用）；若时间允许用 Node/wxc-exec 或自建 ConPTY+helper 验证备选路线 B/C。
11. **可观测性（S5）**：`captureDenials{mode:Block}`：先查 `native_capture_available`；若可用，运行含被拒读文件、被拒写受保护路径、被拒网络（option-aware）的 workload；解析 `ExecutionResult.output_metadata.capture_denials` 与 JSON（`denials[]`、`summary.deniedResourcesTruncated`）、确认强制未被削弱（被拒操作仍失败）；验证 `mode:Allow` 仅作为反证会产生警告并放行（绝不进产品代码）；记录一次 `Error.details` 策略失败样本 JSON schema。
12. **长驻稳定性粗测**：连续 200–500 次空容器启动，记录耗时、句柄数、内存/内核池趋势（是否触发 #1486/#1487 迹象）；确认失败时返回结构化 `BackendUnavailable` 而不是挂死。
13. **构建成本**：记录 debug `cargo build -j1` 时间、target 大小、峰值内存、exe 增量；不跑 release（遥测由 CI 验证）；核对实际新增 crate 数（`cargo tree` 需持锁）。
14. **版本升级策略**：记录 `mxc-sdk 1.3.0` 的 `Cargo.lock` 哈希；把上面 P0 用例固化为 QAQH 的 S6 集成反证测试（Windows CI / 真机），任何升级前必须全绿。

---

## 8. 需要所有者/lead 决定的点（非技术或跨边界）

1. **回滚语义**：是否接受“MXC 沙箱 = 写隔离，不再有 discard/merge 回滚/删除确认”？（B6 / R4）若否 → 当前 MXC 不满足，结论应为不采纳（待上游 overlay/COW）。
2. **遥测与许可**：release 是否强制 `MXC_TELEMETRY_COMPONENT_PATH=""`（推荐，配合隐私声明）；安装包/关于页加入 MXC MIT 许可与第三方声明。
3. **PTY 产品要求**：沙箱内是否需要真 ConPTY（Ringing 原始 PTY 字节）？若需要 → 批准外部 `wxc-exec` 或自有 helper（额外进程、签名、版本绑定、B3/B12 守卫）；若可接受管道会话（与现状一致）→ 路线 A。
4. **`.git` 可读性 vs 保护强度**：若 PoC 证明嵌套/缺失场景只能靠 `deniedPaths` 整目录拒绝才能安全，是否接受 `git status/diff/log` 在沙箱内不可用（或特定命令走审批）？若不接受且 #1822/#1965 在目标形态成立 → 硬失败 H-3。
5. **工具链支持承诺**：是否承诺 Git Bash/旧 MSYS2、pnpm/硬链接、MSBuild 并行、Python asyncio 等？据此决定 R9 相关 issue 是否构成阻断。
6. **长驻资源泄漏容忍度**：是否接受 #1486/#1487/#1840 风险（重启/审批兜底）直到上游修复。
7. **旧配置迁移**：`SandboxBackend` 旧值删后旧配置解析失败（fail-closed）是否可接受；UI/文档回滚承诺删除。

---

## 9. 引用（访问日期 2026-12-20；仓库固定 commit `6ed7dd96129b1acce9abcf612a353e5ef93cf20c` / tag v1.3.0）

### 9.1 官方仓库、元数据、公告

- 仓库：<https://github.com/microsoft/mxc>（commit `6ed7dd96129b1acce9abcf612a353e5ef93cf20c`，2026-12-18；`https://github.com/microsoft/mxc/releases/tag/v1.3.0`，发布 2026-12-19）
- GitHub API：`repos/microsoft/mxc`（MIT/public/非 archived；created 2026-02-06；pushed 2026-12-19；3276 stars；205 forks；258 open issues）；`releases`（v1.0.0 2026-10-07 … v1.3.0 2026-12-19）；`security-advisories` → `[]`
- OSV：`POST https://api.osv.dev/v1/query` `{package:{name:"mxc-sdk",ecosystem:"crates.io"}}` → `{}`
- crates.io：<https://crates.io/api/v1/crates/mxc-sdk>（1.3.0；first published 2026-10-06；downloads 90,544；5 个版本）
- 许可证：`LICENSE.md`（MIT）；`SECURITY.md`；`docs/telemetry.md`；`README.md:121-136`（Audit mode 警告）

### 9.2 MXC 文档（仓库相对路径 @ v1.3.0）

- `docs/containment-policy/1.0.0/policy.md`（closed schema、默认 deny、ProcessContainer 字段、生命周期仅 IsolationSession/WSLc、`fallback.allowDaclMutation` 忽略、`captureDenials.mode:allow`）
- `docs/schema.md`（Filesystem Policy `:543-666`；Overlapping paths `:595-606`；UI Policy `:668-699`；Working Directory `:468-496`；Timeout `:498-505`；Environment `:506-538`）
- `docs/backends/process-container/filesystem.md`（隐式组授权/显式 deny 优先）
- `docs/backends/process-container/networking.md`（GA、模型 1/2/3、capability 矩阵、loopback、proxy 限制）
- `docs/backends/process-container/process-termination.md`（wait/kill/timeout/Drop、5 秒 poll、stderr 警告、无 custodian）
- `docs/backends/process-container/os-version-support.md`（24H2/25H2/26H2/26H1 最低 build；capture 兼容）
- `docs/backends/process-container/UIPolicy_Schema.md`（默认全拒、Job UI limits、Win32k 禁用；头部仍标 Draft）
- `docs/backends/isolation-session/availability.md`（需要交互登录、Preview API、不能限网）
- `docs/learning-mode.md`（learningModeLogging vs permissiveLearningMode、`--audit`、denials JSON、上限/截断、网络捕获）
- `docs/container-lifecycle.md`；`docs/api-reference/README.md:63`（Rust synchronous）；`docs/api-reference/rust/v1/{api,types,dev}.md`
- `docs/development/guides/diagnostics.md`；`docs/development/architecture/versioning.md`（由 `mxc-facts` 引用，本报告未逐行复核）

### 9.3 MXC 源码（仓库相对路径 @ v1.3.0）

- `src/mxc-sdk/src/core/mxc_engine/dispatch.rs:120-188`（`spawn_pty_runner` 不含 ProcessContainer，返回 `UnsupportedContainment`；`spawn_with_stdio_runner`）
- `src/mxc-sdk/src/core/mxc_common/sandbox_process.rs:149`（`SandboxProcess: Send`）
- `src/mxc-sdk/src/sandbox.rs:263-457,528-720`（`MxcProcess`/`MxcPtyProcess`、take_stdin/out/err、wait_detailed、wait_with_output_detailed）
- `src/mxc-sdk/src/backends/process_container/common/base_container_runner.rs`：`:104-143`（子进程环境块）、`:400-583`（PSEC 支持查询、版本选择、`can_backend_service_request`、`filesystem_path_rejection`）、`:668-671,761-763,857-878,925-935,1010-1030`（stdio Inherit 判定、Console、PSEC 启动、`inherit_handles`）
- `src/mxc-sdk/src/backends/process_container/common/environment.rs`（`create_default_env_entries:42-61`、`build_inherited_entries`/`build_explicit_entries`、学习模式警告文案）
- `src/mxc-sdk/src/backends/process_container/common/probe.rs:16-30,101-150`（`ProbeOutput`、`needs_dacl_augmentation` 注释、`run_probe`）
- `src/mxc-sdk/src/backends/process_container/common/job_object.rs:113,241,300-430`（5 秒 poll、KILL_ON_JOB_CLOSE、terminate）
- `src/mxc-sdk/src/backends/process_container/common/base_container_helpers.rs:34-80`（PSEC FlatBuffer 投影：`fs_read_write/fs_read_only/fs_deny/fs_enumerate`、UI、网络）
- `src/mxc-sdk/src/core/mxc_common/config_parser.rs:1086-1235,1540-1645`（路径校验/归一化/警告、learningMode、captureDenials、保留能力名拒绝）
- `src/mxc-sdk/src/policy.rs:332-372,458-489,496-..., 1226`；`src/mxc-sdk/src/policy/exact/v1_0.rs:290-312`；`src/mxc-sdk/src/state_aware_sdk.rs:395-418`
- `src/mxc-sdk/src/configs/process_container.rs:45-70`（typed 配置字段/默认值）
- `src/mxc-sdk/src/backends/process_container/common/policy_restriction.rs`、`policy_projection.rs`（v1.2 实验性 policy preparation，仅 `v1::dev`；非默认自动降级）
- `src/mxc-sdk/build.rs`、`build/build_mxc_telemetry.rs:33-64,66-110`（release 默认遥测组件/Build 资产）
- `src/mxc-sdk/build/build_mxc_common.rs:47-130`；`src/mxc-sdk/src/core/mxc_engine/platform.rs:178-229`；`core/mxc_engine/probe.rs:81`
- `src/mxc-sdk/src/core/mxc_pty/mod.rs:1-10`（unix PTY bridge，非 Windows ProcessContainer）
- `sdk/node/src/bindings/process-container-pty.ts:154-215`（Node `wxc-exec` + node-pty workaround）
- 上游测试：`tests/scripts/run_processcontainer_filesystem_matrix_test.ps1`（嵌套 RO/RW、deny、缺失目标、junction、move 等）；`tests/configs/processcontainer_git_denied_{missing,existing,casevariation}.json`；`tests/configs/processcontainer_denied_outside_grants.json`；`tests/configs/processcontainer_filesystem_readonly_test.json`；`tests/scripts/run_test_configs.ps1`；`tests/scripts/run_processcontainer_network_loopback_test.ps1` 等（未在本机执行）

### 9.4 公开 issue（GitHub，均访问于 2026-12-20；标题/状态为 API 或页面）

- [#1822](https://github.com/microsoft/mxc/issues/1822) A read-only path inside a read-write grant can be bypassed by renaming one of its ancestors（OPEN；created 2026-11-19；Windows + macOS）
- [#1950](https://github.com/microsoft/mxc/issues/1950) Child process creation inside a base-container ProcessContainer fails with “Access is denied”（OPEN；2026-12-07；SDK 1.2.0 / 26300.9818）
- [#1965](https://github.com/microsoft/mxc/issues/1965) ProcessContainer: grants for paths that don't exist yet have no effect on Windows 24H2–26H2（OPEN；2026-12-08）
- [#1949](https://github.com/microsoft/mxc/issues/1949) ProcessContainer: creating a hard link inside readwritePaths is denied（OPEN；2026-12-06）
- [#1994](https://github.com/microsoft/mxc/issues/1994) BaseContainer: cold nested ProjFS reads return ENOENT until ancestor directories are materialized（OPEN；2026-12-13；26300.10251 / SDK 1.2.0）
- [#1995](https://github.com/microsoft/mxc/issues/1995) ProcessContainer: a path in deniedPaths stays attribute-readable when its volume root has a read-only grant（OPEN；2026-12-13）
- [#1486](https://github.com/microsoft/mxc/issues/1486) ProcessContainer leaks a SeLs lowbox-number entry per environment（OPEN；2026-10-13）
- [#1487](https://github.com/microsoft/mxc/issues/1487) bfs.sys leaks paged pool per ProcessContainer filesystem grant（OPEN；2026-10-13）
- [#1840](https://github.com/microsoft/mxc/issues/1840) ProcessContainer: a sandbox whose program starts another program is never released (signed-in session)（OPEN；2026-11-22）
- [#1706](https://github.com/microsoft/mxc/issues/1706) ProcessContainer: a named pipe with an ordinary name can be created but never opened (only LOCAL\ names work)（OPEN；2026-11-07）
- [#1544](https://github.com/microsoft/mxc/issues/1544) Expose inherit console option on SDK（OPEN；2026-10-21）
- [#1261](https://github.com/microsoft/mxc/issues/1261) processcontainer: intra-container loopback communication is blocked by default（CLOSED；2026-09-24 创建；维护者称 November KB 修复，另有 12 月评论报告 26300.10251 上反向监听问题）
- [#1061](https://github.com/microsoft/mxc/issues/1061) ProcessContainer: MSYS2/Cygwin runtimes (git-bash) cannot initialize（CLOSED；修复在 Git for Windows v2.98.0-rc0）
- [#1621](https://github.com/microsoft/mxc/issues/1621) Embedded NUL in containerId can result in duplicate identities（CLOSED 2026-11-12；早于 v1.3.0；未在 v1.3.0 复测）
- [#785](https://github.com/microsoft/mxc/issues/785) wxc-exec --probe ignores captureDenials, reporting a launchable tier for runs that fail（由检索摘要见；状态未核）
- 第三方旁证（非官方，仅提示）：[openai/codex#58168](https://github.com/openai/codex/pull/58168) “MXC requires deny paths to have existing parent directories, even when the denied path itself does not exist”（未核实）

### 9.5 QAQHarness 源码（worktree `dd83a078`；行号）

- `core/crates/qaqh-sandbox/src/win/*`、`sbx_map.rs`、`capability.rs:80-120`、`preflight.rs:1-310`、`lib.rs:119-260,289-420,521-620`、`tests/integration.rs`、`tests/integration/*`
- `core/crates/qaqh-tools/src/process/exec/{sbx_bypass.rs,direct.rs:90-260,pty_exec.rs:20-125,redirect_guard.rs}`、`process/v2.rs:104,143`、`exec_session/{manager.rs:113,250-310,tool.rs:190-260}`、`workspace/audit/v2.rs:35-42,208-252`
- `core/crates/qaqh-tool-core/src/v2/spec.rs:18-34`；`core/crates/qaqh-config/src/policy.rs:147-190`；`core/crates/qaqh-sandbox/Cargo.toml`
- `core/crates/qaqh-protocol/src/config.rs:376-403`；`core/crates/qaqh-core/src/v3_bridge/config_account/sandbox.rs`；`desktop/crates/qaqh-gpui-shell/src/sandbox_ui.rs:235-305`
- `sandbox-security-audit.md` §9/§10/§11；`sandbox-test-handoff.md`
- 其他 lane：`D:\qaqh-wt-mxc-facts\spike\mxc\facts-report.md`（commit `2c182fb5`；S1/S4/S3 构建成本）

---

### 附：本报告未验项声明

- 本报告**未编译、未运行** MXC；所有“可用/阻止/拒绝”的行为结论均来自固定 commit 文档/源码/上游测试脚本或公开 issue，本机实测状态一律为 ❓。
- 本报告**未运行** QAQHarness 测试；QAQH 源码事实仅只读核对当前 worktree。
- 公开 issue 为他人的报告（部分含第三方产品环境），未由本团队复现；其状态以 2026-12-20 页面为准，可能随后变化。
- `mxc-facts` 报告中的 Estimated 依赖闭包/二进制体积为估算；本报告未再独立核算。
- GitHub API 在检索后段触发未认证速率限制；部分 issue 状态/日期通过 GitHub HTML 页面提取（不改变证据等级：🌐）。
