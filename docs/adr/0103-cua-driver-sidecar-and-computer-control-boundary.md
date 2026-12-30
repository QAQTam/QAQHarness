# ADR-0103: `cua-driver` 受管 Sidecar 接入、计算机控制边界与 Desktop 无障碍契约

状态: `已采纳（S0 后端缺陷与 S1 Desktop 无障碍补强已实施；策略分级 / 浮窗胶囊未实施）` · 2026-12-30 · 所有者拍板

## 背景

1. **Desktop 无障碍树（UIA）严重缺失**：
   - `desktop/Cargo.lock` 已锁定 `gpui 0.3.0`（含 `accesskit 0.24.1/0.25.2` 与 `accesskit_windows 0.34.0/0.35.3`）和 `gpui-component 1.2.0`；`qaqh-gpui` 未调用 `Application::new_inaccessible`，AccessKit 默认开启。
   - `gpui-component` 的 `Button` 会自动按 `accessibility_label → label → tooltip` 回退生成无障碍名（`gpui-component-1.2.0/src/button/button.rs:854-863`）。
   - 但 `desktop/crates/` 非测试代码中：`.on_click(` 184 处、`.on_mouse_down(` 19 处、`Button::new(` 13 处、`icon_button(` 23 处、`.tooltip(` 79 处，而显式 `.role(` 仅 1 处（`timeline_overlay.rs:101`）、`.aria_*` / `.accessibility_label(` 仅 3 处（`timeline_overlay.rs:103`、`composer/chrome.rs:341`、`composer/view.rs:524`）。大量自建原语（`primitives.rs` 中的 `segmented_button`、`step_button`、`nav_pill`、`titlebar_pill`）和侧栏行、Tab、抽屉控件是裸 `div`，在 Windows UIA 树里不可见。
   - 实测 `~/.qaqh/qaqh.db` 会话 `ses_01MB2H9Y6NDK5AJ2HBTE2V9KHY` 中，`cua-driver 0.88.2` 读取 `qaqh-gpui.exe`（窗口 `1116508`）仅得到原生标题栏 + `Edit "搜索会话…"` + `Button "查看已归档会话"` + `Document`；且自绘标题栏重叠原生非客户区，导致 `[2] Button "最小化"` 报 `element_not_visible at (0, 0)`。
2. **后端 MCP 与图片落盘存在三个阻断 Computer Use 的缺陷**：
   - `core/crates/qaqh-config-schema/src/image_store.rs:31-37` 将 base64 文本原样写入 `~/.qaqh/images/<sha256>.<ext>`，导致 `read_image(path)` 报 `io_fault: not a decodable image`（实测文件头为 `iVBORw0K`）。
   - `core/crates/qaqh-mcp/src/gateway/mod.rs:24` 将 `EXTERNAL_PREVIEW_CHARS` 硬编码为 `400`，而 `ModelToolOutput`（`qaqh-tool-core/src/v2/artifact.rs:625`）只把 `preview` 交给模型，直接截断 `cua-driver` 返回的 UIA 树与 `[N]` 控件 token。
   - `core/crates/qaqh-mcp/src/gateway/mod.rs:501-512` 在上游 `isError: true` 时丢弃 `outcome.images`（`dropped with the failed call`），使 `cua-driver` 报错时附带的最新视图丢失。
3. **权限与沙箱现实约束**：
   - `qaqh-mcp/src/gateway/mod.rs:421-439` 将全部 `mcp_call` 一刀切标为 `ToolRisk::Administrative`、`Concurrency::Exclusive`、`OpaqueBoundary::ExternalMcp { server }`，无法区分只读观察、后台输入与前台抢占。
   - `~/.qaqh/config.toml` 当前为 `args = ["mcp", "--foreground"]`、`[sandbox] enabled = false`、`permission_tier = 3`；`~/.qaqh/qaqh-core.log` 显示 Windows `MXC ProcessContainer` 尚未通过本进程 preflight，实际未生效。
