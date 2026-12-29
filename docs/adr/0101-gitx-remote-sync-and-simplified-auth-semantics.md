# ADR-0101：Gitx 远端同步契约与简化后端授权语义（RingingV3）

- **状态**：已实施（Stage 0/1/2 代码与 Windows 定向测试已落地；真机 GUI、真实 GitHub HTTPS 远端端到端与 Linux/macOS 编译未验）· 2026-12-30
- **决策日期**：2026-12-30
- **契约变更**：`PROTOCOL_REV 27 → 28`（已完成并过 `check-capabilities.py`）
- **关联 ADR**：扩展 [ADR-0041](0041-qaqh-gitx-worktree.md)、[ADR-0099](0099-git-branch-checkout-and-worktree-management.md)、[ADR-0095](0095-github-shared-workspace-and-dual-credential-data-plane.md)、[ADR-0089](0089-approval-offer-equals-grant-effect.md)、[ADR-0088](0088-sandboxed-fs-worker-and-unified-permission-model.md)
- **前置前端落地**：commit `b9b1fc37`（MD3E 底部停靠授权卡片 `ConsentTone` + `GitGrantSlot` 前端槽位）

## 1. 背景与实证缺口

1. **Gitx 缺少远端同步能力**：`core/crates/qaqh-protocol/src/gitx.rs`（`PROTOCOL_REV 27`）仅定义本地 `Status` / `Diff` / `Commit`（`git add --all -- . && git commit -m`）/ `Worktrees` / `Branches` / `CheckoutBranch` / `Worktree*` / `BlameLine`，无 `Remotes` / `Fetch` / `Pull` / `Push` 及授权查询撤销接口。
2. **`qaqh-gitx` 尚不具备网络执行安全护栏**：`core/crates/qaqh-gitx/src/git.rs::run_git()` 仅设置 `-c core.fsmonitor=false -c core.hooksPath=<neutral>` 与 Windows `CREATE_NO_WINDOW`，缺少敏感环境变量清洗（`scrub_env`）、`GIT_TERMINAL_PROMPT=0` 与子进程超时控制。
3. **OAuth Token 自动刷新未接线**：`github/crates/qaqh-github-auth/src/device_flow.rs` 已提供 `refresh_access_token()`，但 `github/crates/qaqh-github/src/client.rs::GitHubClient::oauth_token()` 仍直接返回存储中的 `oauth`，未在过期前自动刷新。
4. **授权语义存在前后端断层**：
   - 协议层 `ChoiceTone`（`core/crates/qaqh-protocol/src/stream.rs`）仅有 `Primary` / `Secondary` / `Destructive` 三档；
   - 桌面端 MD3E `ConsentTone`（`desktop/crates/qaqh-gpui-kit/src/consent.rs`）为 `Primary` / `Tonal` / `Subtle` / `Danger` 四档，导致 `permission_card.rs` 只能将 `Secondary` 统一映射为 `Tonal`，无法区分次主动作与弱化取消动作。
5. **前端授权槽位尚无后端单一权威**：commit `b9b1fc37` 在 `desktop/crates/qaqh-gpui-session/src/git_consent.rs` 落地了 `GitGrantSlot` 并写入 `~/.qaqh/git/grants.json`；若后端直接执行 `Push`/`Fetch`/`Pull` 而不收归权威账本，将产生双写脑裂。
6. **硬编码 `origin` 与 `github.com` 限制多 Forge 协同**：`desktop/crates/qaqh-gpui-session/src/github/runner.rs` 与 `github/crates/qaqh-github-types/src/slug.rs` 的单远端/单 host 假设阻碍 `origin`（Gitee）+ `github`（GitHub）等双远端场景。

## 2. 决策 1：远端同步 `GitxRequest` / `GitxResponse` 契约

遵循 `ADR-0042` 铁律：全部强类型 `postcard` DTO，零 `serde_json`、零 `#[serde(alias)]`、零版本前缀。

### 2.1 新增 `GitxRequest` 变体

