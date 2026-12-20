# `27.0.0` RC 收官路线（`rc.1` → `rc.5` → `27.0.0`）

- **状态**：`活跃` · 2026-12-20
- **基线**：`27.0.0-rc.1`（`ADR-0072` 控制面多路复用 + `rc.1` Hooks 三来源 UI/信任 RPC/内置技能已落码，`protocol_rev = 12`）
- **核心原则**：**停止新一轮底层重构，专注用户可感知的产品闭环与发版。** 旧 `alpha/beta` 计划及冻结草案已统一归档至 [`archive/`](archive/README.md)。

## 明确冻结 / 挂起项（本周期不再投入主力）

1. **`agy` / ACP 复用深化冻结**：维持当前可用状态，不再执行原 `beta.4/beta.5` 与 `Acp* → Session*` 协议大改名；未来如有需要再独立重写。
2. **第三方插件市场生态适配挂起**：不再追写 Claude/Codex 私有清单字段兼容层（如 `command` 源、扁平 `.mcp.json`、`headers` 环境变量占位符等）；直接消费标准 Skill Markdown 与标准 stdio/HTTP MCP 配置。
3. **零非必要底层重构**：`rc.1`–`rc.5` 阶段仅修体验与真实 bug，不重铸协议/存储/架构。

## RC 版本位规划

| 版本位 | 主轴 | 关键内容 |
|---|---|---|
| **`27.0.0-rc.1`** | **补齐工具 UI（Hooks）** | 将已实施的后端生命周期 Hooks（[ADR-0038](../adr/0038-lifecycle-hooks.md)：17 事件、五门派发、信任存储、`HookStarted`/`HookFinished`/`PromptBlocked` 三帧）补上桌面 UI；顺手收口 `ADR-0072` 体感验收与在途改动 |
| **`27.0.0-rc.2`** | **Desktop 视觉打磨** | 修复桌面端部分视觉与交互细节（纯表现层，不动底层） |
| **`27.0.0-rc.3`** | **接入桌宠** | 整合 `pets/` 独立二进制（参考 [`PET_CROSS_PLATFORM_REWRITE_PLAN.md`](PET_CROSS_PLATFORM_REWRITE_PLAN.md)），对齐 `protocol_rev = 11` |
| **`27.0.0-rc.4`** | **工具打磨** | 打磨高频工具体验，清掉 `qaqh-engine` 存量失败用例（`ADR-0072` 附记 3 项） |
| **`27.0.0-rc.5`** | **办公适配** | 补齐办公场景适配与收尾验收 |
| **`27.0.0`** | **正式版 GA** | 全链路回归后发布 |

## `rc.1` 进场前置清单

- [x] 盘点并清理/提交工作区既有 11 个在途修改文件（含 `agy`/ACP 半成品）
- [ ] 复核 `ADR-0072` 桌面真机体感（回车同帧清屏、公网不卡本地、设置连续拨动不回弹、侧栏 `< 50ms`）
- [x] 核查 `qaqh-hooks` 到桌面 UI 的最小接线方案（已完成方案 B：`ToolsTab::Hooks` + `InspectHooks`/`SetProjectHooksTrust` + `qaqh-hooks/SKILL.md`）
