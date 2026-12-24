# ADR-0088 会话级沙箱 `fs-worker` 与统一三档权限交互模型

- **状态**: 已采纳（S1/S2/S3 核心已于 Linux 本机实测落地；S4/S5 与 macOS/Windows 未实施/未验）· 2026-12-24
- **决策日期**: 2026-12-24
- **决策人**: 仓库所有者
- **关联**: 承接 [ADR-0074](0074-session-authorization-granularity-and-explicit-network.md)（会话授权最小化）、[ADR-0075](0075-cross-platform-protected-paths-single-source.md)（跨平台受保护路径单一来源）、[ADR-0080](0080-windows-mxc-execution-layer-and-linux-freeze.md)（Windows MXC 执行层）、[ADR-0086](0086-linux-sandbox-package-c-and-macos-fail-closed.md)（Linux 沙箱包 C）；修正 macOS Seatbelt 落地（`c4f5eee2`）后实测暴露的内置工具绕过与授权模型割裂问题。

## 背景

2026-12-24 在 macOS 26.6.2 (arm64) 真机实测 `MacosSeatbelt` 后端（DeepSeek `PermissionLevel::SandboxRun` / tier 4 与 tier 2 对比）暴露了以下结构性问题：

1. **内置文件工具运行在沙箱外，依赖手写策略兜底**：
   - `core/crates/qaqh-tools/src/file/`（`file_mutate.rs`、`file_query.rs`、`apply_patch.rs`、`grep_tool.rs`、`file_glob.rs` 等）直接在 `qaqhd` 宿主进程内调用 `std::fs` / `tokio::fs`；
   - `qaqh-sandbox` 是子进程级 OS 沙箱，目前仅包住 `exec_command` / `pty` 拉起的外部子进程；
   - 内置文件工具只能依赖 `core/crates/qaqh-tools/src/permission/permission.rs:533-570` 的应用层 `if` 检查（软隔离，无法防御 symlink/TOCTOU/外部解析器绕过）。
2. **`write → exec` 隐式扩权与隐藏目录回归**：
   - `core/crates/qaqh-tools/src/workspace/authorization.rs:279` 与 `:430` 将 `trusted_dirs` 直接灌入 `SandboxSpec::with_trusted_roots(...)`；
   - 实测中，通过内置 `write` 工具写入某目录后，该目录随即为后续 `exec` 打开写权限；且在 tier 4（`SandboxRun`）下，连 `~/.config`、`~/.cache/t4_probe` 等隐藏目录也被放行给 `exec`。
3. **四档权限模型心智晦涩且行为反直觉**：
   - `core/crates/qaqh-config/src/policy.rs:49-59` 定义了 4 档（`ReadOnly=1`、`WorkspaceWrite=2`、`SkipPermissions=3`、`SandboxRun=4`）；
   - 用户与模型均难以理解 tier 2 与 tier 4 的差异，越界写直接返回 `EPERM` 而不触发带意图的结构化提权请求。
4. **沙箱网络策略缺乏用户可见开关**：
   - `SandboxSpec::workspace_write` 默认 `NetworkPolicy::Deny`（Linux `bwrap`、Windows `MXC`、macOS `Seatbelt` 一致），但前端与配置面未提供显式的联网开关（全局默认 + 会话覆盖）。
5. **已先期修复的关联缺陷**：
   - 某已放行额外 `writable_root` 被删除后导致后续所有 `exec_command` 因 `canonicalize` 报错失败（`IoFault: No such file or directory`），已于 `c4f5eee2` 修复为丢弃不存在的额外根（权限收紧，保留工作区根缺失与非 `NotFound` 错误为硬失败）。

### 行业对标摘要