| 变体 | `is_mutating()` | 权限 / 约束 |
|---|---|---|
| `Remotes { session_id: SessionId }` | `false` | 返回已剥离 userinfo/token 的远端列表 |
| `Stage { session_id: SessionId, paths: Vec<String> }` | `true` | Owner-only；`paths` 非空，逐条经 `validate_relative_path` + `--literal-pathspecs`；不要求会话空闲，撞 `.git/index.lock` fail-closed 返回可重试冲突 |
| `Unstage { session_id: SessionId, paths: Vec<String> }` | `true` | Owner-only；`paths` 非空，逐条经 `validate_relative_path` + `--literal-pathspecs`（`git reset HEAD -- <paths>`，无提交仓库回退 `git rm --cached -- <paths>`）；不要求会话空闲 |
| `CommitStaged { session_id: SessionId, message: String }` | `true` | Owner-only；仅提交当前暂存区（不跑 `git add --all`），空暂存区或空 message fail-closed 拒绝；不要求会话空闲 |
| `Fetch { session_id: SessionId, remote: Option<String>, prune: bool, grant: GitAuthGrantMode }` | `true` | Owner-only；`remote = None` 时按跟踪远端 → `origin` 解析，缺省失败；允许回合运行中手动触发 |
| `Pull { session_id: SessionId, remote: Option<String>, branch: Option<String>, rebase: bool, grant: GitAuthGrantMode }` | `true` | Owner-only；**必检 `ensure_session_idle`**；默认 `--ff-only`，仅显式 `rebase = true` 走 `--rebase`，禁止隐式 merge |
| `Push { session_id: SessionId, remote: Option<String>, branch: Option<String>, set_upstream: bool, force_with_lease: bool, grant: GitAuthGrantMode }` | `true` | Owner-only；**禁止裸 `--force`**，仅支持显式 `force_with_lease`；允许回合运行中手动触发 |
| `AuthGrants` | `false` | Owner-only；读取当前 host 的持久化 Git ↔ Forge 授权记录 |
| `SetAuthGrant { scope: GitAuthGrantScope, provider: String, allow: bool }` | `true` | Owner-only；原子更新授权/拒绝记录 |
| `RevokeAuthGrant { scope: GitAuthGrantScope }` | `true` | Owner-only；移除授权记录 |

### 2.2 新增 DTO 与 `GitxResponse` 变体

```rust
pub enum GitRemoteTransport { Https, Ssh, Other }

pub struct GitRemoteView {
    pub name: String,
    pub fetch_url: String,   // 已剥离 userinfo / token
    pub push_url: String,    // 已剥离 userinfo / token
    pub host: Option<String>,
    pub repo_slug: Option<String>,
    pub transport: GitRemoteTransport,
}

pub enum GitAuthGrantScope {
    Repo { host: String, slug: String },
    Host { host: String },
}

pub enum GitAuthGrantMode {
    UseExisting,
    AllowOnce,
    AllowAndRemember { scope: GitAuthGrantScope },
    Anonymous,
}

pub struct GitAuthGrantChallenge {
    pub provider: String,
    pub host: String,
    pub repo_slug: Option<String>,
    pub login: Option<String>,
    pub action_label: String,
    pub scopes: Vec<String>,
    pub is_ssh_remote: bool,
    pub denied_remembered: bool,
}

pub struct GitAuthGrantView {
    pub provider: String,
    pub host: String,
    pub scope: GitAuthGrantScope,
    pub login: Option<String>,
    pub allow: bool,
    pub updated_at_ms: u64,
}
```

对应 `GitxResponse` 新增变体（`CommitStaged` 复用既有 `Committed { commit }`）：

- `Remotes(Vec<GitRemoteView>)`
- `Staged { count: u32 }`
- `Unstaged { count: u32 }`
- `Fetched { remote: String, updated_refs: u32 }`
- `Pulled { remote: String, branch: String, head_sha: String, fast_forwarded: bool }`
- `Pushed { remote: String, branch: String, upstream: Option<String>, summary: String }`
- `AuthGrantRequired(GitAuthGrantChallenge)`
- `AuthGrants(Vec<GitAuthGrantView>)`
- `AuthGrantUpdated(GitAuthGrantView)`
- `AuthGrantRevoked { removed: bool }`

