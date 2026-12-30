# ADR-0104：账号级 GitHub 工作台与异步可取消仓库克隆（RingingV3）

- **状态**：`已实施（Stage 0–4 已落地于 feat/github-account-workbench；真实 GitHub OAuth 账号端到端克隆与桌面 GUI 目视待验）`
- **决策日期**：2026-12-30
- **契约变更**：`PROTOCOL_REV 30 → 31`（`[contract-refreeze]`，已通过 `check-capabilities.py` 与 `qaqh-protocol` 测试，见 §3）
- **关联 ADR**：扩展 [ADR-0095](0095-github-shared-workspace-and-dual-credential-data-plane.md)、[ADR-0101](0101-gitx-remote-sync-and-simplified-auth-semantics.md)、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)

## 1. 背景与已验证卡点

当前桌面端进入 `PrimarySection::GitHub` 时必须先新增工作区并打开会话，根因在两处前端耦合与两项能力缺口：

1. **视图与认证态寄生在 `SessionStore`**：
   - `desktop/crates/qaqh-gpui-shell/src/github_workbench.rs::ensure_view` 强依赖 `daemon.current`；无会话时直接渲染 `render_empty("尚未绑定工作区")`，连 OAuth 登录入口都不可见。
   - `desktop/crates/qaqh-gpui-session/src/github/tracker.rs::GitHubSessionState` 挂在单个会话下，但 `runner.rs::shared_client()` 实际只读取 `~/.qaqh/github/credentials.enc`，不依赖工作区。
2. **仓库身份唯一来源是本地 `git remote -v`**：
   - `desktop/crates/qaqh-gpui-session/src/github/repo_fetch.rs` 的 `pulse_slug` 仅读取本地 `PulseSnapshot`，无法在无本地仓库时浏览登录者名下仓库或预览远程 PR/Issue/Actions/Releases。
3. **API 与 Git 缺口**：
   - `github/crates/qaqh-github-api` 尚未提供 `GET /user/repos`（`list_viewer_repos`）；`github/crates/qaqh-github/src/client.rs::api_client()` 仍直接读取存储 token 而非 `oauth_token_refreshed()`。
   - `core/crates/qaqh-gitx` 已有 `run_git_network`（环境白名单、`GIT_TERMINAL_PROMPT=0`、超时强杀、禁用 fsmonitor/hooks、`GIT_CONFIG_COUNT` 按次注入 `qaqh git-credential`）与 `GrantStore`（`~/.qaqh/git/grants.json`），但缺少 `clone_repo`；`qaqh-protocol::workspace`（`PROTOCOL_REV 30`）缺少 `Clone` 相关 RPC。

## 2. 决策（用户已拍板）

1. **账号级 GitHub 工作台（包含纯远端浏览）**：
   - 抽离 shell 级单例 `GitHubAccountState`（置于 `qaqh-gpui-session/src/github/` 并导出，避免给 `qaqh-gpui-shell` 新增 `qaqh-github` 直接依赖）。
   - 支持双目标源 `GitHubRepoTarget`：`LocalSession(WeakEntity<SessionStore>)`（本地分支/SHA/PR/实时 CI/AI 处理）与 `RemoteRepo(RepoListItem)`（零本地工作区直接浏览 `Actions` 默认分支 runs、`PRs`、`Issues`、`Releases`）。
   - 无工作区/无会话时可直接完成 Device Flow 登录 → 搜索筛选登录者名下仓库（含私有/组织）→ 远端浏览或一键 Clone 为工作区。
2. **首次自选目录并记住上次选择**：
   - 在 `desktop/crates/qaqh-gpui-kit/src/settings.rs::BehaviorContent` 新增 `last_clone_parent_dir: Option<String>`（`#[serde(default)]`，随 `~/.qaqh/desktop/settings.json` 持久化，零迁移负担）。
   - 首次克隆（`None`）弹系统目录选择器 `cx.prompt_for_paths`；后续默认预填 `{last_clone_parent_dir}/{repo}` 并提供更换入口。
   - 远端 daemon 场景不调用本机路径选择器，改为输入远端路径且不覆盖本机 `last_clone_parent_dir`。
3. **异步 `clone_id` + 节流事件 + 可取消模型**：
   - `WorkspaceRequest::Clone` 入队前同步完成 `require_owner` → URL/目标路径 fail-closed 校验 → 复用 `GrantStore` 授权校验；未授权立即返回 `WorkspaceResponse::AuthGrantRequired(challenge)`（零目录创建、零子进程启动），已授权才启动后台克隆任务并立即返回 `WorkspaceResponse::CloneStarted { clone_id, target_dir }`。
   - 进度通过 `DaemonEvent::WorkspaceCloneUpdated(WorkspaceCloneView)` 回推：阶段变更必达，接收字节/百分比进度合并节流至 **≤ 2 Hz**（保护 `Reliable` `DaemonEvents` 流）。
   - `qaqh-gitx::remote::clone_repo` 使用 **idle timeout（90s 无进度输出）+ 总时长上限（15m）**、显式取消令牌、`--progress` stderr `\r` 解析与脱敏；先克隆至同父目录 `.qaqh-clone-<clone_id>.tmp`，成功后原子 `rename` 到目标目录并立刻 `workspace::create` 入库广播 `DaemonEvent::WorkspacesChanged`；失败/取消/超时一律删除 `.tmp`。
