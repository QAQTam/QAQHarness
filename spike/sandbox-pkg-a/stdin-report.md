# P1-5 / A2b：write_stdin 按目标会话提权等级审批

日期：2026-12-20 · 分支：`feat/sandbox-pkg-a` · 基分支：`7b2764a1`（A0/A1/A2a/A3）

## 背景与结论

审计 P1-5：`write_stdin` 不检查目标会话是否处于提权/免沙箱状态。A2a 已使非 `exec_command` 的 Exec 挑战不再继承任何 exec 会话授权（`write_stdin` 现在每次都必须经过审批，不能靠此前批准过的 exec 前缀自动放行）。本切片补齐「目标会话是否在沙箱外运行」这一信息，并让审批显式升级：

1. `ExecSessionManager` 在会话创建时记录 `unconfined = !sandbox_spec.as_ref().is_some_and(|spec| spec.enabled)`（提权 `SandboxSpec::disabled()` 或未启用沙箱 → true）。
2. 新增 owner 限定的查询 `ExecSessionManager::session_unconfined(owner_session_id, id) -> Option<bool>`：跨 owner 返回 `None`（与 `lookup` 的 WrongOwner 语义一致）。
3. `WorkspaceToolPort::precheck`：当 `write_stdin` 的 `exec_session_id` 指向 `unconfined` 会话时，返回的审批详情：
   - `risk = "high"`，`level = max(level, 3)`；
   - `reason` 前缀 `write_stdin targets an escalated (unsandboxed) execution session; escalated approval is required.`；
   - `consequence` 明示目标会话在 OS 沙箱外运行、stdin 输入以宿主权限执行。
4. 审批本身仍走原有的 challenge → 一次性 `ToolApprovalGrant` 流程；A2a 保证 `write_stdin` 不能被会话/持久授权自动替代。目标会话在 `Start` 时固定，运行期间不会变成沙箱内。

没有改协议 DTO/UI（`PermissionRequestView` 字段复用），所以「独立勾选开网」等仍为后续协议/UI 切片；`SkipPermissions` 模式仍按用户全局选择自动执行。

## 关键改动与行数（B11 / gate-10）

- `core/crates/qaqh-engine/src/tool_job.rs`：precheck 读取会话标记并升级审批详情（生产行 695→约 748，<1000）。
- `core/crates/qaqh-tools/src/process/exec_session/manager.rs`：仅加 `unconfined` 字段、启动时计算与初始化；把 `owner_session_id` 与新查询一起移到新子模块 `manager/scope.rs`，使 **生产行数 1565 → 1565（零净增）**（gate-10 要求超过 1000 行的生产文件只减不增）。
- 新文件 `core/crates/qaqh-tools/src/process/exec_session/manager/scope.rs`（约 30 行）。
- `core/crates/qaqh-engine/src/lib.rs`：no-default-features 的 `ExecSessionManager` stub 补 `session_unconfined -> None`。
- 新测试 `core/crates/qaqh-engine/src/tool_job/pkg_a_stdin_tests.rs`（仅 Windows 真机会话；见未验）。

## 红→绿与验证

- **绿（Windows 本机）**：`cargo test --locked --offline -j1 -p qaqh-engine --lib write_stdin_to_ -- --test-threads=1` → **2 passed**。
  - 真实启动 `cmd.exe /c ping -n 30 ...` 且 `sandbox_spec = SandboxSpec::disabled()` 的会话；断言 `session_unconfined(SESSION, id) == Some(true)`、跨 owner `== None`；`port.precheck(write_stdin)` 返回 `ApprovalRequired` 且 `risk=high`、`level>=3`、reason/consequence 明示 escalated/unsandboxed。
  - 未知会话不误报 escalated。
- **变异红证**：临时让 `write_stdin_unconfined` 恒 false（等价于去掉升级逻辑）→ `write_stdin_to_escalated_session_requires_escalated_approval` 断言失败（`escalated target must raise level`，输出见 `stdin-mutation-red.log`）；恢复后绿。
- `cargo test -p qaqh-engine --lib tool_job:: -- --test-threads=1 --skip settlement_failure_tests` → **36 passed**（含新 2 条与既有 A-5 16 条）。
- `cargo test -p qaqh-tools --lib`（跳过两项既存无关红）→ **482 passed**。
- `cargo check -p qaqh-engine -p qaqh-tools` → 通过、无新增 warning；`cargo check -p qaqh-engine --no-default-features` 通过（日志 `stdin-final-verify.log`）。
- `production_lines` 对照 main：`manager.rs 1565→1565`，`authorization.rs` 主→集成仍低于基线；新生产文件均 <600（gate-10）。

## 未验 / 残余

- 测试仅 `#[cfg(windows)]` 实跑；Linux 的会话启动/沙箱标记路径未实测（逻辑与平台无关，CI 会编译但该真机会话测试不跑）。
- 协议/UI 没有新的「提权/开网」字段：本切片用审批详情 `risk/level/reason/consequence` 表达升级，未增加独立按钮或持久授权维度。
- `SkipPermissions` 下不弹审批（全局显式选择），A2a/本切片不改变该语义。
- 无真实模型/桌面 UI 往返验证；只断言 `ToolAdmission`/详情字符串。
- `qaqh-engine` 既有 `settlement_failure_tests::execute_preserves_v2_failure_card_from_tool_execute` 在集成分支基线同样失败（非本切片回归），本切片测试运行照例 skip 它；尚未归因。
