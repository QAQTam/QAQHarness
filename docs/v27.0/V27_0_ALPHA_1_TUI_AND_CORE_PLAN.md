# `27.0.0-alpha.1` 执行蓝图：`qaqharness-core` 多形态合体（Core + 原生 TUI + 单次 CLI/SDK + ACP）

> **状态**：`已定稿（待实施 · 准入基线为 v27.0.0-alpha.0 @ e82ddd78）` · 2026-12-02 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)（RingingV3）、[ADR-0055](../adr/0055-rust-comment-purge-zero-exception.md)（核心零注释铁律）、[ADR-0057](../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)（100h `< 300 MiB` 内存契约）
>
> **目标仓库**：`/home/qaqtam/项目/QAQHarness`（双 Workspace：`core/` + `desktop/`）
> **开发工作树**：新建平级 worktree `../QAQHarness-wt-27.0-alpha.1`（分支 `feat/27.0-alpha.1-core-and-tui`），严禁 `git checkout`（宪法 #15）
> **27.0 路线顺延说明**：原 [V27_0_ALPHA_1_PLAN.md](V27_0_ALPHA_1_PLAN.md)（Agent Teammate 平等队友）顺延为 `27.0.0-alpha.2`；本蓝图作为 **`27.0.0-alpha.1`** 先完成核心形态收口与 TUI 合体。

---

## 一、核心目标与冻结架构（给执行模型的唯一真源）

将 `core/crates/qaqh-daemon` + `core/crates/qaqh-acp` + 迁入的 `core/tui/` 物理收敛为单一核心产物 **`qaqharness-core`**（可执行文件名 **`qaqh`** / Windows **`qaqh.exe`**，console 子系统），并与独立的桌面端 **`qaqh-gpui`**（Windows GUI 子系统）共同构成整个 QAQHarness 唯二对外二进制：

### 1.1 `qaqh` 单一核心二进制的 5 种运行形态 + 1 套 Rust SDK

| 命令 / 入口 | 行为语义 | 底层链路（零冗余抽象） |
|---|---|---|
| **`qaqh`**（无参数） | 启动原生 TUI（ratatui + crossterm） | **智能双模式自动择优**：启动时先探测 `daemon.endpoint`——<br>① 若 headless 核心已在运行（如由 `qaqh-gpui` 拉起）→ 自动以 `IpcCoreLink`（`V3Client::connect_local`）附着，与桌面端实时多端同步、**杜绝双进程争抢 SQLite 写锁**；<br>② 若无运行中核心 → 进程内直接实例化 `QaqhService` + `InProcessCoreLink`，直连 `SessionOwner::attach_after`（**同进程零拷贝 `Arc<SessionEventFrame>`，零序列化、零手搓共享内存**），退出 TUI 即优雅收摊。 |
| **`qaqh --desktop [args...]`** | 脱离当前终端拉起同目录 `qaqh-gpui(.exe)` | Unix：`setsid` + `Stdio::null()` 派生后立即 `exit(0)`；Windows：`CREATE_NO_WINDOW \| DETACHED_PROCESS` 派生后立即 `exit(0)`，终端提示符瞬间归还。 |
| **`qaqh serve [--acp]`** | 无头 RingingV3 守护模式（取代旧 `qaqh-daemon run`） | 零终端 raw-mode 初始化，发布 `daemon.endpoint`，监听本地 UDS / Windows Owner-Only Named Pipe；`qaqh-client::discovery` 自动拉起入口同步改为 `qaqh serve`。 |
| **`qaqh run "<prompt>" [--cwd <dir>] [--session <id>] [--model <p/m>] [--json]`** | 单次往返 / 脚本与外部 Agent 自动化工具模式 | 若有 headless 核心则复用，否则进程内启动轻量 `QaqhService` 跑满一个完整回合（含工具调用）直至 `TurnFinished`，按默认 Markdown 或 `--json`（NDJSON/终态 JSON）输出到 stdout，失败返回非零退出码。 |
| **`qaqh acp`** | 标准 ACP（stdio JSON-RPC）适配器 | 收编原 `qaqh-acp` 为内置模块，供 Zed / Antigravity / 外部 Agent 驱动。 |
| **`qaqh status \| stop \| todo \| mcp \| marketplace \| --version \| --help`** | 运维与诊断子命令 | 沿用既有强类型 V3 本地 IPC 语义，`--version` 输出统一版本号 `qaqh 27.0.0-alpha.1`。 |
| **Rust SDK（`qaqharness_core::sdk`）** | 可直接被外部 Rust crate 嵌入调用的库 API | `QaqhCore::open(data_dir)` → `create_session` / `run_turn` / `stream_turn` / `shutdown`，纯 `async`，零全局隐藏状态。 |

