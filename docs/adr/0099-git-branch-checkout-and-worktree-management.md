# ADR-0099：Git 本地分支 Checkout 与 Worktree 全生命周期管理（RingingV3）

- **状态**：已采纳（代码与定向测试已实施；真机 GUI 交互未验）
- **日期**：2026-12-29
- **决策人**：仓库所有者（指示将本地分支列表/checkout 与 worktree 创建/绑定/移除 + 展示手工 worktree 一同落地）
- **契约分类**：`[contract-refreeze]`（`PROTOCOL_REV 26 → 27`）
- **关联 ADR**：扩展 [ADR-0041](0041-qaqh-gitx-worktree.md)（`qaqh-gitx` 工作区 git 与 worktree 会话隔离）

## 背景

此前 `GitxRequest` 仅暴露只读 `Worktrees`（且仅读取 `.qaqh/worktree/registry.json`），缺少：

1. 枚举 `.git/refs/heads/*` 本地分支与 `git switch` 切换分支；
2. 在前端发现手工创建的非托管 worktree（底层 `list_unmanaged` 已存在但未接线）；
3. 面向前端 UI 的托管 worktree 创建（含基于**已有本地分支**或新建分支）、绑定/解绑会话与移除能力；
4. `WorktreeView` 缺少 `id` / `managed` / `missing_dir` 字段，前端无法区分或操作托管记录。

## 决策

1. **协议模块拆分（`gate-10` 减重）**：
   - 将 `GitxRequest`、`GitxResponse`、`GitBlameInfo`、`GitUnpushedCommit`、`GitStatus`、`WorktreeView` 从 `qaqh-protocol/src/control.rs`（1,029 行）迁至 `qaqh-protocol/src/gitx.rs`，并在 `lib.rs` 中 `pub use gitx::*;`，对外导出名不变，`control.rs` 降至 1,000 行以下。
   - 新增 `GitBranchView { name, current, head_sha, upstream, worktree_path }`。
   - 扩充 `WorktreeView` 为 `{ id: Option<String>, path, branch, session_id, managed, missing_dir }`（无兼容别名，无 `serde(alias)`）。
   - `GitxRequest` 调整/新增：
     - `Worktrees { session_id: Option<SessionId> }`（`Some(sid)` 时锚定会话的**源仓库根** `source_session_workspace`，同时返回托管与非托管 worktree）
     - `Branches { session_id: SessionId }`（只读，枚举本地分支并标注是否已被其他 worktree 检出）
     - `CheckoutBranch { session_id: SessionId, branch: String }`（写操作，Owner-only，fail-closed 拒绝脏工作区、不存在分支、已在其他 worktree 检出的分支、活跃回合）
     - `WorktreeCreate { session_id: SessionId, branch_name: String, base_ref: Option<String>, create_branch: bool, attach: bool }`（写操作，Owner-only；支持新建分支 `-b` 与检出已有本地分支）
     - `WorktreeBind { session_id: SessionId, worktree_id: String }`（写操作，Owner-only，会话空闲且未绑定冲突）
     - `WorktreeUnbind { session_id: SessionId }`（写操作，Owner-only，会话空闲）
     - `WorktreeRemove { session_id: SessionId, worktree_id: String, force: bool }`（写操作，Owner-only，校验所有者与脏树，除非 `force = true`）
   - `GitxResponse` 增补强类型回执：`Branches`、`BranchCheckedOut`、`WorktreeCreated`、`WorktreeBound`、`WorktreeUnbound`、`WorktreeRemoved`。
   - `PROTOCOL_REV` 由 `26` 递增至 `27`。

2. **源仓库根 vs. 有效工作区根分离**：
   - `Branches` 与 `CheckoutBranch` 操作会话当前**有效工作区**（`effective_session_workspace`，即若已绑定 worktree 则作用于该 worktree）。
   - `Worktrees { session_id: Some(..) }`、`WorktreeCreate`、`WorktreeBind`、`WorktreeUnbind`、`WorktreeRemove` 锚定会话的**源仓库根**（`source_session_workspace`），保证注册表始终唯一落在 `{source_root}/.qaqh/worktree/registry.json`。

3. **安全与 Fail-Closed 边界**：
   - 所有新增写操作在 `GitxRequest::is_mutating()` 中返回 `true`，在 `v3_bridge/gitx.rs` 与 `v3_server/facade/gitx.rs` 强制 `require_owner`。
   - 保持 `qaqh-gitx/src/git.rs` 中 `core.fsmonitor=false` 与 `core.hooksPath=<neutral>` 防护不变。
   - 非托管 worktree（`managed = false`）仅只读展示路径与分支，不提供绑定/移除动作（对齐 ADR-0041）。
   - `CheckoutBranch`、`WorktreeCreate(attach=true)`、`WorktreeBind`、`WorktreeUnbind` 在会话处于 `Running` / `WaitingUser` / `Cancelling` 时直接拒绝。

4. **桌面端投影**：
   - 将原 `git_ui.rs` 中的 `render_worktree_popover` / `render_worktrees_popover_body` 迁入独立子模块 `git_worktree_ui.rs`（使 `git_ui.rs` 净减行），并按 `DESIGN-LAW.md` 提供图标优先、语义 `Palette` token 的分支切换、worktree 创建/绑定/解绑/移除及手工 worktree 只读展示。
   - 任何写操作失败保留错误原文与用户输入的分支草稿，不吞错、不伪造成功态。

## 后果

- **正面**：Composer 与 Git 面板分支胶囊具备真实的 `.git` 本地分支切换和 worktree 全生命周期管理能力，且与后端单源契约一致。
- **权衡**：`PROTOCOL_REV` 递增至 `27`，前后端需同步升级；在非空闲回合时拒绝切换分支/worktree 以避免并发工具写入错位。
- **明确不做**：不提供远程分支自动 fetch/prune、不提供 dirty 工作区自动 stash、不对非托管 worktree 实施静默接管或删除。
