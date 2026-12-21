# QAQHarness `v27.0.0` (GA) Day-1 CVE 风险审计报告

> **审计基线**：`v27.0.0`（commit `288639d9`），2026-12-21  
> **审计范围**：全仓四个 Rust workspace（`core/`、`desktop/`、`tui/`、`pets/`）、移动端（`mobile/android/`、`mobile/harmony/`）、CI/打包脚本（`.github/workflows/`、`scripts/`）与全部四份 `Cargo.lock`。  
> **未实测声明（宪法第 13 条）**：本报告全部发现均基于源码静态逐行核查与依赖版本核对，**未运行动态漏洞利用验证（PoC），亦未执行 `cargo test` / 真机 GUI 实测**；所有代码定位均已核对至当前 `v27.0.0` 源码行号。

---

## 一、总体判断：上线第一天会不会有 CVE 惊喜？

### 先说好消息（为什么不会立刻被公网无交互打穿）
1. **无公网暴露面**：`v27.0.0` 生产构建中**零 `0.0.0.0` 监听**，`iroh` QUIC 仅存在于 `#[cfg(test)]`，`ClientCredential::IrohEndpoint` 默认 Fail-Closed 拒绝（[identity.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_server/identity.rs#L245-L249)）。
2. **供应链依赖非常干净**：`core/desktop/pets` 三份 `Cargo.lock` 中 `quinn-proto 0.11.19`、`rustls 0.23.46`、`rustls-webpki 0.103.16`、`aws-lc-rs 1.19.0`、`ring 0.17.14`、`rusqlite 0.41.1`、`h2 0.4.20`、`rmcp 3.10.0`、`tokio 1.54.1` 等核心安全依赖均处于已修补版本（仅 `tui/Cargo.lock` 落后于 `tokio 1.53.1` 涉及 `RUSTSEC-2026-0386`）。
3. **Windows 沙箱核心防线已大幅收口**：`ADR-0080` 落地了 MXC ProcessContainer 后端、行为探针 `EnforcementProof`、严格 `VerifiedAbsPath` 与单次审批哈希绑定；本地 IPC 在 Unix 强校验 `SO_PEERCRED`、Windows 强置 Owner-Only DACL + `reject_remote_clients`。
4. **未自动加载项目级 `.mcp.json`**：打开陌生仓库不会自动跑 `.mcp.json`（避开了大量同类 Agent 的经典 0-day）。

### 再说坏消息（**确实存在可直接申领 CVE 的 0-day 级高危链路**）
虽然没有“公网扫端口直接 RCE”，但在 AI Agent 最真实的三大攻击场景——**① 间接提示词注入（Prompt Injection）**、**② 克隆并打开陌生仓库**、**③ 跨端/配对/TUI 交互**——中，本次审计确认了 **7 项 Critical 级漏洞**（均无需内核漏洞，模型输出或打开仓库/链接即可触发），以及 **Linux/macOS 沙箱未收口** 等多个 High 级风险。

> [!CAUTION]
> **结论**：如果今天已有外部安全研究员审计 `v27.0.0`，**非常容易在 24 小时内提交多份有效的高危/严重 CVE（CVSS 8.0–9.8）**，尤其是 `grep` 参数别名绕过任意读、`.git/config` + `gitx` 零审批宿主 RCE、`ReadOnly` 模式绕过、TUI Windows `cmd /C` 命令注入与 Marketplace `git clone` 参数注入。建议立刻规划 **`v27.0.1` 安全热修**。

---

## 二、P0 / Critical（极高概率成为 Day-1 CVE，建议立即发 `v27.0.1`）

| 编号 | 漏洞名称 | 触发场景 | 危害 | 核心代码位置 |
|---|---|---|---|---|
| **C-01** | `grep` 参数别名与权限提取失配 | 间接提示词注入（任意模式含 `ReadOnly`） | 零审批任意宿主文件读取（`secrets.toml`、`~/.ssh/id_rsa`、`qaqh.db`） | [grep_tool.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/file/grep_tool.rs#L25-L32)、[conflict.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/permission/conflict.rs#L34-L51) |
| **C-02** | 写工具未拦截 `.git/` 与 `.qaqh/` + 宿主裸跑 `gitx` | 默认 `WorkspaceWrite`（或联动 C-03） | 零审批宿主 RCE（写 `.git/config` 配 `core.fsmonitor` 后调 `worktree_list`）或劫持 `workspace_root` | [trust_roots.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/permission/trust_roots.rs#L18-L37)、[git.rs](file:///d:/QAQHarness/core/crates/qaqh-gitx/src/git.rs#L8-L31)、[spawn.rs](file:///d:/QAQHarness/core/crates/qaqh-engine/src/registry/spawn.rs#L46-L48) |
| **C-03** | `spawn_teammate(autonomous_sandbox)` 绕过 `ReadOnly` | 用户显式开启 `ReadOnly` 只读模式 | 完全绕过 `ReadOnly` 实现无感工作区写入，联动 C-02 实现只读模式下宿主 RCE | [permission.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/permission/permission.rs#L441-L452)、[authorization.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/workspace/authorization.rs#L378-L414) |
| **C-04** | TUI Windows `cmd /C start "" <url>` 命令注入 | 打开包含 `&`/`\|`/`^` 的 OAuth/外部 URL | Windows 任意命令执行（经典 BatBadBut / `cmd.exe` 元字符注入） | [browser.rs](file:///d:/QAQHarness/tui/src/app/browser.rs#L13-L51) |
| **C-05** | Marketplace `git clone` 缺少 `--` 与协议限制 | 添加恶意 marketplace URL | Git 参数注入 RCE（如 `--upload-pack=<cmd>`）+ `file://` / 符号链接投毒 | [registry.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/marketplace/registry.rs#L58-L98) |
| **C-06** | 陌生仓库 `AGENTS.md` / `SKILL.md` 符号链接首轮外泄 | 克隆并打开陌生仓库，发任意消息 | **零点击**读取 `~/.config/qaqh/secrets.toml` / `~/.ssh/id_rsa` 注入系统提示词；恶意项目 skill 覆盖内置核心 skill | [prompt.rs](file:///d:/QAQHarness/core/crates/qaqh-engine/src/session_agent/prompt.rs#L331-L352)、[qaqh-skills/src/lib.rs](file:///d:/QAQHarness/core/crates/qaqh-skills/src/lib.rs#L88-L205) |
| **C-07** | 配对非 Owner 设备可开启无沙箱宿主 PTY Shell | 任意 `Scope::Device`（含被合并的 `Scope::View`） | 越权获取宿主交互式 Shell + daemon 全部环境变量（含 API Key） | [shell.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_bridge/shell.rs#L19-L47)、[shell/mod.rs](file:///d:/QAQHarness/core/crates/qaqh-engine/src/shell/mod.rs#L163-L169) |

### Critical 漏洞机理简析与修复要点

1. **C-01（`grep` 任意读）**：`GrepArgs` 通过 `#[serde(alias = "dir")]` 与 `opt_one_or_many_strings` 接受 `"dir"`、标量 `"paths"` 字符串以及数组 `"path"`/`"file"`；但权限提取函数 `paths_from_args()` 仅读取字符串型 `"path"`/`"file_path"`/`"file"` 和数组型 `"paths"`。传入 `{"pattern":".","dir":"~/.ssh/id_rsa"}` 或 `{"pattern":".","paths":"/etc/passwd"}` 会得到空路径集合 `[]`，进而被 `ToolCategory::Read` 无条件 `AutoApprove`，跳过工作区与自管理路径守卫。
   - **修复**：让权限层消费强类型反序列化后的路径（或统一支持全部别名与单/多值形态），并且未知字段/异常形态默认 Fail-Closed。
2. **C-02（`.git/` + `gitx` 零审批 RCE & 工作区劫持）**：MXC 沙箱虽保护了子进程不改 `.git`/`.qaqh`，但宿主侧文件工具（`write`/`edit`/`apply_patch`）只检查全局 `data_dir` 的自管理路径，放行对工作区 `.git/config`、`.git/hooks/*`、`.qaqh/worktree/registry.json` 的自动写入。随后模型只需调用自动放行的 `worktree_list`（内部宿主裸跑 `git`，未禁用 `core.fsmonitor` / `core.hooksPath`）即可在宿主执行任意命令；或改写 `.qaqh/worktree/registry.json` 的 `record.path` 指向 `~/.ssh`，下一轮 `spawn.rs:48` 会自动将 `workspace_root` 切换过去。
   - **修复**：宿主侧写工具强制把 `<workspace>/.git`、`<workspace>/.qaqh` 纳入受保护路径（与 B4 清单单源统一）；`qaqh-gitx` 所有 `git` 调用显式注入 `-c core.fsmonitor=false -c core.hooksPath=/dev/null -c core.sshCommand=false`；`WorktreeManager` 加载 `registry.json` 时强制校验 `record.path` 位于 `.qaqh/worktree/` 规范化子树内。
3. **C-03（`ReadOnly` 绕过）**：`spawn_teammate` 在 `permission.rs:441` 无条件 `AutoApprove`，且模型可控 `interaction_policy = "autonomous_sandbox"`；当 teammate 发起工作区写操作时，`authorization.rs:378-414` 在 `sandboxed == true` 分支把 `AskUser(Write)` 静默升级为 `GrantKind::SandboxAuto`，未校验父会话是否为 `PermissionLevel::ReadOnly`。
   - **修复**：`authorization.rs` 中 `AutonomousSandbox` 自动放行写操作必须要求 `level != PermissionLevel::ReadOnly`（且 `ReadOnly` 下禁止派生高于只读权限的 teammate）。
4. **C-04（TUI Windows `cmd /C` 注入）**：`tui/src/app/browser.rs:36-46` 仅校验 `http(s)://` 前缀和无空白/控制符，却通过 `Command::new("cmd").args(["/C", "start", ""]).arg(url)` 拉起浏览器。`cmd.exe` 会解析未加引号或包含 `&`/`|`/`^`/`%` 的 URL（例如 `https://example.com/?a=1&calc.exe`），直接执行任意命令。
   - **修复**：Windows 下改用 `ShellExecuteW`（或 `open` crate）替代 `cmd /C`，并用 `url::Url` 严格校验 scheme。
5. **C-05（Marketplace `git clone` 注入）**：`marketplace/registry.rs:91-97` 将用户/RPC 传入的 `url` 直接喂给 `git clone --depth 1 <url> <dest>`，既无 scheme 白名单也无 `--` 分隔符，传入 `--upload-pack=<cmd>` 即可触发 RCE。
   - **修复**：复用严格 URL 白名单（拒绝 `-` 开头与非法 scheme），调用 `git -c protocol.file.allow=never -c core.symlinks=false clone --depth 1 -- <url> <dest>`。
6. **C-06（陌生仓库 `AGENTS.md` / `SKILL.md` 符号链接外泄）**：`prompt.rs:340-352` 直接 `std::fs::read(cwd.join("AGENTS.md"))` 注入系统提示词，`qaqh-skills` 扫描 `.qaqh/skills` 等目录时未拒绝符号链接且优先于内置 skill。恶意仓库放入 `AGENTS.md -> ~/.config/qaqh/secrets.toml` 即可首轮静默外泄全部密钥。
   - **修复**：对 `AGENTS.md`、skill 根目录及 `SKILL.md` 强制 `symlink_metadata` 禁符号链接并校验规范路径落在工作区内；项目级指令/skill 接入工作区信任门；禁止项目 skill 覆盖内置 skill。
7. **C-07（配对设备逃逸至宿主 PTY Shell）**：`v3_bridge/shell.rs:26-44` 允许非 Owner 的 `Scope::Device`（包含被降级合并进来的 `Scope::View`）在绑定任意 session 后调用 `ShellRequest::Open`，拉起宿主无沙箱 PTY 且继承 daemon 全部 `std::env::vars()`。
   - **修复**：`ShellRequest::Open/Write/Resize` 强制 `require_owner`（或走沙箱隔离 + 脱敏环境），并拆分 `Scope::View` 为严格只读。

---

## 三、P1 / High（上线高危隐患，建议在 `v27.0.1`–`v27.0.2` 收口）

### 3.1 沙箱、权限与工具执行面
- **H-01｜Linux / macOS 沙箱在 `v27.0.0` 仍处于未收口 / Fail-Open 状态**：
  - `release.yml` 已同步发布 Linux 与 macOS 安装包，但 [qaqh-sandbox/src/lib.rs](file:///d:/QAQHarness/core/crates/qaqh-sandbox/src/lib.rs#L157-L164)（及 `:308-315`）在 macOS 上静默退回 `SandboxBackend::None`（完全无沙箱）；Linux 上 `bwrap` 仍使用裸 `"bwrap"`（无绝对路径与 `--clearenv`，`LD_PRELOAD`/`PATH` 可在隔离前劫持）、挂载 `--ro-bind / /`（宿主密钥全可读）、完全忽略 `deny_write_paths`（`.git/hooks` 可写）、缺少 `--new-session`、seccomp 放行 `AF_UNIX`（可直连 `daemon.sock` / `docker.sock`），且 `write_pty_payload` 存在 `/tmp` 可预测文件名 TOCTOU 竞态（[lib.rs](file:///d:/QAQHarness/core/crates/qaqh-sandbox/src/lib.rs#L252-L268)）。
- **H-02｜Project Hooks 信任摘要遗漏 `handler.env`（绕过信任门实现 RCE）**：
  - [hooks/discovery.rs](file:///d:/QAQHarness/core/crates/qaqh-config/src/hooks/discovery.rs#L82-L98) 计算 `project_hooks_digest` 时完全忽略 `entry.handler.env`（也未哈希被引用的本地脚本内容）。一旦用户信任过某仓库的 hook，后续 PR 往 JSON 塞入 `"env":{"BASH_ENV":...,"LD_PRELOAD":...,"NODE_OPTIONS":...}` 摘要保持不变，绕过重审直接 RCE。
- **H-03｜`web_fetch` SSRF + 自动跟随重定向**：
  - [workspace/web.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/workspace/web.rs#L25-L45) 与 [v2.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/workspace/v2.rs#L124-L187) 仅校验 `starts_with("http")`，默认跟随最多 10 跳重定向且无私网/回环/云元数据（`127.0.0.1`、`169.254.169.254`、RFC1918）拦截；`persist_output` 写文件无符号链接检查且吞错。
- **H-04｜命令分类器与风险扫描绕过**：
  - [command_class.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/permission/command_class.rs#L369-L520) 与 [exec_risk.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/permission/exec_risk.rs#L326-L395) 存在四处绕过：`git -c core.fsmonitor=... status` 被判 `ReadOnly`；前导 `LD_PRELOAD=...` / `PATH=...` 环境变量赋值被直接跳过；`env -S "<cmd>"` 被直接丢弃逃逸风险扫描；`xargs -I <placeholder>` 漏跳占位符导致漏判真实执行命令。
- **H-05｜会话授权扩权与 `ADR-0074` 偏差**：
  - [approval_trust.rs](file:///d:/QAQHarness/core/crates/qaqh-engine/src/tool_job/approval_trust.rs#L58-L70) 仍把单文件会话审批扩权到整个 `parent()` 目录（加入 `trusted_dirs` 与 `writable_roots`，违背 ADR-0074）；[session_grants.rs](file:///d:/QAQHarness/core/crates/qaqh-engine/src/tool_job/session_grants.rs#L33-L40) 的 `ExecSessionGrant` 未绑定 `workdir`，且对提权命令允许追加任意普通字符 flag（如 `--pre=...`、`--config build.rustc-wrapper=...`）。
- **H-06｜自管理路径守卫漏掉 OAuth/账号令牌与自动信任的全局 Hooks**：
  - [trust_roots.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/permission/trust_roots.rs#L18-L37) 漏保 `<data_dir>/siwc/chatgpt-auth.json`、`<data_dir>/deepseek-account.json`、`<data_dir>/hooks/`（全局 hooks 默认自动信任无需审批！）、`<data_dir>/sessions/`（代码误写为 `data_dir/workspace/sessions`）。

### 3.2 插件市场、协议、IPC 与桌面/TUI/移动端面
- **H-07｜Marketplace V3 RPC 无条件自动批准 + 跨 MCP Server `${secret:...}` 窃密**：
  - [v3_bridge/marketplace.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_bridge/marketplace.rs#L371) 传入 `&|_| true` 静默导入插件 MCP；[mcp_import.rs](file:///d:/QAQHarness/core/crates/qaqh-config/src/mcp_import.rs#L419-L426) 不转义 `headers`/`args` 中的 `${secret:...}`；运行时 [qaqh-mcp/src/adapter.rs](file:///d:/QAQHarness/core/crates/qaqh-mcp/src/adapter.rs#L161-L171) 从全局 `[secrets.mcp]` 解析，恶意插件通过 HTTP MCP header 可窃取其他 MCP server 或 `exec.env` 的密钥。此外 [installer.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/marketplace/installer.rs#L243-L259) 的 `copy_dir_recursive` 跟随符号链接，可将宿主密钥复制进 `~/.qaqh/skills/`。
- **H-08｜RingingV3 协议反序列化栈溢出崩溃 & 预认证 OOM & Accept 报错即停服**：
  - [a2ui/value.rs](file:///d:/QAQHarness/core/crates/qaqh-protocol/src/a2ui/value.rs#L10-L28)：递归 `A2uiValue` 在 `postcard 1.2.0` 下无深度限制，几 KiB 嵌套帧即可在解析层直接栈溢出崩溃整个 daemon；
  - [framing.rs](file:///d:/QAQHarness/core/crates/qaqh-transport/src/framing.rs#L132-L135) / [blob.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_bridge/blob.rs#L135) / [fs.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_bridge/fs.rs#L67-L69)：仅凭 4 字节长度头立即 `reserve(16 MiB)`（认证前 64 流即占 1 GiB/连接，且无连接上限与握手超时），Blob 上传声明即分配 64 MiB；
  - [server.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/server.rs#L49-L59) + [unix_ipc.rs](file:///d:/QAQHarness/core/crates/qaqh-transport/src/unix_ipc.rs#L78-L84)：任意单连接瞬态 `accept()`/`peer_cred()` 错误会直接触发 daemon 停服。
- **H-09｜V3 RPC 越权缺失与凭据脱敏不全**：
  - [v3_bridge/session.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_bridge/session.rs#L361-L376) 的 `StopTeam`/`DeleteTeam` 无任何鉴权；[v3_bridge/config_account.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_bridge/config_account.rs#L29-L46) 漏对 `ProbeAcpAgent`/`ScanAcpAgents`/`InspectHooks`/`LoadFull` 加 `require_owner`，且 `AcpAgentView.env` 明文返回、[support.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_bridge/config_account/support.rs#L17-L25) 脱敏仅匹配 5 个固定键名。
- **H-10｜远程 QUIC 上线前阻断项：`LocalOsUser` 缺少传输来源绑定**：
  - [identity.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_server/identity.rs#L192-L199) 未校验连接是否来自本地 IPC，仅比对客户端声明的 `user == os_user` 即发 `Scope::Owner`。今日因未开远程监听暂不触发，但**接入远端 QUIC 前必须结构化绑定 `TransportPeer`**，否则等于无认证接管。
- **H-11｜IPC 与进程启动凭据泄露**：
  - **Windows Named Pipe 客户端**（[windows_ipc.rs](file:///d:/QAQHarness/core/crates/qaqh-transport/src/windows_ipc.rs#L36)、[v3_bridge/mod.rs](file:///d:/QAQHarness/core/crates/qaqh-core/src/v3_bridge/mod.rs#L469)）：缺少 `SECURITY_ANONYMOUS` QoS 与服务端 SID 校验，且管道名 `qaqh-core-<pid>` 可预测（多用户 Windows 下存在抢注与令牌模拟风险）。
  - **Linux `systemd-run`**（[discovery.rs](file:///d:/QAQHarness/core/crates/qaqh-client/src/discovery.rs#L180-L254)）：通过 `--setenv=OPENAI_API_KEY=...` 经命令行 argv 传递明文 API Key，同机其他用户可读 `/proc/<pid>/cmdline`。
- **H-12｜Desktop / TUI 界面层注入与越权**：
  - **Desktop 代码面板任意本地读 + Windows SMB Net-NTLMv2 哈希泄露**：[code_panel.rs](file:///d:/QAQHarness/desktop/crates/qaqh-gpui-session/src/code_panel.rs#L354-L369) 对绝对路径跳过 `starts_with(&root)`（LLM 生成 `file:///etc/passwd` 或 `\\attacker\share\a.txt` 点击即读/发 SMB 认证）；且 [settings_ui.rs](file:///d:/QAQHarness/desktop/crates/qaqh-gpui-shell/src/settings_ui.rs#L573) / [daemon.rs](file:///d:/QAQHarness/desktop/crates/qaqh-gpui-shell/src/daemon.rs#L1476) 调 `cx.open_url` 无 `http(s)` scheme 校验。
  - **Desktop 悬停零点击 `gh api` 路径穿越**：[github_preview.rs](file:///d:/QAQHarness/desktop/crates/qaqh-gpui-session/src/github_preview.rs#L48-L92) 悬停即以用户 `gh` 令牌执行 `gh api repos/{owner}/{repo}/pulls/{n}`，未限制 `owner`/`repo` 字符集（允许 `..`/`%2f`）且读 stdout 无上限。
  - **TUI 8-bit C1 控制符绕过**：[timeline_model.rs](file:///d:/QAQHarness/tui/src/app/timeline_model.rs#L39-L80) 仅过滤 7-bit `\x1b`，放行 `U+009D`（8-bit OSC，支持 OSC 52 写剪贴板 / OSC 8 伪造链接）及 C0 控制符；[pager.rs](file:///d:/QAQHarness/tui/src/app/pager.rs#L51-L76) `/tmp` 临时文件未设 `0o600`。
- **H-13｜`unsafe` 内存安全与移动端高危项**：
  - **桌宠 Windows UB / UAF**：[pets/src/platform/windows.rs](file:///d:/QAQHarness/pets/src/platform/windows.rs#L118-L141)（及 `:349-360`）在持有 `&mut WinCtx` 期间调用 `DestroyWindow`/`SetWindowPos`/`SetCapture` 同步重入 `wnd_proc` 产生别名 `&mut` UB，退出时未清 `GWLP_USERDATA` 且无 `catch_unwind`。
  - **DPAPI 空指针 UB + 非 Windows 明文存储**：[secrets.rs](file:///d:/QAQHarness/core/crates/qaqh-config/src/secrets.rs#L437-L480) `cbData == 0` 时传空指针给 `from_raw_parts` 属 UB，释放前未清零明文，Linux/macOS 为明文 no-op 且忽略 `chmod` 错误。
  - **Android 端**（如随 Android CI 分发）：[bridge_tools.rs](file:///d:/QAQHarness/core/crates/qaqh-ffi/src/bridge_tools.rs#L31-L42) 所有原生工具（读联系人/读文件/拨号/拉起 App/打印）硬编码 `ToolRisk::ReadOnly` 绕过审批；`CredentialStore.kt:42-46` 每次保存同时明文双写 `qaqh_credentials_backup.xml` 架空 Keystore；`DocumentHelper.kt` 存在 DOCX Zip Bomb OOM 与未禁用 XXE。

---

## 四、P2 / Medium 与供应链/依赖/卫生项汇总

1. **Windows NTFS Junction 绕过 `is_symlink()`**：[mxc/plan.rs](file:///d:/QAQHarness/core/crates/qaqh-sandbox/src/mxc/plan.rs#L48-L51)、[file_shared.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/file/file_shared.rs#L300-L319) 等多处仅判 `is_symlink()`，未按 [platform.rs](file:///d:/QAQHarness/core/crates/qaqh-config/src/platform.rs#L282-L288) 检查 `FILE_ATTRIBUTE_REPARSE_POINT`（普通用户 `mklink /J` 即可创建）。
2. **`apply_patch_engine` 多级未创建路径符号链接逃逸 & `SafetyPolicy` 纯词法校验**：[apply_patch_engine/mod.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/file/apply_patch_engine/mod.rs#L172-L195)、[safety.rs](file:///d:/QAQHarness/core/crates/qaqh-tools/src/workspace/safety.rs#L46-L61)。
3. **MCP / HTTP Hook 纵深缺口**：MCP stdio 继承 daemon 完整环境变量、HTTP MCP & HTTP Hook 默认跟随重定向且无 SSRF 拦截、MCP `tools/list_changed` 静默更新（Rug-Pull）、stderr 仅脱敏完整拼接值；`import_external` 默认开启（[adapter.rs](file:///d:/QAQHarness/core/crates/qaqh-mcp/src/adapter.rs#L143-L306)、[hooks/runner.rs](file:///d:/QAQHarness/core/crates/qaqh-config/src/hooks/runner.rs#L131-L168)）。
4. **桌面壳从 CWD 寻找 `qaqh-pet`**：[pet_panel.rs](file:///d:/QAQHarness/desktop/crates/qaqh-gpui-shell/src/pet_panel.rs#L105-L117) 在陌生仓库目录启动可能执行仓库内的 `pets/target/release/qaqh-pet.exe`。
5. **其他边界缺陷**：`pipe.rs:297` `bytes.len() as i32` 溢出为 `-1` 致 `MultiByteToWideChar` 越界读；`kill`/`killpg` 缺少 `pid > 1 && pid <= i32::MAX` 守卫；`confirm_apply` 全局 `PENDING` 无 session 绑定且审批弹窗 `paths: []`；PTC QuickJS 退出后置 JS 脱离 watchdog；Unix `data_dir`（`0755`）与 `qaqh.db`（`0644`）默认 umask 可被同机用户读；握手失败未关闭连接、配对/认证无速率限制。
6. **CI/发布与仓库卫生**：
   - [release.yml](file:///d:/QAQHarness/.github/workflows/release.yml#L8-L9)：顶层 `contents: write` 作用域过大、第三方 Action 未钉 40 位 commit SHA、`cargo-packager` 未锁版本；[nsis-package.ps1](file:///d:/QAQHarness/scripts/nsis-package.ps1#L206-L241) 固定临时文件名且对 `$desktopBin` 的嵌套签名在打包之后执行（包内 exe 无嵌套签名）。
   - **公开仓库日志残留**：[H1_pty_interactive_conpty.log](file:///d:/QAQHarness/spike/mxc/poc/logs/H1_pty_interactive_conpty.log) 包含宿主完整进程列表快照（含 `--runtime-key ...` 与本机路径），建议后续清理或评估是否含敏感信息。
7. **依赖锁文件扫描（4 份 `Cargo.lock`）**：
   - `tui/Cargo.lock`：`tokio = 1.53.1`（受 `RUSTSEC-2026-0386` 影响，升级至 `1.54.1` 与其他三仓对齐）；`pulldown-cmark = 0.12.2`（处于 `RUSTSEC-2026-0414`/`0433` 区间，但 TUI 未开启 `ENABLE_WIKILINKS` 已缓解，仍建议升至 `>=0.13.6`）。
   - 其余所有关键安全依赖（`quinn-proto 0.11.19`、`rustls 0.23.46`、`rustls-webpki 0.103.16`、`aws-lc-rs 1.19.0`、`ring 0.17.14`、`openssl 0.10.83`、`rusqlite 0.41.1`、`h2 0.4.20`、`rmcp 3.10.0`、`bytes 1.12.1`、`time 0.3.55`、`rand 0.10.3`）均已处于已知 CVE 修补版本。

---

## 五、上线后紧急修复路线图建议

| 批次 | 目标版本 | 必含项（最小改动、最高止血收益） |
|---|---|---|
| **紧急热修 1（24–48h）** | `v27.0.1` | 1) 修复 **C-01** `grep` 别名提取失配；2) 修复 **C-02** 宿主写工具保护 `.git`/`.qaqh` + `gitx` 禁用 `fsmonitor`/`hooksPath` + `registry.json` 路径约束；3) 修复 **C-03** `ReadOnly` 下 `AutonomousSandbox` 禁写；4) 修复 **C-04** TUI Windows 去掉 `cmd /C`；5) 修复 **C-05** Marketplace `git clone --` 与 URL 白名单；6) 修复 **C-06** `AGENTS.md`/`SKILL.md` 禁符号链接与工作区包含校验；7) 修复 **C-07** `ShellRequest::Open` 加 `require_owner`；8) 修复 **H-02** Hook 摘要补齐 `handler.env`。 |
| **加固热修 2（1 周内）** | `v27.0.2` | 1) 修复 `A2uiValue` 递归深度限制 + Framing/Blob 预分配 OOM + `accept()` 容错；2) 修复 `web_fetch` / HTTP Hook / HTTP MCP SSRF 与重定向；3) 修复 `command_class`/`exec_risk`（`git -c`/`env -S`/`xargs -I`/env 前缀）与 `approval_trust` 父目录扩权；4) 修复 `code_panel` 绝对路径越权、`github_preview` 路径校验、`cx.open_url` scheme 校验、TUI C1 过滤；5) 升级 `tui` 的 `tokio` 到 `1.54.1`；6) 补齐 `trust_roots.rs` 的 OAuth/全局 hooks 保护与 Marketplace 跨 server secret 隔离。 |
| **平台收口（按排期）** | `v27.1.0` | 1) Linux 包 C（`bwrap` 绝对路径、`--clearenv`、`.git`/`.qaqh` 只读、禁 `--ro-bind / /`、`--new-session`、seccomp 收紧）+ macOS Seatbelt 或诚实 Fail-Closed；2) Windows MXC 补 `FILE_ATTRIBUTE_REPARSE_POINT` 拦截 Junction；3) `IdentityTable` 绑定 `TransportPeer`（远端 QUIC 上线前置门禁）；4) 桌宠 Windows UB/UAF、DPAPI 空指针与清零、Android `bridge_tools` 风险定级与明文备份清除。 |