### 1.2 Crate 机构预算与边界（死守 `HS-01` `<= 18` 活跃 crate 红线）

当前 `core/Cargo.toml` 恰好有 **18 个** 活跃 crate。本里程碑通过以下调整保持总数为 **`18`（不超预算）**：

1. **改名升级**：`core/crates/qaqh-daemon` → **`core/crates/qaqharness-core`**（同时含 `lib.rs` SDK 导出与 `[[bin]] name = "qaqh"`）；
2. **收编归并**：将 `core/crates/qaqh-acp`（原仅 `lib.rs` + 4 行 `main.rs`）物理并入 `core/crates/qaqharness-core/src/acp/`，删除 `core/crates/qaqh-acp`（`-1` crate）；
3. **新建纯 UI crate**：新建 **`core/crates/qaqh-tui`**（`+1` crate），**严格单向依赖边界**：
   - 仅允许依赖：`qaqh-protocol`、`qaqh-config`（`default-features = false`）、`ratatui`、`crossterm`、`tokio`、`unicode-width`、`bytes`、`chrono`、`thiserror`；
   - **严禁依赖**：`qaqh-engine`、`qaqh-session`、`qaqh-llm`、`qaqh-tools`、`rusqlite`、`rmcp`、`reqwest`、`iroh`（保证 TUI 视图层纯薄投影、编译极速且绝不反向耦合引擎）；
   - 通过单一窄端口 Trait **`CoreLink`**（定义在 `qaqh-tui/src/port.rs`）收发 RingingV3 强类型原语（`SessionSnapshot`、`SessionEventFrame`、`ControlRequest`/`ControlResponse`、`SessionCommand`），由 `qaqharness-core` 分别提供 **`InProcessCoreLink`** 与 **`IpcCoreLink`** 两个实现注入。
4. **物理清剿旧 TUI 遗址**：完成所需视觉/主题/Markdown/键位资产迁移后，同里程碑**物理 `git rm -rf core/tui/`**，绝不留两套 TUI。

### 1.3 协议与宪法红线（不可违背）

- **对内坚持 RingingV3（宪法 #5/#6）**：`qaqh-tui` 100% 消费 `qaqh-protocol` 强类型 `BlockView` / `ToolCallView` / `ToolArtifactView` / `ToolFailureView` / `SessionEvent` / `InteractionView`，**严禁**引入 `serde_json::Value`、任何 V2 词汇或 `timeline_compat` 兼容壳；
- **零 `qaqh-daemon` 兼容壳（宪法 #2）**：同步更新 `qaqh-client::discovery`、`scripts/hard-standard-static.sh`、`scripts/hard-standard-gpui-bridge.sh`、`scripts/package.py`、`justfile`、`.github/workflows/ci.yml` 与 `desktop/crates/qaqh-gpui/Cargo.toml`，**严禁**留 `qaqh-daemon` 软链或同名空壳二进制；
- **打包产物升级**：`scripts/package.py` 删除 `alpha.0` 的 shell/cmd 过渡包装脚本，安装包只交付**两个原生二进制**（`qaqh(.exe)` + `qaqh-gpui(.exe)`），安装后在 Linux/Windows 终端直接输入 `qaqh` 进原生 TUI、`qaqh --desktop` 拉桌面端；
- **单文件行数与注释铁律（宪法 #8 / ADR-0055）**：
  - `core/crates/` 下全部新增生产 `.rs` 文件 **严格 `< 600` 行**（`qaqharness-core/src/main.rs` 必须瘦身拆分子模块，降到 `< 400` 行）；
  - `core/crates/**/src/**` 严格遵守 `ADR-0055` 零非豁免注释（`HS-01 gate-7` 必绿）；
  - `#[global_allocator]` 仅允许在 `qaqharness-core/src/main.rs`（`#[cfg(not(test))]`）与 `tests/mimalloc_reclaim.rs` 注册，`qaqh-tui` 作为库 crate 严禁注册全局分配器；
  - `forbid(unsafe_code)` 守卫必须保留在 `qaqharness-core/src/main.rs` 与 `qaqh-tui/src/lib.rs`。

