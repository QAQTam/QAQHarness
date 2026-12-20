# `docs/v27.0/archive/` — 历史/已完成/已冻结文档归档

本目录收纳 `27.0.0` 研发前期（`alpha.1`–`beta.2`）已完成、已作废或已冻结的规划文档。当前活跃路线请以 **[`../V27_0_RC_PLAN.md`](../V27_0_RC_PLAN.md)** 为准。

| 文档 | 状态 | 备注 |
|---|---|---|
| [`V27_0_ALPHA_1_PLAN（作废冻结）.md`](V27_0_ALPHA_1_PLAN（作废冻结）.md) | 作废冻结 | 已被 `V27_0_ALPHA_4_AGENT_TEAMMATE_PLAN.md` 取代 |
| [`V27_0_ALPHA_2_PTC_AND_BRIEF_PLAN.md`](V27_0_ALPHA_2_PTC_AND_BRIEF_PLAN.md) | 已完成 | `ToolMode::Ptc` + 工具 `brief`（`ADR-0064`） |
| [`V27_0_ALPHA_3_PLUGIN_MCP_SKILLS_PLAN.md`](V27_0_ALPHA_3_PLUGIN_MCP_SKILLS_PLAN.md) | 主体已合入 / 生态适配挂起 | `ADR-0065`；第三方市场清单兼容层暂不继续投入（见 2026-12-20 评估结论） |
| [`specs/V27_0_ALPHA_3_PLUGIN_MCP_SKILLS.spec.md`](specs/V27_0_ALPHA_3_PLUGIN_MCP_SKILLS.spec.md) | 随上归档 | `alpha.3` 验收规格书 |
| [`V27_0_ALPHA_4_AGENT_TEAMMATE_PLAN.md`](V27_0_ALPHA_4_AGENT_TEAMMATE_PLAN.md) | 已完成 | `T1-0..T1-3` 封板（`ADR-0053`） |
| [`V27_0_TUI_RINGING_V3_PLAN.md`](V27_0_TUI_RINGING_V3_PLAN.md) | 已完成 | `tui/` RingingV3 迁移（`ADR-0066`） |
| [`A2UI_V1_IMPLEMENTATION_PLAN.md`](A2UI_V1_IMPLEMENTATION_PLAN.md) | 已合入 `main` | A2UI v1.0 原生面（`ADR-0070`） |
| [`implementation_plan.md`](implementation_plan.md) | 已沉淀 | 早期 `agy acp` Step 1 计划（已落 `ADR-0069`） |
| [`V27_0_ACP_AGENTS_GA_PLAN.md`](V27_0_ACP_AGENTS_GA_PLAN.md) | 已冻结归档 | 取消 `beta.4/beta.5` 与 `Acp* → Session*` 提前改名，转向 `rc.1 → rc.5` |

## 仍留在 `docs/v27.0/` 的活跃文档

- [`V27_0_RC_PLAN.md`](../V27_0_RC_PLAN.md)：当前唯一执行路线（`27.0.0-rc.1` → `rc.5` → `27.0.0`）
- [`PET_CROSS_PLATFORM_REWRITE_PLAN.md`](../PET_CROSS_PLATFORM_REWRITE_PLAN.md)：`rc.3` 桌宠接入参考
- [`TUI_V3_RUNTIME_CONTRACT.md`](../TUI_V3_RUNTIME_CONTRACT.md)：`tui/` 现行运行时契约快照
- [`DUAL_BACKEND_MESH_DESIGN.md`](../DUAL_BACKEND_MESH_DESIGN.md)：跨端互联架构设计参考
