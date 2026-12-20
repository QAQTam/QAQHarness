# 包 A 切片 A2a 实施报告：B7 / P0-9 会话授权最小化（引擎侧）

- **日期**：2026-12-20
- **执行**：`pkg-a-session`（共享任务 `task-7`；`Timeline: tree=tree-c5302725f6c4326f; tasks=pkg-a-session`）
- **基分支 / 基线**：`feat/sandbox-pkg-a` @ `9d1133df`
- **交付分支 / 代码 commit**：`feat/sandbox-pkg-a-session`，代码 commit `aadc94f1`（本报告与日志随后一个 commit）
- **参考**：审计 r2 §1 P0-9、§5 包 A、§7（A-5）、§10 B4/B7/B11/B12；handoff A-5；ADR-0074（已采纳未实施）；ADR-0040 `scope=session` 语义已被 ADR-0074 修订。
- **未触碰**：`docs/adr/*`、`PermissionAnswer` / `PermissionGrantScope` / Ringing 协议、GPUI/TUI、`qaqh-tools` 的 `write_stdin` 逻辑、A0/A1 沙箱放行逻辑（只在 A1 文件追加一个只读硬门查询函数）、`lib.rs` 回退、`authorization.rs`、主工作树与其他 worktree。

## 0. 结论（一页摘要）

1. **整类会话布尔已物理删除**：`SessionApprovalStore` 不再有 exec / 提权 exec / net / write 四个整类开关（`grep -rnw` 在 `qaqh-engine/src`、`qaqh-tools/src` 中为 0 次）。替换为：
   - exec：**完整可见命令前缀** + shell 方言 + `escalated` 维度；
   - write：**具体解析路径**（精确匹配，不展开目录子树；要求本次挑战所有资源都在集合内）；
   - net：**永不会话放行**（只能 Once，fail-closed；显式开网留待协议/UI 切片）；
   - MCP：保留 `allowed_mcp_servers` 按 server 粒度。
2. **不再隐式开网**：`tool_execute.rs` 中“非提权 exec 获批 → `sandbox_spec.network = Allow`”分支已删除，改由纯函数 `approved_exec_sandbox_spec` 统一决定：非提权批准保持原 `SandboxSpec`（network=Deny）；只有 `with_escalated_permissions=true` 的 `exec_command` 获批后沿用既有 `SandboxSpec::disabled()` 语义，且只作用于本次调用的 context，策略本身不回写。
3. **信任根过滤**：新增 `qaqh_tools::permission::trust_roots`（自管理清单单一来源迁入其中），`plan_approval_trust` 在进入 `trusted_dirs` / `writable_roots` / `trusted_store` 之前过滤：受保护自管理路径、skill 指令路径、以及**包含**受保护子路径/skill 根的祖先目录一律拒绝。`ToolPolicySnapshot::trust_dir` 二次兜底，`assembly::tool_policy` 对持久化历史条目同样过滤。
4. **会话授权与 A1 是两把独立的锁**：`admit_with_context`（`sandbox_classified_auto` / `needs_permission`）先决定是否产生挑战；`is_session_approved` 对 exec 挑战再独立调用 `exec_admission::exec_requires_fresh_approval`（与 A1 第①②③级共用同一 `exec_hits_self_administration_paths` 与 `scan_command_risks` 扫描器，不读能力证明、不改 `sandbox_classified_auto`）。命中受保护路径 / 敏感路径 / 高危分类的命令**必须逐次审批**，此前相似前缀的会话授权不生效。原 `Daemon self-configuration` / `Writing a skill file` reason 前缀防线原样保留，write 另加资源级复核。
5. **A-5 红→绿**：基线 `9d1133df` 上 13 条行为测试断言失败（含全部 A-5 四项与硬门复核），其余 3 条为基线即绿的对照组（MCP、普通路径原语义、提权 Once 语义）；修复后同一批 16 条全绿；随后补充的纯函数/边界测试与新 MCP store 测试共 34 条 `tool_job::` 测试全绿（跳过一条**基线即失败**的 settlement 测试，见 §9）。`qaqh-tools` 的 `permission::` 56 条与 `workspace::authorization::tests` 16 条全绿；`cargo check -p qaqh-tools -p qaqh-engine` 零 warning。
6. **行数**：`tool_job.rs` 745→695、`tool_dispatch.rs` 678→678、`tool_execute.rs` 351→348，均 <1000；新逻辑在新子模块（`session_grants.rs` 468、`approval_trust.rs` 233 含测试、`trust_roots.rs` 103）。

---

## 1. 新旧数据模型

### 旧（基线 `9d1133df`，`tool_job.rs:98-141`）

