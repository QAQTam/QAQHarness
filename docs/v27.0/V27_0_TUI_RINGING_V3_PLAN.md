# 独立二进制 `tui/` 全量迁移 RingingV3 与打包合入执行蓝图

> **状态**：`M0–M5 已完成（实机验收见 §六）` · 2026-12-06  
> **领衔架构**：Gemini Antigravity  
> **架构裁决**：推翻 `alpha.1`“裁剪内嵌极简 TUI 取代独立 TUI”的旧论点，**保留原独立二进制 `qaqh-tui(.exe)` 分发形态**；在仓库根目录恢复与 `desktop/`、`core/` 并列的独立目录 **`tui/`**（源自已合入本仓的 `835c3d13` / 完整 314 笔原始历史）。  
> **本阶段唯一范围**：只做两件事——**① 把 `tui/` 全量从 RingingV2 更换到 RingingV3**；**② 打包流程（`scripts/package.py` + `justfile` + CI）额外把 `qaqh-tui(.exe)` 打入安装包**。关于 `core/crates/qaqh-tui` 的去留与后续收敛，留待本次迁移完成后再讨论。  
> **宪法依据**：[AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)（RingingV3 零 V2 残余）。

---

## 一、历史与目录基线确认

1. **Git 历史已确认完整在仓**：
   - 原独立仓库 `/home/qaqtam/项目/qaqh-tui-app` 当前 `HEAD = 835c3d1`（共 314 笔提交，工作区干净，无未合入新提交）。
   - 本仓提交 `e343c0b9`（`merge(monorepo): 合入 core/tui/（原 qaqh-tui-app @ 835c3d1，保留完整 314 笔历史）`）已完整保留其全部 314 笔提交历史。
2. **顶层目录布局**：
   - 已从 `835c3d13` 原样恢复 84 个原始文件至根目录 **`tui/`**，与 `core/`、`desktop/`、`pets/`、`mobile/` 并列；
   - 独立 workspace 形态意味着 `tui/` **完全保留原版 53,527 行的鼠标引擎、命中图、滚动条拖拽、动画体系、富 Markdown、Slash/Workspace/Modal、注释与单测**，不被 `core/crates/` 的 crate 数量上限（`<= 18`）或零注释/600 行铁闸掣肘；
   - **严禁做任何 UI 缩水或功能删减**：34 个纯 UI/交互文件（11,120 行）原则上零逻辑改动，只改协议层、状态类型适配与退役后端项清理。

---

## 二、依赖与协议切换总览（RingingV2 → RingingV3）

### 2.1 `tui/Cargo.toml` 依赖切换（零 V2 残余）

| 原 V2 依赖（全部移除） | 新 V3 依赖（同仓相对路径） | 说明 |
|---|---|---|
| `qaqh-client = { path = "../qaqh-backend/crates/qaqh-client" }` | `qaqh-client = { path = "../core/crates/qaqh-client" }` | V3 本地 IPC 连接（`V3Client::connect_local`）、自动发现/拉起 `qaqh serve`、四流传输 |
| `qaqh-ringing` + `qaqh-ringing-contract` + `qaqh-types` | `qaqh-protocol = { path = "../core/crates/qaqh-protocol" }` | RingingV3 唯一强类型契约源（`ControlRequest`/`ControlResponse`/`SessionSnapshot`/`SessionEvent`/`BlockView`/`ToolCallView`/`ToolArtifactView`/`InteractionView`/`TeamSnapshot`/`AccountRequest`/`PairingRequest` 等） |
| `qaqh-config-api` + `qaqh-profile` | `qaqh-config = { path = "../core/crates/qaqh-config", default-features = false }` | `ConfigDto` / `ConfigPatch` / `ModelDef` / `Provider` 配置契约与平台路径 |
| `ratatui` / `crossterm` / `tokio` / 其余 UI 依赖 | 保留原版（与 `core/Cargo.toml` 对齐锁版本，确保离线/CI 可编译） | 保留宽字符修复与鼠标/焦点/粘贴事件完整能力 |

> **禁止事项（宪法 #2/#5/#6）**：禁止在 `tui/` 中保留任何 V2 路径（`/ringing/v2`、`RingingCommand`、`lease renew`、`before_index`、`daemon.json`）、禁止构建 V2-over-V3 兼容翻译层、禁止在 `tui/src/protocol/` 保留旧 V2 壳。

### 2.2 逐模块迁移与清理边界

