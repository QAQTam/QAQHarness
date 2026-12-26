# ADR-0091 面向编译并行度的 Workspace 定向拆分（修正 ADR-0058 crate 数量上限）

- **状态**: `已采纳（实施中：Phase 0 起）`
- **决策日期**: 2026-12-26
- **决策人**: 仓库所有者（2026-12-26 会话批准路线：先提交 clean → 写 ADR → 按 Phase 0 → Phase 1 → Phase 2 推进）
- **关联**: 修订 [ADR-0058](0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md) 的 `<= 18` 活跃 crate 教条；遵守 [ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（不动 `qaqh-protocol` 整包指纹）与 [ADR-0061](0061-locked-nightly-2026-12-02-and-selective-cranelift.md)

## 一、背景（2026-12-26 实码核查）

`ADR-0058` 在 `v4.14` 将 `core/` 活跃 crate 从 34 压至 17（红线 `<= 18`），消除了当时的薄壳碎片。但在 Cranelift 因上游 unwind bug（#1567/#1716）暂统一回退 LLVM 后，大单体 crate 与 feature 统一成为编译耗时主矛盾：

1. **死依赖与冤枉强依赖**：
   - `qaqh-engine/Cargo.toml` 声明了带 10 个重 feature 的 `windows = "0.62"`，但 `src/`、`tests/`、`build.rs` 0 处引用 `windows::`；
   - `qaqh-config/src/secrets.rs` 仅调用 `CryptProtectData` / `CryptUnprotectData` / `LocalFree` 三个 API，却为此额外依赖 `windows = "0.62"`（同包已有 `windows-sys = "0.61"`）；
   - `qaqh-tools` 仅 `src/workspace/official_web.rs`（126 行，已具备 `OfficialWebTools` trait）引用 `qaqh-auth`，却迫使 48k 行的 `qaqh-tools` 无条件背负 `qaqh-auth`（及其 `aws-lc-rs` + `reqwest`）；
   - `qaqh-gitx` 与 `qaqh-subagent` 的 `[dev-dependencies]` 依赖整包 `qaqh-tools`，实际只引用本已在 `qaqh-tool-core`/`qaqh-config` 内的类型。
2. **`qaqh-config` feature unification 穿透**：虽然 `qaqh-tool-core`、`qaqh-llm`、`qaqh-session`、`qaqh-subagent`、`qaqh-sandbox`、`desktop`、`tui` 均声明 `default-features = false`，但同图内的 `qaqh-auth`/`qaqh-mcp`/`qaqh-tools`/`qaqh-engine`/`qaqh-core` 开启了默认 `runtime` feature，导致 Cargo 统一启用 `tokio`/`reqwest`/`regex`/`log`，`blast = 12` 的下游全部等待重依赖。
3. **`qaqh-tools` 膨胀为串行巨无霸**：48,160 行 / 122 文件 / 41 外部依赖（含 `tree-sitter-*`、`rquickjs` + 8 个 `oxc_*`、`portable-pty`、`reqwest`、`html2text`、`image`），但内部交叉耦合极浅（`file`/`process`/`permission`/`workspace`/`ptc` 间仅约 20 行直接胶水，`pty` 0 内部依赖）。

## 二、决策

不再追求“活跃 crate 数 <= 18”这一静态指标，改为以**编译并行度、爆炸半径与依赖纯净度**为准则；严禁退回 `ADR-0058` 之前 `fan-in <= 2` 的空壳碎包模式，也不复活 `RETIRED_CRATES` 名单中的旧crate名：

1. **Phase 0（零新 crate 止血）**：
   - 删除 `qaqh-engine/Cargo.toml` 零使用的 `windows = "0.62"`；
   - `qaqh-config/src/secrets.rs` DPAPI 调用改用 `windows-sys = "0.61"`，从 `qaqh-config` 移除 `windows = "0.62"`；
   - `official_web.rs` 从 `qaqh-tools` 迁入 `qaqh-engine`，斩断 `qaqh-tools -> qaqh-auth` 强依赖；
   - 清理 `qaqh-gitx` 与 `qaqh-subagent` 对 `qaqh-tools` 的冗余 `[dev-dependencies]`；
   - `qaqh-tools` 将 `reqwest` + `html2text` 等重依赖按需收敛为 feature（如 `web`）。
2. **Phase 1（物理拆开 `qaqh-config`）**：
   - 拆出零重依赖的 `qaqh-config-schema`（纯 DTO/解析/策略词汇），`qaqh-config` 保留运行时能力（`hooks`/`watch`/`secrets`/`mcp_import`/`Config`），物理消灭 Cargo feature unification 穿透。
3. **Phase 2（按无环 DAG 拆解 `qaqh-tools`）**：
   - 将跨模块共享契约/错误构造（如 `mutation_error_with_retryable`、`ToolInvocation` 等）下沉到底层公共 crate，切断约 20 行历史互咬胶水；
   - 按独立重依赖与业务域扇出拆分为可并行编译的高内聚 crate（如 `qaqh-tool-pty`、`qaqh-tool-fs`、`qaqh-tool-explore`、`qaqh-tool-exec`、`qaqh-tool-web`、`qaqh-tool-ptc` 等），同步保持 `forbid(unsafe_code)` 与 `scripts/hard-standard-static.sh` 守卫路径一致，并保留已退役名称在 `RETIRED_CRATES` 中不复活。
4. **明确不做项**：
   - 不拆 `qaqh-protocol`（遵守 `ADR-0042` 整包 `PROTOCOL_FINGERPRINT` 单源扫描）；
   - 暂不大拆 `qaqh-engine`（待 Phase 0–2 `--timings` 复测后再评估）；
   - 暂不强合 `core/`、`desktop/`、`tui/` 为单一 workspace（`+crt-static` 与 resolver 2/3 口径不同）。

## 三、验证与诚实交付

- 每个阶段在 `../qaqh-wt-build-split`（分支 `refactor/workspace-build-split`）独立验证并提交，经 `scripts/cargo-guard.ps1` 确认无并发 `cargo`/`rustc`；
- 在实施各 Phase 后更新 `scripts/hard-standard-static.sh` 的 `gate-1` crate 上限预算与 `gate-9` `forbid(unsafe_code)` 守卫路径；
- Windows 本机实测之外的平台（Linux/macOS）条件分支与 `qaqh-sandbox` 非 Windows 路径按宪法第 13 条如实登记为未验范围。

## 四、实施记录

- _待各 Phase 完成后回填实测 `--timings` 与提交哈希。_