```rust
pub struct SessionApprovalStore {
    pub allow_exec: bool,            // 任意 exec 批准 → 整类 exec
    pub allow_escalated_exec: bool,  // 任意提权批准 → 整类提权（且覆盖非提权）
    pub allow_net: bool,             // 任意 net 批准 → 整类网络
    pub allow_write: bool,           // 任意 write 批准 → 任意外部路径
    pub allowed_mcp_servers: HashSet<String>,
}
```

### 新（`tool_job/session_grants.rs`）

```rust
struct ExecSessionGrant  { prefix: String, shell: &'static str, escalated: bool } // 私有
struct WriteSessionGrant { path: PathBuf }                                      // 私有
pub struct SessionApprovalStore {
    exec_grants: Vec<ExecSessionGrant>,
    write_grants: Vec<WriteSessionGrant>,
    pub allowed_mcp_servers: HashSet<String>,   // MCP 按 server，保持原语义
}
```

入口签名保持不变（`SessionApprovalStore::grant(tool_name, category, args)`、`allows_mcp_server`、`WorkspaceToolPort::grant_session_approval(details, args)`、`is_session_approved(challenge)`），旧测试仅把对已删布尔的断言改为窄授权断言（`mcp_approval_tests.rs`）。

| 维度 | 旧行为 | 新行为 |
|---|---|---|
| exec（非提权） | 任一 exec 会话批准 → 会话内所有 exec 免批 | 仅命中“命令前缀 + 同 shell + 非提权”的命令免批 |
| exec（提权） | 任一 escalation → 所有提权 exec 免批，并顺带放开非提权 exec | 仅命中“命令前缀 + 同 shell + 提权”的命令免批；**不**覆盖非提权，也不覆盖其它前缀 |
| write | 任一写批准 → 任意外部路径免批 | 仅 `details.paths` 解析出的具体路径集合；所有资源都在集合内才免批 |
| net | 任一 net 批准 → 会话内所有 net 免批 | 恒 `false`（Once 仍然可用；仅有显式开网字段后另开切片） |
| MCP | 按 server 的集合 | 不变 |
| self-admin / skill reason | 永不 session approve | 不变（`starts_with` 守卫仍在 `challenge_is_session_approved` 首位） |
| `write_stdin` 等其它 Exec 类工具 | 复用 `allow_exec` / `allow_escalated_exec` | `is_session_approved` 仅允许 `tool_name == "exec_command"`，其它返回 `false`（P1-5 另行切片，本切片只收紧不放宽） |

## 2. exec 前缀算法与安全论证（`tool_job/session_grants.rs`）

### 2.1 前缀怎么选（`exec_prefix_of`）

- 前缀 = **`cmd.trim()` 的完整可见命令文本**，不截短成程序名或前 N 个 token。
- 空串 / 纯空白 → `None`，不记录任何 grant；绝不把空串或过短片段当万能前缀。
- **理由**：本切片不改协议/UI，审批弹窗能展示的只有完整命令（`action_summary` 的 `command: ...`）。把整条命令当“前缀”能保证“用户看到的授权范围 ⊇ 会话命中范围”而无需改 UI；若截成 `rm` / `npm` 这类短前缀，即是 ADR-0074 否决的整类扩权换皮。
- ADR-0074 决策 5（UI 必须明文显示前缀范围）留给后续 UI 切片；将来若想缩短前缀，必须同窗更新审批视图展示。

### 2.2 匹配规则（`prefix_matches`）

1. 新命令 `cmd.trim()` 必须非空；`escalated` 取 `with_escalated_permissions == Some(true)`；shell 由 `exec_shell_kind` 归一为 `posix` / `powershell` / `cmd`（缺省按平台默认，与 A1 一致）。
2. `grant.escalated == requested.escalated` 且 `grant.shell == requested.shell`（提权维度与方言都是授权维度）。
3. 文本匹配：
   - `command == granted` → 命中；
   - 否则仅当 `granted` 是**纯字面量**（正白名单：`char::is_alphanumeric()` 或 `- _ . / \ : , = + @`，以及空格/制表符）时，`command` 必须**字面**以 `granted` 开头，后随一个 ASCII 空格或 `\t`（**词元边界**），且剩余后缀仍全部是纯字面量/空白。
   - 非纯字面量前缀（含任何引号、`$`、`%`、反引号、`; | & < > ( ) { } [ ] * ? ~ ! # ^`、换行等控制字符）只能精确相等，不能追加任何东西。
4. 结果：`ls` 命中 `ls -la` 但不命中 `lsof`；`cargo test --lib` 命中 `cargo test --lib --quiet --features a,b`；不命中 `cargo build`、`cargo test --lib; echo pwn`、`... && ...`、`$(...)`、反引号、重定向、引号包裹、`%USERPROFILE%`、通配符；`echo $(x)` 只能匹配它自己。

### 2.3 安全论证与残余风险

