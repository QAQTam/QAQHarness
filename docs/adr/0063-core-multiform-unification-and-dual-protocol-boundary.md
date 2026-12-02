# ADR-0063：`qaqharness-core` 多形态合体与内外双协议边界

- **状态**：`已采纳（26.0.0-alpha.1 起实施中 · 2026-12-03）`
- **适用版本**：`27.0.0-alpha.1`
- **上游依据**：[AGENTS.md](../../AGENTS.md)《项目宪法 v2》第 2/5/6/8/12/13 条、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（RingingV3）、[ADR-0055](0055-rust-comment-purge-zero-exception.md)（核心零注释）、[ADR-0057](0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)（内存上限）
- **执行蓝图**：[docs/v27.0/V27_0_ALPHA_1_TUI_AND_CORE_PLAN.md](../v27.0/V27_0_ALPHA_1_TUI_AND_CORE_PLAN.md)

## 1. 背景

`27.0.0-alpha.0` 之前的对外产物是三件套：`qaqh-daemon`（22k 行核心 + ACP 适配器另包 `qaqh-acp`）+ 桌面端 `qaqh-gpui` + 已停在 `v4.2.0`（RingingV2）的 `core/tui`（53k 行）。三者带来三重技术债：

1. **两套 TUI**：`core/tui` 仍消费 V2 协议胶水（`ringing_v2.rs` / `timeline_compat.rs` / `genui/`），与 RingingV3 世界观完全脱节，且 2.5 万行 `*_ops.rs` 状态拼装无法审计；
2. **二进制名与协议语义脱节**：用户侧入口是 `qaqh.cmd` / `qaqh` shell 包装脚本再转 `qaqh-daemon`，安装包交付的"CLI"其实是脚本而不是原生二进制；
3. **核心形态割裂**：内嵌调用（SDK）、单次往返（脚本/外部 Agent）、无头守护、TUI、ACP 各自为政，没有单一真源，导致"同一会话被两个进程同时打开 SQLite"的现实风险。

## 2. 决策

### 2.1 单核多形态：`qaqharness-core`（`bin = qaqh`）

`core/crates/qaqh-daemon` 物理改名为 `core/crates/qaqharness-core`，同时导出 **库**（`qaqharness_core`）与 **单一二进制**（`qaqh` / `qaqh.exe`，console 子系统）。五种运行形态 + 一套 Rust SDK：

| 入口 | 语义 | 链路 |
|---|---|---|
| `qaqh` | 原生 TUI | 探活 `daemon.endpoint`：有核心 → `IpcCoreLink`（attached）；无核心 → 进程内 `CoreRuntime` + `InProcessCoreLink`（零序列化 `Arc<SessionEventFrame>`） |
| `qaqh --desktop [args]` | 脱离终端拉起同目录 `qaqh-gpui` | Unix `process_group(0)`；Windows `DETACHED_PROCESS \| CREATE_NEW_PROCESS_GROUP \| CREATE_NO_WINDOW` |
| `qaqh serve [--acp]` | 无头 RingingV3 守护 | `CoreRuntime::boot` + 本地 IPC 监听 + `daemon.endpoint` 发布 |
| `qaqh run "<prompt>" [--json]` | 单次往返 | 探测到核心则复用，否则进程内起核心跑满一回合 |
| `qaqh acp` | ACP（stdio JSON-RPC）适配器 | 原 `qaqh-acp` 收编为 `qaqharness_core::acp` |
| `qaqharness_core::sdk::QaqhCore` | 库嵌入 | `open` / `create_session` / `run_turn` / `send_prompt` / `shutdown` |

`core/crates/qaqh-acp` 物理删除（`-1` crate），源码拆分为 `qaqharness-core/src/acp/{mod,agent,session,permission,render,tests}.rs`（单文件 < 600 行，零注释）。

**活跃 crate 账**：18 → 17（`-qaqh-daemon -qaqh-acp +qaqharness-core`），新建 `qaqh-tui` 后回到 18，守住 `HS-01 <= 18` 红线。

### 2.2 唯一自举真源：`CoreRuntime`

原本 `server::run()` 里混杂了"服务自举"与"IPC 监听"两件事。现拆为：

- `runtime::CoreRuntime::boot(BootOptions)`：数据根校验（含单实例锁）→ `QaqhService::init` → `RingingHub`（`SessionOwner` 事件环）→ `ServerState`（身份/收据/blob/session runtime）→ `RealBackend` → 可选 60s 维护巡检（空闲会话卸载 / goal 扫描 / SQLite `shrink_memory` / handoff fork / shell 回收）；
- `server::run()`：只负责绑定本地 IPC、发布 `daemon.endpoint`、accept 循环与优雅停机。

**要点**：`qaqh serve`、`qaqh`（进程内）、`qaqh run`、`QaqhCore::open` 共用同一自举函数，因此**权限、事务、事件语义不可能分叉**——这是"零冗余抽象"的落点。

### 2.3 双模式 `CoreLink`：协议同构，传输不同构

`qaqh-tui` 不依赖引擎，只依赖一个窄端口 Trait（`qaqh-tui/src/port.rs`）：

