# ADR-0074 会话授权最小化：命令前缀 / 具体路径与独立开网

- **状态**: 已采纳（决策 1–3 的引擎侧已实施，反证见 `qaqh-engine/src/tool_job/session_grant_tests.rs`；决策 5 的按钮供给与范围文案由 [ADR-0089](0089-approval-offer-equals-grant-effect.md) 落地，生效期限展示未实施；决策 4 未在 ADR-0089 核对范围，状态以 P1-5 切片记录为准）· 状态订正 2026-12-26，原记录为「已采纳（未实施）」
- **决策日期**: 2026-12-20
- **决策人**: 仓库所有者（2026-12-20 会话确认审计 r2 §6-2 与 §10 B7）
- **来源**: 审计 r2 §6-2、§10 B7；**显式修订 ADR-0040 中 `scope=session` 的授权语义**
- **关联条目**: P0-9、P1-5、P1-14

## 背景

- `core/crates/qaqh-engine/src/tool_job.rs:98-105`：`SessionApprovalStore` 以整类布尔 `allow_exec`、`allow_escalated_exec`、`allow_net`、`allow_write` 记录会话授权。
- 同文件 `:114-141` 的 `grant`：任意 exec 审批置 `allow_exec`，带 `with_escalated_permissions` 再置 `allow_escalated_exec`；任意 `net` 置 `allow_net`；任意 `write` 置 `allow_write`。
- 同文件 `:309-326`：提权请求直接看 `allow_escalated_exec`，普通 exec 看 `allow_exec || allow_escalated_exec`；网络看 `allow_net`，写看 `allow_write` —— 全部是"整类授权"。
- `core/crates/qaqh-engine/src/tool_execute.rs:125-136`：用户批准任意一条非提权 `exec_command` 后，`sandbox_spec.network` 被改成 `SandboxSpec::disabled().network`（隐式开网）；批准提权命令则把整个 `sandbox_spec` 设为 disabled。
- 审计 r2 P0-9：用户对一条命令选"会话"后，整个会话内提权 / 跨工作区写 / 开网都可能被放开；且 `details.paths` 的父目录会被写入 `trusted_dirs` / `writable_roots`，未排除自管理目录与 skill 目录。
- [ADR-0040](./0040-windows-sandbox-preflight-and-escalation-permission.md) 状态为`已采纳并实施`，其中 `tool.permission.respond` 的 `scope: once|session|persistent` 决策正是本问题的来源；本 ADR 只修订其会话授权粒度与隐式开网部分，其余决策继续有效。

## 决策

1. 会话授权的粒度限定为"**命令前缀**"或"**具体路径**"：用户看到的授权范围与后续命中范围一致；删除 `allow_escalated_exec`、`allow_write` 这类整类布尔开关及其放行分支（B12 守卫：标识符出现 0 次）。
2. 批准动作**不得**隐式修改 `NetworkPolicy`；开网只能来自审批界面中用户显式勾选的独立选项，且只作用于本次操作 / 本次进程（一次性），不随会话授权扩散。
3. 写 `trusted_dirs` / `writable_roots` 前必须先经 B4 受保护清单过滤；自管理目录与 skill 目录**永不**进入信任 / 可写根，也不持久化。
4. 交互会话对象须携带自身提权等级；`write_stdin`（P1-5）按目标会话等级重新走准入，不得因"来源在同一会话"而免审批。
5. 审批 UI 必须明文显示本次授权范围（命令前缀 / 路径 / 是否开网）与生效期限；未显示的范围不得生效。

## 被否决方案

- **保留整类布尔开关，只在弹窗上加强提示**：用户批准一条命令后仍会在整个会话获得扩大权限，提示不改后果。否决。
- **按工具类别（exec / write / net）授权**：与 P0-9 的现状同类，范围过大。否决。
- **把开网作为"批准命令"的附赠动作**：批准普通命令不应改变网络策略。否决。
- **把所有授权收紧为只能一次性**：破坏既有可用性且不在本次审计要求内；保留"会话"但缩小到前缀 / 路径。否决。

## 后果

- 触碰 `qaqh-engine/src/tool_job.rs`（745 行）与审批视图投影（Ringing 视图）；授权范围类型需先定接口，再改放行与 UI。
- 需要 A-5 反证：另一条不同前缀的提权命令仍须审批；批准普通命令后 `network` 仍为 Deny；批准写路径后另一个不相关外部目录仍需审批；自管理 / skill 路径不会进入信任目录。
- ADR-0040 正文需加注"会话 scope 语义已被 ADR-0074 修订"，保留历史记录不重写。
- 用户首次使用更宽范围时需重新审批，属预期安全代价。