**关键取舍**：`RpcError` 是扁平 `{ code, message, retryable }`，没有类型化载荷字段。把「尚未获得用户 Git ↔ Forge 连接授权」定义为 `GitxResponse::AuthGrantRequired(GitAuthGrantChallenge)` 而非塞进 `RpcError.message`：
- 保持 `ErrorCode` 跨 13 个域精简统一，零 JSON 塞错误字符串；
- 仍然严格 fail-closed：返回该变体时**未执行任何远端 Git 命令**；
- 语义与桌面端 `GitConsentRequest` 精确一一对应，三态回放（`AllowOnce` / `AllowAndRemember` / `Deny` → `SetAuthGrant { allow: false }` 或直接放弃）无需任何前端猜测。

## 3. 决策 2：简化后端授权语义（对齐 MD3E 四档与 ADR-0089）

1. **`ChoiceTone` 升级为四档，删除 `Secondary`（零兼容别名）**：
   - `Primary`：推荐主操作（如「仅这次允许」「打开授权页」）
   - `Tonal`：次主操作（如「始终允许此仓库」「复制验证码」）
   - `Subtle`：弱化中性操作（如「取消」「暂不连接」）
   - `Danger`：拒绝或破坏性操作（如「拒绝」）
   - 同窗口更新全仓 `ChoiceTone` 构造与消费点（依赖编译器检查，不留 `Secondary` 兼容分支）。
2. **不放宽 ADR-0089 硬门**：
   - `session_grant_target` 与 `GrantOffer::for_challenge` 仍是工具权限「按钮供给 = 授权生效范围」的唯一事实源。
   - `ChoiceTone` 升级仅表达视觉/语义层级，不改变任何硬门（`git push` shell 命令、Net、工作区外读取、自管理路径等）的审批边界。
3. **双通道边界清晰**：
   - 桌面端/客户端发起的 Git 域同步走 `GitxRequest` + `GitxResponse::AuthGrantRequired`；
   - 模型发起的 `exec_command` 若涉及 `git push`，仍走 `InteractionKind::Permission`（ADR-0088 / ADR-0089）。
   - 暂不把 `GitAuthGrantChallenge` 过早抽象为全协议通用枚举；待第二个域（如 MCP/Marketplace）出现相同三态授权需求时，再上提为无域前缀的 `AuthGrantChallenge` 并复用同一套原语。

## 4. 决策 3：零全局污染凭据注入与安全边界

1. **`qaqh-gitx` 网络执行加固**：
   - 为 `run_git` 增加网络模式（或独立 `run_git_network`）：清洗环境变量（剔除无关密钥与代理凭据污染，仅保留最小集合）、强制 `GIT_TERMINAL_PROMPT=0`、施加超时并在超时时终止子进程树；
   - 保留 `-c core.fsmonitor=false -c core.hooksPath=<neutral>` 与 Windows `CREATE_NO_WINDOW`。
2. **按次宿主精确匹配凭据注入（零全局 `~/.gitconfig` 污染）**：
   - **禁止**把 token 写入 remote URL、`.git/config`、用户全局 `~/.gitconfig` 或 `-c http.extraheader=...`（命令行参数会暴露到进程列表）；
   - 通过单次环境变量 `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_*` / `GIT_CONFIG_VALUE_*` 注入 `credential.helper=`（阻断继承链回退）与 scoped `credential.https://<host>.helper`，指向短命子命令 `qaqh git-credential`；
   - `qaqh git-credential` 仅响应 `get`，严格校验 `protocol=https` 与 `host` 大小写不敏感精确匹配，不匹配立即退出且不输出任何内容；
   - 推送鉴权身份与 commit `user.name` / `user.email` 严格分离，不静默修改提交作者；
   - 检测到 `GitRemoteTransport::Ssh` 时不注入 HTTPS OAuth token，在 `GitAuthGrantChallenge` 中置 `is_ssh_remote = true` 显式提示。
