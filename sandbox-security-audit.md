# QAQHarness 沙箱全链路安全审计报告（修订版 r2）

> 范围：`qaqh-sandbox`（Windows + Linux）、`qaqh-tools`（执行接线 / 权限准入 / 命令分类）、`qaqh-engine`（审批升级与会话授权）、`v3_bridge/config_account/sandbox.rs` 与 `sandbox_ui.rs`。
> 性质：纯只读审计，未改动代码。r1 由三个并行只读子代理初扫；r2（2026-12-20）由复审者对 r1 做源码抽查、重排优先级并加批注。
> **核验标记**：✅ 已对照源码逐行核实 ｜ ⚠️ 部分核实 ｜ ⏳ 未核（来自 r1 子代理，修复前须逐条复核）。
> **未实测声明（宪法第 13 条）**：本报告所有结论均为**静态代码阅读**，未在 Linux / Windows 真机上复现任何利用链，也未运行任何测试。

---

## 〇、r2 修订说明

1. **改用 P 级别重排**：r1 按 CRITICAL / HIGH / MEDIUM / LOW 分级，存在“危害相同但级别不同”的问题（例如会话授权一次性关闭沙箱被列为 HIGH，而 TIOCSTI 被列为 CRITICAL）。r2 按**可利用性 × 后果 × 修复成本**重排为 P0–P3，并保留 r1 原编号（`C*`/`H*`/`M*`/`L*`）方便追溯。
2. **修正统计**：r1 总览写 HIGH 12 / MEDIUM 10，正文实际为 13 / 12。
3. **新增 5 条复审发现**（`N1`–`N5`），并在各条目下以 `💬 复审批注` 给出改进意见。
4. **新增**反证测试计划（宪法第 12 条）和 ADR 留痕清单（宪法第 10 条）。

### P 级别定义

| 级别 | 判定标准 | 门禁 |
|---|---|---|
| **P0** | 模型生成的普通命令**无需内核漏洞**即可实现：宿主 RCE、越出工作区写入，或沙箱被静默关闭/降级 | 上线前必须修复，并附红→绿反证 |
| **P1** | 需要特定条件（交互会话、特定内核、特定路径形态）才能利用；或属于诚实度问题，会让用户误判自己的防护状态 | 上线前修复，或在 UI 中诚实标注后限期修复 |
| **P2** | 资源泄漏、健壮性问题、防御纵深缺口，不能直接构成逃逸 | 排入 `v4.x` 后续切片 |
| **P3** | 风格问题、未接线死代码、弱实现 | 顺手清理，或按宪法第 2 条直接物理删除 |

### 统计

| 级别 | 数量 | 其中 ✅ / ⚠️ / ⏳ |
|---|---:|---|
| P0 | 9 | 6 / 3 / 0 |
| P1 | 14 | 6 / 1 / 7 |
| P2 | 11 | 2 / 1 / 8 |
| P3 | 7 | 0 / 0 / 7 |

---

## 一、P0（上线阻断）

### P0-1 命令分类短路 + `Unclassified` 自动放行（原 C1）✅
- **位置**：`qaqh-tools/src/permission/command_class.rs:277-284`、`qaqh-tools/src/workspace/authorization.rs:340-352`
- **机制**：只要命令包含 `$()`、反引号、`<`、`>`、后台 `&` 或未闭合引号，`classify_posix` 就直接返回 `Unclassified`，跳过敏感路径、下载器、`rm -rf`、`EnvDump` 等全部检查；而 `authorization.rs:346-347` 在 `WorkspaceWrite` 和 `SandboxRun` 下都把 `Unclassified` 自动放行。例如 `cat ~/.ssh/id_rsa > x` 就能自动执行。
- **💬 复审批注**：自动放行 `Unclassified` 本身是“沙箱兜底”的合理设计（Codex 也是这么做的）。它之所以构成 P0，是因为与 P0-8（fail-open）、Windows 无读/网隔离、P0-4（Linux 不执行 deny 规则）叠加后，“兜底”并不存在。r1 建议“`WorkspaceWrite` 只放行 `ReadOnly`”会大幅增加审批弹窗。**推荐方案**：
  1. 敏感路径和高危检查**先于**一切 `Unclassified` 短路执行；
  2. 只有同时满足“当前后端写隔离已实测通过”和“本次调用确实跑在沙箱内”时，才自动放行 `Unclassified`，否则一律转审批（fail-closed）。
  该取舍需要写入 ADR（见第六章）。

### P0-2 PowerShell / Cmd 分类器是窄黑名单（原 C2）✅
- **位置**：`command_class.rs:698-770`
- **机制**：
  - `:714` 只识别 `-` 开头的参数，因此 `del /s /q`、`rd /s` 不会被判为递归删除；
  - 按 `split_whitespace` 分词后，`iex(New-Object …)` 变成 `iex(new-object`，绕过 `:729` 的检测；
  - `& (gcm i*x)`、`$env:` 枚举、`[Net.WebClient]`、`Set-Content`、`Start-Process`、`certutil`、`bitsadmin`、`python -c` 都返回 `Unclassified`，并在没有网络隔离的 Windows 上被自动放行。
- **💬 复审批注**：PowerShell 的变形空间是无限的，靠补黑名单永远补不完。**不要把补黑名单当作修复**。正确做法与 P0-1 相同：在 Windows 上，只要写隔离没有实测通过、网络隔离也不存在，`Unclassified` 就不得自动放行。黑名单只用来改进审批弹窗里的风险提示文案。

### P0-3 调用方可控环境变量注入到沙箱外的包装进程（原 C3）✅
- **位置**：`qaqh-tools/src/process/exec/direct.rs:166-174`、`pty_exec.rs:47-61`、`handler.rs:211-214`、`qaqh-sandbox/src/lib.rs:373,499`
- **机制**：环境变量的叠加顺序是 `minimal_child_env` → `env_overlay` → 调用方 `args.env` → `forced_child_env`。其中 `forced_child_env` 只覆盖 `PAGER`/`GIT_*` 等少数几个键，所以调用方传入的 `LD_PRELOAD`、`LD_LIBRARY_PATH`、`PATH` 都会原样生效。与此同时，`lib.rs:373` 写的是不带路径的 `"bwrap"`，也没有使用 `--clearenv`。结果是：命名空间建立**之前**，包装进程就已被劫持，等于完全逃逸。
- **修复**：`bwrap` 解析为可信绝对路径；包装进程使用独立的最小环境；调用方 env 只通过 `bwrap --clearenv` 加白名单 `--setenv` 注入到沙箱内部；屏蔽 `LD_*`、`PATH`、`BASH_ENV`、`PROMPT_COMMAND`、`NODE_OPTIONS`、`QAQH_SANDBOX_EXEC`。
- **💬 复审批注**：根因是“包装进程的环境”和“沙箱内命令的环境”混在同一个 `Command` 上。修复时应把两者拆成两个类型，从类型层面杜绝混用，而不是在原有路径上加黑名单。

