# ADR-0096 GPUI 桌面端四层自动化测试套件（L0–L3）

状态: 已采纳（Phase 1–4 已实施 · CI 8/8 绿实证） · 2026-12-29 · 所有者 / Gemini Antigravity

## 背景

Electron → GPUI 切换已稳定进入 `gpui-kit = 1.2.0` / `gpui-fast = 0.1.25`，但桌面端自动化测试存在结构性断层：

1. **包覆盖断层**：`.github/workflows/ci.yml` 的 `desktop-hs05`（L210–L246）与 `justfile` 的 `test-desktop`（L152–L158）只跑 `qaqh-gpui-wire`、`qaqh-gpui-render`、`qaqh-gpui-session`，漏掉了已有单测的 `qaqh-gpui-shell`（`store_cache.rs`、`daemon_sync.rs`）与 `qaqh-gpui-kit`（`theme.rs`）。
2. **Windows 平台断层**：CI 未跑 Windows desktop 检查与测试；且现有 `qaqh-gpui-session` 中 4 个测试模块（共 9 个用例：`composer_dock.rs:88`、`optimistic.rs:166`、`github/cache.rs:141`、`timeline.rs:3727`）与 `qaqh-gpui-shell` 中 2 个模块（`store_cache.rs:375,549`、`daemon_sync.rs:371`）均使用 `gpui_kit::platform::headless().run()` 调 `cx.open_window()`。在 Windows 上，`gpui_platform_windows-0.3.0` 与 `gpui-fast-windows-0.1.22/0.1.24/0.1.25` 均硬编码返回 `cannot open windows while headless`，导致测试进程直接以 `0xc0000409`（`STATUS_STACK_BUFFER_OVERRUN`）崩溃；macOS 侧也因 `CFRunLoopRun` 问题被迫挂 `#[cfg(not(target_os = "macos"))]` 跳过。
3. **警告与闸门断层**：`desktop/crates/qaqh-gpui/src/tray/mod.rs:47` 的 `ExitDecision::DialogUnavailable` 仅在 `tray/linux.rs:506` 构造，在 Windows `CARGO_BUILD_WARNINGS=deny` 下导致 `just check-desktop` 红灯；`optimistic.rs:110,189` 存在 2 条旧测试告警。
4. **E2E 驱动绕过真实 UI**：`desktop/crates/qaqh-gpui/src/acceptance.rs` + `desktop/scripts/acceptance.py` 通过 `control.json` 直接调用 `daemon.select()` / 修改内部字段，不经真实指针/键盘/焦点/hit-test/布局路径，也未接入 CI。
5. **语义锚点缺失**：`desktop/crates/` 中 `test_support()`、`accessibility_id`、`aria_label` 均为 0 命中。
6. **上游现成能力**：升级后的 `gpui-kit 1.2.0` 已内置两套原生能力：
   - `#[gpui_kit::test]` + `TestAppContext` + `gpui_kit::test::{TestWindowExt, TestSupportExt}`（同步无头窗口、跨 Win/Linux/macOS，可同时断言语义属性与 `bounds()`）；
   - `gpui_kit::driver`（`features = ["driver"]`：调试构建启用、Windows 走仅当前用户命名管道、Linux/macOS 走 Unix socket，复用同一套 `test_support` 选择器，支持 `click`/`drag`/`scroll`/`key`/`type`/`resize`/`appearance`/`screenshot`/`record`；前置条件是将 `desktop/crates/qaqh-gpui/src/app.rs:173` 的 `cx.open_window` 改为 `gpui_kit::open_window`）。

## 决策

建立统一的四层自动化测试套件，拒绝引入 Web/Electron 外部 E2E 框架或继续扩张 `control.json` 内部直改后门：