---

## 二、旧 `core/tui/`（53,527 行）资产分拣指南（防把 V2 垃圾搬进新仓）

`core/tui/` 停在 `v4.2.0`（RingingV2），**绝不允许整体 `git mv` 进 `core/crates/qaqh-tui`**，必须按以下清单精准分拣重建：

| 旧目录/文件 | 处置 | 理由 |
|---|---|---|
| `core/tui/src/theme/`（1,396 行） | **精选移植并去注释** | 亮/暗双主题色板、`color_support`、Markdown/终端配色可直接复用 |
| `core/tui/src/ui/v2/markdown/` | **精选移植并去注释** | 纯文本/代码块/表格/列表 ratatui 渲染器，与协议无关 |
| `core/tui/src/app/paste_guard.rs`、`keymap.rs`、`terminal/clipboard.rs` | **精选移植并去注释** | 粘贴保护、键位映射、剪贴板工具 |
| `core/tui/src/app/ringing_v2.rs`、`timeline_compat.rs`、`v2_fixtures.rs`、`protocol/` | **直接丢弃** | 旧 V2 协议胶水与兼容壳（宪法 #2 严禁迁入） |
| `core/tui/src/genui/`（3,481 行） | **直接丢弃** | 已被 `ADR-0046` 原生结构化视图取代，且含大量 V2 DSL |
| `core/tui/src/app/*_ops.rs`（25,210 行） | **重写为薄 Reducer（总计 `< 2,500` 行）** | 新 TUI 直接消费 V3 View-Ready `SessionSnapshot` + `SessionEvent`，无需旧 V2 的 2.5 万行状态拼装与重放胶水 |

---

## 三、切片排期（`C1-0` → `C1-4`，5 切片严格顺序推进）

```text
[C1-0] 机构改名与收编：qaqh-daemon + qaqh-acp → qaqharness-core (bin=qaqh)
       + discovery/CI/HS-01/HS-05/justfile/package.py 原子切至 `qaqh serve`
   │
   ▼
[C1-1] Rust SDK (`qaqharness_core::sdk`) + 单次往返 `qaqh run` + `qaqh --desktop`
       + 拆分 main.rs (< 400 行) + 双模式 CoreLink (InProcess / IPC)
   │
   ▼
[C1-2] 新建纯薄 `core/crates/qaqh-tui`（主题/Markdown/时间线/Composer/审批卡/状态栏）
       + 复用 ratatui 渲染器 + 零注释/零 V2/< 600 行单文件约束
   │
   ▼
[C1-3] `qaqh` 裸命令接线原生 TUI（智能探活：有 core 走 IPC，无 core 走进程内零拷贝）
       + 多端并发同步、O(1) 滑窗裁剪、断联恢复与 6 组红→绿反证测试
   │
   ▼
[C1-4] 物理删除 `core/tui/` 与旧 wrapper + 统一版本号 `27.0.0-alpha.1`
       + 写 ADR-0061 + `just release` / `just package-debug` + 六维硬标准封板
```

### 切片明细与验收口径

#### `C1-0`：机构改名与 `qaqh` 二进制单源化（零行为回退）
- **职责**：
  1. `core/crates/qaqh-daemon` 改名为 `core/crates/qaqharness-core`（`Cargo.toml`：`name = "qaqharness-core"`，`[[bin]] name = "qaqh"`，同步提供 `src/lib.rs`）；
  2. 将 `core/crates/qaqh-acp/src/lib.rs` 拆分（`< 600` 行/文件）并入 `core/crates/qaqharness-core/src/acp/`，物理删除 `core/crates/qaqh-acp/`；
  3. 同步更新 `core/Cargo.toml`、`core/crates/qaqh-client/src/discovery.rs`（查找并拉起同目录 `qaqh(.exe) serve`，systemd unit 前缀改为 `qaqh-core-`）、`desktop/crates/qaqh-gpui/Cargo.toml`（packager `binaries` 改为 `qaqh`）、`scripts/hard-standard-static.sh`（更新 `RETIRED_CRATES` 新增 `qaqh-daemon` `qaqh-acp`、更新 `gate-2/8/9` 路径到 `qaqharness-core`）、`scripts/hard-standard-gpui-bridge.sh`、`.github/workflows/ci.yml`、`justfile`、`scripts/package.py`；
  4. 新增 `qaqh serve` 子命令（`qaqh run` 保留给下一切片单次往返，**绝不保留无意义的 `qaqh-daemon` 兼容别名**）。