### P0-4 Linux `bwrap` / Landlock 完全不执行 `deny_write_paths` 与 `writable_files`（原 C4）✅
- **位置**：`qaqh-sandbox/src/lib.rs:380-390,504-509`、`linux.rs:115-151`（在 `win/**` 之外，全仓 grep 这两个字段的引用为 0）
- **机制**：工作区可写时，沙箱内进程可以篡改 `.git/hooks/*`、`.git/config`（`core.fsmonitor` / `core.sshCommand`）、`.qaqh/skills/*`，宿主下次运行 `git` 或加载 skill 时就会执行这些代码，构成宿主 RCE。
- **修复**：在 `--bind` 可写根目录之后，对每个 deny 路径追加 `--ro-bind`（路径不存在时用 `--tmpfs` 占位）；`writable_files` 单独 `--bind`；Landlock 侧拆分授权，避免直接授权包含被拒子路径的父目录。

### P0-5 Windows 受保护目录漏项，且 Deny 掩码过弱（原 C6）⚠️
- **位置**：`qaqh-sandbox/src/sbx_map.rs:17-27` ✅、`win/acl.rs:31,36` ✅、`win/policy.rs:93,154-162` ⏳、`win/redirect.rs:53-55` ⏳
- **机制**：
  1. 只保护 `.git/hooks` 和 `.qaqh/skills`，并且要求目录已存在（`exists()`）才挂 Deny，漏掉了 `.git/config`、`HEAD`、`refs`，以及尚未创建的保护目录；
  2. `WRITE_MASK = FILE_GENERIC_WRITE`，不含 `DELETE`、`FILE_DELETE_CHILD`、`WRITE_DAC`、`WRITE_OWNER`，而可写根授予的是 `FULL_MASK (0x001F01FF)`。子进程可以删除后重建目录，或剥掉 Deny ACE。
- **修复**：无条件保护整个 `.git`（或至少 `config`/`hooks`/`HEAD`/`refs`）和 `.qaqh/skills`，不存在的先 precreate 或在 merge 阶段二次拦截；Deny 掩码补齐上述 4 项权限；Allow 根不再授予 `WRITE_DAC`/`WRITE_OWNER`。
- **💬 复审批注**：**保护清单应与 Linux（P0-4）共用同一个常量**，放在跨平台的 `qaqh-sandbox` 公共模块中，避免两个平台的保护范围再次分叉。

### P0-6 Windows ProjFS `merge_with` 符号链接 / 重解析点 / 硬链接逃逸（原 C7）⚠️
- **位置**：`qaqh-sandbox/src/win/projfs.rs:639-655` ✅、`:676-680,720-772` ⏳
- **机制**：`walk_files`（`:648`）用 `DirEntry::file_type().is_dir()` 判断目录，符号链接和 junction 不会被递归，而是被当作普通文件推入列表，后续 copy 会顺着链接读写视图外的内容。r1 还指出：`store_is_reparse` 只检查叶子、不检查父目录（⏳），没有硬链接数检查（⏳），检查与 copy 之间存在 TOCTOU（⏳）。
- **修复**：遇到符号链接 / junction 一律拒绝合并并报告；逐级以 `FILE_FLAG_OPEN_REPARSE_POINT` 打开路径并校验 `nNumberOfLinks`；改为基于句柄的校验与写入。
- **💬 复审批注**：Windows 上创建 junction 不需要特权，所以这条链的利用门槛很低，维持 P0。修复前要先补核 `:720-772`。

### P0-7 `nt::normalize` 不折叠 `.` / `..`，路径越界（原 C8）✅
- **位置**：`qaqh-sandbox/src/win/nt.rs:24-84`、`win/redirect.rs:21-56`、`qaqh-tools/src/process/exec/sbx_bypass.rs:309-313,755-759`
- **机制**：`normalize` 完全不处理 `.` / `..`；`is_within`（`:81-83`）只做字符串前缀比较。因此 `is_within("c:\\ws","c:\\ws\\..\\secret")` 返回 true，路径会越出 `view_root`，被授予 `FULL_MASK` ACE；同样的问题也让 `mapped_cwd` 越出 `turn.root()`。
- **修复**：在 `normalize` 中拒绝任何 `.` / `..` 路径组件（fail-closed，优于“折叠”，因为折叠后的语义在存在 junction 时与真实文件系统不一致），并在 `workspace_rel` / `split_plan` / `Provider::backing` 中复核包含关系。

### P0-8 跨平台 fail-open：未验证即宣称隔离生效 / 缺后端时静默裸跑（原 C9）⚠️
- **位置**：
  - `qaqh-sandbox/src/capability.rs:87-88` ✅：Windows 用 `cached_write_isolation_verified().unwrap_or(true)`
  - `capability.rs:145` ✅：seccomp 是否可用只看 `/proc/self/status` 文件是否存在
  - `preflight.rs:65,252-257` ⏳：启动时不自动跑 preflight；线程 spawn 用 `.ok()` 吞错，状态会永远卡在 `Running`
  - `lib.rs:211-216,237-250,342-351,467-469` ⏳：Linux 缺 `HELPER_ENV` 时退回 `None`，缺 bwrap/Landlock 时退回 `ProcessHardening`
- **修复**：改为 `unwrap_or(false)`；`detect_linux` 实际检查 `HELPER_ENV` 和 `Seccomp:` 字段；`spec.enabled` 时如果缺少后端，拒绝执行或显式转入审批。
- **💬 复审批注**：这一条是 P0-1/P0-2 的“放大器”，**必须和 P0-1/P0-2 在同一个 PR 里落地**，否则改完分类器仍会因为“以为有沙箱”而自动放行。Windows 和 Linux 两部分建议拆开：Windows 部分进包 A，Linux 部分进包 C。

### P0-9 会话授权与审批隐式扩权，导致整个会话的沙箱失效（原 H1 + H2 合并升级）✅
- **位置**：`qaqh-engine/src/tool_job.rs:122-138`、`qaqh-engine/src/tool_execute.rs:125-136`、`tool_dispatch.rs:454-478` ⏳
- **机制**：
  - 用户对一条提权命令选“会话”授权后，`allow_escalated_exec = true`，此后所有免沙箱命令自动放行；
  - 对一次跨工作区写选“会话”后，`allow_write = true`，任意外部目录写都被放行；
  - 用户批准**任意一条**非提权 `exec_command`，`sandbox_spec.network` 就被改为 `disabled().network`，即开网；
  - `details.paths` 的父目录会被加入 `trusted_dirs` / `writable_roots`，可能被持久化，且没有排除自管理目录和 skill 目录（⏳）。
- **💬 复审批注**：H1 和 H2 单独看都只是 HIGH，**叠加后**的效果是：用户以为只批准了一条命令，实际在整个会话期内关掉了沙箱，因此合并升为 P0。**修复原则**：
  1. 授权粒度收敛为“命令前缀 / 具体路径”，不再整类放开；
  2. 开网必须是用户显式勾选的独立选项，不能由批准动作隐式附带；
  3. 写入 `trusted_dirs` 前过滤自管理目录与 skill 目录。

