# QAQHarness 沙箱全链路安全初扫报告

> 范围：`qaqh-sandbox`（Windows + Linux）、`qaqh-tools`（执行接线 / 权限准入 / 命令分类）、`qaqh-engine`（审批升级与会话授权）、`v3_bridge/config_account/sandbox.rs` 与 `sandbox_ui.rs`。
> 性质：纯只读初扫（未改动代码）；关键 CRITICAL 项已交叉核对源码，其余项来自三个并行只读审计子代理。建议正式上线前重点复核所有 **CRITICAL / HIGH**。

---

## 一、总览统计

| 级别 | 数量（去重后） | 最核心风险 |
|---|---:|---|
| **CRITICAL** | 9 | 审批分类短路自动放行、Linux `bwrap` 注入与无 `--new-session`、Linux 未执行 `deny_write_paths`、Windows ProjFS 合并与 `..` 逃逸、`WRITE_MASK` 绕过保护目录、`.git/config` 未保护 |
| **HIGH** | 12 | 全局多处 fail-open（`unwrap_or(true)` / 静默退裸跑）、会话级提权/写授权过宽、批准即自动开网、`AutonomousSandbox` 漏检 skills、`write_stdin` 可注入免沙箱会话、`Desktop`/`Job` 句柄泄漏、`token.rs` UB/截断、ProjFS FFI panic、`acl.rs` TOCTOU/硬链接 |
| **MEDIUM** | 10 | 并发 redirect 竞态、`scratch` 碰撞与泄漏、env 重复键覆盖、`journal`/`ledger` 无限膨胀、Windows 参数转义、UI `"已实测"` 误报、`PermissionLevel` 枚举序陷阱、ProjFS 时间戳/分配 Bug |
| **LOW / 未接线** | 6 | `unsafe set_var`、`helper_main` fallback、`appcontainer` 弱哈希与未接线、`acl::revoke_ace` / `ledger` 零生产调用 |

---

## 二、CRITICAL（上线前必阻断）

### C1. `classify_posix` 提前短路为 `Unclassified`，且 `admit_with_context` 自动放行 `Unclassified`
- **位置**：`core/crates/qaqh-tools/src/permission/command_class.rs:277-284`、`core/crates/qaqh-tools/src/workspace/authorization.rs:340-350`
- **机制**：只要命令包含 `$()`、反引号、`<`、`>`、后台 `&` 或未闭合引号（`t.dynamic || t.redirect || t.unterminated || t.background`），`classify_posix` 立即返回 `Unclassified`，**跳过** `token_is_sensitive_path`、下载器（`curl`/`wget`）、删除（`rm -rf`）、`EnvDump` 等全部风险检查；而 `authorization.rs:347` 在 `WorkspaceWrite` 和 `SandboxRun` 下都直接自动放行 `Unclassified`（`GrantKind::SandboxClassified`）。
- **修复**：`WorkspaceWrite` 下只自动放行 `ReadOnly`；`SandboxRun` 下所有高危/敏感路径检查必须先于 `Unclassified` 返回，动态/重定向/未闭合引号命令不得静默绕过。

### C2. 非 POSIX（PowerShell/Cmd）分类器默认 `Unclassified` 且被自动放行
- **位置**：`core/crates/qaqh-tools/src/permission/command_class.rs:698-770`、`core/crates/qaqh-tools/src/workspace/authorization.rs:340-350`
- **机制**：`classify_non_posix` 是窄黑名单 + 朴素 `split_whitespace()`，对 `del /s /q`（不匹配 `-r*`）、`Set-Content`、`Out-File`、`Start-Process`、`certutil`、`bitsadmin`、`python -c`、`[Net.WebClient]` 等均返回 `Unclassified`，随后在 Windows（无网络隔离）上被自动放行，与 `policy.rs:119` 描述矛盾。
- **修复**：`WorkspaceWrite` 下停止自动放行 `Unclassified`；`SandboxRun` 至少补齐网络/破坏性/代码执行分类，并在无网络隔离平台 fail-closed 或显式提示。

