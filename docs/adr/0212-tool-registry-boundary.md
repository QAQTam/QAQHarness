# ADR-0212：原生工具定义单源，宿主只决定装配与策略

状态：`提议中（未实施）` · 2027-01-01 · 基线 `53c84d93` · [实施索引](0200-core-refactor-roadmap.md)

## 先核对一个真实工具

[0208](0208-backend-dedup-boundaries.md) 要求先追踪真实调用。本篇以启用 `local-exec` 的 Direct Native `exec_command` 为样本，以下为源码路径，不是实机或全工具验证。

1. **定义**：`qaqh-tool-exec/src/v2.rs:90–135,198` 的 `ExecCommandTool` 定义参数类型、名称、风险、模式成员资格和 `Opaque(WorkspaceExec)` 资源，注册为 `ErasedAsyncTool`。工作目录来自调用参数，不是静态目录字段。
2. **装配**：`qaqh-engine/src/tool_registration.rs:12–40` 按 feature 和宿主注入项构建 `NativeToolRegistry`，安装到 `ToolManager`。同文件 `preset_tools_for_mode` 另有预设用 Registry，不等于当前会话安装集合。
3. **目录**：`qaqh-tools/src/workspace/manager.rs:123–165` 已从 Registry 快照生成 `builtins` 描述、Schema、搜索和显示元数据。这里按工具名选择描述注入；`qaqh-engine/src/tool_surface.rs:29–46` 在沙箱关闭时按名称移除 `escalate_reason`。两处判断用途不同，不能仅因字符串重复就合并。
4. **授权与执行**：`tool_job.rs:347,420` 准备、预检；`tool_execute.rs:41–169` 复核授权和本次沙箱。`qaqh-tools/src/workspace/execution.rs:280–372,475–515` 查原生工具、核对归属与资源、写高风险 Intent 并派发。`ExecCommandTool.run` 经阻塞任务调用 `exec_session/tool.rs:110` 的实现。
5. **审计和显示**：`execution.rs:517–646` 从 Artifact 生成模型内容、审计事实、进程关联和 V3 视图；`tool_execute.rs:251–291` 转交生命周期，`qaqh-session/src/owner/{pump,context}.rs` 分别更新终态与输出。此处提交分裂由 [0211](0211-tool-result-commit.md) 处理，不在注册切片重做。

结论：**已有定义源，尚不能证明整个 ToolManager 冗余**。优先删除第二份可独立修改的静态定义，不删除由快照生成、服务不同查询的只读索引。

## 决策与取舍

- **工具实现拥有定义**。保留 [0049](0049-v4-9-tool-architecture-and-codemode-v2.md)（已采纳并实施）的 `AsyncTool` 和强类型 Args。名称、描述、风险、预算、并发能力从 Spec 读取；Schema 从参数类型生成；模式、搜索与显示元数据沿用工具声明。`resources(args)` 只描述本次动态资源，`run` 只执行。无需把所有方法改名或塞进一个巨型 Spec。
- **Registry 拥有安装事实**。一次装配校验重名和定义一致性。目录、搜索、模型声明及 `ToolCatalog` 从同一已安装快照派生；缓存必须能从该快照和显式策略重建。预设仅是候选，不能授予当前会话不存在的工具。保留首回合冻结、按需发现、模式及全局/会话限制；已安装、可见、可调用、已授权不是同一个布尔值。
- **Host 拥有实现注入和策略**。保留平台能力、工作区、沙箱、审批、审计与交互。命令特有的 Schema 规则放到声明侧可验证的投影规则，宿主提供沙箱事实；隐藏字段不能替代执行时校验。只有在两种沙箱配置的 Schema 和授权测试通过后才删名称分支。不允许插件或工具自声明绕过审批。
- **入口不强行统一**。`control_plane.rs` 的 Ask、Handoff、SetTitle 属于受信控制面，不能由普通注册项抢名获得能力。PTC 子调用保留父子审计；动态 MCP 保留双网关和按服务授权，不把远端 Schema 挂成顶层原生工具。客户端消费类型化目录与视图，不复制后端注册表。

不新建 ToolKernel、第二个 Registry 或通用服务定位器。不按 `v2` 模块名、crate 数或缓存份数删除实现。平台桥接、远端 Mesh 和不同 feature 组合未经逐项取证不纳入删除范围。

## 迁移门禁

- [ ] 用现有 `exec_command` 和一个测试用只读工具记录装配、预设、目录、模型 Schema、实际派发和审计的来源。加入宿主额外工具、重复名称、控制面冲突、关闭 `local-exec`，验证无幽灵工具、无权限扩大。
- [ ] 在沙箱开关、模式交集、空允许集合、发现前后及首回合冻结后比较可见性和调用结果。验证普通批准不隐式开网，Opaque 不并行，`Yielded` 不代表进程退出。
- [ ] 每次只删除一个已证明重复的定义或判断，同时删除旧写入口；若仅是只读投影则保留。运行 `qaqh-tool-core`、`qaqh-tool-exec`、`qaqh-tools`、`qaqh-engine` 相关定向测试与扩展性守卫。冻结面用 exporter `check --against` 分类，不手改黄金文件。
- [ ] 第二种真实工具和不同宿主未完成对照前，不扩大为全局 Host/Kernel 重构。本篇可独立取证，不阻塞 0201–0204。