- **不整类**：一条提权批准的 grant 是 `(prefix="cargo test --lib", shell="posix", escalated=true)`；另一条提权 `cargo build` 不命中；同一前缀的非提权命令也不命中（绿测 `escalated_grant_for_one_prefix_does_not_approve_another_prefix_or_non_escalated`、`escalated_session_approval_is_scoped_to_its_prefix_and_uses_disabled_spec_only_then`）。
- **链式/注入不能搭车**：后缀白名单排除一切 shell 元字符、展开、注释、换行、通配，故命令结构仍只是“已批准命令 + 额外纯字面量 argv 词元”。
- **硬门独立**：即使前缀文本命中，`challenge_is_session_approved` 先调用 `exec_requires_fresh_approval`；`rg foo` 的会话授权不能放行 `rg foo .env`（敏感路径）或 `rm -rf build extra`（递归删除）；命中即返回 `false`，必须重新弹审批。
- **残余风险（如实列出）**：
  1. 前缀语义天然允许“同前缀追加纯字面量参数”；某些选项会改变同程序行为（例如给 `rg` 加 `--pre <program>`、`cargo test --manifest-path ...`）。A1 扫描器是启发式，不承诺枚举全部危险选项；本切片要求命中的敏感/高危/自管理硬门模式必须逐次审批，但未覆盖的选项注入仍落在前缀授权范围内（与 A1 报告第 6 条“黑名单不完备”同源）。若要进一步收紧可改为“仅精确命令”或做选项白名单，需 ADR 决定。
  2. 前缀 grant 不绑定 `workdir`/环境变量：同一条已批准命令文本在另一工作目录或 env 下重复执行仍命中。沙箱内非提权命令仍受原 `SandboxSpec` 约束；提权命令的用户可见范围仅是命令文本。
  3. shell 方言维度只区分 `posix`/`powershell`/`cmd` 归一值（与 A1 `exec_shell_kind` 一致），不区分 `bash` vs `zsh` 等同一方言差异。

## 3. write 路径授权（`grant_write_paths` / `covers_write_targets`）

- 来源：`grant_from_approval` 仅当 `details.category == "write"` 且非 `mcp_call` 时，把 `details.paths`（即 `challenge.resources()` 投影）传给 `grant_write_paths`；每个路径用 `resolve_target_path_in(raw, workspace_root)` 解析规范化。
- 过滤：空/纯空白跳过；`approval_trust_root_allowed(&resolved, workspace_root)` 不过的（自管理、skill、包含受保护子路径的目录）永不记录。
- 存储：**具体路径本身**（文件或目录都不展开为子树）。目录授权只覆盖该目录路径本身，不覆盖其下任何子文件；这是有意选择的最窄语义。
- 匹配：`covers_write_targets(resources)` 要求 `resources` 非空，且**每一个** resource 解析后都与某条 grant 是同一路径（`path_within_dir` 双向，Windows 大小写无关）；空白路径 fail-closed 返回 `false`。因此 `copy` 等多资源挑战要求源与目标全部已授权。
- `challenge_is_session_approved` 对 Write 还做资源级 `approval_trust_root_allowed` 复核，加上 reason 前缀守卫，形成第二层。
- **残余语义（与范围第 3 条“普通路径保持原语义”有关）**：普通外部路径获批 Session/Persistent 时，原逻辑仍会把其**父目录**加入 `trusted_dirs` / `writable_roots`（Persistent 还写入 trusted store）。因此对普通文件夹的“文件夹信任”仍在：同目录其它文件会经 `needs_permission` 的 `all_trusted` 直接 AutoApprove，而不会走到 write grant 匹配。A-5 要求的“另一个不相关外部目录仍需审批”成立（父目录不同）；但“本授权只覆盖被批准的具体路径”在普通文件夹层面被既有文件夹信任语义放宽——自管理/skill 目标仍被独立硬门拒绝。是否进一步取消普通文件夹信任需另立 ADR/切片。

## 4. Net：fail-closed 取舍

- 本切片不改 `PermissionAnswer` / `PermissionGrantScope` / Ringing / UI，因而没有“显式开网”字段；`challenge_is_session_approved` 对 `ToolCategory::Net` 恒返回 `false`；`SessionApprovalStore::grant` 对 `category == "net"` 不记录任何东西。旧的“任一 net 批准 → 整会话 `allow_net`”不复存在。
- **Once 路径保持原语义**：用户本次批准仍经 `apply_approved_permission` → `grant_approval(ToolApprovalGrant{ execution_id, call_id, args_hash, workspace_root })`；`execute` 里 `single_grant` 只对**本次** `execution_id` 生效并校验 call_id / args_hash / workspace_root 后 `challenge.approve(true)`。`web_fetch` 等 Net 工具不是 `exec_command`，`approved_exec_sandbox_spec` 不会改其 context 的 sandbox_spec；其网络访问走 `official_web`/工具自身路径，不扩大。
- 后续协议/UI 切片需新增独立的显式开网选项，并在 store 增加有范围的 net 维度（建议绑定工具/主机，不复用整类布尔）；在此之前重复 `web_fetch` 每次都要审批（预期安全代价）。