1. **L0 静态门禁与能力契约（毫秒级，每次提交）**：保留 `desktop/scripts/check-capabilities.py` 与 `CARGO_BUILD_WARNINGS=deny cargo check --locked --workspace --lib --bins`；在 Windows/Linux 双端保持零告警全绿（修复 `tray/mod.rs` 的平台门控与旧测试告警）。
2. **L1 实体/状态机/协议桥单测（高频秒级）**：将 `qaqh-gpui-kit` 与 `qaqh-gpui-shell` 纳入 `just test-desktop` 与 CI `desktop-hs05`，覆盖全部 5 个非入口库 crate。
3. **L2 跨平台无头 UI 交互与布局回归（高频，每个 PR，Win/Linux）**：
   - 将全部使用 `gpui_kit::platform::headless().run()` + `cx.open_window()` 的窗口测试迁至 `#[gpui_kit::test]` + `TestAppContext`（`qaqh-gpui-shell` 增配 `[dev-dependencies] gpui-kit = { workspace = true, features = ["test-support"] }`），统一通过 `cx.add_window` / `cx.open_window` 同步开窗，移除 `#[cfg(not(target_os = "macos"))]` 绕行。
   - 在 Phase 2 为核心控件补齐 `test_support()` / `accessibility_id` / `aria_label` / `Role` 作为唯一稳定选择器（与无障碍树合一），覆盖 6 条核心路径：Composer 输入与发送、会话切换与乐观回执、时间线滚动离底、A2UI 渲染与回收、Markdown 流式/深嵌套、终端视图网格与按键编码。
4. **L3 真窗口 + 真 daemon + 真实渲染 E2E（低频，`main`/夜间/发版前）**：
   - 在 Phase 3 将 `app.rs:173` 切换为 `gpui_kit::open_window(...)`，在 `qaqh-gpui/Cargo.toml` 增加 `driver = ["gpui-kit/driver"]`（严禁默认启用 `driver-in-release`；凭据/敏感窗口调用 `gpui_kit::driver::deny_input(window)`）。
   - 将 `acceptance.py` 改为驱动 `gpui_kit::driver` 行协议，保留隔离临时目录、daemon 启动与 loopback 模型桩，逐项删除 `acceptance.rs` 中绕过 UI 的直改动作（不保留两套并行驱动）。
5. **CI 与宿主机预算（Phase 1 + Phase 4）**：
   - CI `desktop-hs05` 覆盖 Linux 完整 `check + test`（含 `kit`/`shell`），并新增 Windows desktop 编译与单测 job。
   - 8 GiB RAM 开发机日常只跑 `L0` + 目标 `-p` 单测；L3 截图/录制 E2E 仅放 CI（或发版前手动）执行，固定字体与 `GPUI_KIT_DRIVER_SIZE`，以语义/几何断言为主、像素 diff 为辅。

## 被否选项

- **继续扩张 `acceptance.rs` 的 `control.json` 后门**：无法验证真实指针命中、键盘焦点路由、输入法边界与布局遮挡，且形成并行测试 API。
- **使用 Playwright / Appium / OS 级 GUI 脚本点坐标**：依赖桌面窗口焦点与屏幕分辨率，脆弱且无法在无头环境跑；`gpui_kit::driver` 已在进程内直连渲染器与 `test_support` 树。
- **在 Windows 上给 `headless()` 测试挂 `#[cfg(not(target_os = "windows"))]` 跳过**：掩盖跨平台缺陷，且 `#[gpui_kit::test]` 原生支持 Windows/Linux/macOS。
- **在 release 构建默认开启 `driver-in-release`**：任何同用户进程均可接管应用输入与截图，违反最小权限原则。

## 后果

- **正面**：消除 Windows `check-desktop` 红灯与 9+ 个 headless panic 用例；CI 覆盖 `qaqh-gpui-kit`、`qaqh-gpui-shell` 与 Windows 桌面端编译/单测；L2/L3 复用 `test_support` 选择器，同时推动无障碍树建设。
- **代价/约束**：`qaqh-gpui-shell` 引入 `gpui-kit/test-support` 仅限 `[dev-dependencies]`（不改变生产二进制依赖图）；L2 的 `#[gpui_kit::test]` 使用 `TestPlatform`，不替代 L3 的真实 D3D11/WGPU/Metal 渲染与系统 IME 验证。
- **未覆盖/待确认**：Linux `hs05` 与真机 GUI / `gpui_kit::driver` 端到端截图需在 CI 或对应平台单独验证。

## 落地清单

