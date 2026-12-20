# ADR-0079 MXC 作为 Windows 执行层：有条件的采纳提议（S1–S6 研判结果）

- **状态**: 已采纳（未实施）· 2026-12-20 所有者指示 Windows 优先后，由 [ADR-0080](0080-windows-mxc-execution-layer-and-linux-freeze.md) 落地；本 ADR 保留为研判证据与取舍记录
- **决策日期**: 2026-12-20（研判完成；待裁决）
- **决策人**: 待仓库所有者裁决
- **来源**: 审计 r2 §9、§11；三份独立研判报告（见文末"证据"）
- **关联**: ADR-0076（Windows 隔离路线）、ADR-0077（ACL ledger）；二者已由 ADR-0080 取代

## 背景

审计 r2 §11 将 MXC 列为"探究中"。所有者 2026-12-20 指示**优先采用成熟的 MXC 项目而非继续自研 Windows 隔离后端**，但 §11.4 的采纳门槛仍须满足。团队在各自独立 worktree 中完成三路研判（未改主工作树、未合 main、未 push）：

- 事实与成本（S1/S3/S4）：`mxc-facts` @ `2c182fb5`，`spike/mxc/facts-report.md`（450 行）
- 边界映射与 Fail-Closed（S2/S5）：`mxc-boundaries` @ `0c3b520d`，`spike/mxc/boundaries-report.md`（693 行）
- Windows 实机 POC（S2/S3/S6）：`mxc-poc` @ `2daea260`，`spike/mxc/poc-report.md`（419 行）+ 156 份原始日志 + 可复现脚本

固定基线：`github.com/microsoft/mxc` tag **v1.3.0** = `6ed7dd96129b1acce9abcf612a353e5ef93cf20c`（2026-12-18；MIT；官方组织、非 fork）。实测机：Windows 11 Pro 26H2 **build 26300.10253**（满足文档 26H2 ProcessContainer ≥ 26300.9550 门槛；交互 Session 1；无管理员、无 Insider、无 WSL、无 hypervisor）。

## 研判结论

**MXC 真实、官方、活跃、MIT；Windows ProcessContainer 在本机实测可跑且核心隔离真实生效。但按 §11.4 尚不能正式采纳：** 本 ADR 提议"**有条件优先采用 MXC 作为 Windows 执行层，暂不启动自研 AppContainer 实施**"，待所有者裁决 + 补齐剩余证据后再另立/升级 ADR 为采纳。

| 门槛 | 状态 | 依据 |
|---|---|---|
| **S1** 事实 | ✅ 通过 | v1.3.0：MIT、约月更、三语言 SDK 官方发布；Rust `mxc-sdk` 为进程内静态链接 crate（同步阻塞 API）；默认 feature 在 Windows 仅 ProcessContainer；`wxc-exec.exe` 仅 CLI/测试通道。修正审计两处认知：2026-10-07 "MXC generally available" 属实但为**混合可用性**（ProcessContainer 改进 preview、MicroVM experimental、IsolationSession 用 Windows Preview API）；**无注册表策略字段** |
| **S2** 硬边界 | ⚠️ 基本成立，有 P0 相关缺口 | #1822 嵌套只读/拒绝路径可被"改名可写祖先"绕过，v1.3.0 本机复现；仅 rw 根**直接子项**（顶层 `.git` / `.qaqh` 整目录、顶层文件）实测安全。#1950 子进程拒绝可通过只读工具链目录配置解决。缺失目标须预创建占位。无"强制执行回执"——B1 须 QAQH 自建行为探针 |
| **S3** 集成 | ⚠️ 部分通过 | Rust SDK 可编可跑（最小 crate debug `-j1` 6m54s，127 crate，exe 4.3MB）；Rust API 同步阻塞，须 `spawn_blocking`（现有 exec 已在 blocking 中）。**Rust `spawn_with_pty` 不支持 ProcessContainer**；Node workaround 实测 PTY 交互可行；v1 建议 pipes 或 QAQH 自建 ConPTY。无 overlay/COW |
| **S4** Linux | ❌ 未通过（未测） | 仅文档/源码（自研 seccomp + bubblewrap 语义）；本机无 Linux 真机、未跑任何 Linux 测试。**本轮不将 Linux 纳入采纳范围，包 C 保持自研** |
| **S5** 可观测性 | ✅ 可用但有限 | `captureDenials{mode:"block"}` 运行后产出结构化 JSON（`denials[]` + `summary`）+ verbose ETW；Node/Rust SDK 可取。**无实时审批 hook、无事后强制执行回执**，审批必须前置 |
| **S6** 反证 | ⚠️ 部分通过 | 写隔离、读隔离（canary 拒绝）、默认网络全拒含 loopback、短时进程树回收、fail-closed、子授权规则均实测；**嵌套受保护路径失败**；硬链接 / junction / 重解析点 / 8.3 / ADS、提权、UI 剪贴板/注入、长驻泄漏、ProjFS 未测 |

## 关键实测（摘要，原始输出见 poc-report 与 `spike/mxc/poc/logs/`）