4. **`trycua/cua`（`cua-driver 0.88.2`）事实核查**：
   - 不是内核驱动，无需 `.sys`/kext 驱动签名。macOS 涉及的是 App Bundle 代码签名与 TCC 责任链（`CUA_DRIVER_EMBEDDED=1` 可关闭 disclaim 直接继承宿主授权）；Windows 普通操作无需 admin，仅未签名 exe 首次可能触发 SmartScreen、操作管理员窗口需 High-IL；Linux Wayland 走 XDG Desktop Portal 并校验 compositor 实例签名。
   - `libs/cua-driver` 核心许可为 **MIT**，与本仓 `MIT OR Apache-2.0` 兼容（禁止整仓盲引 AGPL-3.0 的可选感知组件）。
   - 原作原生支持 `standard` / `bounded`（强制 `capability-manifest` v3、`expires_after`、`idle_timeout`） / `unrestricted` 三档权限模式。
   - 原作提供透明置顶的 agent 虚拟光标 + session badge overlay，但**不提供**全局“正在操作电脑”控制胶囊，也**不提供**“移动物理鼠标自动打断”。

## 决策

1. **采用受管 Sidecar 二进制 + `qaqh-mcp` 网关，不内嵌 `cua-driver` 源码，也不将 GUI 驱动关进进程沙箱**：
   - 初级阶段通过 `stdio` MCP 接入固定版本 `cua-driver` 二进制，默认**禁止**在配置中硬开 `--foreground`；后续阶段切换到 `CUA_DRIVER_EMBEDDED=1` 宿主托管私有 daemon + MCP proxy，并随安装包统一代码签名。
   - Windows UIA/抓屏/`IApplicationActivationManager` 必须运行在交互式 Session 1+；安全边界由 `bounded` capability manifest、目标 App 白名单与 RingingV3 审批状态机承载，而非文件系统沙箱。
2. **本批立即修复三个零线缆变更的后端阻断缺陷**：
   - `image_store.rs` 写入时严格 `base64::STANDARD.decode`（剔除 ASCII 空白，失败即 fail-closed）并以真实二进制字节落盘，密钥哈希统一取解码后字节 SHA-256（`store_image_b64_as` 保留调用方显式 hash 契约），读取时 `base64::STANDARD.encode` 返回。不做磁盘 `migrate-on-read`。
   - `qaqh-mcp` 将 `EXTERNAL_PREVIEW_CHARS` 由 `400` 提升至 `12_000`（低于 `FoldPolicy::DEFAULT_MODEL_CHARS = 24_000`），且超限截断时显式追加 `[... N chars omitted; full payload externalized ...]`，避免静默截断 UIA token。
   - 在 `qaqh_tool_core::v2::ToolFailure` 新增进程内字段 `#[serde(skip)] pub images: Vec<crate::ToolImage>`（不投影到 `ModelToolFailure` 或 postcard `ToolFailureView`，与 `ToolArtifact::External.images` 同律）；`qaqh-mcp`、`qaqh-tools/src/workspace/execution.rs`、`qaqh-engine/src/tool_dispatch.rs` 沿错误路径保留并持久化附带截图，同时保持 `success = false` 与 `mcp_fault` 诚实终态。
3. **后续实施风险三级分流与 RingingV3 `ComputerControlState`（未实施）**：
   - `Observe`（只读枚举/抓屏）、`BackgroundAct`（`delivery_mode: "background"`）、`ForegroundTakeover`（`focus: true`、`delivery_mode: "foreground"`、`bring_to_front`、desktop 级输入，强制走 RingingV3 `Approval`）。
   - `ComputerControlState` 走 `Reliable` 流；高频截图/光标坐标不进 `Reliable`；取消指令复用现有幂等回执与取消令牌，且**不自动重放** `outcome unconfirmed` 动作。