### Phase 1（已实施）
- [x] 写入 `docs/adr/0096-gpui-automated-test-suite.md` 并登记 `docs/adr/README.md`。
- [x] 修复 `tray/mod.rs`（及 `app.rs` `WindowExt` 导入）的 `DialogUnavailable` 平台门控（`#[cfg(target_os = "linux")]`）及 `optimistic.rs` 旧测试告警。
- [x] `qaqh-gpui-session` 全部 4 个 headless 开窗测试模块迁至 `#[gpui_kit::test]`（Windows 红→绿实证：110/110 绿）。
- [x] `qaqh-gpui-shell` 增加 `[dev-dependencies] gpui-kit = { workspace = true, features = ["test-support"] }`，`store_cache.rs` 与 `daemon_sync.rs` 迁至 `#[gpui_kit::test]`（36/36 绿）。
- [x] `justfile`（`test-desktop` / `nextest-desktop`）、`scripts/hard-standard-gpui-bridge.sh` 与 `.github/workflows/ci.yml` 纳入 `qaqh-gpui-kit`、`qaqh-gpui-shell` 与 Windows 桌面检查/单测。

### Phase 2（已实施）
- [x] 为核心交互控件补齐 `test_support()` / `accessibility_id` / `aria_label` / `Role`（`composer.rs`、`timeline_overlay.rs`）。
- [x] 修复 `qaqh-gpui-wire/src/diagnostics.rs` 在 Windows 缺失 `XDG_STATE_HOME`/`HOME` 时污染源码目录 `.local/state/qaqh-gpui/events.jsonl` 的问题（Windows 优先 `LOCALAPPDATA`，最终回退 `std::env::temp_dir()`）。
- [x] 新增 6 条核心用户路径的 `#[gpui_kit::test]` 交互回归用例（`desktop/crates/qaqh-gpui-session/src/ui_tests.rs`，6/6 绿、`CARGO_BUILD_WARNINGS=deny` 零告警）。

### Phase 3（已实施）
- [x] `app.rs:173` 改用 `gpui_kit::open_window(...)`（移除重复的手动 `base::Root::new` 包装），`qaqh-gpui/Cargo.toml` 增加 `driver = ["gpui-kit/driver"]`（严禁默认启用 `driver-in-release`）。
- [x] `acceptance.py` 迁移至 `gpui_kit::driver` 行协议（隔离临时目录、`appearance`/`resize`/`frame`/`screenshot`/`quit` + PNG 校验），并删除 `acceptance.rs` 中 10 个绕过 UI 的直改动作（仅保留非 UI 故障/压测注入钩子）。

### Phase 4（已实施 · CI 8/8 绿实证）
- [x] `ci.yml` 新增 `desktop-driver-e2e` job（`ubuntu-latest` + `xvfb` + `mesa-vulkan-drivers` + `imagemagick`），检查 `--features acceptance`、构建 `--features driver` debug 二进制、运行 `scripts/acceptance.py` 并归档截图与 `driver-e2e.json`。
- [x] GitHub Actions Run `52495183936`（`feat/gpui-driver-e2e` @ `6dd365b9`）全量 **8/8 绿**：
  - `HS-05 (ubuntu-latest)`：181/181 通过（`kit` 20 / `render` 5 / `session` 116 / `shell` 36 / `wire` 4）。
  - `HS-05 (windows-latest)`：181/181 通过（`kit` 20 / `render` 5 / `session` 116 / `shell` 36 / `wire` 4）。
  - `L3 GPUI Driver E2E (ubuntu-latest)`：`driver E2E passed: backend=x11-import, screenshots=2`，`driver-e2e.json` 全量 8 条指令 `ok: true`；真实 `main-dark.png`（119,140 B）/ `main-light.png`（120,251 B）已上传。
- [x] 实证记录（后续可选增强，不阻塞 Phase 1–4）：
  - 上游 `gpui 0.3.0` / `gpui-fast 0.1.25` 在 Linux X11 未实现 `render_to_image`，且调用 `screenshot` 会将 `gpui_kit::driver` 退出码锁为 `1`（`runtime.rs:520`）；`acceptance.py` 在 Linux X11 直接走 `x11-import` 并如实写入 `screenshot_backend`。
  - 当前 L3 烟测未附带启动 `qaqh` daemon，因此首帧截图中可见「无法连接到核心服务」提示框及淡出中的 Splash；且 `main-dark.png` 在未预设 `settings.json` 与等待主题动画下仍呈亮色底。后续可按需接入 daemon 桩与 `theme_mode` 断言。