### C3. 调用方可控环境变量注入未入沙箱的包装进程（`bwrap` / `qaqh-sandbox-exec`）
- **位置**：`core/crates/qaqh-tools/src/process/exec/direct.rs:166-175`、`core/crates/qaqh-tools/src/process/exec/pty_exec.rs:47-61`、`core/crates/qaqh-tools/src/process/exec/handler.rs:211-214`、`core/crates/qaqh-sandbox/src/lib.rs:373,499`
- **机制**：在 `wrap_command()` / `prepare_pty_launch()` 将命令改写为裸 `"bwrap"` 或 helper 后，无黑名单注入 `env_overlay` 和调用方 `args.env`。传入 `LD_PRELOAD` / `LD_LIBRARY_PATH` 可在进入命名空间前劫持包装进程；传入 `PATH` 可劫持裸 `"bwrap"` 查找。`minimal_child_env()` 也透传了 `RUSTC_WRAPPER`/`CC`/`CXX`/`PYTHONPATH` 等。
- **修复**：`bwrap` 解析为可信绝对路径；包装进程 env 屏蔽 `LD_*`/`PATH`/`BASH_ENV`/`PROMPT_COMMAND`/`NODE_OPTIONS`/`QAQH_SANDBOX_EXEC`；使用 `bwrap --clearenv` + 白名单 `--setenv`。

### C4. Linux `bwrap` 与 Landlock 完全未执行 `deny_write_paths` 和 `writable_files`
- **位置**：`core/crates/qaqh-sandbox/src/lib.rs:380-390,504-509`、`core/crates/qaqh-sandbox/src/linux.rs:115-151`
- **机制**：当 `workspace_root` 可写时，Linux 沙箱子进程可任意篡改 `.git/hooks/*`、`.git/config`（`core.fsmonitor`/`core.sshCommand`）、`.qaqh/skills/*`，在宿主下次运行 `git` 或加载 skill 时实现宿主 RCE。
- **修复**：`bwrap` 在 `--bind` 可写根目录之后对 `deny_write_paths` 追加 `--ro-bind` / `--tmpfs` 并单独 `--bind` `writable_files`；Landlock 拒绝直接授权包含被拒子路径的父目录（或拆分授权）。

### C5. Linux `bwrap` PTY 缺少 `--new-session`（`TIOCSTI` 注入逃逸）
- **位置**：`core/crates/qaqh-sandbox/src/lib.rs:371-401,499-515`
- **机制**：继承控制终端时可通过 `ioctl(TIOCSTI)` 向父 PTY 会话注入按键（CVE-2017-5226 同类漏洞）。
- **修复**：给 `bwrap` 加上 `--new-session`，并在 seccomp 中拦截 `TIOCSTI`。

### C6. Windows `deny_write_paths` 保护漏项 + `WRITE_MASK` 缺失 `DELETE`/`WRITE_DAC`/`WRITE_OWNER`
- **位置**：`core/crates/qaqh-sandbox/src/sbx_map.rs:17-27`、`core/crates/qaqh-sandbox/src/win/acl.rs:31,36`、`core/crates/qaqh-sandbox/src/win/policy.rs:93,154-162`、`core/crates/qaqh-sandbox/src/win/redirect.rs:53-55`
- **机制**：
  1. `sbx_map.rs` 只保护 `.git/hooks` 和 `.qaqh/skills`，且要求 `protected.exists()` 才挂 Deny；漏保护 `.git/config`、`.git/HEAD`、`.git/refs` 以及尚未创建的保护目录。
  2. `AceMode::Deny` 仅用 `FILE_GENERIC_WRITE`（不含 `DELETE`、`FILE_DELETE_CHILD`、`WRITE_DAC`、`WRITE_OWNER`），而 ProjFS 视图与 AppContainer 对可写根授予 `FULL_MASK (0x001F01FF)`，子进程可能删除重建或剥离 Deny ACE，并在 merge 时写入真实工作区。
- **修复**：无条件保护 `.git` 关键元数据与 `.qaqh/skills`（含 precreate 或 merge 阶段二次拦截）；Deny 掩码补齐 `DELETE | FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER`；`Allow` 根不默认授予 `WRITE_DAC`/`WRITE_OWNER`。

### C7. Windows ProjFS `merge_with` 存在父目录重解析点、硬链接与视图符号链接逃逸
- **位置**：`core/crates/qaqh-sandbox/src/win/projfs.rs:639-655,676-680,720-772`
- **机制**：`store_is_reparse` 只检查叶子路径不检查中间父目录；无硬链接检查（`nNumberOfLinks > 1`）；`walk_files` 未跳过视图内 symlink/junction；检查与 `copy`/`remove_file` 之间存在 TOCTOU。
- **修复**：逐级以 `FILE_FLAG_OPEN_REPARSE_POINT` 打开校验两侧路径组件与硬链接数，改为基于句柄的校验与写入。