| 分类 | 涉及文件 | 处理策略 |
|---|---|---|
| **① 零改动直接保留（34 文件 / 11,120 行）** | `theme/*`、`app/anim.rs`、`local_config.rs`、`app/paste_guard.rs`、`app/qr.rs`、`app/browser.rs`、`terminal/clipboard.rs`、`terminal/agent/pointer.rs`、`ui/v2/hit.rs`、`ui/v2/button.rs`、`ui/v2/scrollbar.rs`、`ui/v2/route.rs`、`ui/v2/modal.rs`、`ui/v2/fullscreen.rs`、`ui/v2/markdown/*`、`app/slash.rs`、`app/keymap.rs`、`app/composer_ops.rs`、`app/export.rs`、`app/pager.rs`、`app/render_line.rs` | 100% 保留原有鼠标命中、悬停/按下/拖拽捕获、动画、Markdown、本地性能模式、键盘映射；仅同步极少量类型引用（如 `ModalRoute` 移除已退役的 `Plan` 若存在） |
| **② 传输与核心事件流切 V3** | `src/runtime.rs`、`src/protocol/mod.rs`、`src/main.rs` | 改用 `qaqh_client::v3::V3Client` + `qaqh_client::discovery`（探活并自动拉起同目录 `qaqh serve`）；`doctor` / `resume` 子命令切至 V3 `SystemRequest::{Health, Version}` 与 `SessionRequest::List`；删除 `src/app/ringing_v2.rs`、`src/app/timeline_compat.rs`、`src/app/v2_fixtures.rs` |
| **③ 会话/时间线/工具视图切 V3** | `src/app/{mod,session,session_ops,timeline_model,conversation_transcript,transcript_ops,interaction,overlay_ops}.rs`、`src/ui/v2/{adapter,transcript,sidebar}.rs`、`src/terminal/agent/{mod,fullscreen}.rs` | 直接消费 V3 View-Ready `SessionSnapshot` + `SessionEvent` + `BlockView` + `ToolCallView` + `ToolArtifactView` + `ToolFailureView` + `ExecSessionSnapshot`；向上翻页切 `SessionRequest::TranscriptPage { before_ord, limit, timeline_epoch }`（`StaleCursor` 重拉快照）；撤销切 `SessionRequest::Truncate`；会话/工作区操作切 `SessionRequest::*` + `WorkspaceRequest::*`；交互切 `CommandRequest::RespondInteraction`（完整保留 Permission 三作用域与多题 Ask） |
| **④ 管理面板切 V3 RPC** | `src/app/{settings,settings_ops,account,account_ops,remote,remote_ops,team,subagent}.rs`、`src/ui/v2/workspace.rs` | `/settings` → `ConfigRequest::*`（保留本地 `performance_mode` 隔离）；`/account` → `AccountRequest::{Siwc*, Ds*}`；`/workspace` & `/subagents` → `SessionRequest::{GetTodos, GetTeam, SetGoal, ClearGoal}`；`/remote` → `PairingRequest::{CreateInvite, ListDevices, RevokeDevice}` + QR 码（移除已退役的旧 V2 HTTPS/TLS 直连与 `daemon.json` Bearer 表单） |
| **⑤ 物理删除后端已退役模块** | `src/genui/*`（11 文件 / 3,481 行） | 物理删除 `genui/`（已被 `ADR-0046` 原生 `ToolArtifactView` 取代），在 `ui/v2/adapter.rs` 中将全部 `ToolArtifactView` 变体原生渲染为可点击展开/收起的富卡片 |

---

## 三、独立打包与构建集成

1. **版本同步**：`tui/Cargo.toml` 版本与 `core/Cargo.toml`、`desktop/Cargo.toml` 对齐（`27.0.0-alpha.2`，并在 `scripts/package.py` 纳入三方版本号一致的 Fail-Closed 校验）。
2. **`justfile` 扩展**：
   - 新增 `tui_target := env_var_or_default("QAQH_TUI_TARGET_DIR", justfile_directory() + "/tui/target")`；
   - 新增 `check-tui`、`test-tui`、`build-tui [profile]`（编译 `qaqh-tui`）；
   - `check`、`release`、`package`、`package-debug` 纳入 `tui`。
3. **`scripts/package.py` 扩展**：
   - 新增 `--tui-target-dir` 参数，复制 `qaqh-tui(.exe)` 到包产物目录并计入 `manifest.json`（含 sha256）；
   - 更新 `render_unix_installer()` / `render_unix_uninstaller()`：安装并软链 `$BIN_DIR/qaqh-tui`（与 `qaqh`、`qaqh-gpui` 并列），卸载时同步清理；
   - 更新 `render_windows_installer()` / `render_windows_uninstaller()`：复制 `qaqh-tui.exe` 到 `%LOCALAPPDATA%\QAQHarness`，提示可直接运行 `qaqh-tui`。