- **写隔离**：rw 工作区内可写；写兄弟目录、`%USERPROFILE%` 均被拒；`.git`、`.qaqh`、`qaqh.db`、`trusted_folders.json` 作为 rw 根直接子项列入 ro/deny 时，覆盖/新建/删除/改名全部被拒（ro 仍可读）。
- **#1822 阻断级**：`rw=[ws], ro|deny=[ws\nested\inner]` 或 `deny=[ws\plain\secret.txt]`：同一次启动内 `ren 祖先 → mkdir 重建 → 写/删` 成功；`.git` 等顶层直接子项不受影响；工作区根自身不可改名。`denied` 父下的显式 rw 子授权会被重新放行（文档一致）。
- **读隔离**：`%USERPROFILE%` canary 的 `type` / readdir / `if exist` 全拒；显式授只读后可读（证明是策略）；系统目录默认仍可读（LPAC 暂缓，符合 ④-c）。
- **网络**：默认公网 IP / DNS / 原始 TCP 全失败；宿主 loopback 监听 0 命中；allowlist `1.1.1.1/32:443/tcp` 只放行该目的地；`hostLoopback:"allow"` 才通；egress allow-all 仍拒 loopback；allow 容器存活时另一个 deny 容器仍被拒（per-container）。
- **进程树（短时）**：超时 / 根正常退出后孙进程仍在 / 宿主 `TerminateProcess(wxc-exec)` 三路径，返回后约 0.15s root+孙全部消失，1.35s 复查仍无；`detached:true` 孙未能启动。无结构化 drain 确认，长驻/压力未验。
- **Fail-closed**：截断 JSON、未知 backend、退役版本、未知字段、相对路径、LPAC `leastPrivilege:true`、空 env、缺失 denied 目录等均非零退出且未执行 marker；无静默裸跑。`fallback.allowDaclMutation` 被接受但忽略。
- **工具链 / #1950**：`cmd /c node.exe` 被拒的根因是 `nodejs` 目录缺 `ALL APPLICATION PACKAGES:(I)(RX)`；策略加 `readonlyPaths:["C:\\Program Files\\nodejs"]` 后 `cmd→node` 与 `node→node` 立即成功。`.cargo` / `.rustup` 只读后 cargo 可用；git 需 `.gitconfig`。
- **UI 默认冲突**：`ui.disable:true`（MXC 默认）下 `whoami` / `node` / `powershell` 等报 `STATUS_DLL_INIT_FAILED (0xC0000142)`；`ui.disable:false` 恢复。不能一边宣称 Win32k 全禁一边跑开发工具。
- **PTY**：Node `spawnWithPtyJson` 走 `wxc-exec` + node-pty headless ConPTY，实测交互/彩色/CSI/resize 成功；超时时 `wait()` 返回 `timedOut:false` 且退出码 -1（语义坑）。Rust typed `spawn_with_pty` 对 ProcessContainer 返回 `UnsupportedContainment`；`SpawnStdio::Inherit` 只是复用调用方 std handles。
- **可观测性**：`captureDenials{block}` 经 SDK 返回 `totalDenials=9` 的结构化结果；无实时 hook、无强制回执；`--debug` 只是文本且污染 stdout。
- **构建/体积**：Node 预编译 npm 包 43,160,677 bytes（解包 125MB）；Rust 默认 feature 实测 127 crate、target 545MB、exe 4.3MB（debug，自有 target）；`cargo build -j1` 6m54s（本机 8 核 / 7.9GiB）。
- **遥测**：Windows release 构建默认把 4 个 Required 遥测事件路由给 Microsoft（用户不可关）；`MXC_TELEMETRY_COMPONENT_PATH=""` 可强制 unrouted（facts 源码/文档；本机仅 debug 实测，release 未验）。

## 若采纳：必须写进实现 ADR 的约束