### C8. Windows `nt::normalize` 不折叠 `.`/`..`，导致 `workspace_rel` / `split_plan` 逃逸 `view_root`
- **位置**：`core/crates/qaqh-sandbox/src/win/nt.rs:24-84`、`core/crates/qaqh-sandbox/src/win/redirect.rs:21-31,45-56`、`core/crates/qaqh-tools/src/process/exec/sbx_bypass.rs:309-313,755-759`
- **机制**：`nt::is_within("c:\\ws", "c:\\ws\\..\\secret\\f")` 返回 `true`，`workspace_rel` 返回 `Some("..\\secret\\f")`，拼到 `view_root` 上可直接越界到父目录并施加 `FULL_MASK` ACE，也会让 `mapped_cwd` 逃逸 `turn.root()`。
- **修复**：在 `nt::normalize` 严格折叠/拒绝 `.` 与 `..`，并在 `workspace_rel` / `split_plan` / `Provider::backing` 中校验规范化后前缀包含关系。

### C9. 跨平台多处 Fail-Open（验证前即宣称写隔离生效 / 缺后端静默退裸跑）
- **位置**：
  - `core/crates/qaqh-sandbox/src/capability.rs:87-88`（Windows `cached_write_isolation_verified().unwrap_or(true)`）
  - `core/crates/qaqh-sandbox/src/preflight.rs:65,252-257`（启动时不自动跑 preflight，且线程 spawn `.ok()` 吞错导致状态永久卡在 `Running`）
  - `core/crates/qaqh-sandbox/src/lib.rs:211-216,237-250,342-351,467-469`（Linux 缺 `HELPER_ENV` 时 `Auto` 退回 `None`，`detect_linux` 却仍报 `true`；缺 bwrap/Landlock 退回无隔离的 `ProcessHardening`）
  - `core/crates/qaqh-sandbox/src/capability.rs:145`（`seccomp` 只检查 `/proc/self/status` 文件存在）
- **修复**：默认 `unwrap_or(false)`（启动自检通过前 fail-closed）；`detect_linux` 实查 `HELPER_ENV` 与 `Seccomp:` 字段；`spec.enabled` 时缺后端应拒绝执行或显式降级审批，而非静默裸跑。

---

## 三、HIGH（强烈建议上线前修复）