## 5. `trusted_dirs` / `writable_roots` 过滤规则

### 5.1 `qaqh-tools/src/permission/trust_roots.rs`（新模块）

- `self_administration_paths()`：从 `permission.rs::is_self_administration_path` **原样迁入**的 B4 清单（config/providers/secrets/daemon endpoint/sock/lock/qaqh.db 三件套/workspace-hook-trust-v1.json/`data_dir/workspace/sessions`）；`permission::is_self_administration_path` 改为委托 `is_self_administration_path_impl`，行为不变（`qaqh-tools` 既有测试 56 条通过）。`permission.rs` 979→958 行，未过 1000。
- `approval_trust_root_allowed(candidate, workspace_root)` 全部满足才 `true`：
  1. 规范化后非空、不是文件系统根（`parent().is_none()` 拒绝）；
  2. `candidate` 本身不在自管理受保护路径内（`is_self_administration_path`），也不在 skill 指令根内（`is_skill_instruction_path`）；
  3. `candidate` **不包含**任一自管理受保护路径（`contains_self_administration_path`：`path_within_dir(protected, candidate)`）；
  4. `candidate` **不包含**任一 skill 指令根（`contains_skill_instruction_root`：`qaqh_skills::skill_roots(workspace_root)` 内的 project `<ws>/.qaqh|.agents|.claude/skills` 与用户 home 的 `.qaqh/.agents/.claude/.codex/skills`）。
- 因此：`<data_dir>/qaqh.db`、`<data_dir>/secrets.toml`、`<data_dir>/workspace/sessions/...`、`~/.claude/skills/x/SKILL.md` 因 (2) 拒绝；`<data_dir>`、`data_dir/workspace`、home、`~/.claude`、workspace 根因 (3)/(4) 拒绝；`<data_dir>/new-unprotected-file.txt` 的父目录 `<data_dir>` 因 (3) 拒绝（不会因为文件本身不在清单里就信任其父目录）。

### 5.2 `tool_job/approval_trust.rs`：`plan_approval_trust(paths, workspace_root, cwd, effective_scope, trust_folder)`

纯函数（不写盘、不持久化），由 `apply_approved_permission` 调用：

- 仅 `effective_scope ∈ {Session, Persistent}` 才处理 `details.paths`（与旧语义一致）；
- workspace 内路径跳过（旧逻辑 `!resolved.starts_with(workspace_root)` 改为大小写无关的 `path_within_dir`）；
- workspace 外路径：目录取自身、文件取父目录作为候选（旧语义），候选必须通过 `approval_trust_root_allowed`；通过者进 `session_dirs`；仅 `Persistent` 同时进 `persistent_dirs`；
- `trust_folder || Persistent` 时的 cwd 信任走同一过滤（通过才进 `cwd_dir`）。
- **行为变化（保守，需 lead 知晓）**：正常 workspace 根目录词法上总是包含 `<ws>/.qaqh/skills` 等项目 skill 根，因此 `cwd_dir` 现在恒为 `None` —— `Persistent` / `trust_folder` 不再把 cwd 加入 `trusted_dirs`/`writable_roots`/持久化（旧代码无条件 `trust_dir(cwd)`）；`hooks.trust_project()` 仍按原条件调用；workspace 本身仍是 `SandboxSpec::writable_roots` 的默认根，所以普通工作区内写不受影响。`swap_workspace_root` 不再因旧 cwd 被信任而保留旧根可写。

### 5.3 `apply_approved_permission` 之外的两道兜底

- `ToolPolicySnapshot::trust_dir`（`tool_job.rs`）：任何调用方传入的目录先过 `approval_trust_root_allowed(dir, &self.workspace_root)`，不通过直接 return，不改 `sandbox_spec`、不插入 `trusted_dirs`。
- `session_agent::assembly::tool_policy`（`assembly.rs`）：对 `trusted_store.snapshot()` 传入的历史持久条目同样过滤，旧版本可能持久化过的自管理/skill 目录不再进入 `trusted_dirs` / `writable_roots`。**未**改写/清除磁盘上的 `trusted_folders.json` 旧条目（残留风险，见 §10）。

## 6. 隐式开网删除位置

- 删除：`core/crates/qaqh-engine/src/tool_execute.rs` 原 `if user_approved_challenge && authorized.tool_name() == "exec_command" { ... } else { context.sandbox_spec.network = SandboxSpec::disabled().network; }` 整段（原 :124-137）。
- 替换为：

```rust
context.sandbox_spec = crate::tool_job::approved_exec_sandbox_spec(
    &context.sandbox_spec,
    authorized.tool_name(),
    authorized.args(),
    user_approved_challenge,
);
```