3. **凭据生命周期与 `user_session` 物理隔离**：
   - 在 `GitHubClient::oauth_token()` 接线 `DeviceFlowClient::refresh_access_token()`；过期且刷新失败时 fail-closed 返回需要重登错误；
   - Phase 1 沿用 `~/.qaqh/github/credentials.enc` 的 OAuth 段（Windows DPAPI / Unix `0600`）；多 Forge 阶段独立出按 host 索引的 Git 凭据账本，与 GitHub Web Cookie `user_session` 物理分离，不做磁盘 `migrate-on-read`。
4. **单一权威 `grants.json` 与远端 daemon 边界**：
   - 后端落地后，`~/.qaqh/git/grants.json` 唯一由核心/守护进程侧原子读写（文件锁 + 临时文件 + `fsync` + `persist`）；损坏 JSON fail-closed（拒绝放行并显式报错）；桌面端 `GitGrantSlot` 转为 `GitxRequest::AuthGrants` 的薄投影；
   - 匹配优先级：`Repo { host, slug }` 优先于 `Host { host }`；`AllowOnce` 永不落盘；`Deny { remember: true }` 持久化为 `allow = false`，后续 `UseExisting` 直接返回 `AuthGrantRequired { denied_remembered: true, .. }` 而不自动使用凭据；
   - **远端 daemon 边界**：客户端绝不经 RingingV3 线缆发送 OAuth token 或 `user_session`。连接远端 daemon 时，仅当远端主机自身持有对应 host 凭据才可执行；否则 fail-closed 提示用户在目标主机登录。
5. **错误与日志脱敏**：
   - 回传 `GitRemoteView`、错误消息与日志前，统一剥离 URL userinfo、token 与 Authorization 字段。

## 5. 被否决方案

| 被否决方案 | 理由 |
|---|---|
| 自动执行 `gh auth setup-git` 或默认写入用户 `~/.gitconfig` | 越过用户局部意愿污染全局 Git 环境，无法实现「仅此仓库 / 仅此次」隔离 |
| 把 token 塞进 remote URL 或 `-c http.extraheader=...` | 易泄露到 `.git/config`、错误输出或进程 `argv` |
| 用 `RpcError.message` 携带 JSON 编码的 `AuthGrantRequired` | 违反 `qaqh-protocol` 强类型 `postcard` 铁律与零前端解析原则 |
| 前后端各维护一份 `~/.qaqh/git/grants.json` | 产生双账本脑裂，撤销状态无法跨端同步 |
| 经 RingingV3 把客户端本地 OAuth token / `user_session` 透传给远端 daemon | 扩大凭据暴露面，违背 ADR-0095 `user_session` 不上线缆红线 |
| 保留 `ChoiceTone::Secondary` 并加兼容映射 | 违反仓库零兼容层原则，模糊次主与弱化语义 |
| 默认允许 `git push --force` 或隐式 `git pull` merge | 破坏性默认行为，与 fail-closed 原则相悖 |

## 6. 已拍板决策与待复查项（2026-12-30）

1. **凭据生效范围**：**仅 QAQH 调用的 `git` 子进程生效**，不提供写入全局 `~/.gitconfig` 的默认路径或开关。
2. **`PROTOCOL_REV 28` 切片范围**：**全做**，同窗纳入 `Stage` / `Unstage` / `CommitStaged`、远端同步（`Remotes` / `Fetch` / `Pull` / `Push`）、授权账本（`AuthGrants` / `SetAuthGrant` / `RevokeAuthGrant`）与 `ChoiceTone` 四档重构。
3. **Gitee / 多 Forge 优先级**：**仅凭据层多 host**（push/pull + 多远端镜像），暂不规划非 GitHub 平台的 PR/Issue 工作台；后续按实际接入需求再议。
4. **并发门禁策略（方案 A）**：仅 `Pull` 必检 `ensure_session_idle`；`Fetch` / `Push` / `Stage` / `Unstage` / `CommitStaged` 不强制会话空闲，撞 `.git` 锁冲突时 fail-closed 返回可重试错误。
5. **待复查项（不阻塞本 ADR）**：`core/crates/qaqh-core/src/v3_bridge/gitx.rs::ensure_session_idle` 当前将 `ActivityState::Cancelling` 视为活跃态；需后续单独复查取消链路是否能立即收敛终态以及该状态下是否应拒绝工作树切换/拉取（本 ADR 不改动取消状态机）。