1. **会话/持久授权过宽与自管理目录投毒**：`tool_job.rs:122-138` 批准一次提权命令选 `session` 即设置 `allow_escalated_exec = true`（后续所有免沙箱命令自动放行）；批准一次跨工作区写选 `session` 即设置 `allow_write = true`（放行任意外部目录写）。`tool_dispatch.rs:454-478` 会把 `details.paths` 的父目录加入 `trusted_dirs` / `writable_roots`（甚至持久化）且未排除自管理/skill 路径。`trust_folder = true` 同时会调用 `hooks.trust_project()`。
2. **批准任意非提权 `exec_command` 即自动放开网络**：`core/crates/qaqh-engine/src/tool_execute.rs:125-136` 无条件把 `context.sandbox_spec.network` 改成 `NetworkPolicy::Allow`（哪怕批准的命令与网络无关）。
3. **Windows 网络隔离缺失却不告警**：`SandboxSpec::workspace_write` 默认写 `network: Deny`，但 `TokenPlane` 无网络隔离；`permission.rs:162-167` 在 `has_write_isolation == true` 时抑制了警告。
4. **`AutonomousSandbox` 漏检 `is_skill_instruction_path`**：`authorization.rs:402-436` 只拦 `is_self_administration_path`；且 `workspace_unset` 时 `sandbox_within_workspace` 返回 `true`（允许写任意路径）。
5. **`write_stdin` 未追踪目标会话是否处于提权/免沙箱状态**：`permission.rs:447-458`、`exec_session/tool.rs:305-313`；普通 `allow_exec` 会话授权可静默向已免沙箱的交互式 Shell 注入按键。
6. **Linux Seccomp 过滤缺口**：`linux.rs:153-213` 只拦 `AF_INET`/`AF_INET6`/`AF_PACKET`（允许 `AF_UNIX`/抽象 socket、`AF_NETLINK`、`AF_VSOCK`、`AF_ALG` 等）；漏掉 `io_uring_enter`、新挂载 API（`open_tree`/`move_mount`/`fsopen` 等）、`kexec_file_load`、内核模块、`keyctl`、`TIOCSTI`；执行前未做 `close_range()` 清理继承 fd。
7. **PTY payload 临时文件权限竞争与泄漏**：`lib.rs:270-286` 用可预测路径 `/tmp/qaqh-sandbox-pty-{pid}-{seq}.json` + 默认 umask 写完再改 `0o600`（吞错）；`linux.rs:66-67` 未校验即无条件删除传入路径；`tool.rs:234-239` / `pty_exec.rs` 早退漏删。
8. **Windows `SbxInteractiveSession::drop` 异常退出时仍调用 `turn.merge()`**：`sbx_bypass.rs:544-601`；kill/panic/drop 时会把半成品覆盖写合并回真实工作区，应改为 `turn.discard()`。
9. **Windows `Desktop::drop` 调错 API 导致桌面对象永久泄漏**：`win/desktop.rs:22-28` 对 `HDESK` 调 `CloseHandle` 而非 `CloseDesktop`；另 `cap_sid_text` 直接拼 SDDL（需校验格式）。
10. **Windows `Child::drop` 正常退出时永久泄漏 Job Object**：`win/spawn.rs:159-204` 在 `self.waited == true` 时跳过 `CloseHandle(self.job)`，导致内核对象泄漏且残留孙进程不随 Job 回收。
11. **`win/token.rs` 多处 `unsafe` UB 与截断**：`query_sid_and_attrs`（`L193`）对 `[SID_AND_ATTRIBUTES; 1]` 直接 `.iter().take(GroupCount)`，把 `TokenCapabilities` 静默截断为最多 1 个；多处 `Vec<u8>`（1 字节对齐）强转对齐结构体且未校验 `ERROR_INSUFFICIENT_BUFFER`、`psid.is_null()` 与 `SubAuthorityCount <= 15`。
12. **`win/acl.rs` TOCTOU / fail-open / 硬链接 / 注册表越权**：`ensure_no_reparse_components`（`L396`）遇错继续；检查与 `SetNamedSecurityInfoW` 间有 TOCTOU；无硬链接检查；注册表分支跳过链接检查且 `L689` 对所有 `AceMode` 硬编码 `REG_FULL_MASK`。
13. **ProjFS 回调缺少 `catch_unwind` 与 `PreDelete`/`PreRename` 否决**：`win/projfs.rs:253-434` 回调内 `.lock().unwrap()` 跨 `extern "system"` panic 属 UB；`cb_notification` 恒返回 `S_OK`，未对受保护路径否决删除/重命名。

---

## 四、MEDIUM（重点质量与防御纵深）

