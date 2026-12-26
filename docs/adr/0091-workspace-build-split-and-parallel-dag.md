# ADR-0091 面向编译并行度的 Workspace 定向拆分（修正 ADR-0058 crate 数量上限）

- **状态**: `已采纳（Phase 0–2d 已落地于 refactor/workspace-build-split @ 8f3f6202，CI 5/6 全绿；待处理 b23714d4 的 gate-10 后合并 main）`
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

- **Phase 0（`b1d09543`）**：删除 `qaqh-engine` 零引用的 `windows = "0.62"`；`qaqh-config/src/secrets.rs` DPAPI 切至 `windows-sys = "0.61"`（`secrets` 4/4 通过）；`official_web.rs` 迁入 `qaqh-engine` 斩断 `qaqh-tools -> qaqh-auth`；移除 `qaqh-gitx`（33+1 通过）与 `qaqh-subagent`（28/28 通过）对 `qaqh-tools` 的冗余 `[dev-dependencies]`。
- **Phase 1（`91ce5607`）**：物理拆出 `qaqh-config-schema`（4,176L，零 `tokio`/`reqwest`/`regex`/`base64`/`windows`/`aws-lc`），`qaqh-config` 保留运行时（4,136L，无兼容 re-export）；跨 `core/`、`desktop/`、`tui/` 全量同步；`qaqh-config-schema` 38+9、`qaqh-config` 34+49、`tui --bins` 与 `HS-01` 全绿。
- **Phase 2a（`ff981ceb`）**：拆出 `qaqh-tool-pty`（949L，0 内部依赖）与 `qaqh-tool-ptc`（2,537L，独占 `rquickjs` + 8 个 `oxc_*`，13/13 单测全绿）；`HS-01 gate-1` 上限按本 ADR 调至 `<= 24`。
- **Phase 2b（`904e237b`）**：将 `normalize_lexically` / `resolve_workspace_path` / `mutation_error(_with_retryable)` / `WalkLimit` 沉入 `qaqh-tool-core`（移除 `qaqh-tools` 的 `path-clean`）；拆出 `qaqh-tool-explore`（1,620L，独占 7 个 `tree-sitter-*`，4/4 单测全绿），边界单测迁至 `qaqh-tools/tests/explore_boundary.rs`。
- **Phase 2c（`7174a119`）**：拆出 `qaqh-tool-web`（903L，独占 `reqwest` + `html2text`，12/12 单测全绿），通过 `WebOutputSink` 交由 `qaqh-engine::tool_hosts` 注入原子写与 journal 记账；`qaqh-tools` 生产图零 `reqwest`/`html2text`/`aws-lc`。
- **Phase 2d（`f6e977d1`）**：将 `FileHashLookup`、`path_within_dir`、`resolve_mutation_path`、`json_err(_string)` 沉入 `qaqh-tool-core`；拆出 `qaqh-tool-fs`（12,589L，独占 `globset`/`grep-*`/`image`/`similar`，`v2` 7/7 全绿）与 `qaqh-tool-exec`（13,676L，依 `qaqh-tool-pty`，独占 `ulid`/Job Object，`v2` 7/7 全绿）；移除 `qaqh-tools` 零使用的 `ignore` 依赖（`qaqh-tools` 外部依赖 41 → 8，行数 48,160 → 14,911）；装配函数收敛至 `qaqh-engine::tool_registration`；14 个纯域/跨工具集成测试与 `schema_spot_check.rs`/`catalog_projection.rs` 按域归位。
- **CI 收口修复（`f3ff57a1` / `77baf9d0` / `c5185ba0` / `8f3f6202`）**：
  - 移除 `qaqh-tool-fs` 零使用的 `regex` 依赖；刷新 `desktop/Cargo.lock`（4 处 `qaqh-config` → `qaqh-config-schema`）；补齐 `qaqh-sandbox/src/linux/preflight.rs:180` 遗漏字段 `pty_verified: false`（源自 `b23714d4`）；扩展 `scripts/sandbox-b12-guard.sh` 与 `.github/workflows/ci.yml` 覆盖全部拆分 crate；
  - 将 `qaqh-engine/tests/integration/` 4 处 `crate::tool_registration` 改为 `qaqh_engine::tool_registration`；把依赖 `read_image` 的 `tool_search_returns_schema_without_promoting_surface` 迁入 `qaqh-engine/tests/integration/tool_surface_schema_shape.rs`（修正 `qaqh_tool_core::ToolCallContext` 导入路径）；
  - 修复 `origin/main` 遗留陈旧测试 `qaqh-tools/src/permission/permission.rs:794`（`125c7609` 改三档制后断言仍写 `1..=4`，改为 `1..=3`）；
  - 为 `ToolManager` 增加只读 `descriptors()` 访问器（保持 `builtins` 为 `pub(crate)`），修复 `qaqh-engine/tests/schema_spot_check.rs`。