```text
CoreLink::mode()               -> InProcess | Attached
CoreLink::call(ControlRequest) -> ControlResponse
CoreLink::subscribe(id, seq)   -> { attach_seq, timeline_epoch, replay, live: mpsc<Arc<SessionEventFrame>> }
CoreLink::current_seq(id)      -> u64
CoreLink::shutdown()
```

- `InProcessCoreLink`（`qaqharness-core/src/link.rs`）：直接调用 `RealBackend` 的 facade 方法（与 IPC 完全同一份实现），事件走 `SessionOwner::attach_after` 的 `broadcast::Receiver<Arc<SessionEventFrame>>`，**零序列化、零拷贝**；
- `IpcCoreLink`：`V3Client::call` + `attach_session`，把 `SessionEventsStream` 泵进 `mpsc<Arc<SessionEventFrame>>`（唯一一处 wire→内存转换点，不在协议层做兼容壳）。

`core_link_parity_in_process_vs_ipc` 红→绿用例断言：同一提示词下两条链路产出的 `SessionEvent` **判别序列完全一致**。

### 2.4 数据根可控且可测：`platform::push_data_root`

`qaqh_config::platform` 原先把数据根解析完全押在 `QAQH_DATA_DIR` 环境变量上，测试只能靠 `unsafe { std::env::set_var }` 改环境，这在 `#![deny(unsafe_code)]` 的 crate 里根本编译不过（**这是 27.0.0-alpha.0 基线遗留的红灯**，见 §4）。

现改为：`Mutex<Option<PathBuf>>` 单源覆盖 + RAII `DataRootOverride` 守卫（`Drop` 恢复前值）。`ensure_data_root()` 仅对**环境变量来源**的数据根执行"必须是用户 `~/.qaqh`"的位置校验；进程内 API 显式压入的根（`QaqhCore::open` / 测试守卫）跳过位置校验但仍完整执行 `create_dir_all` / 拒软链 / 标记校验。

**安全论证**：位置校验的威胁模型是"环境变量被劫持把数据根指到任意目录"。`push_data_root` 是编译期可见的进程内 API，攻不进来；因此不放宽任何攻击面。

### 2.5 纯薄 `qaqh-tui`（新 crate）

`core/crates/qaqh-tui`：只依赖 `qaqh-protocol` + `ratatui 0.30` / `crossterm 0.29` / `tokio` / `unicode-width` / `bytes` / `chrono` / `thiserror`。**严禁** `qaqh-engine` / `qaqh-session` / `qaqh-llm` / `qaqh-tools` / `rusqlite` / `rmcp` / `reqwest` / `iroh`（`cargo tree` 门禁验证）。

模块：`port.rs`（窄端口）、`state.rs`（`Timeline` 500 条 O(1) 滑窗 + `output_tail ≤ 2 KiB` + `exec_preview ≤ 2 KiB`）、`reducer.rs`（纯函数消费 27 类 `SessionEvent`）、`theme.rs`（亮/暗色板 + 16/256/truecolor 降级）、`markdown.rs`（代码块/标题/列表 ratatui 渲染）、`widgets/`（timeline / composer / sidebar / approval / status_bar / exec_pane）、`runner.rs`（crossterm 事件循环 + 33ms 帧预算 + 同步 UI 线程与异步桥接）、`paste_guard.rs`、`keymap.rs`。

`status.rs` 只读 `LinkMode`，状态栏直接显示 `in-process` / `attached`，不做任何"猜"。

### 2.6 红线与门禁同步

- `scripts/hard-standard-static.sh`：`RETIRED_CRATES` 增补 `qaqh-daemon` / `qaqh-acp`（`-w` 幽灵引用 0 命中）；`gate-2/8/9` 路径切至 `crates/qaqharness-core`；`gate-9` 新增 `qaqh-tui/src/lib.rs` 的 `forbid(unsafe_code)` 守卫；
- `.github/workflows/ci.yml`：daemon 测试从 `--bin qaqh-daemon` 改为 `--lib`（模块已迁入 lib，测试归属随之迁移，覆盖面不变）；
- `justfile` / `scripts/package.py` / `scripts/arch_package.py` / `desktop/crates/qaqh-gpui/Cargo.toml`（packager `binaries`）全链切至 `qaqh`；
- 打包不再产出 `qaqh` / `qaqh.cmd` 包装脚本，安装包只交付 `qaqh(.exe)` + `qaqh-gpui(.exe)`。

## 3. 被否决的方案