1. **8.3 短名（带扩展名 / 3 位数字）、`\\.\`、小写 `unc\`、ADS、盘符相对路径绕过 `nt::normalize`**（`win/nt.rs:32,59-109`）；`split_plan` 对 `Unresolved` 路径退回 `inplace` 直接改真实工作区（`win/redirect.rs:58`）。
2. **`RedirectTurnGuard` 只是 `AtomicUsize` 计数器，未串行化并发 redirect turn**（`redirect_guard.rs:4-26`、`sbx_bypass.rs:271-287`）；`scratch` 命名 `{pid}-{now_millis}` 无序列号会碰撞，且早退路径泄漏 `scratch` 目录。
3. **环境变量重复键覆盖**（`sbx_bypass.rs:299-304,748-750`、`exec_session/tool.rs:226-233`、`win/spawn.rs:222-234`）：未按大小写无关去重，host/调用方 `TEMP`/`TMP`/`USERPROFILE`/`HOME` 可与 `scratch` 并存并覆盖。
4. **自管理路径守卫漏项**：`permission.rs:325-332` 未含 `qaqh.db`、`trusted_folders.json`、`workspace-hook-trust-v1.json`、`sessions_dir()`；`exec_argument_tokens` 只按空白分词；Windows `path_comparison_key` 缺 `\\?\`、`/`/`\` 和 ADS 归一化。
5. **`Path::starts_with` 与 `path_within_dir` 混用 + 空 `paths` 返回 `true`**（`permission.rs:359-364,492,502`、`authorization.rs:16`）。
6. **UI 诚实度**：`desktop/crates/qaqh-gpui-shell/src/sandbox_ui.rs:268-293` 在 `report.state == Idle`（从未自检）及 `report.elevated == true` 时仍显示绿色 `"写隔离：已实测"`。
7. **`PermissionLevel` 枚举推导 `Ord` 且 `SandboxRun (4) > SkipPermissions (3)`**（`qaqh-config/src/policy.rs:47-58`）：未来任何 `>= SkipPermissions` 比较都会误判。
8. **`sidstore.rs` 无锁非原子写入 + 路径全量 hex 编码（深路径易超 `MAX_PATH`）+ `journal`/`ledger` 无上限追加**。
9. **`quote_windows_arg` 漏转义 `\r`/`\x0B`/`\x0C` 且用 MSVC 规则处理 `cmd.exe`**（`sbx_bypass.rs:8-53`）。
10. **ProjFS 细节 Bug**：`filetime_from` 常量少乘 10（`11_644_473_600_000_000` → 应为 `116_444_736_000_000_000`）；`cb_get_file_data` 分配未限长且把 `length` 而非 `filled` 传给 `write_file_data`；`cb_get_enum` 用 `==` 而非 `&`；`contents_differ` 全量读入内存；`merge_with`/`discard` 吞错；`skipped_deletions` 被重复计入 `applied`。
11. **`spawn.rs` 细节**：`spawn_inner` 早退泄漏句柄；`Child::wait` 在关闭 Job 前 join 管道（分离孙进程持有写端可卡死）；缺 `JOB_OBJECT_UILIMIT_DESKTOP` 等及进程/内存上限；`ResumeThread` 返回值未检查。
12. **`preflight.rs` 细节**：`SetErrorMode` 为进程全局（建议改 `SetThreadErrorMode`）；`deny_outside_ok` / `deny_git_write` 将任意非 0 退出码都算拒绝；未实测 `DELETE`/`WRITE_DAC` 与 `WindowsRedirect`。

---

## 五、LOW 与未接线死代码

- **`configure_from_current_exe()` 使用 `unsafe { std::env::set_var(...) }`**（`lib.rs:75-77`），建议改 `OnceLock<PathBuf>`。
- **`helper_main()` 未知子命令直接落入 `linux::run_helper()`**（`lib.rs:640-662`）；`--probe-network` 只测 IPv4 `127.0.0.1:9`。
- **`sbx_bypass.rs:475` 硬编码 `SandboxBackend::WindowsToken`**，即使走了 `WindowsRedirect`。
- **`win/appcontainer.rs`**：`container_name` 用 FNV-1a；`DeriveAppContainerSidFromAppContainerName` 在 profile 不存在时也可能返回成功从而跳过 `CreateAppContainerProfile`；`random_suffix` 忽略 `ProcessPrng` 返回值。
- **`win/sid.rs`**：`build_sid`/`parse_sid` 缺 `subauthorities.len() <= 15` 等校验。
- **`spawn_teammate` 在 `ReadOnly` 下也无条件 `AutoApprove`**（`permission.rs:405-428`）。
- **未接线安全代码**：
  - `acl::revoke_ace` / `restore_dacl_from_sddl` 零生产调用，`ledger` 只写不读，导致 `cap_sid` ACE 持续累积（且 `sddl_snapshot_roundtrip_restores_dacl` 当前为红灯）。
  - `AppContainer`、`readable_roots`、`capabilities`、`writable_registry_keys` 零生产接线。
  - `win/env.rs` 未被 `sbx_bypass.rs` 使用（已与 `direct::minimal_child_env()` 分叉）。

---

## 六、高阶模型复审前最建议先收的 4 个包

1. **包 A（权限与分类层）**：修 C1、C2、C9（`unwrap_or(false)`）、H1、H2、H3、H4、H5 —— 成本低、堵的都是无需内核逃逸就能触发的逻辑洞。
2. **包 B（Windows 沙箱内核）**：修 C6、C7、C8、H8、H9（`CloseDesktop`）、H10（`Drop` 关 Job）、H11（`token.rs`）、H12（`acl.rs`）、H13（ProjFS `catch_unwind` + veto）。
3. **包 C（Linux 沙箱执行面）**：修 C3（`bwrap`/helper env 清洗 + 绝对路径）、C4（`deny_write_paths`）、C5（`--new-session`）、H6（seccomp + `close_range`）、H7（PTY payload 安全创建与清理）。
4. **包 D（路线决策）**：决定 Windows 上线前是否必须接通 **AppContainer**（否则必须诚实向用户标注“仅写隔离，无读隔离/无网络隔离”），并决定 ACL `ledger` 回收策略。