| 体系 | 工作区内 | 工作区外（读） | 工作区外（写） | 网络 |
| :--- | :--- | :--- | :--- | :--- |
| Claude Code | RW，锁 `.git` / 配置 | 默认全盘可读，黑名单隐藏凭据 | 仅工作区 + tmp + 显式目录 | 默认禁直连，代理白名单；内置工具在沙箱外 |
| OpenAI Codex CLI | RW，锁 `.git` / `.codex` | 默认只读，可配 profile 屏蔽 | 仅 cwd / `writable_roots` / tmp | 默认断网；支持域名白名单与审批 |
| Cursor（本地沙箱） | RW，锁 `.git` / 配置 | System 模式可读；Workspace 模式白名单 | 禁写 | 默认断网（部分包仓白名单） |
| Gemini CLI | RW（含缓存） | 排除凭据与 socket | 白名单外禁写 | `-open` / `-proxied`；支持运行时扩权 |
| 容器 / 云端 VM | 仅挂载仓库 | 天然 Deny | 仅容器内 | 普遍默认断网 |

共识清晰：**以工作区为界线**（而非按纯 `ro/rw`），**工作区外写与敏感读按文件夹颗粒度审批**，**默认断网**。

## 决策

### 1. 会话级常驻沙箱 `fs-worker`（路线 B）

把内置文件工具全部纳入 OS 沙箱，使 **OS 沙箱成为唯一安全边界**，彻底摆脱手写原生工具权限策略：

1. 在 `core/crates/qaqh-sandbox/src/bin/qaqh-sandbox-exec.rs` 新增 `--fs-worker` 子命令，复用现有三端沙箱启动器（Linux `bwrap`+helper / Windows `MXC` / macOS `Seatbelt`）。
2. `fs-worker` 通过本地管道承载强类型 `postcard` RPC（遵循 `qaqh-protocol` 零 `serde_json` 原则），提供最小文件原语（如 `stat`、`read`、`list_dir`、`write_atomic`、`remove`、`walk`、`grep` 等）。
3. **同源策略**：每个会话（按当前有效 `SandboxSpec` 版本）维护一个受沙箱约束的 `fs-worker`；内置 `read`/`write`/`edit`/`apply_patch`/`grep`/`glob` 与 `exec_command`/PTY **消费同一份 `SandboxSpec`**，从架构上消灭两套规则漂移。
4. **生命周期与权限变更**：
   - `fs-worker` 随会话按需懒启动、闲置可回收（对齐 ADR-0057 内存预算），单次文件操作走本地管道 IPC，避免每调用 spawn 开销；
   - 当会话 `SandboxSpec` 发生变更（如用户批准新文件夹或切换联网开关）时，**丢弃旧 worker 并按新 `SandboxSpec` 派生新 worker**（Fail-Closed，不在沙箱内原地热扩权）；
   - `skip-permissions`（无沙箱）档位下允许直走宿主或无沙箱模式。
5. **宿主侧职责收口**：宿主 `qaqhd` 不再维护复杂的文件路径 `if` 授权规则；只保留极薄的审批触发与重试层——沙箱拒绝（`EPERM` / 策略拒绝）后，将失败翻译为结构化审批请求，用户批准后更新 `SandboxSpec` 并重试。

### 2. 权限档位收敛为三档

废除令人困惑的四档（尤其是 tier 2 / tier 4 的分裂心智），收敛为：

| 档位 | 一句话语义 | 沙箱 | 审批 |
| :--- | :--- | :--- | :--- |
| **`workspace-write`（默认）** | 工作区内自由读写，工作区外按文件夹颗粒度审批，默认断网 | 开 | 越界必问人 |
| **`auto`** | 工作区沙箱内运行；越界请求先由策略/审批模型把关，低风险自动过、高风险仍问人 | 开 | 分类器/模型把关 |
| **`skip-permissions`** | 无沙箱、免审批（仅建议在容器/一次性 VM 内使用） | 关 | 无 |

> 注：`auto` 若审批模型尚未接入，第一期只冻结枚举与 UI 插槽，不得伪装成自动放行。

### 3. 边界规则与彻底废除隐式扩权

