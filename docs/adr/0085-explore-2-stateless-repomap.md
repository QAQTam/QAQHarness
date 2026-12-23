# ADR-0085：`explore 2.0` 无状态多语言结构图谱工具

- **状态**：已实施（核心库与单测已验证；待实机 Magpie 对比复测）· 2026-12-23
- **关联**：[ADR-0049](0049-tool-sdk-v2-async-tool-and-parallel-dispatch.md)（`AsyncTool` 与并发波次）、[ADR-0084](0084-cap-std-boundary-pilot.md)（固定根边界）、`f631a2f7`（单源预算 `FoldPolicy::DEFAULT_MODEL_CHARS`）

## 背景

1. **初代 `explore` 遗产**：`dsx-tools/src/explore.rs`（`b5e92c61`/`d8a64742`）曾提供目录扫描与简易签名提取，但存在无权限准入/无沙箱边界、不尊重 `.gitignore`、硬编码仅匹配 Rust 行前缀、中文 `&clean[..90]` 字节切片 panic、无依赖/热点排序等问题。
2. **轮次瓶颈实测**：同任务 Magpie 基准（`deepseek-flash`，“探索前后端架构”）中，`qaqh` 上下文最省（82.5K vs Codex 282K / Claude Code 133K），但需要 **39 轮**（Claude Code 仅 12 轮），主要因为缺少一次性输出项目骨架、导出符号与依赖热点的探索原语。
3. **不重蹈 `qaqh-lsp` 覆辙**：历史 `qaqh-lsp`（`ac68a33f`）与 `qaqh-spy`（`b6c7a90d`）因常驻后台/独立 DB/重接线复杂度被砍；外部 TS 版 `codegraph` CLI 则破坏单二进制原生交付且依赖 Node 环境。

## 决策

以独立可选 Cargo feature **`explore`** 在 `qaqh-tools` 内实现**无状态、零后台索引、Query 驱动**的 `explore 2.0` 工具：

1. **极简契约（3 字段，零协议变动）**
   - 工具名：`explore`
   - 参数：`path?: string`（默认 `.`）、`query?: string`（空格分隔关键词聚焦）、`max_depth?: u64`（默认 `6`，钳制 `1..=12`）
   - 复用现有 `ToolArtifact::ControlAck { tool: "explore", message }`（零 `qaqh-protocol` 变动、无需升 `protocol_rev`）
   - 输出预算单源走 `FoldPolicy::DEFAULT_MODEL_CHARS`（`24_000` chars）

2. **多语言矩阵（针对核心研发栈，无全家桶巨包）**
   - **Tree-sitter AST（`@def` 符号 + `@import` 依赖边）**：
     - Rust (`.rs`) — `tree-sitter-rust = "0.24"`
     - C / C++ (`.c/.h/.cc/.cpp/.cxx/.hpp/.hxx`) — `tree-sitter-c = "0.24"` / `tree-sitter-cpp = "0.23"`
     - TypeScript / TSX / ArkTS (`.ts/.tsx/.mts/.cts/.ets`) — `tree-sitter-typescript = "0.23"`
     - JavaScript / JSX (`.js/.jsx/.mjs/.cjs`) — `tree-sitter-javascript = "0.23"`
     - Kotlin (`.kt/.kts`) — `tree-sitter-kotlin-ng = "1.1"`
     - Java (`.java`) — `tree-sitter-java = "0.23"`
     - 统一使用 `tree-sitter = "0.25"`，版本与 `desktop/Cargo.toml` 共享语法包对齐。
   - **纯 Rust 零额外 C 依赖摘要**：`Cargo.toml`、`package.json`、`CMakeLists.txt`、`build.gradle(.kts)`、`settings.gradle(.kts)`、Markdown 标题（`#`/`##`）、JSON 顶层键；其余后缀保留在目录树（含行数与字节数）。
   - **RepoMap 排序**：根据 `import`/`use`/`#include` 入度频次 + `query` 关键词命中 + 非测试源码优先度打分，在预算内优先展示核心入口与高被引符号。

3. **Feature 隔离（移动端零膨胀）**
   - `qaqh-ffi` 使用 `default-features = false, features = ["local-fs", "local-exec"]`，因此新增独立 `explore` feature（仅在 `qaqh-tools`/`qaqh-engine` 默认与 `qaqh-core/desktop` 启用），Android `.so` 不编译任何 `tree-sitter` C 语法。

4. **权限与安全护栏（Fail-Closed）**
   - 注册为 `ToolCategory::Read`、`ToolRisk::ReadOnly`、`Concurrency::Parallel`、`workspace_bound: true`，走现有 `admit_with_context`；在 `AutonomousSandbox` 下自动支持工作区内 `SandboxAuto`、跨工作区 `Denied`。
   - **防 symlink 逃逸与 TOCTOU**：`ignore::WalkBuilder::follow_links(false)`；读取前校验 `file_type().is_file()` 并核对规范化路径仍处于 `root` 内。
   - **防敏感文件泄露**：保持 `standard_filters(true)`（尊重 `.gitignore`、跳过 `.env`/`.git`/`.ssh` 等隐藏目录），严禁 `hidden(false)`；额外跳过 lockfile、`.pem/.key/.pfx/.p12` 及前 4 KiB 含 `\0` 的二进制文件。
   - **CPU / 内存 / 时间 DoS 硬护栏**：遵守 `WalkLimit::from_ctx(ctx)`（取消 + `30s` 超时）、单文件 `≤ 512 KiB`、扫描上限 `5_000` 文件、AST 解析上限 `1_500` 文件、单文件 `parser.set_timeout_micros(250_000)`。
   - **防提示词注入**：只输出结构化符号签名/导入名，不倾倒自由注释正文；manifest/Markdown 单行摘要经 UTF-8 安全切片与注入前缀清洗。

## 被否决方案

1. **外壳封装外部 `colbymchenry/codegraph` CLI**：破坏单二进制原生交付，用户机器缺 Node/CLI 即失效；重度用户可继续经现有 `qaqh-mcp` 外挂。
2. **`core` 内置常驻 SQLite + FTS5 + 文件监听图谱**：引入额外 schema、监听失效与 RSS 开销，易重演 `qaqh-lsp` 过重被删历史；留待未来大仓实测确有瓶颈时作为 Phase 2 评估。
3. **挂在 `local-fs` feature 下**：`qaqh-ffi` 启用了 `local-fs`，会无端膨胀移动端二进制体积。

## 验证口径

- 多语言 AST 解析单测（Rust / C / C++ / TS / TSX / JS / Kotlin / Java + manifest/Markdown/JSON）
- 安全单测：symlink 逃逸拒绝、隐藏 `.env`/`.pem` 跳过、二进制跳过、超大单文件跳过、注入前缀清洗、跨工作区 `AutonomousSandbox` 拒绝
- 预算与注册表一致性单测（`qaqh-tools` `file::v2` + `workspace::registration`）
- 本仓真实目录自测耗时与输出体积