---

## 二、P1（上线前修复，或诚实标注后限期修复）

| ID | 原编号 | 标题 | 位置 | 核验 | 💬 复审批注 |
|---|---|---|---|---|---|
| P1-1 | C5 | Linux bwrap 缺 `--new-session`，存在 TIOCSTI 注入风险 | `lib.rs:371-401,499-515` | ✅（grep 结果为 0） | **从 CRITICAL 降为 P1**：Linux 6.2 起默认 `dev.tty.legacy_tiocsti=0`，旧内核才可利用。但修复只需加一个参数，**建议随包 C 顺手修**，并在 seccomp 中拦截 `TIOCSTI` |
| P1-2 | N1（新增） | PTY bwrap 路径疑似完全没有 seccomp / Landlock | `lib.rs:394-395` 直接 `-- argv`，不经过 helper | ⚠️ 只看了 PTY 路径 | 如果属实，交互式 Shell 是整个系统里防护最弱的路径。需要确认非 PTY 路径的情况；修复方向是统一由 helper 作为 bwrap 内的 init |
| P1-3 | H3 | Windows 没有网络隔离，却不向用户告警 | `permission.rs:162-167` | ⏳ | 属于诚实度问题，与 P1-11 一并处理 |
| P1-4 | H4 | `AutonomousSandbox` 漏检 skill 路径；`workspace_unset` 时允许写任意路径 | `authorization.rs:402-436` | ✅（`:411`） | `workspace_unset` 时应 fail-closed 拒绝写入 |
| P1-5 | H5 | `write_stdin` 不检查目标会话是否处于提权/免沙箱状态 | `permission.rs:447-458`、`exec_session/tool.rs:305-313` | ⏳ | 会话对象应携带 `escalated` 标记，向提权会话写入 stdin 时按提权等级审批 |
| P1-6 | H6 | seccomp 规则缺口：`AF_UNIX`/`NETLINK`/`VSOCK`/`ALG`、`io_uring`、新挂载 API、`keyctl`，且执行前没有 `close_range` | `linux.rs:153-213` | ⏳ | 建议从黑名单改为**默认拒绝的白名单 socket family**（`AF_UNIX` 视需要放行） |
| P1-7 | H7 | PTY payload 临时文件路径可预测，且先写入后 chmod | `lib.rs:270-286` | ✅ | 改用 `OpenOptions::create_new(true).mode(0o600)` 原子创建；`linux.rs:66-67` 删除前要校验路径前缀 |
| P1-8 | H8 | `SbxInteractiveSession::drop` 在异常退出时仍 `merge()` | `sbx_bypass.rs:594-599` → `settle_after_exit` → `turn.merge()` | ✅ | **原则：`Drop` 里只能回滚（`discard`），不能做提交性操作**；`merge` 只能放在显式的正常退出路径上 |
| P1-9 | H11 | `token.rs` UB / 截断 | `win/token.rs:191-197` | ✅ | `tg.Groups` 的类型是 `[_; 1]`，`.iter().take(n)` 最多返回 1 项，应改用 `slice::from_raw_parts(tg.Groups.as_ptr(), n)`；同时补上 `psid` 判空和 `SubAuthorityCount <= 15` 校验 |
| P1-10 | H13 | ProjFS 回调缺 `catch_unwind`，且不否决删除/重命名 | `win/projfs.rs:253-434` | ✅ | `extern "system"` 回调中发生 panic 属于 UB；`cb_notification` 所有分支都返回 `S_OK` |
| P1-11 | M6 | UI 在从未自检或 `elevated` 时仍显示“写隔离：已实测” | `sandbox_ui.rs:268-293` | ⏳ | **从 MEDIUM 升为 P1**：直接违背宪法第 13 条（诚实交付），并会让用户放松警惕 |
| P1-12 | H12 | `acl.rs` TOCTOU、`ensure_no_reparse_components` 遇错继续、注册表分支硬编码 `REG_FULL_MASK` | `win/acl.rs:396,689` | ⏳ | 遇错继续是典型的 fail-open，改为直接返回错误 |
| P1-13 | M1 | 8.3 短名 / `\\.\` / ADS 绕过 normalize；`Unresolved` 路径退回 inplace 直接修改真实工作区 | `win/nt.rs`、`win/redirect.rs:58` | ⏳ | **从 MEDIUM 升为 P1**：退回 inplace 等于在重定向模式下关闭了隔离。`Unresolved` 应拒绝执行 |
| P1-14 | M4 | 自管理路径守卫漏掉 `qaqh.db`、`trusted_folders.json`、`workspace-hook-trust-v1.json`、`sessions_dir()` | `permission.rs:325-332` | ⏳ | **从 MEDIUM 升为 P1**：篡改信任文件即可让下次启动自动信任恶意 hook，属于持久化投毒 |

---

## 三、P2（后续切片）

| ID | 原编号 | 标题 | 核验 | 💬 复审批注 |
|---|---|---|---|---|
| P2-1 | H9 | `Desktop::drop` 对 `HDESK` 调用 `CloseHandle`，应为 `CloseDesktop`（`win/desktop.rs:22-28,74`） | ✅ | **从 HIGH 降为 P2**：属于资源泄漏，不构成逃逸。`cap_sid_text` 拼接 SDDL 前需校验格式 |
| P2-2 | H10 | `Child` 在 `wait()` 之后 `Drop` 不关闭 Job（`win/spawn.rs:159-204`） | ✅ | **从 HIGH 降为 P2**：会泄漏 Job 对象，残留的孙进程也不会被回收。修法：`Drop` 里无条件 `CloseHandle(job)` |
| P2-3 | M2 | `RedirectTurnGuard` 只计数、不串行化并发；`scratch` 目录名可能碰撞，且早退时泄漏 | ⏳ | |
| P2-4 | M3 | 环境变量未按大小写无关去重，`TEMP`/`HOME` 等可覆盖 scratch 设置 | ⏳ | 可与 P0-3 的环境拆分一起做 |
| P2-5 | M5 | `Path::starts_with` 与 `path_within_dir` 混用；`paths` 为空时返回 true | ⏳ | 空集合返回 true 是 fail-open，建议提到 P1 一并修 |
| P2-6 | M7 | `PermissionLevel` 派生 `Ord`，导致 `SandboxRun(4) > SkipPermissions(3)` | ⏳ | 去掉 `Ord` 派生，改为显式的 `fn allows(...)` |
| P2-7 | M8 | `sidstore.rs` 非原子写入；hex 编码路径容易超过 `MAX_PATH`；`journal`/`ledger` 无上限增长 | ⏳ | |
| P2-8 | M9 | `quote_windows_arg` 漏转义 `\r`/`\x0B`/`\x0C`；对 `cmd.exe` 套用 MSVC 转义规则 | ⏳ | |
| P2-9 | M10 + N2 | ProjFS 细节：`filetime_from` 常量少乘 10（`projfs.rs:243` ✅），`cb_get_file_data` 分配未限长，`cb_get_enum` 用 `==` 代替 `&`，`merge`/`discard` 吞错，`skipped_deletions` 重复计数 | ⚠️ | **新增 N2**：单测 `projfs.rs:814` 断言的就是错误常量 `11_644_473_600_000_000`，旧实现跑这个测试是绿的，违反宪法第 12 条。修复时必须连同测试一起改为 `116_444_736_000_000_000` |
| P2-10 | M11 | `spawn.rs` 早退泄漏句柄；`wait` 在关闭 Job 前 join 管道，可能卡死；缺 UI/进程/内存限制；`ResumeThread` 返回值未检查 | ⏳ | |
| P2-11 | M12 | `preflight.rs` 用进程全局的 `SetErrorMode`；任意非 0 退出码都算“拒绝成功”；没有实测 `DELETE`/`WRITE_DAC` | ⏳ | “任意非 0 都算拒绝”会掩盖 P0-5，**修 P0-5 时要同步收紧判定条件** |

---

## 四、P3（清理 / 死代码）

| ID | 原编号 | 内容 | 💬 复审批注 |
|---|---|---|---|
| P3-1 | L | `configure_from_current_exe()` 使用 `unsafe set_var`（`lib.rs:75-77`） | 改为 `OnceLock<PathBuf>` |
| P3-2 | L | `helper_main()` 遇到未知子命令时落入 `run_helper`；`--probe-network` 只测 IPv4 | 未知子命令应直接报错退出（fail-closed） |
| P3-3 | L | `sbx_bypass.rs:475` 硬编码 `WindowsToken` 后端 | 会导致审计日志失真 |
| P3-4 → **P1** | L | `appcontainer.rs` 用 FNV-1a 哈希；profile 判定有误；`ProcessPrng` 返回值未检查 | **随 AppContainer 成为上线前提（第九章），升为 P1，并入包 D** |
| P3-5 | L | `sid.rs` 缺 `subauthorities <= 15` 校验 | 与 P1-9 一起修 |
| P3-6 | L | `spawn_teammate` 在 `ReadOnly` 下也无条件 `AutoApprove`（`permission.rs:405-428`） | 若 teammate 继承父会话权限，应升为 P1，需复核 |
| P3-7 | L | 未接线代码：`acl::revoke_ace` / `restore_dacl_from_sddl`（且 `sddl_snapshot_roundtrip_restores_dacl` 当前为红灯）、`ledger` 只写不读、`AppContainer`/`readable_roots`/`capabilities`/`writable_registry_keys` 零接线、`win/env.rs` 与 `minimal_child_env` 分叉 | 按宪法第 2 条，**要么在包 D 中接线，要么同一 PR 物理删除**，不允许长期保留死代码。红灯测试不能被 `#[ignore]` 掩盖。**r2 补充**：`win/sidstore.rs:88-89` 调用了 `appcontainer::container_name` / `ensure_profile`，r1 所说的 AppContainer “零生产接线”不完全准确（⏳ 需确认 sidstore 这条路径是否在生产中可达）。随第九章决策，`revoke_ace` / `ledger` 回收必须接线，不再允许删除 |