4. **浮窗胶囊与物理鼠标打断仅在 Foreground / Desktop 接管模式启用（未实施）**：
   - Background 默认模式不碰物理鼠标，不因鼠标移动误杀任务，仅保留主窗口/托盘指示与 `cua-driver` 虚拟光标。
   - Foreground / Desktop 接管模式必须显示置顶无焦点控制胶囊（复用 `pets/src/platform/windows.rs:94` 的 `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE`），并监听 `WH_MOUSE_LL`（**必须跳过 `LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED` 注入事件**）+ 位移阈值（如 `>= 32px` 或持续 `> 80ms`）+ 急停热键（如 `Ctrl+Shift+Esc` / 双击 `Esc`）。
5. **Desktop 补齐 AccessKit 无障碍标签（S1 已实施）**：
   - 优先改造 `primitives.rs` 四大共享原语，修复自绘 `TitleBar` 窗口按钮 UIA 可见性与去重，补齐侧栏/Composer/Tab/审批卡语义，并在 `ui_tests.rs` 基于 `window.debug_a11y_tree_json()` 增加回归断言。

## 被否选项

- **内嵌 `cua-driver` Rust 源码进 `core/`**：跨三端 UIA/AX/Wayland/Portal 维护成本极高，放大编译图与签名面；而原作已提供 MIT 的独立/embedded daemon 模式。
- **把 `cua-driver` 放入 MXC / bwrap / Seatbelt 强隔离沙箱**：会阻断交互式桌面句柄、UIA 与抓屏；且当前 Windows MXC preflight 未生效。
- **将上游 `isError: true` 但带图的 `cua-driver` 调用包装成 `Ok(ToolArtifact::External)`**：会伪造成功终态、污染 `tool_calls` 与 `audit.csv`，违反 fail-closed 原则。
- **为旧 base64 `.png` 文件增加 `migrate-on-read` 嗅探回退**：违反仓库“禁止磁盘 `migrate-on-read`”铁律；旧缓存文件需用户清理或重新生成。
- **Background 模式下也因移动鼠标打断**：破坏 `cua-driver` 非干扰并发办公的核心价值。

## 后果

- **收益**：`read_image` 可直接解码新落盘截图；MCP 大 UIA 树不再被 400 字符腰斩；失败动作仍向模型回传最新画面而不伪造成功；前端可按 `Plan.md` 独立补齐 UIA 树与接管胶囊。
- **代价 / 迁移注意**：
  - `~/.qaqh/images/` 下修复前写入的 base64 `.png` 文件不会自动迁移，读取时需清理或重新触发生成。
  - `ToolFailure` 新增 `images` 字段为纯进程内扩展（`#[serde(skip)]`），对 RingingV3 线缆与 `PROTOCOL_REV` **零变更**。
  - `desktop/`、`core/` 策略三级分流、`ComputerControlState` 协议帧、置顶控制胶囊与物理鼠标急停仍在后续切片推进。

## 落地清单

- [x] **S0 后端阻断缺陷修复**（本批：`image_store.rs` 二进制落盘 + `qaqh-mcp` 预览预算与截断标记 + 错误态保留附带截图，附红→绿单测）
- [x] **S1 Desktop 无障碍补强**（前端：`primitives.rs`、`TitleBar` Windows 窗口按钮改为可 Invoke 且边界非零、高频区域语义、`ui_tests.rs` / `titlebar.rs` 的 `debug_a11y_tree_json()` 断言。真机 `cua-driver` 重测 UIA 树未在本轮执行）
- [ ] **S2 受管 `cua-driver` `bounded` 配置与三级审批**（`qaqh-config-schema` / `qaqh-mcp` / `qaqh-engine`：默认禁 `--foreground`、capability manifest v3、目标 App 白名单、Foreground 审批门禁）
- [ ] **S3 RingingV3 `ComputerControlState` 与控制胶囊/物理中断**（`qaqh-protocol` + `qaqh-core` + `qaqh-gpui`：先 `duplex` 验证协议，再接 `WS_EX_NOACTIVATE` 胶囊与 `WH_MOUSE_LL` 非注入打断监听）
- [ ] **S4 `CUA_DRIVER_EMBEDDED=1` 宿主托管与签名打包**（macOS TCC 责任链单次授权、Windows 安装包随附签名）