## 7. 分阶段实施与验证计划

1. **Stage 0（协议契约更新）**：
   - `protocol_rev.txt` `27 → 28`，落地 `qaqh-protocol/src/gitx.rs` 与 `ChoiceTone` 四档重构；
   - 经 `tokio::io::duplex` 与单测验证线缆编解码及拒绝语义。
2. **Stage 1（后端落地）**：
   - `qaqh-gitx` 增加 `run_git_network`（`scrub_env`、`GIT_TERMINAL_PROMPT=0`、超时、脱敏）及 `qaqh git-credential` 子命令；
   - `GitHubClient::oauth_token()` 接入 `refresh_access_token()`；
   - `v3_bridge/gitx.rs` 与 `v3_server/facade/gitx.rs` 接线全部新变体与 `grants.json` 单一权威；
   - 补红→绿反证测试：无授权 fail-closed 不执行 `push`、Repo 规则覆盖 Host 规则、`AllowOnce` 不落盘、损坏 `grants.json` 拒绝放行、host 不匹配拒绝吐凭据、stderr 脱敏、非 Owner 拒绝、`Stage`/`Unstage` 拒绝 `..`/绝对路径、`CommitStaged` 拒绝空暂存区、`Pull` 在活跃回合拒绝而 `Fetch`/`Push` 可运行。
3. **Stage 2（桌面端投影）**：
   - 新建独立子模块（如 `desktop/crates/qaqh-gpui-session/src/git_sync_ui.rs`，不让 `git_ui.rs` 净增行），接线 `Fetch` / `Pull` / `Push` 图标控件与 `AuthGrantRequired` 三态回放；
   - `GitGrantSlot` 切换为 `GitxRequest::AuthGrants` 薄投影；
   - 修复 `desktop/.../github/runner.rs` 硬编码 `origin`（按 tracking remote → `origin` → 可选远端解析）；
   - 更新全仓 `ChoiceTone` 消费点以区分 `Tonal` / `Subtle`；
   - `just check-desktop`、`just test-desktop`、`python3 desktop/scripts/check-capabilities.py`。
4. **Stage 3（多 Forge 扩展）**：
   - 拆分按 host 索引的独立 Git 凭据账本（与 `user_session` 物理隔离）；
   - 定义最小 `GitForge` trait（`alive`/`backscroll` 保留在 `qaqh-github-live`）；实施前核验目标平台最新官方 OAuth/PKCE 或 PAT 文档。

## 8. 当前未验与风险备注

- **已验（Windows，2026-12-30）**：`qaqh-protocol`（41 passed）、`qaqh-transport`（11 passed，含 `tokio::io::duplex`）、`qaqh-gitx`（40 passed）、`qaqh-github`（2 passed）、`qaqh-core` 定向测试（`git_credential::`、`gitx`、`identity::` 10 passed；`v3_server::invariants::` 18/18 passed，含 `guard_04` `local_ipc`/`yamux`/`iroh`）、`qaqh-gpui-session` 定向测试（10 passed）、`qaqh-gpui-shell` / `qaqh-gpui` 零告警 check、`desktop/scripts/check-capabilities.py`（`protocol_rev=28`）。
- **未验**：真机 GUI 目视与交互（明暗主题、`+`/`-` 暂存、提交暂存、授权卡内撤销列表、`Fetch`/`Pull`/`Push` 与 `AuthGrantRequired` 回放、多远端芯片切换）、真实 GitHub HTTPS 端到端推送/拉取、网络超时杀进程分支、Linux/macOS 三端编译与 `tui/` 回归。