---

## 五、修复包（按 P 级别重排）

| 包 | 内容 | 平台 | 前置条件 |
|---|---|---|---|
| **A 准入层** | P0-1、P0-2、P0-8（Windows 部分）、P0-9、P1-4、P1-5、P1-14、P2-5 | 跨平台逻辑 | 先合入 ADR「`Unclassified` 放行条件」 |
| **B Windows 内核** | P0-5、P0-6、P0-7、P1-8、P1-9、P1-10、P1-12、P1-13、P2-11 | Windows | P0-5 与 P2-11 必须同一个 PR |
| **C Linux 执行面** | P0-3、P0-4、P0-8（Linux 部分）、P1-1、P1-2、P1-6、P1-7 | Linux | 先确认 P1-2 |
| **D AppContainer 接通与诚实度** | P1-3、P1-11、P3-4、P3-5、P3-7；按第十章 B8 接通 AppContainer，接通 ACL ledger 回收 | Windows 为主 | 所有者已决策（第九章） |
| **E 杂项** | 其余 P2 / P3 | — | 无 |

推荐顺序：**A → B/C 并行 → D → E**。在 A 合入之前，P0-8 的 fail-open 会让 B、C 的成果无法体现在准入决策上。

---

## 六、ADR 留痕清单（宪法第 10 条）

1. **`Unclassified` 自动放行条件**：明确“沙箱兜底”的前提是写隔离已实测通过；记录被否决的“`WorkspaceWrite` 只放行 `ReadOnly`”方案，以及否决理由（审批疲劳）。
2. **会话授权粒度**：按命令前缀 / 具体路径授权，开网作为独立选项；记录被否决的“整类授权”方案。
3. **跨平台受保护路径单一来源**：Windows 与 Linux 共用同一份保护清单。
4. **Windows 隔离路线**：AppContainer 是否作为上线前提；如果不是，UI 必须诚实标注“仅写隔离，无读隔离 / 无网络隔离”。
5. **ACL ledger 回收策略**：确定 `revoke_ace` 是接线还是删除。

---

## 七、反证测试计划（宪法第 12 条，仅 P0）

| ID | 红→绿用例（旧实现必红） |
|---|---|
| P0-1 | 在 `WorkspaceWrite` 下 `classify("cat ~/.ssh/id_rsa > /tmp/x")`，断言结果不是 `AutoApprove` |
| P0-2 | `del /s /q C:\x`、`iex(New-Object Net.WebClient)` 在写隔离未实测时，断言不自动放行 |
| P0-3 | 传入 `env={"LD_PRELOAD":"/tmp/x.so","PATH":"/tmp"}`，断言包装进程实际收到的 env 中不含这两项，且 argv[0] 是绝对路径 |
| P0-4 | Linux 集成测试：沙箱内执行 `echo x > .git/hooks/pre-commit`，断言失败 |
| P0-5 | Windows 集成测试：`.git/config` 不可写；对已挂 Deny 的目录执行 `rmdir` + 重建失败 |
| P0-6 | 在视图中创建指向工作区外的 junction，断言 merge 拒绝合并 |
| P0-7 | `is_within("c:\\ws","c:\\ws\\..\\secret")` 返回 false；`normalize` 对含 `..` 的路径返回 `Err` |
| P0-8 | preflight 未运行时，`capabilities().write_enforced == false` |
| P0-9 | 对一条命令选会话授权后，另一条提权命令仍需审批；批准非网络命令后 `network` 仍为 `Deny` |

---

## 八、未核范围（修复前须逐条复核）

P0-5 的 `policy.rs` / `redirect.rs` 部分、P0-6 的 `:676-772`、P0-8 的 `preflight.rs` 与 `lib.rs` 部分、P0-9 的 `tool_dispatch.rs`；P1 中标为 ⏳ 的 7 条；P2 中标为 ⏳ 的 8 条；P3 全部。