- `approved_exec_sandbox_spec(base, tool_name, args, approved)`（`session_grants.rs`）：
  - `approved && tool_name == "exec_command" && with_escalated_permissions == Some(true)` → `SandboxSpec::disabled()`（仅本次 `context` 副本；session policy 不回写）；
  - 其它一切情况（含 Once / Session / Persistent 批准的非提权命令）→ `base.clone()`，`network` 与 `enabled` 均不变。
- 验证：用真实 `WorkspaceToolPort::precheck` + `execute` 驱动一个记录 `ToolCallContext.sandbox_spec` 的假 `exec_command`（`RecordingExec`；audit 目录经临时 data root 重定向），基线看到非提权批准后的 `network == Allow`（红），修复后为 `Deny` 且 `enabled == true`（绿）；提权 Once 仍为 `disabled()` + 下一次/策略本身仍 `Deny`（绿）。未真正 spawn 系统 shell/网络。

## 7. 会话授权与 A1 gate 的关系（两把独立的锁）

- **锁 1（准入 / 放行）**：`admit_with_context` 仍是唯一入口；`sandbox_classified_auto` 仍是 `GrantKind::SandboxClassified` 的唯一来源，本切片未改其判定或 `ProofCoverage::for_process`。`Admission::Denied` 永不被会话授权变成可执行。
- **锁 2（会话授权只替代“本次审批”）**：`challenge_is_session_approved` 对 exec 挑战构造 `ToolInvocation` 并调用新增只读查询 `qaqh_tools::permission::exec_admission::exec_requires_fresh_approval(&invocation, workspace_root)`：
  - 命中 `exec_hits_self_administration_paths`（自管理/受保护路径，第①级）→ `true`（必须逐次审批）；
  - `cmd` 缺失/空白 → `true`；
  - `scan_command_risks(command).is_some()`（敏感路径 + 高危分类，第②③级）→ `true`；
  - 否则 `false`，才继续走 `store.matches_exec` 的前缀/方言/提权匹配。
  - 该函数**只复用 A1 的同两份扫描输入**，不读取能力证明，不参与自动放行判定；也没有使用仅作提示的非 POSIX 旧分类器（不违反 A-3/B2）。
- 因此：一条正常无害命令即使拿不到 `EnforcementProof`（锁 1 要求审批），用户批准后的重复执行仍可由前缀会话授权免批（这是会话授权的本意，不提升权限、仍按原 `SandboxSpec` 执行）；但被 A1 扫描器判为敏感/高危或命中自管理路径的命令，即使前缀完全相同、即使之前批准过相似前缀，也一律重新审批。
- 残余：扫描器是启发式（见 §2.3），未命中的“Unclassified”命令仍可能被已有前缀授权免批——这是 ADR-0074 前缀粒度的固有语义；未持证明不会让新命令获得 `SandboxClassified` 身份或改变沙箱策略。

## 8. A-5 红→绿证据

所有命令均在 `D:\qaqh-wt-pkg-a-session\core` 下执行，`export CARGO_TARGET_DIR=D:/QAQHarness/core/target`，外层 `bash /d/qaqh-wt-coord/with-cargo-lock.sh pkg-a-session /d/qaqh-wt-pkg-a-session -- <cmd>`，`-j1 --locked --offline` 不 `--release`。

### 8.1 红（测试只依赖基线已有 API；产品代码为 `9d1133df`）

- 命令：`cargo test --locked --offline -j1 -p qaqh-engine --lib session_grant_tests -- --test-threads=1`
- 首轮日志 `session-red-baseline.log`：编译通过（4m13s），首个断言失败：
  `panicked at crates\qaqh-engine\src\tool_job\session_grant_tests.rs:199:5: A-5: a different escalated prefix must still require approval`，进程以 `0xe06d7363` 退出（本机测试二进制在 panic 后的既有退出行为；故逐条用例分进程跑以便收集全部红证）。
- 逐条命令：`cargo test --locked --offline -j1 -p qaqh-engine --lib "tool_job::session_grant_tests::<name>" -- --nocapture --test-threads=1`（16 条各跑一次；完整输出 `session-red-baseline-per-test.log`）。
- 红证摘录（基线产品代码；均为断言失败，非编译失败）：

