# ADR-0095：独立 `github/` 共享库工作区、OAuth App 双凭据体系与实时 CI 数据面

- **状态**：`已采纳（Phase 1/2/3 已落地：~/.qaqh 统一凭据根、desktop 全屏工作台 Actions/PRs/Issues/Releases、qaqh-github-tools 8 个原生工具、ci.yml github-workspace 矩阵均已通过 CI · 2026-12-29；真实桌面 GUI 端到端目视仍待打包验证）`
- **适用版本**：`27.12.0`
- **上游依据**：[AGENTS.md](../../AGENTS.md)、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0065](0065-plugin-ecosystem-claude-codex-union-and-mcp-boundary.md)

## 1. 背景

1. 当前桌面端 GitHub 抽屉（`desktop/crates/qaqh-gpui-session/src/github/`）依赖每次 `spawn("gh", ...)` 轮询，存在三个结构性瓶颈：
   - 必须安装并登录 `gh` CLI，且每次查询都要创建子进程；
   - 无法获取**运行中 CI job 的实时日志流**（官方 REST `/actions/jobs/{id}/logs` 在运行中返回 404），也无状态变更推送；
   - 与后端 Agent / MCP 之间没有共享认证与联动能力。
2. `D:\githubapi` 实测确认：**OAuth Token（官方 API）**与**Web 登录态 Cookie（`alive.github.com` WebSocket + `steps/{id}/backscroll` + `page_data/*`）**能力严格互补，且可通过「一次网页登录 + 同会话 OAuth App Device Flow」无感双拿。
3. 本仓需要同时满足三条架构红线：
   - **RingingV3 全覆盖**：禁止在 RingingV3 之外另起常驻本地 HTTP/IPC Sidecar 服务；
   - **Desktop 零 WebView**：GPUI 主进程保持纯原生（`desktop/Cargo.toml`）；
   - **非官方网页协议隔离**：`github.com` 内部网页端点随时可能漂移，必须与官方 API 和核心业务逻辑物理隔离、可独立测试与自动降级。

## 2. 决策

### 2.1 新增顶层纯库工作区 `github/`（与 `core/`、`desktop/`、`tui/`、`pets/` 并列）

- `github/` 是**零常驻守护进程的纯 Rust 库工作区**，通过 Cargo `path` 依赖按需被 `core/`、`desktop/` 及未来端侧消费，不暴露任何 sidecar 网络端口。
- 内部拆分为 5 个边界清晰的 crate：

| Crate | 职责 | 依赖与隔离红线 |
|---|---|---|
| `qaqh-github-types` | 强类型领域 DTO、严格 `RepoSlug`/分支/SHA 校验、GitHub URL 解析、状态枚举 | 零网络、零异步、零 `serde_json`（兼容 `qaqh-protocol` `gate-2` 门禁） |
| `qaqh-github-auth` | OAuth App Device Flow 状态机、Web Cookie 会话模型、`CredentialStore` trait 与 Windows DPAPI 加密文件库 | `Debug`/`Display` 永不泄露 Token 或 Cookie 明文；Fail-Closed 拒绝缺 `user_session` 的会话 |
| `qaqh-github-api` | 官方 `api.github.com` REST 客户端（`reqwest` + `rustls`）：身份/Repo/PR/Runs/Jobs/Completed Logs/Releases/Rerun/Cancel/Dispatch/Comment | 手动处理 302 日志重定向且**严禁把 `Authorization` 头转发给 Azure Blob**；显式限流/鉴权错误类型 |
| `qaqh-github-live` | 隔离 `github.com` 内部实时协议：XHR 契约头 + 有界 ETag 304 缓存、`actions` / `job_groups_batch` / `data-job-steps-url`（`uiJobId` 映射） / `steps?change_id=0` / `backscroll` / 307 Blob 日志、`page_data/*`、`alive.github.com` WS + `POST /_alive` 刷新、混合 `HybridJobTailer` | 所有非官方接口漂移返回显式 `LiveError::ContractDrift` / `SessionExpired`，绝不吞错；日志 307 跳转 Blob **严禁携带 github.com Cookie** |
| `qaqh-github` | 面向前后端的统一薄门面（`GitHubClient`）：组合 `auth` + `api` + `live`，提供自动降级策略（`live` 失效时显式汇报降级原因并回退到 `api`） | 薄协调层，不引入 `legacy_` 或兼容垫片 |

### 2.2 凭据与安全边界

- **注册形态（Phase 1）**：使用 **GitHub OAuth App + Device Flow**（RFC 8628，无需内嵌 `client_secret`），默认最小化按需申请 `repo` / `workflow` / `read:org`。
- **统一单根存储（`~/.qaqh`）**：全部 GitHub 双凭据统一落在 `~/.qaqh/github/credentials.enc`（遵循 `$QAQH_DATA_DIR` / `USERPROFILE` / `HOME`，与 `~/.qaqh/secrets.toml`、`~/.qaqh/siwc/` 同根，不另建 `%LOCALAPPDATA%` 孤岛）；Windows 上使用 Win32 DPAPI（`CryptProtectData` / `CryptUnprotectData` + `CRYPTPROTECT_UI_FORBIDDEN`）加密，配合排他文件锁 + 临时文件原子替换（`fsync` + `persist`）；Unix 上落盘 `0600` 原子写（并明确标明未接入 OS Keyring）。
- **Cookie 红线**：Web `user_session` 仅用于本地实时 CI 引擎，**严禁进入模型上下文、严禁写入日志、严禁经网络协议明文传输**。
- **未来短命登录器（Phase 2）**：若引入一键 WebView2 网页登录，仅作为独立短命辅助进程按需拉起并在落盘后立刻退出，不污染 GPUI 主进程零 WebView 约束。