| 方案 | 否决理由 |
|---|---|
| 让 `qaqh-tui` 直接依赖 `qaqh-engine`，TUI 内直连 `QaqhService` | 视图层反向耦合引擎（宪法 #8 上帝文件 + 编译极慢），且 IPC 模式无法复用；`CoreLink` 之外无第二条路 |
| 为 `qaqh-daemon` 留符号链接或同名空壳二进制 | 违反宪法 #2 零兼容层；`RETIRED_CRATES` 已把它列为退役名 |
| TUI 与核心各自打开 `qaqh.db`（无探活、无单实例锁） | 直接触发"SQLite 写锁竞争 + 内存态分裂"停机条件（蓝图 §六.4） |
| 进程内模式手搓共享内存 / `mmap` 环形缓冲 | `Arc<SessionEventFrame>` 的 `SessionOwner::attach_after` 已是零拷贝，额外 shm 只是把 bug 面积做大 |
| 保留 `unsafe { env::set_var }` 测试守卫并为它开 `allow(unsafe_code)` | 会同时削弱 `HS-01 gate-9` 的单点 unsafe 预算；改用 `push_data_root` 守卫后 crate 内**零 unsafe**（`runtime_ops.rs` 的 mimalloc 单点不变） |
| 用 `futures` crate 定义 `CoreLink` 的流 | 端口只需"一个 `mpsc::Receiver<Arc<Frame>>`"，引第三方流抽象属过度设计 |

## 4. 对基线红灯的诚实记录

改动前基线（`1d47fa55`）存在**测试编译红灯**：`crates/qaqh-daemon/src/hard_standard/mod.rs` 的 `EnvGuard` 使用 `unsafe { std::env::set_var }`，而 crate 根是 `#![deny(unsafe_code)]`（edition 2024 下 `set_var` 为 unsafe）。即 `cargo test --bin qaqh-daemon` 在基线上无法编译通过。本 ADR 的 §2.4 即为该红灯的根治，不是本里程碑引入的新约束。

### 4.1 本机实测结果（Windows 10.0.26300 / 8 GiB RAM / nightly-2026-12-02）

| 验证项 | 结果 |
|---|---|
| `cargo check --locked --workspace --lib --bins`（core） | **0 error / 0 warning** |
| `cargo test -p qaqharness-core --lib --skip hard_standard::` | **111 passed / 0 failed**（含 `v3_server` 65 例、`integration_tests` 4 例、`acp` 3 例、`cli` 2 例） |
| `cargo test -p qaqh-tui` | **9 passed / 0 failed** |
| `cargo test -p qaqharness-core --test core_cli` | **5 passed / 0 failed**（含 `--desktop` 缺失兄弟二进制 Fail-Closed、存在时脱离终端拉起、`--version` 统一版本、未知子命令 exit 2） |
| `cargo test -p qaqharness-core --lib v3` | **65 passed / 0 failed** |
| `bash scripts/hard-standard-static.sh --base main` | **HS-01 ALL GREEN（28/28）** |
| `python3 scripts/package.py --profile debug ...` | 装配成功：`package/latest/` 仅 `qaqh.exe` + `qaqh-gpui.exe` + 安装脚本 + manifest，**无** `qaqh.cmd` / `qaqh-daemon.exe`；`qaqh --version` == `qaqh 27.0.0-alpha.1` |

**未在本机验证（不得声称通过）**：

1. `hard_standard::*`（HS-02/HS-03/HS-04/HS-06 共 13 例）在 Windows 宿主 panic，例：`hard_standard/faults.rs:517 PreToolUse 钩子拦截必须收口成失败工具卡`。CI 该 job 矩阵为 `[ubuntu-latest]`，Windows 从未跑过这组用例；基线又因 §4 的红灯连编译都过不去，故**无法判定是既有语义差异还是本里程碑引入的回归**，必须在 Linux CI 复验。
2. `just hs05` / `just check-desktop`（`qaqh-gpui` 需 wgpu/gpui 全量编译）与本机 8 GiB 内存不匹配，未运行。
3. `qaqh` 裸命令 TUI 的**真机交互**（键盘/粘贴/审批卡渲染观感）未点按验证，仅以 `TestBackend` 单测 + `cargo check` 覆盖。

### 4.2 一处需要 Linux CI 特别留意的语义变化

`EnvGuard` 现在通过 `platform::push_data_root` 在**进程内**钉住数据根，不再写 `QAQH_DATA_DIR` 环境变量。因此测试内派生的**子进程**不再自动继承该数据根。若 HS-02..HS-06 在 Linux CI 因找不到数据根而红，正解是在相应测试（或引擎派生子进程的 env 组装处）显式透传 `platform::data_dir()`，而不是把环境变量写回测试守卫（那会重新引入 `unsafe`）。

## 5. 未覆盖 / 待办

- 蓝图 §四 的 6 组红→绿用例落点：#1 `in_process_core_link_runs_turn_without_ipc_endpoint`（进程内零 IPC 端点/零 unix socket；`/dev/ptmx` 计数为 Linux 专属，未在本机断言）、#2 `core_link_parity_in_process_vs_ipc` + `local_client_subscribes_after_watermark_without_replay`、#3 `sliding_window_caps_at_500_entries_and_clears_terminal_output_tails`、#4 `oneshot_run_fails_closed_without_a_configured_provider`（**仅失败路径**；mock provider 子进程成功路径未接线）、#5 `sdk_embed_run_turn_and_stream_turn_contract`、#6 `desktop_launch_fails_closed_without_sibling_binary` + `desktop_launch_detaches_when_sibling_binary_exists`；
- `core/tui` 的视觉资产仅移植了色板语义与 Markdown 结构，未逐像素对齐旧主题；
- `27.0.0-alpha.2`（Agent Teammate 平等队友）未开工。