| 用例（A-5 对应） | 基线失败摘录 | 修复后 |
|---|---|---|
| `escalated_grant_for_one_prefix_does_not_approve_another_prefix_or_non_escalated`（①） | `A-5: a different escalated prefix must still require approval`（旧 `allow_escalated_exec` 放行 `cargo build`） | ok |
| `exec_prefix_grant_matches_only_same_prefix_plain_extensions_and_same_shell`（①②） | `A-5: another prefix must still require approval`（旧 `allow_exec` 放行 `cargo build`） | ok |
| `sensitive_or_high_risk_commands_never_ride_on_an_exec_prefix_grant`（A1 硬门） | `A1 sensitive-path hit must require a fresh approval even under a matching prefix`（旧 `allow_exec` 放行 `rg foo .env`） | ok |
| `write_session_grant_covers_only_the_approved_concrete_path`（②） | `A-5: writing another unrelated external directory must still require approval`（旧 `allow_write` 放行任意外部路径） | ok |
| `session_write_approval_still_requires_approval_for_unrelated_external_dir`（②，走 `apply_approved_permission` 全链路） | `A-5: another unrelated external directory must still require approval` | ok |
| `net_is_never_session_approved`（③） | `B7: without an explicit network option, Net must stay Once-only (fail-closed)`（旧 `allow_net` 放行） | ok |
| `once_approved_non_escalated_exec_keeps_network_deny_and_sandbox_enabled`（③ 隐式开网） | `assertion left == right failed: A-5: approving a non-escalated command must not open network for that call; left: Allow; right: Deny` | ok |
| `session_approved_non_escalated_exec_keeps_network_deny`（③ 会话批准开网） | `left: Allow; right: Deny`（随后基线进程在 teardown 栈溢出退出 `-1073741819`，断言红证已打印） | ok |
| `session_approval_never_trusts_or_persists_self_managed_paths`（④ Session） | `A-5: self-managed paths must never enter trusted_dirs: {"...\\data-root\\workspace\\sessions\\SES-PROBE", "...\\data-root"}` | ok |
| `persistent_approval_never_trusts_or_persists_self_managed_paths`（④ Persistent） | `A-5: self-managed paths must never enter trusted_dirs: {"...\\data-root", "C:\\...\\ws", "...\\data-root\\workspace\\sessions\\SES-PROBE"}` | ok |
| `direct_child_of_self_managed_parent_is_not_trusted_through_its_parent`（④ 父目录含受保护子路径） | `a parent directory that contains protected subpaths must not be trusted: {"...\\data-root"}` | ok |
| `approval_paths_in_skill_directories_never_enter_trust_or_persist`（④ skill） | `A-5: skill instruction paths must never enter trusted_dirs: {"\\?\C:\...\.claude\skills\qaqh-session-grant-probe"}` | ok |
| `escalated_session_approval_is_scoped_to_its_prefix_and_uses_disabled_spec_only_then`（① 经 execute 全链路） | `A-5: another escalated prefix must not execute under the session grant`（旧实现把另一条提权命令送到执行器） | ok |
| `mcp_call_session_approval_remains_scoped_to_one_server`（既有 MCP） | 基线即通过（对照组） | ok |
| `ordinary_external_path_keeps_folder_trust_and_persistent_store_semantics`（普通路径保持原语义） | 基线即通过（对照组） | ok |
| `escalated_once_approval_still_uses_disabled_sandbox_for_that_call_only`（提权 Once 保语义） | 基线即通过（对照组） | ok |

### 8.2 绿（修复后）

- `cargo test --locked --offline -j1 -p qaqh-engine --lib "tool_job::" -- --test-threads=1 --skip settlement_failure_tests`
  → `test result: ok. 34 passed; 0 failed; 0 ignored; 0 measured; 174 filtered out; finished in 3.08s`
  （16 条 `session_grant_tests` + 5 条 `approval_trust::tests` + 6 条 `session_grants::tests` + 4 条 `mcp_approval_tests` + 2 条 `swap_workspace_root_tests` + 1 条 `frozen_surface_tests`）。日志 `session-green-tool-job.log`。
- `cargo test --locked --offline -j1 -p qaqh-tools --lib "permission::" -- --test-threads=1` → `56 passed; 0 failed`；`... --lib "workspace::authorization::tests" -- --test-threads=1` → `16 passed; 0 failed`。日志 `session-green-qaqh-tools.log`（覆盖清单委托后的 `is_self_administration_path`、A1 `exec_admission` 既有单测、既有授权测试）。
- `cargo check --locked --offline -j1 -p qaqh-tools -p qaqh-engine` → `Finished dev profile ... in 1m 02s`、`CHECK_EXIT=0`，**0 warning**。日志 `session-check-engine.log`。
- `cargo check ... -p qaqh-engine --no-default-features` 通过（exit 0），但该特性组合下 `qaqh-tools`/`qaqh-engine` 有既有 dead-code/unused 警告（与本切片无关，日志 `session-check-engine-nofeatures.log`）；默认特性下无警告。
- **既有失败（基线即红，不是本切片回归）**：`tool_job::settlement_failure_tests::execute_preserves_v2_failure_card_from_tool_execute` 在本机失败于 `settled tool call must exist in snapshot`。把本切片改动临时 `git restore` 回基线 `9d1133df` 后单跑同命令，在基线 `tool_job.rs:725` 同样 panic（日志 `session-baseline-settlement-preexisting.log`）；随后已恢复实现补丁。因此 34 条绿测特意 `--skip settlement_failure_tests`，本切片未修该既有问题。