### 2.3 消费边界与渐进接线

- 修订边界：允许 `core/` 与 `desktop/` 按需通过 `path` 消费 `github/crates/qaqh-github-*`（与 `desktop/` 消费 `core/crates/{qaqh-client,qaqh-protocol,qaqh-transport,qaqh-config}` 同级登记）。
- **渐进落地**：
  - **Phase 1（本次）**：落地 `github/` 独立工作区全部 5 个 crate、完整离线/本地 mock HTTP+WS 单元测试、Windows 零告警编译与单测全绿、并在 `justfile` 注册 `check-github` / `test-github`。
  - **Phase 2（后续）**：`core/` 接 `qaqh-github-auth` 实现 OAuth 登录并自动向 `qaqh-mcp` 注入 GitHub MCP Token；`desktop/` 接 `qaqh-github` 替换 `gh` CLI 子进程并上线实时 `backscroll` 面板；按需决定是否将 `live` 引擎提升至 `core/` + RingingV3 `Replaceable` 流。

## 3. 被否方案

| 被否方案 | 为什么不做 |
|---|---|
| 起独立本地 HTTP/IPC Sidecar 进程 | 违背 `ADR-0042` 禁止 RingingV3 外 sidecar 端点的铁律；多进程治理、端口冲突与远程 daemon 拓扑均劣化 |
| 把 `alive` / `backscroll` 直接硬编码进 `desktop/` 或 `core/` | 非官方网页协议漂移时会迫使重编整个 GPUI 或 Core；也无法被 `core/` / `desktop/` / `tui/` 按需共享 |
| 用 GitHub 官方 MCP 替代全部 GitHub 数据面 | MCP 是面向 LLM 的工具协议，无运行中 CI `backscroll` 与 `alive` 推送，且不适合驱动高频 GPUI 界面；应专职 Agent 行动面 |
| 直接在 GPUI 主进程内嵌 WebView2 | 破坏 `desktop/Cargo.toml` 的「纯原生、零 WebView」架构原则 |

## 4. 验证计划（Phase 1 · Windows）

- `just check-github`（经 `scripts/cargo-guard.ps1`，`CARGO_BUILD_WARNINGS=deny` 零告警编译通过）
- `just test-github`（覆盖 URL/Slug 校验、Device Flow 状态机、Windows DPAPI 加密往返与脱敏、REST API 302 不泄 Authorization、Web XHR 契约头/ETag 304/307 不泄 Cookie/`uiJobId` 解析/`alive` WS 推送与重连刷新/混合 tail 去重与降级）
- 明确标注未验项：真实 GitHub 账号端到端联调（需用户注册 OAuth App 提供 `client_id` 并执行真实登录）与 Linux/macOS 编译。

## 5. Phase 2/3 增补：全屏工作台与项目级数据面（2026-12-29 · `feat/github-workbench`）

1. **双层入口、单一共享内核**：
   - 左侧主导航新增 `PrimarySection::GitHub` 全屏工作台（`github_workbench.rs` + `GitHubWorkbenchView`），顶栏右侧 `tb-github` 保留为当前会话伴随抽屉并在抽屉顶栏提供 `Maximize2` 一键展开到工作台。
   - `GitHubSessionState::is_surface_open()`（`drawer_open || workbench_open`）确保两层入口共享同一份 `PulseCache`、ETag `304` 缓存与实时 `backscroll` 流，零双写。
2. **项目级数据面与原生 Agent 工具**：
   - `qaqh-github-types::workbench` + `qaqh-github-api::workbench` 补齐 `Issues`（过滤 `/issues` 中的 PR）、`Comments`、`PRs`、`PullFile`、`PullReview` 与 `Releases` / `ReleaseAsset` 强类型模型和 REST 方法（复用 ETag `304` `get_json` 与 `send_json`，对空标题/零编号 Fail-Closed），附 mock HTTP 单测。
   - `qaqh-github-tools::repo_tools` 新增 3 个只读自动审批工具：`github_issues`、`github_pulls`、`github_releases`（现共 8 个原生工具）。
   - 桌面端全屏工作台提供 `Actions | PRs | Issues | Releases` 分段页签，支持 Issue 新建/评论/关开、PR 变更文件内联 diff 与 Review 汇总、Release 资产直达，并通过 `SessionNavEvent::StartSessionWithPrompt`（「交给 AI 处理」/「开 Review 会话」）创建**独立新会话**（不伪造 ADR-0016 交接血缘）。
3. **CI 门禁补全（`.github/workflows/ci.yml`）**：
   - 顶层增加 `concurrency`（`group: ci-${{ github.ref }}`, `cancel-in-progress: true`）；
   - 新增 `github-workspace`（`ubuntu-latest` / `windows-latest`）零告警检查与单测矩阵。
4. **未验项**：
   - Windows 桌面端二进制打包（仅 `release.yml` 构建）；
   - 全屏工作台各页签、工作区切换器、抽屉展开按钮、`gpui-kit 1.2.0` 运行时与真实 GitHub Issues/PRs/Releases 写操作的真机 GUI 联调。