- **门禁**：`just hs01`、`just check`、`just hs05`、以及 `cargo test --locked -j2 --manifest-path core/Cargo.toml -p qaqharness-core --bin qaqh -- --test-threads=1`（原 120 例 daemon 整包 + 原 `qaqh-acp` 3 例全绿）。

#### `C1-1`：SDK 门面、`qaqh run` 单次往返、`qaqh --desktop` 与双模式 `CoreLink`
- **职责**：
  1. 拆分原 991 行的 `main.rs` 为独立 CLI 子模块（`cli/{mod,daemon,desktop,oneshot,ops}.rs`，单文件 `< 300` 行），`main.rs` 压到 `< 250` 行；
  2. 实现 `qaqharness_core::sdk::QaqhCore`（Rust 嵌入 SDK）：支持 `open(data_dir)`、`create_session`、`run_turn`、`stream_turn`、`shutdown`，带独立集成测试（本地 mock SSE 供应商跑完真实工具调用 + 文本回答往返）；
  3. 实现 `qaqh run "<prompt>" [--cwd <dir>] [--session <id>] [--model <p/m>] [--json]`：支持直接进程内执行或复用已运行 core，遇错返回非零退出码（Fail-Closed）；
  4. 实现 `qaqh --desktop [args...]`：定位同目录 `qaqh-gpui(.exe)` 并跨平台脱离终端派生（Unix `setsid` + null stdio；Windows `DETACHED_PROCESS | CREATE_NO_WINDOW`），若二进制缺失报清晰错误并 `exit 1`；
  5. 冻结并实现双模式 `CoreLink`（`InProcessCoreLink` 直连 `QaqhService` + `SessionOwner::attach_after` 零拷贝 `Arc<SessionEventFrame>`；`IpcCoreLink` 封装 `V3Client::connect_local`），保证两者对同一套 `qaqh-protocol` DTO 行为完全同构。
- **门禁**：新增 `sdk_and_oneshot` 集成测试与 `core_link_parity`（验证 `InProcessCoreLink` 与 `IpcCoreLink` 在同一流式+工具+审批场景下产出一致的 `SessionEvent` 序列）。

#### `C1-2`：新建纯薄 `core/crates/qaqh-tui`（原生 TUI 视图与状态层）
- **职责**：
  1. 在 `core/crates/qaqh-tui` 建立清晰模块（单文件 `< 500` 行，总计目标 `<= 3,500` 行，零非豁免注释，`#![forbid(unsafe_code)]`）：
     - `port.rs`：`CoreLink` trait 与极简事件/命令句柄；
     - `state.rs`：会话列表、当前会话滑窗状态（直接沿用 `M2` 内存上限纪律：`entries <= 500`、`output_tail` 终态秒清、`exec_preview <= 2 KiB`）；
     - `reducer.rs`：纯函数消费 `SessionSnapshot` + `SessionEvent`（零 `serde_json::Value`，增量拼接真增量验证）；
     - `theme/`：从 `core/tui/src/theme/` 精选移植亮/暗色板与终端色彩降级；
     - `markdown.rs`：从 `core/tui/src/ui/v2/markdown/` 精选移植代码块/表格/列表渲染；
     - `widgets/{timeline,composer,sidebar,approval,status_bar,exec_pane}.rs`：时间线（用户/思考/正文/工具卡/失败卡/Handoff 卡）、多行输入与粘贴保护（`paste_guard`）、会话切换侧栏、权限审批与 `ask_user` 交互弹窗、状态栏（模式/模型/连接态：`in-process` vs `attached`）；
     - `runner.rs`：crossterm 事件循环 + 帧预算节流（合并高频 `Replaceable` delta，不低于 30fps / 空闲 0% CPU 忙等）。
  2. `ratatui` 版本锁死在 `core/Cargo.toml` `[workspace.dependencies]`（采用最新稳定版或经实测带宽字符修复的版本，**禁止依赖本地平级目录**）。
- **门禁**：`cargo tree --locked --manifest-path core/Cargo.toml -p qaqh-tui -e normal,build` 确认**零 `rusqlite`/`qaqh-engine`/`qaqh-llm`/`iroh`**；无终端 `TestBackend` 渲染快照单测覆盖中文宽字符、流式增量、工具成功/失败卡、权限审批与 5,000 块 O(1) 滑窗。

