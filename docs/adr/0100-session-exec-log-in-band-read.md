# ADR-0100 当前会话 exec 权威日志的只读带内放行

- **状态**: 已实施（准入红→绿与 `qaqh-sandbox`/`qaqh-tool-fs` 类型检查已在 Windows 本机通过；Linux bwrap 实挂、macOS Seatbelt、真实 MXC fs-worker 读日志未在本轮跑集成）· 2026-12-30
- **决策日期**: 2026-12-30
- **关联**: 收窄 [ADR-0086](0086-linux-sandbox-package-c-and-macos-fail-closed.md) 决策 1 对 `sessions_dir()` 的文件工具读拦截；兑现 [ADR-0035](0035-exec-flood-model-spill-gate.md) 决策 2（泄洪后按通告路径 `read`/`grep`）。不恢复 ADR-0086 否决的「整目录可读」。

## 背景

权威 exec 日志只有一条路径：`<data_dir>/sessions/<session_id>/exec/<exec_session_id>.log`（`data_dir` 即用户主目录下的 `.qaqh`）。ADR-0035 要求模型在泄洪或超时后自行读取这份日志。ADR-0086 把整个 `sessions_dir()` 放进自管理清单，`needs_permission` 在 `SkipPermissions` 之前就对它返回 `Daemon self-configuration access requires confirmation`，会话授权也不能记住 `Read`。于是 grep/glob/read 每次读自己的超时日志都要再批一次。

同目录还有 `sessions/<sid>/handoff/`。把 `sessions/` 或整个 `.qaqh` 放开会重新打开 ADR-0086 否决的口子。把日志挪到系统 tmp 则拆掉 `delete_session_resources` 的整树 GC，并仍落在工作区外。

## 决策

1. **日志继续留在会话目录。** 路径规则单源在 `qaqh-config-schema::exec_log_path`。
2. **只给当前会话的只读文件工具开口。** `admit_with_context` 在持有 `session_id` 时，若工具是 `read`/`grep`/`glob`、类别是 `Read`，且每个目标都是 `{sessions_dir}/{该 session_id}/exec` 或该目录下的直接 `*.log` 子文件，则视为带内读，跳过自管理审批和工作区外文件夹信任。不把 `~/.qaqh` 写入 `trusted_dirs`。
3. **其余全部保持原门。** 其他会话、`handoff/`、会话目录本身、嵌套路径、混有 `secrets.toml` 的读取、写入，以及 `exec_command`（含 `cat`）都不走这条例外。`needs_permission` 对 `sessions_dir()` 的判定不放宽。
4. **沙箱只挂这一层目录。** fs-worker 在目录已是真实目录时把它只读挂进本会话：Linux bwrap `--ro-bind`，Windows MXC readonly grant。目录落在某个 `writable_root` 内时不再叠加只读授权（MXC 拒绝嵌套只读，且该根已经暴露它）。符号链接目录或日志文件拒绝。`exec_command` 的沙箱不挂这个目录。
5. **缺目录时由宿主创建真实目录后再挂。** MXC 不信任尚不存在的只读授权。创建路径只来自校验过的 session id，不来自模型传入的路径字符串。

## 被否决方案

- **把 exec 日志挪到系统 tmp。** 生命周期、权限和沙箱视图都和权威日志不一致。否决。
- **从自管理清单删掉整个 `sessions_dir()`。** 与 ADR-0086 决策 1 冲突。否决。
- **在宿主上对这条路径旁路 `std::fs`、不进 fs-worker。** 与 ADR-0088「内置文件工具走 OS 沙箱」冲突。否决。

## 验证

- 红：`current_session_exec_log_read_is_in_band` 在改准入前失败（`got approval`）；负面用例当时已绿。
- 绿：`cargo test -p qaqh-config-schema --lib exec_log_path`、`cargo test -p qaqh-session --lib log_path_is_derived`、`cargo test -p qaqh-tools --lib exec_log_read`。
- `cargo check -p qaqh-sandbox -p qaqh-tool-fs --tests` 通过。
- **未验**：Linux bwrap 实进程读日志、macOS Seatbelt、Windows MXC fs-worker 对已挂载 exec 目录的端到端读。