---

## 九、所有者决策记录（2026-12-20）

| ADR | 决策 | 影响 |
|---|---|---|
| ① `Unclassified` 放行条件 | **采纳**：只有“当前后端写隔离已实测通过”且“本次调用确实跑在沙箱内”时才自动放行，否则一律审批；敏感/高危检查先于一切短路 | 包 A 可以开工 |
| ④ Windows 隔离路线 | **AppContainer 为上线必要条件**（已拖延太久，不再以“仅写隔离”上线） | 包 D 升为上线阻断；P3-4 升为 P1；ADR⑤（ledger 回收）必须选“接线” |
| ④-a `WindowsToken` 单独模式去留 | **物理删除**（所有者决策） | 见 B8“零兼容”条；P3-3 随之自然消失 |
| ④-b loopback | **默认接受 loopback 隔离，不做 `CheckNetIsolation` 豁免**（所有者授权复审者代为决策） | 理由见 B8 |
| ④-c LPAC | **v1 采用普通 AppContainer，不用 LPAC**（所有者授权复审者代为决策）；LPAC 作为“暂缓”方案写入 ADR | 理由见 B8 |

> [!IMPORTANT]
> 以上两项须在包 A / 包 D 首个 PR 中落为 `docs/adr/` 正式文件（状态：`已采纳（未实施）`），实施完成后再改为 `已实施`（宪法第 10 条）。

---

## 十、硬边界设计（修复须满足的不变量）

> 每条硬边界都要做到**可机器验证**：要么由类型系统保证，要么有 CI 守卫（`rg == 0` 一类）或不变量测试兜底。任何 PR 只要突破其中一条即打回，不接受“这里特殊”的豁免。

### B1 能力证明单一权威（对应 P0-8 / P0-1）
- 引入不可伪造的“隔离证明”类型（例如 `EnforcementProof`），**只有** preflight 在当前进程、当前后端实测通过后才能构造（私有构造器，不提供 `Default`、不派生 `Deserialize`）。
- “自动放行 `Unclassified`”和“UI 显示已实测”这两件事都**只能**以持有该证明为前提。拿不到证明的唯一结果是 fail-closed。
- CI 守卫：`qaqh-sandbox` 中 `unwrap_or(true)` 的出现次数为 0；`cached_write_isolation_verified` 的返回值禁止被 `unwrap_or*` 消费。

### B2 准入顺序固定（对应 P0-1 / P0-2）
- 准入判定的顺序**固定**为：自管理/受保护路径 → 敏感路径 → 高危分类（删除/下载/代码执行/环境转储）→ 能力证明 → 自动放行。
- 分类器对“看不懂”的命令只能返回 `Unclassified`，**不得**返回 `ReadOnly`；`ReadOnly` 只能由白名单正向判定得出。
- Windows 非 POSIX 分类器仅用于生成风险提示文案，**不参与放行决策**。

### B3 包装进程与沙箱内命令的环境分离（对应 P0-3 / P2-4）
- 包装进程（`bwrap` / `qaqh-sandbox-exec` / Windows helper）与沙箱内命令的环境使用**两个不同类型**，禁止共用同一个 `Command::envs` 链。
- 包装进程的环境只能由代码内固定白名单生成，调用方 env 只能注入到沙箱内部（`--clearenv` + `--setenv`，Windows 侧写入 CreateProcess 的环境块）。
- 包装程序一律使用启动时解析并缓存的**绝对路径**。CI 守卫：argv[0] 为裸字面量 `"bwrap"` 的出现次数为 0。
- 环境变量键在 Windows 上按大小写无关去重，且后写者胜出的规则要有测试固定下来。

### B4 受保护路径单一来源（对应 P0-4 / P0-5 / P1-14）
- 跨平台只维护一份常量清单，至少包括：`.git`（整体，或至少 `config`/`hooks`/`HEAD`/`refs`/`info`）、`.qaqh/`（含 skills、信任文件）、`qaqh.db`、`trusted_folders.json`、`workspace-hook-trust-v1.json`、`sessions_dir()`。
- 所有后端（Linux bwrap、Landlock、Windows Token、AppContainer、ProjFS redirect）都必须从这份清单派生规则。**不允许**以 `exists()` 作为条件：路径不存在时用占位（Linux `--tmpfs` / `--ro-bind /dev/null`，Windows precreate 加 Deny 或 merge 阶段拦截）。
- Windows Deny 掩码 ⊇ `FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER`；可写根的 Allow 掩码不得包含 `WRITE_DAC` / `WRITE_OWNER`。