- **GitHub Actions CI 实测（run `51972747728` @ `8f3f6202`，5/6 全绿）**：
  - `HS-01 静态铁闸与核心基线 (windows-latest)`：**全绿**（9m22s，`gate-1..10` 全过、`活跃 crate 数 = 24 <= 24`、`--lib --bins` 零警告含 `qaqh-ffi`、`--all-targets` 全编过；`qaqh-protocol`/`qaqh-transport` 41+6+10、`qaqh-client v3` 17、`v3_server` 46、`v3_bridge` 33、`shell_lock_tests` 1、`async_content` 2、`pairing` 2、`qaqh-gitx` 33+1）；
  - `HS-05 桌面端联动门禁 (ubuntu-latest)`：**全绿**（1m4s，capability gate `protocol_rev=23, domains=13`、`--workspace --lib --bins` 零警告、`qaqh-gpui-wire`/`render`/`session` 5+90+4 全过）；
  - `沙箱与工具基线 (ubuntu-latest)`：**全绿**（1m13s，`sandbox-b12-guard: OK`、`qaqh-sandbox` 32、`qaqh-tool-exec` 100、`qaqh-tool-explore` 4、`qaqh-tool-fs` 213、`qaqh-tool-ptc` 13、`qaqh-tool-pty` 0、`qaqh-tool-web` 12、`qaqh-tools` 170 过 1 忽略、`linux_sandbox` 7、`linux_pty_sandbox` 4、`sandbox_pkg_a_self_admin` 2）；
  - `沙箱与工具基线 (windows-latest)`：**全绿**（1m20s，`sandbox-b12-guard: OK`、`qaqh-sandbox` 非 PSEC 51 过 1 过滤）；
  - `HS-02/HS-03/HS-04/HS-06 硬标准测试 (ubuntu-latest)`：**重跑后全绿**（1m36s，`HS-02` 4、`HS-04` 5、`HS-03` concurrency/batch/aging/flood 1+1+1+1、`HS-06` 2；首跑时 `hs02_delete_session_delivers_session_removed_under_50ms` 偶发 `300.06ms` > `50ms` 调度抖动，此前三次 CI 均过）；
  - `HS-01 静态铁闸与核心基线 (ubuntu-latest)`：**红（非本拆分引入）**——`gate-1..9` 全绿，仅 `gate-10` 报 `core/crates/qaqh-sandbox/src/win_iso/learning_trace.rs: 新增生产文件 788 行 (>= 600)`（来自本地 `main` 未推送提交 `b23714d4` 相对于 `origin/main`）。另记：`windows-latest` 的 `gate-10` 未报该文件，系 `hard-standard-static.sh` 在 Windows 上的既有盲区。
- **未验范围（宪法第 13 条）**：
  - `HS-01 (ubuntu-latest)` 因 `b23714d4` 的 `gate-10` 提前中止，故 Ubuntu 上全仓 `core` `cargo check --workspace` 与其余 `HS-01` 回归步骤未跑完；
  - `qaqh-engine` 迁入的集成测试（`catalog_projection`、`schema_spot_check`、`apply_patch_safety`、`concurrent_read`、`tool_surface_schema_shape`、`windows_m3_zero_approval_regression`）已完成 `--all-targets` 编译校验，但未在 CI 或本机全量实跑（本机离线缺 `ascii v1.1.0`）；
  - macOS 条件编译路径未验；
  - `tui/` 未在 CI 单独编译验证（仅在 Phase 1 本机跑过 `tui --bins`）；
  - 冷/增量全链路 `cargo build --timings` 对比待合并前后另行补测。
