# ADR-0069: ACP Client 驻留 qaqh-core 并经 RingingV3 投影

- **状态**: 已实施（单元/静态门禁全绿；真实 `agy acp` 会话待用户本机实测验收）
- **日期**: 2026-12-17
- **目标版本**: `27.0.0-alpha.6`（基于 `v27.0.0-alpha.5`）
- **来源**: `docs/v27.0/implementation_plan.md` Step 1

## 背景

双向协作路线图 Step 1 要求原生 GPUI 桌面端能直接创建、恢复、交互与审批由 `agy acp`（Antigravity ACP Server）驱动的会话，且不得破坏 RingingV3 单一前端协议（宪法第 5 条）与 18 crate 红线。

## 决策

1. **ACP Client 落在 `qaqh-core/src/acp_client/`，GPUI 只连 RingingV3**：
   - `mod.rs`（`AcpClientManager`）：内置 `agy` 预设（探测 `$PATH`，启动参数 `["acp"]`），按 `agent_id` 懒启动并复用 SDK `AcpAgent` 进程连接；SDK 的进程组销毁保证停机零孤儿。
   - `permission.rs`：ACP `session/request_permission` ↔ V3 `InteractionView` 双向桥；`oneshot` 一次请求只结算一次，取消/断流以 `Cancelled` 释放挂起请求。
   - `bridge.rs`：ACP `SessionUpdate` → 稳定投影动作（正文/推理增量、工具卡片、计划提示），未知扩展忽略但不吞主流程错误。
2. **复用 `MemberBackend` 契约**：从 `Copy` 调整为 `Clone`，新增 `Acp { agent_id }` 变体；`SessionRequest::Create` / `SessionSummary` 携带 `backend`。
3. **协议与存储破坏性升级（无旧库迁移）**：`protocol_rev` 7→8，`PROTOCOL_FINGERPRINT` 由 `build.rs` 自动重算；`SCHEMA_VERSION` 23→24，`sessions` 表新增 `backend_kind` / `acp_agent_id` / `acp_session_id`，提供 `set_acp_session_id` 原子绑定。旧 `qaqh.db` 启动触发 `UnsupportedSchema`，须备份或清理重建。
4. **命令路由**：`SendPrompt` / `CancelTurn` / `RespondInteraction` 在 `v3_bridge` 按会话 `backend` 薄路由至 ACP Client；`NativeSession` 原路径完全不变。ACP 会话首次发送调 `session/new` 并落盘权威 id，重启后调 `session/load` 续接。ACP 会话豁免本地默认 Provider 必填检查。
5. **桌面端**：新增 `backend_picker.rs` 启动栏引擎切换器（Native / AGY ACP，未探测到 `agy` 时明确禁用态）与会话列表 `ACP` 短标签；`daemon.rs` / `pages.rs` 仅薄接线，遵守上帝文件净行数管制。
6. **Step 1 工具边界**：`ClientCapabilities` 保持最小，仅接 `session/request_permission`；`fs` / `terminal` 劫持与 `mcp_servers` 动态注入留到 Step 2/3。

## 被否决方案

1. **在 `qaqh-gpui` 直连 ACP**：导致 V3 与 ACP 双协议分裂，GPUI 从薄投影退化为协议适配器，违反宪法第 5 条"消费端极简化"标尺。
2. **将 `agy` 伪装为 `ProvidersDocument` 模型**：用假 Provider 承载非 LLM 后端会污染配置契约并制造 V2 式兼容壳。
3. **改用 `#[allow(dead_code)]` 抑制未接线告警**：属于防御性补丁，改为在 SDK 连接闭包中真正注册通知/权限 handler 并接入 `SessionOwner`。

## 验证范围

- `just check`：core/desktop/tui/pets 四 workspace 全绿，零告警（`CARGO_BUILD_WARNINGS=deny`）。
- `just test-desktop`：6 组测试全绿。
- `just hs05`：4/4 全绿（跨进程握手/优雅停机零残留）。
- `just hs01`：本次改动**零新增违规**；仍有 1 条 HEAD 预存违规（`qaqh-config/src/config.rs:93` 文档注释，来自 ADR-0068 alpha.5），非本次改动。
- 精准单测：`qaqh-protocol` 35/35、`qaqh-session` 47/47（含 ACP 后端往返与 wire key 重基）、`qaqh-core --lib acp_client` 9/9、`qaqh-gpui-shell --lib backend_picker` 2/2。

## 未验范围（诚实交付）

- **未做真机/GUI 实测**：未在本机用真实 `agy acp` 账号跑通"创建会话 → 工具调用 → 权限审批 → 重启 `session/load` 续接 → 零孤儿进程"全链路；该路径需用户按实现计划 Manual Verification 1–4 在本机验收。
- `agent-client-protocol` 从 `stdio` feature 升级为 `stdio + process`，`core/Cargo.lock` 已离线更新；`just check --locked` 通过。
- ACP `session/new` / `session/load` / `session/prompt` 的 mock stdio 红→绿集成测试未覆盖；现有 9 个 acp_client 测试覆盖探测、会话绑定、权限挂起/结算/取消与通知投影纯逻辑。