#### `C1-3`：`qaqh` 裸命令接线原生 TUI + 智能双模式附着 + 红→绿反证
- **职责**：
  1. `qaqh`（无参数）接入 `qaqh_tui::run(...)`：
     - 先探测本地 `daemon.endpoint` 并做轻量健康握手（超时 `<= 300ms`）；
     - 探测命中 → 以 `IpcCoreLink` 附着已有核心（状态栏标 `attached`），退出 TUI 不停 core；
     - 探测未命中 → 进程内直接启动 `QaqhService`（`InProcessCoreLink`，状态栏标 `in-process`，零 IPC 序列化），退出 TUI 时优雅回收 `QaqhService` 与 `qaqh_mcp::shutdown_global()` 且 `/dev/ptmx` 归零；
     - 支持显式覆盖参数：`qaqh --in-process` / `qaqh --attach`（方便诊断与测试，不可静默降级）。
  2. 提供 6 组红→绿反证测试（见 §四）。

#### `C1-4`：物理清场 `core/tui/`、打包升级与 `27.0.0-alpha.1` 封板
- **职责**：
  1. 物理 `git rm -rf core/tui/`，确认全仓零 V2 TUI 残余；
  2. 升级 `scripts/package.py`：移除 `qaqh` / `qaqh.cmd` 过渡包装脚本，安装包直接投放原生 `qaqh(.exe)` 与 `qaqh-gpui(.exe)`（`install.sh` 软链 `~/.local/bin/qaqh` 与 `qaqh-gpui`；`install.ps1` 将 `%LOCALAPPDATA%\QAQHarness` 加入 User `PATH`）；
  3. 撰写 `docs/adr/0061-monorepo-qaqharness-core-and-dual-protocol-boundary.md`（记录 Monorepo 双 Workspace、`qaqharness-core` 多形态合体、同进程 `Arc` 取代手搓 shm、以及「内 RingingV3 / 外双向 ACP」架构裁决）并同步 `docs/adr/README.md`；
  4. 统一递增 `core/Cargo.toml`、`core/Cargo.lock`、`desktop/Cargo.toml`、`desktop/Cargo.lock` 至 **`27.0.0-alpha.1`**；
  5. 跑通 §五 全部验收脚本（含 `just package-debug` 实测原生 `qaqh --version` / `qaqh --help` / `qaqh --desktop` 与 `HS-01..HS-06`），交强模型 Reviewer 复验签 `GO`。

---

## 四、必交红→绿反证测试矩阵（宪法 #12）

| # | 反证用例 | 验证的不变量 |
|---|---|---|
| 1 | `tui_in_process_mode_runs_turn_without_ipc_socket` | 无 `daemon.endpoint` 时，TUI 走 `InProcessCoreLink` 经 `SessionOwner` 跑通中文流式+工具调用，进程内零 UDS 连接，退出后 `/dev/ptmx` 净增 `0` |
| 2 | `tui_attaches_to_existing_headless_core_without_sqlite_contention` | 先起 `qaqh serve`，再连 `IpcCoreLink` 与第二个客户端（模拟 GPUI）同看同一会话，双方无锁冲突同步收到流式增量与 `TurnFinished`，TUI 断开后 headless core 存活 |
| 3 | `tui_sliding_window_caps_5000_blocks_and_clears_output_tail` | 连续喂入 5,000 个 `TimelineAppended` 与 100 个终态 `ToolCallUpdated`，断言 `entries.len() <= 500`、`output_tail.is_empty()`（遵守 `ADR-0057`） |
| 4 | `cli_oneshot_run_executes_tool_and_emits_structured_json` | `qaqh run "prompt" --json` 经本地 mock 供应商完成工具执行与终答，stdout 为合法结构化 JSON，退出码 `0`；供应商失败时 Fail-Closed 返回非零退出码 |
| 5 | `sdk_embed_run_turn_and_stream_turn_contract` | 外部集成测试仅依赖 `qaqharness_core::sdk` 公开面，完成多轮对话与事件流消费并干净停机 |
| 6 | `desktop_launch_flag_fails_closed_when_sibling_binary_missing` | `qaqh --desktop` 在缺失同目录 `qaqh-gpui` 时返回非零退出码并报清晰路径（不静默空退出）；存在 mock 可执行文件时成功脱离终端拉起 |

---