## 9. 行数前后与守卫

| 文件 | 前（9d1133df） | 后 | 说明 |
|---|---:|---:|---|
| `qaqh-engine/src/tool_job.rs` | 745 | **695** | 只留模块声明/re-export、`trust_dir` 过滤与薄委托 |
| `qaqh-engine/src/tool_dispatch.rs` | 678 | **678** | 信任逻辑移入 `approval_trust.rs`，行数不增 |
| `qaqh-engine/src/tool_execute.rs` | 351 | **348** | 隐式开网分支替换为一次纯函数调用 |
| `qaqh-tools/src/workspace/authorization.rs`（参考，未动） | 1175 | 1175 | 未改 |
| `qaqh-engine/src/tool_job/session_grants.rs`（新） | — | 468 | 含 `#[cfg(test)]` 纯函数单测 |
| `qaqh-engine/src/tool_job/approval_trust.rs`（新） | — | 233 | 含过滤单测 |
| `qaqh-engine/src/tool_job/session_grant_tests.rs`（新） | — | 1039 | A-5 红→绿测试文件 |
| `qaqh-engine/src/session_agent/assembly.rs` | 598 | 606 | 持久信任条目加载过滤 |
| `qaqh-tools/src/permission/permission.rs` | 979 | **958** | 清单迁出、委托；未破 1000 |
| `qaqh-tools/src/permission/trust_roots.rs`（新） | — | 103 | 清单 + 过滤 |
| `qaqh-tools/src/permission/exec_admission.rs` | 474 | 495 | 仅追加只读硬门查询，未改 A1 判定 |

守卫自查：
- `grep -rnw "allow_escalated_exec\|allow_write\|allow_exec\|allow_net" core/crates/qaqh-engine/src core/crates/qaqh-tools/src` → **无匹配**（注释中也未出现这些标识符）。
- 未触碰范围内仍存在既有非字段字面量：`qaqh-sandbox/src/preflight.rs:488` 的日志格式串 `allow_write={allow_ok}` 与 `qaqh-sandbox/src/win/acceptance.rs:153` 的测试名 `a1_root_allow_write_new_file`（不是布尔字段；本切片未改 `qaqh-sandbox`）。若 CI 守卫是全仓裸字符串匹配需注意区分。
- `authorization.rs`、`docs/adr/*`、协议类型均无 diff。

## 10. 未验项与残余风险（诚实清单）

1. **协议/UI 显式开网**：未实现（本切片禁止改协议/UI）。`Net` 的 `Session/Persistent` 选择当前等同不记录 → 下次仍需审批（`web_fetch` 会重复弹窗）；Once 的 `grant_approval` 路径未改，但未做真实联网 `web_fetch` 集成测试，只确认语义代码路径未动。
2. **`write_stdin`（P1-5）**：未实现（另行切片）。本切片只让 `is_session_approved` 对非 `exec_command` 的 Exec 类挑战返回 `false`（不再继承 exec 前缀 grant）；针对目标会话提权等级的 `write_stdin` 审批仍未做。
3. **UI 未展示独立前缀范围**：当前靠“前缀=完整可见命令”让批准范围 ⊆ 用户看到的命令；ADR-0074 决策 5 要求的显式“授权范围/期限”展示未做。后续若缩短前缀必须同步 UI。
4. **exec 前缀残余**：同前缀追加纯字面量参数仍可能注入未扫描到的危险选项；不绑定 workdir/env；扫描器启发式不完备（见 §2.3）。
5. **普通文件夹信任仍在**：普通外部路径的父目录仍进 `trusted_dirs`/`writable_roots`，普通同级文件仍会 AutoApprove；只有自管理/skill 及其包含父目录被排除。这是按范围“普通路径保持原语义”的取舍，详见 §3。
6. **cwd 信任行为收紧**：`Persistent`/`trust_folder` 不再把包含 skill 根的 cwd（正常 workspace 根）加入信任集合/持久化；`hooks.trust_project()` 保留。请 lead/后续切片确认接受该保守变化。
7. **旧持久信任文件未清理**：过滤发生在加载组装策略与新增信任时；磁盘 `trusted_folders.json` 里历史遗留的自管理/skill 条目不会被本切片删除；下次 `TrustedFolderStore::trust()` 重写文件时旧条目仍可能保留，但 `tool_policy` 每次加载都会过滤，不会进入策略。
8. **未做真实执行面验证**：网络测试用真实 `WorkspaceToolPort::precheck/execute` + 记录型假 `exec_command`（验证的是执行前传给 handler 的 `ToolCallContext.sandbox_spec`），未启动真实 shell、未做真实网络连通性/沙箱内核测试；`WorkspaceToolPort::execute` 路径仅覆盖 `exec_command`；`web_fetch`/真实 MCP server 未端到端跑；未在 Linux 上运行（仅 Windows 11 本机）。
9. **验证范围**：只跑定向测试（上述 engine `tool_job::` 34 条、qaqh-tools permission 56 条 + authorization 16 条、cargo check 两个 crate 及 `--no-default-features` check）；未跑全 `qaqh-engine` 测试套件/全 workspace（既有 `settlement_failure_tests` 基线即失败、`spill_gate_tests` 既有 warning 与本切片无关）。
10. **`qaqh-tools` 小改**：为硬门复核新增 `exec_requires_fresh_approval`、为单一清单迁入 `trust_roots`，并委托 `is_self_administration_path`；未改变 A0/A1 放行判定。`qaqh-tools/src/permission/exec_admission.rs` 属 A1 文件，后续 merge 时注意与 A1 改动相邻但不重叠。