1. **工作区内**：`RW`，但**永远锁死自举与控制面路径只读/禁写**（`.git`、`.qaqh`、`qaqh.db` 等，继续由 `protected_paths.rs` 单一来源驱动）。
2. **工作区外（读）**：
   - 默认允许读系统库、工具链、证书等运行必需路径；
   - **硬黑名单**默认禁读凭据与敏感资产：`~/.ssh`、`~/.aws`、`~/.gnupg`、macOS Keychains、`qaqh.db` 等；
   - 其他用户敏感目录（如 `~/Desktop`、`~/Documents`、`~/.config`）按文件夹颗粒度走审批。
3. **工作区外（写）**：
   - 默认全禁（仅允许工作区 + 会话私有临时目录）；
   - **彻底废除** `write` 工具写入后隐式将目录写入 `exec` 的 `writable_roots` 逻辑；只有用户显式批准的**文件夹**才可加入本会话的 `SandboxSpec`。
4. **网络**：
   - 保持默认 `NetworkPolicy::Deny`；
   - 在配置与桌面端提供显式的 **允许沙箱联网** 开关（全局默认 + 会话可临时覆盖），直接驱动 `spec.network`；
   - 域名白名单出口代理留作二期，不阻塞本 ADR 实施。

### 4. 结构化审批卡片（View-Ready）

在 `qaqh-protocol` 审批视图 DTO 中提供强类型结构化字段，避免前端只展示一坨裸命令行：

- `capability`：`WriteOutsideWorkspace` / `ReadRestrictedDir` / `NetworkAccess`（后续可扩展）；
- `target`：具体**文件夹路径**（或网络域名/目标）；
- `reason`：模型填写的一句话意图；
- `raw_command`：原始命令行（桌面端**默认折叠**）。

桌面端提供 3 个清晰动作：**拒绝** / **允许本次** / **本会话允许该文件夹**（直接写回会话 `SandboxSpec` 并重建 `fs-worker` / 影响后续 `exec`）。

## 被否决方案

1. **路线 A：每次内置文件工具调用都 `spawn` 一次 `qaqh-sandbox-exec`**
   - 理由：虽能获得 OS 硬隔离，但高频 `read`/`grep`/`glob` 在 Windows MXC、macOS `sandbox-exec`、Linux `bwrap` 下反复拉起进程的延迟不可接受（数十至数百 ms/次）。否决。
2. **路线 C：内置工具继续留在 `qaqhd` 主进程，仅统一用 `VerifiedAbsPath` 校验**
   - 理由：本质仍是应用层软检查，无法根除 symlink/TOCTOU 与外部解析器风险，也违背“不继续手写原生工具策略、统一靠 OS 沙箱兜底”的设计目标。否决。
3. **方案 D：把整个 `qaqhd` 主进程塞进 OS 沙箱**
   - 理由：`qaqhd` 需要读写 `qaqh.db`、管理全局配置、绑定 IPC socket 并直连模型 API，强行入沙箱会破坏自身运行与权限隔离边界。否决。
4. **保留 `write → exec` 隐式扩权，仅补丁拦截 tier 4 下的隐藏目录**
   - 理由：属防御性补丁，违背项目宪法第 2、3 条；旧隐式扩权模型本身将被彻底废除。否决。

## 后果

### 正面
- 内置文件工具与 `exec`/PTY **真正共享同一份 `SandboxSpec` 与同一套 OS 内核隔离**，从根本上消灭“写工具能绕过沙箱”与“隐式扩权”。
- 任何解析器 bug 或原生工具漏写的边界检查都会在 `fs-worker` 内被内核 `EPERM` 拦死，且不会拖崩 `qaqhd` 主进程。
- 用户心智从晦涩的 4 档 + 裸命令弹窗收敛为 3 档 + 文件夹级结构化审批 + 显式联网开关。

