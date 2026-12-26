# ADR-0089 审批供给范围 = 授权生效范围：按钮组与授权引擎共用同一事实源

- **状态**: 已采纳（引擎侧已实施；TUI 键位提示与桌面端 `description` 展示未改，见「后果 · 后续切片」）· 2026-12-26
- **决策日期**: 2026-12-26
- **决策人**: 仓库所有者（2026-12-26 会话「着手修复」）
- **来源**: 2026-12-25 Windows 本机实测（同一会话两回合共 8 次审批：4 次「本对话默认允许」、4 次「始终允许」，下一条命令照常弹窗）
- **关联条目**: 落地 [ADR-0074](0074-session-authorization-granularity-and-explicit-network.md) 决策 5；修订 [ADR-0040](0040-windows-sandbox-preflight-and-escalation-permission.md) 的「默认下发三项」；承接 [ADR-0088](0088-sandboxed-fs-worker-and-unified-permission-model.md) 决策 4

## 背景

- 审批卡 `build_permission_view`（`qaqh-engine/src/session_interaction.rs`）对每个挑战无条件追加 `ApprovedForSession`（「本对话默认允许」）与 `ApprovedAlways`（「始终允许」）。
- 授权执行侧 `challenge_is_session_approved`（`tool_job/session_grants.rs`，ADR-0074）按设计只认极窄范围：`exec_command` 仅同一条命令文本（同 shell、同提权维度）且不命中 `exec_requires_fresh_approval`；写入仅同一组具体路径；`mcp_call` 按 server；Net、工作区外读取、非 `exec_command` 的 Exec 类工具、自管理 / skill 硬门恒不记录。
- 前端是后端按钮组的薄投影，于是如实渲染了后端从不兑现的承诺。实测 8 次审批里 6 次命令命中硬门（`git fetch` / `git push`、`bash -ic`、`pwsh -Command`），点「本对话默认允许 / 始终允许」等于没点；另 2 次只因命令文本不同而不覆盖。「始终允许」对 `exec` 前缀与 MCP server 还没有任何落盘。
- ADR-0074 决策 5 要求「审批 UI 必须明文显示本次授权范围；未显示的范围不得生效」，落地时只做了授权引擎一半，按钮组没有同步。
- 相邻缺口：`ReloadConfig` 重建策略快照时只带持久化信任目录，会话级 `trust_dir`（「本对话允许此文件夹」）在任意配置变更后丢失；授权键的 shell 维度在未指定 `shell` 时取平台缺省值（Windows 即 PowerShell），而执行层实际使用探测到的缺省 shell（Niubash 机器上是 bash），同一条命令会落进两个授权桶。

## 决策

1. **单一事实源**：`session_grant_target(&PermissionChallenge) -> Option<SessionGrantTarget>` 是「本对话授权能替代什么」的唯一判定。命中检查 `challenge_is_session_approved` 与审批供给 `GrantOffer::for_challenge` 都由它派生，不得各自维护清单。
2. **按钮按能力供给**：`build_permission_view` 只渲染 `GrantOffer` 兑现得了的按钮。硬门、Net、工作区外读取、hook ask 只有「允许本次 / 拒绝」；其余按被记住的对象命名——「本对话允许此命令」「本对话允许此路径」「本对话允许此 MCP 服务」。
3. **「始终允许」只在能落盘时出现**：仅当所列工作区外目录会写入按工作区作用域的信任库（`trusted_dir_candidates` 非空且档位 ≥ `workspace-write`）时供给，文案为「始终允许此文件夹」。`exec` 前缀与 MCP server 授权不落盘，故不供给；只读档位下目录信任不改变任何判定，同样不供给。
4. **未供给的作用域不得生效**：答复进入引擎时经 `effective_answer` 收敛到该审批实际承诺的最大范围，落库的 `InteractionResolution` 记收敛后的作用域；`trust_folder` 恒等于「已批准且作用域为 Persistent」。请求了更宽作用域的客户端仍完成本次批准，但不会被记住任何未承诺的授权。
5. **换策略快照必须继承会话级信任目录**：`SessionLoop::reload_runtime` 在 `update_policy` 前把当前 `trusted_dirs` 并入新快照（仍过受保护过滤，因此也覆盖工作区切换）。
6. **授权键的 shell 维度与执行层同源**：未指定 `shell` 时取 `process::exec::shell::default_shell_name()`，不再取平台缺省值。
7. **线缆不变**：沿用既有 `InteractionChoiceView { decision, label, description, tone }`，范围说明走 `description`；不改 `PermissionRequestView`，不升 `PROTOCOL_REV`。

## 被否决方案

- **放宽授权引擎去兑现按钮**（整类或整会话放行）：ADR-0074 已否决，且重新引入 P0-9 的隐式扩权。
- **在桥接层拒绝未供给的作用域（`bad_request`）**：fail-closed 更硬，但被惩罚的是按了 TUI 固定键位 `2` / `3` 的用户和陈旧客户端——卡片悬而不决，而批准意图本身是明确的。否决，改为引擎侧收敛。
- **同一提交给 `PermissionRequestView` 加 `capability` / `target` 强类型字段**（ADR-0088 决策 4）：要升 `PROTOCOL_REV` 并同步全部消费端，按「先冻协议再切端」应独立成片；它也不是修复「按钮说谎」的必要条件。否决，顺延。
- **保留按钮、把范围说明只写进 `description`**：桌面端当前不渲染 `description`，只改说明等于没显示。否决，范围必须进按钮文案本身。