---

## 四、可派单切片排期（`M0` → `M5`）

```text
[M0] 底座接线与 V2 清理：更新 tui/Cargo.toml 指向同仓 core/crates/{qaqh-client,qaqh-protocol,qaqh-config}
     + 物理删除 tui/src/genui/ 与 ringing_v2.rs / timeline_compat.rs / v2_fixtures.rs + 新建 V3 runtime.rs / protocol 入口
  │
  ▼
[M1] 核心会话与时间线切 V3：session / timeline_model / conversation_transcript / transcript_ops / session_ops / adapter / transcript / sidebar
     （完整保留块缓存含 expanded、单卡展开、消息菜单复制/Truncate 撤销、TranscriptPage 向上翻页、首页继续上次、侧栏与工作区）
  │
  ▼
[M2] 交互与全屏终端壳切 V3：interaction / overlay_ops / terminal/agent/{mod,fullscreen}.rs / app/mod.rs
     （确保 EnableMouseCapture / EnableFocusChange / FrameHitMap / PointerState / Scrollbar 拖拽 / Permission & 多题 Ask 全通）
  │
  ▼
[M3] 管理工作区全切 V3：settings(_ops) / account(_ops) / remote(_ops) / team / subagent / workspace.rs / main.rs (doctor & resume)
  │
  ▼
[M4] 单测复活与 V3 联调：恢复 tui 内部全套鼠标/命中图/路由/渲染单测 + 新增 V3 集成测试（连真实本地 qaqh serve 跑通全链路）
  │
  ▼
[M5] 打包合入与封板：更新 justfile + scripts/package.py + 版本对齐 + `just package-debug` 验证三二进制（qaqh / qaqh-gpui / qaqh-tui）+ HS-01 零回退
```

---

## 五、验收门禁（8 GiB RAM 宿主机受控 `-j4`）

```bash
set -euo pipefail

# 1. TUI 零 V2 词条残留
! rg -n '/ringing/v2|RINGING_V2|RingingCommand|qaqh_ringing|qaqh-ringing|qaqh-types|qaqh-config-api|genui' tui/src tui/Cargo.toml

# 2. TUI 编译与全量单测（含鼠标/命中图/Markdown/路由/弹窗/V3 适配）
cargo check --manifest-path tui/Cargo.toml -j2
cargo test --manifest-path tui/Cargo.toml -j2

# 3. 核心 HS-01 零回退
bash scripts/hard-standard-static.sh --base main

# 4. 三二进制打包实测（qaqh + qaqh-gpui + qaqh-tui）
just package-debug
test -x package/latest/qaqh
test -x package/latest/qaqh-gpui
test -x package/latest/qaqh-tui
package/latest/qaqh-tui --version
```

---

## 六、执行台账