4. **Clone 成功后自动创建绑定会话**：
   - 仅当前窗口发起的克隆登记 `pending_auto_open_clone_id`（防多窗口/多客户端重复建会话）。
   - 收到匹配的 `WorkspaceCloneState::Succeeded { workspace }` 后消费该 ID、`upsert_workspace`、发送 `SessionRequest::Create { cwd: Some(workspace.path), title: Some(repo_name), ... }`；若用户仍在 GitHub 页则自动切入新会话绑定本地脉搏视图，若已切走则静默创建并轻量提示。

## 3. 契约设计（`PROTOCOL_REV 30 → 31`）

遵守 `ADR-0042`：`postcard` 强类型，零 `serde_json`、零 `#[serde(alias)]`、零 `skip_serializing_if`、完整文档注释。

- `WorkspaceRequest` 新增：
  - `Clone { url: String, target_dir: String, branch: Option<String>, depth: Option<u32>, grant: GitAuthGrantMode }`
  - `CancelClone { clone_id: String }`
  - `ListClones`
- `WorkspaceResponse` 新增：
  - `AuthGrantRequired(GitAuthGrantChallenge)`（复用 `gitx.rs` 类型）
  - `CloneStarted { clone_id: String, target_dir: String }`
  - `Clones(Vec<WorkspaceCloneView>)`
  - `CloneCancelAck { cancelled: bool }`
- `DaemonEvent` 新增：
  - `WorkspaceCloneUpdated(WorkspaceCloneView)`
- `WorkspaceCloneView` / `WorkspaceCloneState`：
  - `Starting` | `Receiving { percent: Option<u8>, stage: String }` | `Registering` | `Succeeded { workspace: WorkspaceEntry }` | `Failed { message: String, retryable: bool }` | `Cancelled`

## 4. 安全与架构边界

- **URL 与路径 Fail-Closed**：拒绝 `-` 开头 token（防 `--upload-pack=` 注入），仅放行 `https://`（与后续显式 SSH；本次克隆默认只注入 HTTPS scoped helper）；拒绝已存在目标目录（防覆盖）。
- **零全局 `~/.gitconfig` 污染**：复用 `qaqh-gitx` `GIT_CONFIG_COUNT` + `qaqh git-credential` + `GrantStore` 单一权威，不在桌面端重复实现或双写 `grants.json`。
- **远端 daemon 红线**：客户端绝不经 RingingV3 发送 OAuth token 或 Web `user_session`；目标主机无对应凭据时 fail-closed 报错并提示在目标主机登录。

## 5. 被否方案

| 被否方案 | 为什么不做 |
|---|---|
| 同步阻塞式 `WorkspaceRequest::Clone` | 大仓库/慢网易触发超时，无进度反馈，且难以干净取消与清理半成品目录 |
| 在 `desktop/` 直接 `spawn("git clone")` | 破坏 ADR-0101 单一权威 `grants.json` 边界，无法复用 `qaqh git-credential` 与远端 daemon 拓扑 |
| 将 `Clone` 挂在 `GitxRequest` 下 | `GitxRequest` 语义绑定已有 `session_id`，而首次克隆时不存在工作区或会话 |
| 默认硬编码 `~/.qaqh/repos` 隐藏用户代码 | 违背用户“首次自选并记住上次目录”的交互预期 |

## 6. 分阶段实施与验证

- **Stage 0**：本 ADR 落盘并提交推送。
- **Stage 1**：`qaqh-protocol` `PROTOCOL_REV 30 → 31` + `tokio::io::duplex` 编解码与拒绝语义测试 + `check-capabilities.py`。
- **Stage 2**：`github/` 补齐 `list_viewer_repos` 与 `api_client()` token 刷新 + mock HTTP 单测。
- **Stage 3**：`qaqh-gitx` `clone_repo`（本地 bare repo 端到端、取消清理、idle timeout、URL 注入拦截）+ `qaqh-core` `workspace_clone.rs`（owner 鉴权、无授权 fail-closed、`AllowOnce` 不落盘、成功入库发事件）。
- **Stage 4**：`desktop/` 抽离 `GitHubAccountState`、账号主页 UI、`last_clone_parent_dir`、MD3E 授权卡、自动建会话（含防重复建会话测试），跑 `just check-desktop` / `just test-desktop` / `just hs05`。