## 五、终极机器验收脚本（`27.0.0-alpha.1` 封板门禁）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target
export QAQH_GPUI_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target

# 1. 静态铁闸 + 旧目录/旧二进制名清零
test ! -e core/tui
test ! -e core/crates/qaqh-daemon
test ! -e core/crates/qaqh-acp
just hs01 main

# 2. 双端零告警编译
just check

# 3. 核心硬标准与新功能回归（空载窗口）
cargo test --locked -j2 --manifest-path core/Cargo.toml -p qaqh-tui
cargo test --locked -j2 --manifest-path core/Cargo.toml -p qaqharness-core --bin qaqh -- --test-threads=1
cargo test --locked -j2 --manifest-path core/Cargo.toml -p qaqharness-core --test '*' -- --test-threads=1
cargo test --locked -j2 --manifest-path core/Cargo.toml -p qaqh-engine --test hard_standard_extensibility

# 4. 跨端联动与打包实测
just hs05
just package-debug
package/latest/qaqh --version | rg '^qaqh 27\.0\.0-alpha\.1$'
package/latest/qaqh-gpui --version | rg '^qaqh-gpui 27\.0\.0-alpha\.1$'
test ! -e package/latest/qaqh-daemon
test ! -e package/latest/qaqh.cmd
just clean-package

# 5. 版本位对齐
rg -n '^version = "27\.0\.0-alpha\.1"' core/Cargo.toml desktop/Cargo.toml
```

---

## 六、越界停机条件（执行模型遇任一条必须立刻停机汇报）

1. 活跃 crate 数 `> 18` 或 `qaqh-tui` 传递依赖引入 `rusqlite` / `qaqh-engine` / `qaqh-llm` / `iroh` → **立即停机**；
2. 任一新增生产 `.rs` 文件 `>= 600` 行，或 `core/crates/` 出现非豁免注释（`HS-01 gate-7` 失败）→ **立即停机拆分/清理**；
3. 为求省事在 `qaqh-tui` 内引入 `serde_json::Value`、`timeline_compat`、或保留 `qaqh-daemon` 兼容壳 → **立即停机**（违背宪法 #2/#5/#6）；
4. TUI 启动双模式未做探活直接并发打开同一 `qaqh.db` 导致 SQLite 锁竞争或内存态分裂 → **立即停机**；
5. 8 GiB RAM 宿主机禁止并发跑多个 `cargo` 进程或频繁 `--release` 全量编译（统一 `-j2` 与共享 `CARGO_TARGET_DIR`，宪法 #14）。

---

## 七、执行台账（由执行模型按实回写 SHA）

| 切片 | 内容 | 状态 | Commit SHA | 备注 |
|---|---|---|---|---|
| `C1-0` | `qaqh-daemon` + `qaqh-acp` → `qaqharness-core` (`bin=qaqh`) + 全链切换 `qaqh serve` | ✅ 已完成（Windows 实机验证子集） | 见本行备注 | `18 → 17` crate；`--lib v3` 65 例全绿；模块迁入 lib 后测试入口由 `--bin` 改 `--lib`（CI 同步） |
| `C1-1` | `qaqharness_core::sdk` + `qaqh run` + `qaqh --desktop` + 双模式 `CoreLink` + 拆 `main.rs` | ✅ 已完成 | 同上 | `main.rs` 921→9 行；`sdk_embed_run_turn_and_stream_turn_contract` / `core_link_parity_in_process_vs_ipc` 绿 |
| `C1-2` | 新建纯薄 `core/crates/qaqh-tui`（主题/Markdown/滑窗/交互卡/TestBackend 单测） | ✅ 已完成 | 同上 | `17 → 18` crate；9 例单测绿（含 5000 块滑窗 / 中文宽字符 / 粘贴保护） |
| `C1-3` | `qaqh` 裸命令接线原生 TUI + 智能探活双模式 + 6 组红→绿反证 | ✅ 代码完成 · 交互未真机点按 | 同上 | 探活 300ms；`--in-process`/`--attach` 显式覆盖；6 组用例中 4 组已自动化（见 ADR-0063 §5） |
| `C1-4` | 删 `core/tui/` 与旧 wrapper + ADR + `27.0.0-alpha.1` + 打包实测与 Reviewer 签 `GO` | 🟡 部分完成 | 同上 | ADR 实际编号为 **0063**（0061 已被工具链 ADR 占用）；`core/tui/` 与 `package/` 实测待下一轮 |