| 切片 | 内容 | 状态 | Commit SHA | 备注 |
|---|---|---|---|---|
| 基线 | 确认 `835c3d13` 314 笔历史已在仓，恢复原始 `tui/` 至根目录 | ✅ 已就位 | 待提交 | 分支 `feat/tui-ringing-v3-migration` |
| `M0` | `tui/Cargo.toml` 切 V3 依赖 + 删 `genui`/V2 胶水 + V3 `runtime.rs` | ✅ 完成 | `b9d4b959` | 依赖只剩 `qaqh-client`/`qaqh-protocol`/`qaqh-config(default-features=false)`；`genui/`（11 文件）、`ringing_v2.rs`、`timeline_compat.rs`、`v2_fixtures.rs` 物理删除 |
| `M1` | 会话/时间线/Transcript/Adapter/Sidebar 切 V3 | ✅ 完成 | `b9d4b959` | `conversation_transcript` 重写为 `SessionSnapshot`/`SessionEvent` 单入口；`timeline_model::apply_event` 直接消费 V3 事件（终态单调、`TimelineAppended` 权威归位、Blob 占位可见）；工具富卡片改为 `ToolArtifactView` 原生投影（`artifact_header`/`artifact_body`） |
| `M2` | 交互/Modal/Fullscreen 终端壳切 V3（全量鼠标交互保真） | ✅ 完成 | `b9d4b959` + `9fbbdb78` | 审批面板改吃 `PermissionRequestView`（不再解析正文 JSON，三作用域 `Once/Session/Persistent` 全在）；Ask 改吃 `InteractionView.questions`，**多题 + 多选**都按协议回传（`multiple` 问题回多条标签，不再压成单选）；鼠标命中图、滚动条、FocusLost、Root 键盘映射零改动 |
| `M3` | `/settings` `/account` `/remote` `/subagents` `/workspace` `doctor`/`resume` 切 V3 | ✅ 完成 | `b9d4b959` + `38a529a0` | 配置走 `ConfigRequest/ConfigResponse`；账号走 `AccountRequest/AccountResponse`；`/remote` 从「HTTPS+Bearer 直连」改为**设备配对**（邀请码二维码 + 设备表 + 两段确认吊销）；`doctor` 改 V3 `SystemRequest::{Version,Health}` |
| `M4` | 恢复原版单测 + 新增 V3 端到端联调测试 | ✅ 完成 | `b9d4b959` + `38a529a0` + `33729684` | `cargo test` 360 passed / 0 failed（鼠标命中、路由、渲染、导出、滚动 tween 全在）；`runtime::e2e::handshake_and_control_plane_against_real_daemon` 起真实 `qaqh serve` 跑通发现→握手→Health/Version/List（`just test-tui-e2e`） |
| `M5` | `justfile` + `scripts/package.py` 额外打入 `qaqh-tui` + 全量验收 | ✅ 完成 | `38a529a0` | `justfile` 新增 `check-tui`/`test-tui`/`test-tui-e2e`/`build-tui`，`check`/`release`/`package`/`package-debug` 纳入 tui；`package.py` 三方版本 Fail-Closed + `--tui-target-dir` + 安装/卸载脚本软链 `qaqh-tui`；`arch_package.py`/`nsis-package.ps1` 同口径 |

### 验收实测记录（2026-12-06，本机 Arch Linux x86_64）

| 门禁 | 命令 | 结果 |
|---|---|---|
| V2 零残留 | `! rg -n '/ringing/v2\|RINGING_V2\|RingingCommand\|qaqh_ringing\|qaqh-ringing\|qaqh-types\|qaqh-config-api\|genui' tui/src tui/Cargo.toml` | ✅ 0 命中 |
| TUI 编译 | `just check-tui`（`--locked -j2`） | ✅ 零错误零告警 |
| TUI 单测 | `cargo test --manifest-path tui/Cargo.toml -j2` | ✅ 360 passed / 0 failed |
| V3 端到端 | `just test-tui-e2e` | ✅ 真实 `qaqh serve` + 握手 + Health/Version/List |
| 核心 HS-01 | `bash scripts/hard-standard-static.sh --base main` | ✅ ALL GREEN（失败门数 0） |
| 三二进制打包 | `just package-debug`（`CARGO_BUILD_JOBS=2`） | ✅ `package/latest/{qaqh,qaqh-gpui,qaqh-tui}` 均在位 |
| 二进制自报版本 | `package/latest/qaqh-tui --version` / `qaqh --version` | ✅ 均为 `27.0.0-alpha.2` |
| 真终端实跑 | 打包出的 `qaqh-tui` 在 pty 里连真实 `qaqh serve` | ✅ 首屏渲染正常、yamux ping/pong ~300µs、`Ctrl+Q` 退出码 0、日志 `v3-mux: driver 正常收摊` |

### 本阶段未覆盖 / 需要后续跟进的诚实清单

1. **真机 GUI/TUI 交互验收未做**：本机无可用终端会话，鼠标拖拽、宽字符重绘、
   粘贴洪流等行为只经 `TestBackend` 快照与单测覆盖，未做真人操作验收。
2. **Windows / macOS 未实测**：`qaqh-tui.exe` 打包路径、`install.ps1` 软链与
   `cargo-packager` NSIS 侧只做了脚本口径对齐，未在 Windows 上跑 `just package-debug`。
3. **跨机配对未联调**：邀请码二维码渲染与设备表管理已通，但「手机扫码兑换 →
   `iroh` 端点接入」依赖 27.0.0 的远端传输切片，本阶段不发远端流量。
4. **手动压缩**：V3 没有压缩 RPC，`Ctrl+K` 键位保留但显式提示「当前 daemon 不支持
   手动压缩」，等后端补事件后再接线（模型层 `in_flight_compact` 能力保留）。
5. **`core/crates/qaqh-tui`（alpha.1 内嵌极简 TUI）未动**：按蓝图该 crate 的去留
   留待本次迁移完成后单独讨论。