## 后果

- 硬门卡片（`git push`、`bash -c`、`pwsh -Command`、递归删除、环境转储、自管理路径、skill 文件）只剩两个按钮。这是如实——它们本来就只能逐次审批。Windows 上 2 档且无隔离证明时几乎每条命令都走到这里，属于既有的 fail-closed 取舍，不在本 ADR 改动范围。
- hook ask 卡片（`PreToolUse` hook 对已放行的调用返回 ask）同样只有两个按钮：这条路径不查询会话授权，原先的「本对话」按钮本就无法兑现；原先「始终允许」在它上面的唯一实际效果是顺带信任项目 hooks（见后续切片 6）。
- TUI 的固定键位 `2` / `3` 仍可按下，引擎会收敛到实际供给的范围；TUI 的键位提示与桌面端对 `description` 的展示留待后续切片。
- 反证测试（`qaqh-engine`，`--features ptc`）：`offered_scope_is_exactly_what_a_session_grant_can_replace`（供给 ⇔ 兑现，覆盖上述硬门样本）、`effective_answer_never_widens_and_drops_unoffered_scopes`、`hard_gate_cards_offer_once_and_reject_only`、`session_button_is_named_after_what_it_remembers`、`folder_trust_is_the_only_thing_always_allow_can_promise`、`reload_runtime_keeps_session_trusted_dirs`（摘掉继承逻辑后实测 `FAILED`，恢复后通过）、`grant_key_defaults_to_the_shell_the_exec_layer_actually_uses`、`trusted_dir_candidates_take_parents_dedupe_and_skip_workspace_paths`。
- 红→绿反证（2026-12-26 同机实测）：把三处修复点临时还原为旧行为（按钮无条件供给、`GrantOffer::for_challenge` 不看硬门恒供给命令、`effective_answer` 不收敛）后，`hard_gate_cards_offer_once_and_reject_only`、`session_button_is_named_after_what_it_remembers`、`offered_scope_is_exactly_what_a_session_grant_can_replace`、`effective_answer_never_widens_and_drops_unoffered_scopes` 四项 `FAILED`（按钮组实际为 `[Approved, ApprovedForSession, ApprovedAlways, Rejected]`）。`folder_trust_is_the_only_thing_always_allow_can_promise` 当时仍通过：它只断言了「文件夹供给 → 四个按钮」这半边，已补上「命令 / 路径 / MCP 供给不得出现 `ApprovedAlways`」的排他性断言，并在同一还原状态下实测 `FAILED`。源码按校验和恢复后五项全部通过。
- 2026-12-26 Windows 本机实测：`cargo test -p qaqh-engine --features ptc --lib` 全量 237 项中 234 项通过；`loop_runs_a_stop_turn_end_to_end_through_owner`、`failing_write_tool_short_circuits_remaining_calls_and_audits_skipped`、`execute_preserves_v2_failure_card_from_tool_execute` 三项失败，已在未改动的 `6f0f7cab` 基线 worktree 上复现同一失败点，属既有问题。HS-01 静态铁闸全绿（`bash scripts/hard-standard-static.sh --base main`，即 `hs01` 配方体；该配方为 `[unix]` 专属，Windows 上直接调用脚本）。测试补强后按最终树重跑引擎全量与 HS-01，结果相同。未验：桌面端 / TUI 编译与 GUI 实测、`qaqh-core` 测试、clippy。
- 后续切片（本 ADR 未做）：
  1. 「本对话」授权与会话级目录信任仍只存在于内存，会话闲置卸载或进程重启后失效（`assemble` 重建空 `SessionApprovalStore`）。
  2. `PermissionAnswer.trust_folder` 与 `plan_approval_trust` 的 `trust_folder` 形参已恒等于「作用域为 Persistent」，应物理删除。
  3. `PermissionRequestView` 的 `capability` / `target` 强类型字段（ADR-0088 决策 4），以及被同时当作档位与风险等级使用的 `level`。
  4. `default_shell_kind()`（`qaqh-tools` 分类器）仍按平台缺省，与本 ADR 第 6 条的授权键不同源；未指定且不在别名表内的 `shell` 提示仍落入平台缺省桶。
  5. TUI 键位提示按 `choices` 过滤；桌面端把 `description` 渲染为按钮 tooltip。
  6. `Persistent` 批准仍会调用 `SessionHooks::trust_project()`（`tool_dispatch.rs`，全仓唯一调用点）：修复前任何「始终允许」都会持久化信任当前项目的 hooks，现在只剩「始终允许此文件夹」会触发，而按钮文案没有提 hooks，属于未显示的授权范围（违反 ADR-0074 决策 5）。建议解耦——删除该调用，项目 hooks 信任只走显式入口（桌面端 Hooks 设置，`config_account/hooks.rs`）；TUI / CLI 目前没有其它入口，是否补入口需所有者拍板，本 ADR 未改。