### B5 路径规范化 fail-closed（对应 P0-7 / P1-13 / P2-5）
- 规范化函数对 `.`、`..`、8.3 短名、`\\.\`、`\\?\GLOBALROOT`、ADS（`:`）、盘符相对路径一律返回错误，**不尝试修正**。
- 包含关系判断只能按路径组件比较，禁止字符串前缀比较；`paths` 为空集合时判定为“不在范围内”。
- 路径解析得到 `Unresolved` 的唯一结果是拒绝执行，**禁止**回退到 inplace。

### B6 回滚与提交分离（对应 P1-8 / P0-6）
- `Drop`、panic、kill、超时这些路径上**只允许 `discard`**；`merge` 只能在“进程正常退出且调用方显式确认”的路径上被调用，并且 `merge` 的接收者要按值消费 turn（`self`），防止重复调用。
- merge 遇到符号链接、junction、重解析点或硬链接数 > 1 的文件时，整体拒绝并报告，不做部分合并。

### B7 授权最小化（对应 P0-9 / P1-5）
- 会话授权的粒度是“命令前缀”或“具体路径”，禁止出现 `allow_escalated_exec` / `allow_write` 这类整类布尔开关。
- 批准动作**不得**隐式修改 `NetworkPolicy`；开网只能来自用户在审批界面显式勾选的独立选项。
- 写入 `trusted_dirs` / `writable_roots` 之前，必须先经过 B4 清单过滤。
- 交互会话要携带自己的提权等级；`write_stdin` 按目标会话的等级审批。

### B8 Windows AppContainer 接通（对应第九章决策 ④）
- **生产后端定义**：Windows 上线的沙箱 = AppContainer（提供读隔离与网络隔离）+ 现有写隔离（ACL / 可选 ProjFS redirect）。`WindowsToken` 单独存在时**不得**被报告为“沙箱已生效”。
- **能力集**：默认空能力集，即不含 `internetClient` / `privateNetworkClientServer`，以此实现网络隔离；开网审批通过后才附加网络能力，并且只作用于本次进程。
- **读隔离**：除系统目录外，用户目录默认不可读；工作区、`readable_roots`、工具链目录（如 `%USERPROFILE%\.cargo`、`%APPDATA%\npm`，由配置声明）通过 ACL 授予 AppContainer SID 读权限。`~/.ssh`、浏览器配置、凭据目录**永不**授予。
- **ACL 生命周期**：每一条授给 AppContainer / cap SID 的 ACE 都必须写入 ledger，并在会话结束或启动自愈时通过 `revoke_ace` 回收。ledger 写入要原子化（临时文件 + rename）并设置上限。
- **预研风险（必须先做技术验证）**：
  1. ConPTY 与 AppContainer 的兼容性；
  2. ProjFS 虚拟化根目录对 AppContainer SID 的 ACL；
  3. 工具链（cargo / node / git / python）在 AppContainer 下还需要哪些读授权。
  预研结论写入 ADR④。
- **loopback 决策（④-b）**：默认接受 AppContainer 的 loopback 隔离，**不做** `CheckNetIsolation` 豁免。理由：
  - 豁免需要管理员权限，且是持久、全局的系统配置改动，超出工具应有的宿主边界；
  - 豁免是按 AppContainer 生效的，开启后沙箱内进程就能访问宿主上所有 localhost 服务（数据库、开发用的管理接口、QAQHarness 自身的本地端口），等于开了一个横向移动通道。
  需要宿主访问的长驻服务（如 `npm run dev`）走现有的“提权执行”审批路径，按单条命令授权（受 B7 约束，不得整类放开）。审批界面对这类命令要显式说明“此命令将在沙箱外运行”。如果 D-0 预研发现这会严重影响日常开发，再另开 ADR 重议，不在本轮放宽。
- **LPAC 决策（④-c）**：v1 采用普通 AppContainer。理由：
  - 主要威胁是读取用户目录下的凭据。用户目录的 ACL 默认不包含 `ALL APPLICATION PACKAGES`，普通 AppContainer 就已经读不到；
  - LPAC 额外挡住的主要是系统目录和 Program Files 这类公开内容，安全收益小；代价却是 COM、注册表、加密 API 和大量工具链需要逐一补能力或 ACL，会把已经拖延的包 D 进一步拉长。
  LPAC 在 ADR④ 中记为“暂缓”，重启条件：普通 AppContainer 稳定运行一个版本周期，且出现需要屏蔽系统范围读取的具体威胁。
- **零兼容（宪法第 2 条，所有者已决策 ④-a）**：AppContainer 通过验收的同一窗口内，**物理删除** `WindowsToken` 单独模式，包括：
  - `SandboxBackend::WindowsToken` 枚举变体；
  - restricted token / cap SID 写隔离平面中不再被 AppContainer 复用的代码；
  - 对应的 preflight 分支和 `sbx_bypass.rs:475` 的硬编码（P3-3）。
  `WindowsRedirect`（ProjFS）只有在重建为“ProjFS 视图授权给 AppContainer SID”后才能保留；如果不能在同一窗口完成重建，就一并删除，以后再作为新能力重新引入。
  AppContainer 不可用时，唯一的结果是 fail-closed：所有执行都走提权审批，**禁止**回退到任何其他 Windows 后端。

### B9 FFI 边界（对应 P1-9 / P1-10 / P2-1 / P2-2）
- 所有 `extern "system"` 回调用 `catch_unwind` 包裹，回调内禁止 `unwrap` / `expect` / 可能 panic 的 `lock().unwrap()`。
- 所有 Win32 句柄用 RAII 新类型封装，每种句柄对应正确的释放 API（`HDESK` → `CloseDesktop`，Job → `CloseHandle`，且无条件释放）。
- 对变长 Win32 结构（`TOKEN_GROUPS` 等）先检查 `ERROR_INSUFFICIENT_BUFFER`，再用对齐的缓冲区和 `slice::from_raw_parts(ptr, count)` 访问。

### B10 诚实度（对应 P1-3 / P1-11）
- UI 与日志中的隔离状态只能取自 B1 的证明。状态至少区分为：`未自检` / `自检中` / `已实测（列出读/写/网各维度）` / `失败` / `降级（列出缺失维度）`。
- 任何一个维度缺失（例如网络隔离），都要在执行前的审批界面显式展示，不得因为其他维度通过而被抑制。

### B11 代码规模（宪法第 8 条）
- 以下文件超过 1,000 行，处于**净行数只减不增**管制：`workspace/authorization.rs`（1186）、`workspace/execution.rs`（1322）、`workspace/audit/v2.rs`（1308）、`preflight.rs`（1035）。B1/B2/B7 的新逻辑必须放进新的子模块，在这些大文件里只允许 ≤ 10 行的接线代码。
- 接近阈值的文件（`permission.rs` 953、`command_class.rs` 933、`projfs.rs` 885）不得因本次修复突破 1,000 行；修 P0-6 / P1-10 时，建议把 ProjFS 回调与 merge 拆成独立模块。

### B12 CI 守卫汇总（新增，须给出红→绿证明）
| 守卫 | 条件 |
|---|---|
| fail-open | `qaqh-sandbox/src` 中 `unwrap_or(true)` 出现 0 次 |
| 裸包装程序 | argv 构造处字面量 `"bwrap".into()` 出现 0 次 |
| 整类授权 | `allow_escalated_exec` / `allow_write` 布尔字段出现 0 次 |
| Drop 提交 | 任何 `impl Drop` 内调用 `merge(` 0 次 |
| 受保护清单 | 受保护路径字面量只出现在单一常量模块中（出现次数 = 1） |
| 大文件 | 第 B11 条中列出的文件，净行数 ≤ 基线 |
| Token 后端处决 | 包 D 合入后，`WindowsToken` 标识符在生产代码中出现 0 次 |
| 无回退 | Windows 后端选择逻辑中，AppContainer 失败后只有“拒绝 / 转审批”一个出口（由测试固定） |

## 十一、沙箱方案探究：采用 Microsoft MXC 替代自研隔离后端（2026-12-20，探究中）

> [!IMPORTANT]
> **状态：探究中（未决策、未实施）。** 本章关于 MXC 的事实全部来自 2026-12-20 的网页检索摘要，**未读其仓库源码、未实测**。以下列出的“据称”项必须在调研验证（spike）中逐条核实，核实前不得作为决策依据。

### 11.1 MXC 概况（据检索摘要，待核实）
| 项 | 据称 | 核实状态 |
|---|---|---|
| 仓库 / 名称 | `github.com/microsoft/mxc`，Microsoft eXecution Containers | ⏳ |
| 许可证 | MIT | ⏳ |
| 成熟度 | 2026-10-07 宣布 Windows 11 GA；各后端成熟度不一，部分能力仍是预览 | ⏳ |
| 平台 / 后端 | Windows（进程/会话隔离、进程容器）、Linux、macOS（Seatbelt），最重可用到虚拟机 | ⏳ |
| 策略模型 | 统一 JSON / 强类型 SDK 策略，覆盖文件、网络、环境变量、注册表、UI | ⏳ |
| SDK | Rust / TypeScript / .NET | ⏳ |
| 背书 | 据称是 GitHub Copilot 本地沙箱的底层 | ⏳ |
| 系统门槛 | 需要特定 Windows 11 版本和更新 | ⏳ |

### 11.2 分层适用性：MXC 只能替代执行层，不能替代准入层
| 层 | 涉及发现 / 包 | 能否由 MXC 替代 | 结论 |
|---|---|---|---|
| 准入 / 策略层（命令分类、授权、`Unclassified` 放行、敏感路径判断） | C1、C2、H4、ADR ①、**包 A** | ❌ 这是本仓业务语义，换后端后漏洞仍在 | **与本探究无关，立即按原计划执行** |
| Windows 内核层（token / ACL / desktop / ProjFS / AppContainer / Job） | C6–C9、H9–H13、M10、**包 B / 包 D**、ADR ④ / ⑤ | ✅ 正好是 MXC 的主场 | 调研验证通过后整体替换 |
| Linux 执行层（bwrap / seccomp / Landlock / new-session） | C3–C5、P1-2、**包 C** | ⚠️ 要看 MXC 的 Linux 后端成熟度 | 调研验证时单独评估，不通过则包 C 仍然自研 |
| 审计 / 审批投影 | 审计 v2、Ringing 审批视图 | ❌ 仍是本仓职责 | 需要把 MXC 的拒绝事件映射进来 |

### 11.3 调研验证清单（建议 1–2 天，在独立 worktree `../qaqh-wt-mxc-spike` 中进行，不合入 main）
**S1 事实核实**：核对 11.1 表中每一项（许可证、GA 范围、Rust SDK 是纯 crate 还是外部二进制 / 服务、Windows 最低版本），结果回填本表。

**S2 对照硬边界 B1–B12 逐条打勾**，重点：
- 写隔离能否被证明（对应 ADR ① 的“preflight 已验证写隔离”前提）：MXC 能否给出机器可检查的“策略已生效”回执；
- 受保护路径（`.git`、`.qaqh`、配置目录等）能否只读覆盖，并且不会被子路径授权绕过；
- 子进程树能否完整回收，超时 / 取消后有没有孤儿进程（对应 H1）；
- 网络：loopback 的默认行为是否与 ④-b 决策一致（默认隔离，提权才放行）；
- **Fail-Closed**：策略解析失败、后端不可用、系统版本不满足时，是否一律拒绝，而不是静默以无沙箱方式运行（对应 B12“无回退”守卫）。

**S3 集成形态**：
- IPC / SDK 能否走纯 `async`，不碰中央同步 `Mutex<AgentRegistry>`（宪法第 6 条）；
- PTY 场景：能否把原始 PTY 字节透传给终端（Ringing 初心：原始 PTY 字节直喂终端）；
- 依赖体积、编译时间，以及对 8 GiB 宿主机构建的影响（宪法第 14 条）。

**S4 Linux 后端**：能否替代 bwrap + seccomp + Landlock 整条链路，包括 PTY 路径（P1-2）。不能替代就记为“包 C 保持自研”。

**S5 可观测性**：拒绝 / 违规事件能否结构化取出，映射到审计 v2 和审批 UI（View-Ready，不让前端猜）。

**S6 反证样例**：在调研验证中用 MXC 重跑第七章的 P0 反证场景（Windows 部分：越权写受保护路径、逃逸桌面 / 窗口站、token 提权、子进程逃逸），记录哪些在 MXC 下天然变绿。

### 11.4 决策门与宪法约束
- **门槛**：S1–S6 全部完成，并且 S2 中与 P0 相关的边界全部满足，才允许进入采纳决策；任何一项“据称”未核实都不得采纳。
- **如果采纳**：
  - 新建 ADR“采用 MXC 作为 Windows（及可选 Linux）隔离后端”，状态 `已采纳（未实施）`，并**显式取代** ADR ④、④-a/b/c、⑤；被否决的“自研 AppContainer + ACL 台账”方案同样留痕（宪法第 10 条）；
  - **零双后端**：MXC 验收通过后，在同一窗口物理删除 `win/**`、`WindowsToken`、`WindowsRedirect`（ProjFS）及其 preflight 分支；禁止保留“MXC 失败时回退到自研后端”的逻辑（宪法第 2、3 条）；
  - B12 守卫随之更新：“Token 后端处决”扩展为“自研 Windows 后端标识符出现 0 次”；
  - Windows 发布阻塞项从“包 D：自研 AppContainer + ACL 台账”改为“包 D'：接入 MXC + 物理删除旧后端”。
- **如果否决**：在 ADR ④ 中记录否决理由（例如系统版本门槛、Linux 后端不足、集成形态冲突），按原包 D 执行。
- **与本探究无关的事项**：包 A（准入层）不等待本探究，立即开工。

### 11.5 对测试交接文档的影响
- `sandbox-test-handoff.md` 中包 A 的测试不受影响；
- 采纳 MXC 后，包 B / 包 D 中针对自研 Windows 原语的单元测试（token、desktop、ProjFS 回调、ACL 台账）随代码一并删除，改为“策略 → MXC 行为”的集成反证测试（S6 场景固化）；
- 在本探究决策前，不要为将被替换的 Windows 原语编写新测试，避免浪费。

### 11.6 研判回填（2026-12-20，团队三路研判；详见 ADR-0079，状态：`提议中`）

- **固定基线**：`github.com/microsoft/mxc` tag v1.3.0 = `6ed7dd96129b1acce9abcf612a353e5ef93cf20c`；三份报告分别在 spike 分支：facts @ `2c182fb5`、boundaries @ `0c3b520d`、poc @ `2daea260`（未合 main）。本机 Windows 11 Pro 26H2 build 26300.10253。
- **对 §11.1 的核实修正**：①「策略模型覆盖注册表」**不属实**（v1.3.0 稳定/开发 schema 与 ProcessContainer 文档均无注册表策略字段）；②「2026-10-07 Windows 11 GA」属实，但为**混合可用性**：ProcessContainer 改进 preview、local MicroVM experimental、IsolationSession 用 Windows Preview APIs；同日也是 SDK v1.0.0 首发。③ Rust SDK 是进程内静态链接 crate 但**全部同步阻塞**；`wxc-exec.exe` 只是 CLI/测试通道。
- **实测（S2/S3/S5/S6 部分）**：Node 预编译 SDK 与 Rust `mxc-sdk 1.3.0`（最小 crate，debug 6m54s）均跑通 ProcessContainer；写隔离、读隔离（`%USERPROFILE%` canary 拒读）、默认网络全拒含 loopback、短时进程树回收、fail-closed、`captureDenials{block}` 结构化拒绝均有本机实测。工具链（node/cargo）需显式只读目录授权（#1950 可配置解决）；UI 默认 `ui.disable:true` 会使 whoami/node/powershell 等报 `0xC0000142`；Rust `spawn_with_pty` 不支持 ProcessContainer（Node workaround 实测可交互）；无 overlay/COW；**无**事后"策略已强制执行"回执（B1 须 QAQH 自建行为自检）。
- **P0 相关缺口**：#1822「改名可写祖先绕过嵌套 ro/deny 路径」在 v1.3.0 本机复现；实测只有 **rw 根的直接子项**（顶层 `.git` / `.qaqh` 整目录、顶层 `qaqh.db` / `trusted_folders.json`）安全；`denied` 父下更具体 rw 子授权会被重新放行；缺失 deny 目录会启动失败（缺失 ro 父链无效）。若采用 MXC，策略生成器必须锁定"顶层直接子项 + 不授后代 + 预创建占位"形态并加机器反证；若产品要求任意嵌套保护，则当前不满足。
- **门槛判定**：S1 通过；S2/S3/S5/S6 部分通过、S4（Linux）未测；按 §11.4 **尚不能正式采纳**。建议优先 MXC、**暂不启动自研 AppContainer 实现**，待所有者裁决（仅 Windows 范围、顶层保护形态、失去 ProjFS 回滚语义、UI 取舍、遥测/再分发合规）并补证后另立采纳 ADR。Linux 包 C 保持自研。
- **未验范围**：硬链接/junction/重解析点/8.3/ADS、提权/token、UI 剪贴板/注入/桌面、长驻泄漏（#1486/#1487/#1840）、ProjFS×MXC（#1994）、release 遥测外联。详见 poc-report §5–§7 与 facts-report §10。

### 11.7 基线实测新增发现（2026-12-20，CI 基线首跑；非 r2 原清单）

1. **WindowsToken 沙箱与 .NET 11 / PowerShell 7.7 的嵌套子进程不兼容（新增候选 P1，待复审定级）**。`qaqh-tools` 单测 `process::exec::tests::pwsh_captured_utf8_child_output_survives_oem_host` 经 `make_ctx → SandboxSpec::workspace_write → resolve_windows_backend → WindowsToken` 执行；外层 `pwsh` 可跑，但其嵌套 `pwsh` 访问 `\\.\pipe\LOCAL\dotnet_<guid>` 被拒（`Access to the path ... is denied`），测试进程以 `0xe06d7363` 收尾。同一嵌套脚本在沙箱外手工运行成功。该 pipe 名与 dotnet/runtime PR #125643 为 .NET 11 的 Windows 子进程 stdout/stderr 父端引入的异步命名管道一致（本机 PowerShell 7.7.1）。影响：Windows 沙箱内的 PowerShell 7.7 脚本再派生重定向子进程（含嵌套 pwsh/node 等 .NET 11 进程）会失败；**属 WindowsToken 后端兼容性缺陷**，采纳 MXC（或切换 AppContainer）后须复验。复现证据：`core/crates/qaqh-tools/src/process/exec/tests.rs:563`；完整日志见 lead 工作记录（PR-0 基线）。
2. **P1-14 已实现部分修复（未合入）**：包 A 切片 `feat/sandbox-pkg-a-misc` @ `0b5a1ca9`——自管理谓词补 `qaqh.db`/`-wal`/`-shm`、`security/workspace-hook-trust-v1.json`、`data_dir/workspace/sessions`；新增 `is_exec_self_administration_path` 只作用于 exec 守卫（保留"普通会话数据可读"的既有契约），使 `exec_cwd_in_session_dir_blocks_auto_approve_even_for_relative_reads` 由红转绿（原 HEAD 必红）。
3. **既有测试/实现漂移（非沙箱）**：`qaqh-tools --lib` 的 `workspace::v2::tests::web_fetch_declares_network_host_and_fails_closed_on_bad_args` 期望缺 `url` 报 `resource_missing`，实得 `field_violation`；未修、未定预期归属，交后续小修。
4. **A2UI 资源 CRLF 泄漏（测试健壮性，已修）**：`bundled_qaqh_a2ui_skill_example_compiles_cleanly` 在 Windows `text=auto` CRLF 检出的 worktree 下按 LF 查围栏必失败；PR-0 `9a48539a` 归一化后变绿，断言不变。
5. **CI 基线口径**：`qaqh-tools --lib` 在 Windows 有以上 3 项既有红灯（其余 462 项全绿）；PR-0 的 `sandbox-tools-baseline` 先在 Windows 只纳入 `qaqh-sandbox --lib`（38/38 绿），`qaqh-tools --lib` 与 Linux 沙箱集成只在 ubuntu 端纳入；Windows `qaqh-tools --lib` 待 `pr0-tools-red` 消红后恢复（见 ADR-0078 基线记录）。

### 11.8 所有者裁决（2026-12-20，第二阶段启动）

- 第一阶段 PR-0、包 A 与三路 MXC 研判已合入 `main` 并清理全部旧 worktree（`main` 未 push）。随后所有者指示：**第二阶段优先确保 Windows 落地；Linux/macOS 冻结，Linux 待 release 后另排期。**
- 据此新增 [ADR-0080](../docs/adr/0080-windows-mxc-execution-layer-and-linux-freeze.md)（状态：`已采纳（未实施）`）：Windows 唯一执行层为 MXC ProcessContainer（`mxc-sdk =1.3.0`，进程内 Rust SDK、管道会话）；ADR-0076 / ADR-0077 被取代，ADR-0079 保留为研判证据。接受 ADR-0079 的 B4 顶层形态、无 ProjFS 回滚、`UiPolicy.disable=false` 与遥测空路径等取舍；Linux/macOS 本阶段仅冻结，不做扩展。
- 本阶段完成判据、MXC 证明自检义务与旧 Windows 后端删除清单见 ADR-0080；实施完成前不得声称 Windows 沙箱已按 MXC 落地。

### 11.9 第二阶段 Windows MXC 落地（2026-12-21）

- ADR-0080 的核心实现已落地并合入集成分支：Windows 唯一后端切到 MXC ProcessContainer，真实行为探针签发 `EnforcementProof`，旧 `win/**`/ProjFS/Token 后端与 `qaqh-tools` 旧执行实现物理删除，协议/桌面后端词表与文案同步，`protocol_rev` 13→14，新增 `scripts/sandbox-b12-guard.sh`。
- 验证：`qaqh-sandbox` lib 37 + MXC 实机集成 7 + proof 1；`qaqh-tools` lib 501 passed / 0 ignored（旧 pwsh 红转绿，web_fetch 期望与严格解码对齐）；`qaqh-engine` `tool_job::` 36（跳过既有 settlement 红）；`qaqh-core` sandbox 映射 1；`qaqh-protocol` 40+6。未跑全 workspace、desktop 编译、既有 settlement 红、真实 GUI/长驻边界。
- 偏差与未验详见 ADR-0080 §实施记录（特别是：无证明不自动转沙箱外审批；未做 per-spec 证明哈希；未自动启动 preflight；审批 UI 字段/一次性开网未扩展；GitHub-hosted Windows runner 的 MXC 能力未验证，真实 MXC 测试暂未设为 CI 阻塞门禁）。Linux/macOS 仍冻结，Linux 包 C 待 release 后另排期。