1. **只替换 Windows 执行层**：准入顺序（B2）、授权最小化（B7）、`EnforcementProof`（B1）、路径规范化（B5）、审计/审批投影（S5）、UI 诚实度（B10）仍由 QAQH 自留并自研；MXC 不提供注册表策略、无 CPU/内存/进程数资源上限（仅 timeout）。
2. **B4 策略形态（硬约束）**：受保护项只以 **rw 根的直接子项** 表达——顶层整目录 `.git` / `.qaqh` 进 `deniedPaths`（或只读），顶层文件 `qaqh.db` / `trusted_folders.json` / `workspace-hook-trust-v1.json` 直接 deny；**绝不**向受保护路径的任何后代生成 rw/ro 授权（denied 父下更具体子授权会重新放行）；**预创建占位**（缺失 deny 目录会使启动 fail-closed `backend_error 0x80070003`；缺失 ro 父链无效）。策略生成器输出必须由 CI 守卫该形态，并固化"改名祖先 / 嵌套目录 / 叶文件"三类反证。若产品要求任意嵌套路径保护，MXC 当前不满足。
3. **工具链只读清单**：`C:\Program Files\nodejs`、`.cargo`、`.rustup`、`.gitconfig` 等需显式声明只读授权；清单随工具链更新并受审；`~/.ssh`、浏览器配置、凭据目录永不授权。
4. **UI 取舍**：开发工具场景必须 `ui.disable:false`（放弃 Win32k 隔离），或在"不跑普通控制台工具"的受控模式下启用；产品必须如实披露这一缺失维度，不能同时宣称全禁。
5. **环境与开关**：始终显式传最小 `environment` + `inherit_default_environment=false`（缺省是用户 profile env 且重写 LOCALAPPDATA/TEMP）；**禁止** `--audit`、`captureDenials.mode="allow"` / `permissiveLearningMode`、实验后端、`--debug`（污染 stdout）。
6. **遥测/分发**：构建与发布必须 `MXC_TELEMETRY_COMPONENT_PATH=""` 并在 CI/产物验证；MIT 许可声明；签名二进制（含 telemetry DLL、node-pty 等）再分发/法务条款待确认。
7. **写回滚缺失**：ProcessContainer 直接写宿主，无 overlay/COW/discard/merge；采纳即删除 `WindowsRedirect`（ProjFS）并失去回滚语义（P1-8 不再适用）。若产品仍需回滚，须另行设计快照/工作副本机制——**需所有者签批**。
8. **旧后端删除（验收通过同一窗口）**：`WindowsToken`、restricted token/cap SID 写隔离面、`WindowsRedirect`/ProjFS、`win/**` 旧原语（约 4100 行）、`sbx_bypass.rs` 硬编码、旧 preflight 分支；ACL ledger（ADR-0077）退役（MXC 不改宿主 DACL）；`win/nt.rs` 的规范化逻辑须先迁入新 `path_policy.rs` 再删旧文件。
9. **B12 增补守卫**：产品源码禁止 `--audit`、`CaptureDenialsMode::Allow` / `"allow"`、`permissiveLearningMode`、`V1.Dev`/experimental；策略生成器输出必须通过"顶层直接子项"形态断言；release 构建遥测 env 必设并验证；B1 的 `EnforcementProof` 只可由 QAQH 自己的行为自检构造。

## 未达门槛 / 待补（补齐后才可把状态改为 `已采纳（未实施）`）

1. **所有者裁决**：(a) 仅 Windows 采用 MXC、Linux 保持自研；(b) 接受受保护路径"顶层整目录 / 直接子项"形态（不承诺任意嵌套）；(c) 接受失去 ProjFS 回滚语义；(d) UI 隔离 vs 工具兼容取舍；(e) 遥测与签名二进制再分发合规。
2. **剩余边界实测**（建议独立时间盒，不阻塞包 A）：硬链接 / junction / 重解析点 / 8.3 / ADS 写逃逸；#1949 / #1706 / #1061 兼容性；长驻与并发泄漏（#1486 / #1487 / #1840）；提权 / token；UI 剪贴板/注入/桌面；ProjFS × MXC（若保留 ProjFS 才需；审计 §11.5 倾向随旧后端删除）。
3. `EnforcementProof` 设计与自检用例（私有构造；后端冻结 + probe 通过 + 同策略负向行为自检 + `captureDenials{block}` 证据）及审计 v2 `SandboxEvent` 映射。
4. Linux S4：不在本轮采纳范围；若未来考虑需 Linux 真机 / CI POC。
5. 遥测实际外联与 release 构建验证（本地不跑 release，由 CI 验证）。

## 建议的下一步

- **不启动包 D（自研 AppContainer）实现**，不删除 Windows 旧后端；MXC 补证期间冻结 Windows 内核层，避免两线重复投入。
- **包 A（准入层）立即开工**：与后端无关，是 P0-1/2/8/9 的根治，也是 MXC 采纳后仍需保留的 QAQH 部分。
- 所有者接受上述取舍并确认 P0 边界后，另立/升级 ADR 为 `已采纳（未实施）` 并明确取代 ADR-0076 / ADR-0077；若任一硬失败成立，则把否决理由写入 ADR-0076 并回到 AppContainer 路线。
- PR-0 的 CI 基线（ADR-0078）尚有既有红灯（见 timeline `pr0-tools-red`）未消；修复前不得宣称 CI 全绿。

## 证据

- 事实与成本：`spike/mxc/facts-report.md` @ `2c182fb5`（worktree `D:\qaqh-wt-mxc-facts`，分支 `spike/mxc-facts`）
- 边界映射：`spike/mxc/boundaries-report.md` @ `0c3b520d`（worktree `D:\qaqh-wt-mxc-boundaries`，分支 `spike/mxc-boundaries`）
- 实机 POC：`spike/mxc/poc-report.md` @ `2daea260`（worktree `D:\qaqh-wt-mxc-poc`，分支 `spike/mxc-poc`；脚本与 156 份日志在 `spike/mxc/poc/`）
- 审计基线：[sandbox-security-audit.md](../../sandbox-security-audit.md) r2 §9 / §10 / §11；测试交接：[sandbox-test-handoff.md](../../sandbox-test-handoff.md)
