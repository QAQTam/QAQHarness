# Computer Use (`cua-driver`) 接入与 Desktop 无障碍补强计划

关联决策：[ADR-0103](docs/adr/0103-cua-driver-sidecar-and-computer-control-boundary.md)

## 目标与分工

- **后端（本窗口）**：修复 `~/.qaqh` 实测暴露的 3 个阻断缺陷（零 RingingV3 线缆变更）。
- **前端（另行分配模型）**：补强 `desktop/` 的 AccessKit / Windows UIA 无障碍标签与 `TitleBar` 窗口控制可见性，并用 `window.debug_a11y_tree_json()` 固化测试门禁。
- **后续联调**：实施 `bounded` capability manifest、风险三级审批、RingingV3 `ComputerControlState`、Foreground 接管胶囊与物理鼠标/热键急停。

## 分期路线

### S0 — 后端阻断缺陷修复（本批实施）

| 任务 | 涉及文件 | 验收标准 |
| --- | --- | --- |
| `image_store` 改真实二进制落盘（fail-closed，无 migrate-on-read） | `core/crates/qaqh-config-schema/Cargo.toml`, `core/crates/qaqh-config-schema/src/image_store.rs` | 写入 `.png` 首字节为 `\x89PNG`；非法 base64 显式失败；`load_image_b64` 往返一致 |
| MCP 预览预算 `400 → 12_000` 并显式标出截断 | `core/crates/qaqh-mcp/src/image_blocks.rs`, `core/crates/qaqh-mcp/src/gateway/mod.rs` | 短输出格式不变；`>12_000` 字符保留前 `12_000` 字符并附 `[... N chars omitted ...]` |
| 上游 MCP `isError: true` 时保留附带截图 | `core/crates/qaqh-tool-core/src/v2/failure.rs`, `core/crates/qaqh-mcp/src/gateway/mod.rs`, `core/crates/qaqh-tools/src/workspace/execution.rs`, `core/crates/qaqh-engine/src/tool_dispatch.rs` | 失败状态仍为 `success=false` / `mcp_fault`；`failure_v2.images` 不上线缆（`#[serde(skip)]`）；`tool_dispatch` 持久化截图给模型 |

> 注意：`~/.qaqh/images/` 中修复前落盘的旧 base64 `.png` 文件不会自动迁移，测试新截图前可清理或重新生成。

### S1 — Desktop 无障碍标签与 UIA 可见性补强（前端窗口）

1. **P0 共享原语**：改造 `desktop/crates/qaqh-gpui-kit/src/primitives.rs` 中 `segmented_button`、`segmented_button_disabled`、`step_button`、`nav_pill`、`titlebar_pill`，统一补齐 `.role(...)`、`.aria_label(...)`（及适用处的 `.aria_selected(...)` / `.aria_expanded(...)`），禁止改变现有视觉样式与 `DESIGN-LAW.md` 约束。
2. **P0 `TitleBar` 窗口按钮修复**：排查 `desktop/crates/qaqh-gpui-shell/src/titlebar.rs` 与原生框架按钮的重复节点，解决 `cua-driver` 下 `[2] Button "最小化"` 报 `element_not_visible at (0, 0)` 的问题。
3. **P1 高频交互面语义补齐**：
   - 侧栏会话行（`Role::ListItem` 或 `Role::Button` + 会话标题作为 `aria_label`）。
   - Composer 工具栏、模型/权限/模式选择器。
   - 抽屉/面板 Tab（`Role::Tab` + `aria_selected`）、审批/Consent 卡片操作按钮。
4. **P2 回归门禁**：在 `desktop/crates/qaqh-gpui-session/src/ui_tests.rs` 复用 `window.debug_a11y_tree_json()`，断言核心交互控件具备非空 `role` 与 `label`。
5. **验证命令**（Windows 下先跑 `scripts/cargo-guard.ps1`）：
   - `just check-desktop`
   - `just test-desktop`
   - `just hs05`
   - `desktop/` 下 `python3 scripts/check-capabilities.py`

### S2 — 受管 `cua-driver` 策略收敛与风险分级（后续）

- 默认移除用户配置中的裸 `--foreground`，改为 `bounded` 模式 + capability manifest v3（`allow.tools`、`expires_after`、`idle_timeout`）。
- 区分三档风险：`Observe`（只读）、`BackgroundAct`（非抢占后台写）、`ForegroundTakeover`（显式 RingingV3 审批 + 单次租约）。
- 校验目标 App/PID 白名单，拒绝未授权进程控制。

### S3 — RingingV3 `ComputerControlState` + 置顶接管胶囊 + 物理急停（后续）

- 在 `qaqh-protocol` 新增无版本后缀领域状态（`Reliable` 流）：`Idle` / `Background` / `Foreground` / `InterruptedByUser`。先过 `tokio::io::duplex` 测试再切消费者。
- 仅在 `Foreground` / `Desktop` 接管模式下弹出置顶无焦点控制胶囊（复用 `pets/src/platform/windows.rs` 的 `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE`），显示当前目标 App 与暂停/终止图标按钮。
- 物理鼠标打断使用 `WH_MOUSE_LL` 并**过滤 `LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED`** 防止自杀；叠加位移阈值（`>= 32px` 或持续 `> 80ms`）与全局热键急停（如 `Ctrl+Shift+Esc`）。
- 触发打断后立即取消在飞 MCP 调用并释放 foreground 租约，不自动重放 `outcome unconfirmed` 动作。

### S4 — `CUA_DRIVER_EMBEDDED=1` 宿主托管与签名打包（后续）

- 切换为宿主直接 spawn `serve --embedded --socket <private-path>` + `mcp --embedded --socket <private-path>`。
- 随安装包统一签名（macOS 继承宿主 TCC 责任链；Windows 消除重复 SmartScreen 提示）。