### 代价与风险
- 需要把 `qaqh-tools/src/file/` 的底层 fs I/O 抽离为薄客户端接口，涉及较集中但规模不小的改造。
- 大文件读写与 `grep`/`walk` 流式结果需设计合理的分块/字节上限（对齐 ADR-0035 / ADR-0057 内存预算），防止管道缓冲或内存膨胀。
- Windows MXC / macOS Seatbelt / Linux `bwrap` 三端都需验证 `--fs-worker` 的管道继承、进程回收（父死子亡）与 `SandboxSpec` 重建延迟。
- 触及 `qaqh-protocol`（审批 DTO、联网开关、档位视图）时需按项目规范同步递增协议修订号并重切相关端。

## 落地清单

- [x] **S1 契约冻结**：`core/crates/qaqh-sandbox/src/fs_worker/` 定义强类型 `postcard` RPC（`FsRequest`/`FsResponse`/`FsErrorKind`，显式区分 `PermissionDenied` 与 `ReadOnlyFilesystem` + `is_sandbox_denial()`），零 `serde_json`；5 条单测全绿。
- [x] **S2 `fs-worker` 启动器（Linux 实测）**：`helper_main()` 分发 `FS_WORKER_SUBCOMMAND`；`SandboxedFsWorker` 复用 `prepare_pty_launch` 独立 payload 通道不占 stdin，修通 `linux/bwrap.rs` payload 挂载顺序（先 `--ro-bind` 再 `--remount-ro /tmp`）；`walk`/`grep` 跳过沙箱 `--perms 0000` 隐藏子目录；`linux_fs_worker` 与 7 条 `linux_sandbox` 集成测试全绿。Windows `mxc::spawn` 接线与 macOS 真机实测待验。
- [x] **S3 接入 `qaqh-tools/src/file/` 与收口扩权链**：新增 `core/crates/qaqh-tools/src/file/sandbox_fs.rs` 会话级池（按 `(session_id, SandboxSpec)` 绑定，spec 变更立即重建，沙箱拒绝绝不回退宿主 I/O）；`WriteTool`（移除宿主 `create_dir_all`）/ `EditTool` / `ReadTool` / `DeleteTool`（`rename_in` + `read_to_string_in`）/ `ApplyPatchTool`（`apply_patch_engine_in` 写入与删除）已全部接线并通过 `linux_fs_tool_sandbox` 与 `apply_patch_engine::tests`（14/14）验证；`core/crates/qaqh-core/src/cli/mod.rs` 已接线 `FS_WORKER_SUBCOMMAND` 分发（修复打包后 `qaqh` 二进制无法启动 `fs-worker` 的 P0 缺陷）；`trust_roots.rs` 永久拒绝 `HOME` 及敏感点目录进入 `trusted_dirs`/`writable_roots`；`plan_approval_trust` 拒绝 `read` 审批扩大 `writable_roots`。`grep` / `glob` 只读遍历接入留待下一切片。
- [ ] **S4 权限档位与联网开关**：**已完成**显式 `sandbox.allow_network`（默认 `false` = `NetworkPolicy::Deny`）全链打通（`SandboxConfig` / `PersistentSandboxConfig` / `SandboxDto` / `SandboxPatch` / `SandboxSpec::for_permission_with_network` / `qaqh-engine` `tool_policy` / 桌面端设置页「允许沙箱联网」开关）。`PermissionLevel` 4 档→3 档物理收敛（涉及全仓既有 1..=4 契约测试与协议修订）留待下一切片。
- [x] **S5 结构化审批卡片（桌面端渲染升级）**：复用既有 `qaqh-protocol::PermissionRequestView`（零 wire 破坏）；新增 `desktop/crates/qaqh-gpui-session/src/permission_card.rs`（`timeline.rs` 净减 19 行），优先展示能力标签（写入/读取/命令执行/网络访问）、风险着色、申请理由（`justification` 优先、回退 `reason`）、等宽目标路径、动作摘要与放行后果。原始命令默认折叠交互留待下一切片。
- [ ] **S6 跨平台实测与反证**：补齐 macOS Seatbelt / Windows MXC 真机 `fs-worker` 实测，以及拆除 `write → exec` 隐式扩权后的红→绿反证。