## 11. 对 A2b / 后续切片的接口提示

- **会话 store 入口**：`SessionApprovalStore::grant` 只记录 MCP server 与 `exec_command` 前缀（write/net/其它 Exec 工具不记录）；write 必须走 `grant_from_approval(store, details, args, workspace_root)`（内部 `grant_write_paths`）。`matches_exec` 只是**语法**匹配，调用前必须过 `exec_requires_fresh_approval`（`challenge_is_session_approved` 已封装正确顺序）；不要让新代码直接调 `matches_exec` 判放行。
- **显式开网（后续协议/UI 切片）**：建议给 store 增加有范围约束的 net 维度（例如 `(tool_name, host)` 而非整类布尔），在 `PermissionAnswer` 新增显式开关后，仅当开关为真写入 `net_grants`；`challenge_is_session_approved` 的 `ToolCategory::Net => false` 分支是唯一改动点。UI 必须同时展示“前缀/路径/是否开网/期限”（ADR-0074 决策 5）。
- **信任根过滤**：新的审批/信任入口直接复用 `qaqh_tools::permission::trust_roots::approval_trust_root_allowed(candidate, workspace_root)`（拒绝自身受保护/在 skill 根内/包含受保护路径或 skill 根的祖先）；批量规划复用 `tool_job::approval_trust::plan_approval_trust`（`pub(crate)` 经 `crate::tool_job::plan_approval_trust` 暴露）。不要绕过 `ToolPolicySnapshot::trust_dir` 直接改 `sandbox_spec`。
- **硬门复核**：`qaqh_tools::permission::exec_admission::exec_requires_fresh_approval(&ToolInvocation, workspace_root)` 与 A1 共用扫描器；若 A1 调整风险规则，此函数自动跟随。任何“会话/记忆授权”新路径不得跳过它，也不得改回读取能力布尔或把非 POSIX 旧分类器用于放行。
- **`write_stdin`（P1-5）**：`is_session_approved` 已对 `tool_name != "exec_command"` 的 Exec 挑战返回 false；A2b 可在 `exec_session/tool.rs` 中复用 `exec_requires_fresh_approval` 或会话对象携带的 `escalated` 标记做目标会话等级复核。

## 12. 变更文件与证据清单

- 代码 commit `aadc94f1`：
  - 修改：`core/crates/qaqh-engine/src/tool_job.rs`、`tool_dispatch.rs`、`tool_execute.rs`、`session_agent/assembly.rs`、`tool_job/mcp_approval_tests.rs`；`core/crates/qaqh-tools/src/permission/{mod.rs,permission.rs,exec_admission.rs}`。
  - 新增：`core/crates/qaqh-engine/src/tool_job/{session_grants.rs,approval_trust.rs,session_grant_tests.rs}`、`core/crates/qaqh-tools/src/permission/trust_roots.rs`。
- 本报告 commit：`spike/sandbox-pkg-a/session-report.md` 及下述日志：
  - `spike/sandbox-pkg-a/session-red-baseline-per-test.log`（基线逐条红证，主证据）
  - `spike/sandbox-pkg-a/session-red-baseline.log`（基线首轮全量过滤运行，首个断言即失败并因进程退出行为中止）
  - `spike/sandbox-pkg-a/session-green-tool-job.log`（修复后 engine `tool_job::` 34 passed）
  - `spike/sandbox-pkg-a/session-green-qaqh-tools.log`（permission 56 passed + authorization 16 passed）
  - `spike/sandbox-pkg-a/session-check-engine.log`（`cargo check` 两 crate 0 warning）
  - `spike/sandbox-pkg-a/session-check-engine-nofeatures.log`（`--no-default-features` check 通过，含既有警告）
  - `spike/sandbox-pkg-a/session-baseline-settlement-preexisting.log`（基线 `settlement_failure_tests` 同样失败的非回归证据）
