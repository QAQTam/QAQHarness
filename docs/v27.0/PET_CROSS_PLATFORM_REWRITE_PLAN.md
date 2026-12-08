# `qaqh-pet` 跨平台重写执行蓝图：Linux Wayland (`wlr-layer-shell`) + 纯血 RingingV3

> **状态**：`已定稿（待启动）` · 2026-12-06  
> **架构依据**：[AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)（RingingV3 纯血协议）、[ADR-0057](../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md)（静止零空转与有界资源预算）  
> **目标目录**：`pets/`（独立轻量二进制 `qaqh-pet`，不膨胀 `core/` 与 `desktop/` crate 数量）  
> **开发工作树**：单活跃平级 worktree `../QAQHarness-wt-pet-rewrite`（分支 `feat/pet-linux-wayland-v3`），严禁 `git checkout`（宪法 #14/#15）

---

## 一、现状实测诊断与路线裁定（2026-12-06 核对）

对当前 [pets/](../../pets/) 的实证排查结果如下：

1. **协议与外部依赖已过时（必须物理清零）**：
   - `pets/Cargo.toml` 硬编码了仓外路径依赖 `../qaq-winui-reactor/crates/libs/sys`，且未按 `target_os` 隔离，Linux 侧无法直接编译；
   - `pets/src/ringing.rs` 仍基于已退役的 **RingingV2 + SSE + `serde_json::from_value`**（`Client::connect_async` / `RingingV2ClientKind` / `QueryRequest`），与当前 `core/crates/qaqh-client::v3` 不兼容；
   - `pets/src/state.rs` 的 `user_qaqh_dir()` 与唤起主程序逻辑仍假设 Windows `%USERPROFILE%` 与旧 `qaqh-electron`。
2. **渲染底座本身已是跨平台宝藏（直接继承/演进）**：
   - `pets/src/canvas.rs`（614 行）采用 `tiny-skia` + `cosmic-text` 纯 CPU 软光栅，且 `PetRenderer::render_into_bgra()` 已直接输出 **Premultiplied BGRA**；
   - 该像素格式同时 **1:1 原生匹配** Linux Wayland `wl_shm::Format::Argb8888`（小端序 BGRA 预乘 Alpha）与 Win32 `DIBSection`，零 GPU/Vulkan 上下文、零驱动透明黑底坑。
3. **窗口技术栈裁定（已否决 `CPUI` 与 `GPUI` 全屏层方案）**：
   - **否决 `DEEIX-AI/cpui`**：底层为 `winit` + `softbuffer`，Wayland 下绑定 `xdg-shell`，不支持 `wlr-layer-shell`（无法置顶/定位/隐藏任务栏）且无 `wl_surface.set_input_region` 鼠标穿透；
   - **否决 `GPUI LayerShell` 作为独立桌宠**：`gpui-pre 0.3.14` 虽已支持 `WindowKind::LayerShell` 与 `set_input_region`，但未暴露运行期 `set_margin`（拖动只能靠全屏 Vulkan Swapchain 吃显存或 patch 上游），对常驻挂机桌宠过重；
   - **采纳方案：纯 Rust `smithay-client-toolkit`（`wlr-layer-shell` + `wl_shm` + `calloop`）为 Linux 主力后端**，配 `x11rb`（32-bit ARGB + `SHAPE`）为纯 X11 / GNOME XWayland 兜底，Windows 侧保留精简 `win_layered` 并迁至 crates.io `windows-sys = "0.61"`。

> **本地 Cargo 缓存核验**：`smithay-client-toolkit 0.19.2`、`calloop 0.14.5`、`calloop-wayland-source 0.4.1`、`x11rb 0.13.2`、`windows-sys 0.61.2` 均已存在于本机缓存，无需额外 C/GTK/Qt 系统库。

---

## 二、目标架构与目录布局

重写后 `pets/` 保持极简边界，**渲染/状态/协议 100% 跨平台**，仅 `platform/` 隔离 OS 窗口差异（所有单文件严格控制 `<= 700` 行）：

```text
pets/
├── Cargo.toml
├── packs/default/                  # 保留现有 CC-BY-4.0 透明 PNG 立绘与默认中文台词
└── src/
    ├── main.rs                     # CLI 参数解析 + 后台 tokio 运行时 + 分派平台事件循环
    ├── state.rs                    # PetState / Pose / Mood / PetConfig / PetEvent / BackendCmd（跨平台）
    ├── pack.rs                     # 皮肤包发现与加载（支持 $HOME/.qaqh/pet-packs 与 ./packs）
    ├── canvas.rs                   # tiny-skia + cosmic-text 渲染、Premultiplied BGRA 输出、自绘紧凑右键菜单、命中矩形导出
    ├── hit_region.rs               # Alpha 网格扫描 -> 合并最小交互矩形集 + 拖动坐标钳制纯函数（可无头单测）
    ├── ringing.rs                  # 纯血 RingingV3 客户端（qaqh-client::v3 + qaqh-protocol 强类型事件）
    ├── mcp.rs                      # 可选回环 Streamable-HTTP MCP（127.0.0.1:47832，供 Agent 调戏/查询桌宠）
    └── platform/
        ├── mod.rs                  # PlatformWake / WindowCommand / auto-detect (Wayland -> X11 -> Windows)
        ├── linux_wayland.rs        # 主力：SCTK zwlr_layer_shell_v1 + wl_shm + wl_region 穿透 + calloop 零空转
        ├── linux_x11.rs            # 兜底：x11rb 32-bit ARGB TrueColor + _NET_WM_STATE_ABOVE + SHAPE 输入穿透
        └── windows.rs              # 重整原 win_layered.rs（crates.io windows-sys 0.61，移除 Win32 原生菜单改用自绘菜单）
```

---

## 三、核心技术细则（开工前冻结契约）

### 3.1 `pets/Cargo.toml` 依赖清单

```toml
[dependencies]
qaqh-client = { path = "../core/crates/qaqh-client" }
qaqh-protocol = { path = "../core/crates/qaqh-protocol" }
tiny-skia = "0.11.4"
cosmic-text = "0.19.0"
png = "0.17.16"
serde = { version = "1", features = ["derive"] }
serde_json = "1"   # 仅用于 pet-config.json / pack.json / loopback MCP，严禁出现在 ringing.rs
tokio = { version = "1", features = ["rt-multi-thread", "net", "io-util", "time", "sync", "macros"] }
uuid = { version = "1", features = ["v4"] }

[target.'cfg(target_os = "linux")'.dependencies]
smithay-client-toolkit = "0.19"
calloop = "0.14"
calloop-wayland-source = "0.4"
x11rb = { version = "0.13", features = ["shape"] }

[target.'cfg(windows)'.dependencies]
windows-sys = { version = "0.61", features = [
    "Win32_Foundation",
    "Win32_Graphics_Gdi",
    "Win32_System_LibraryLoader",
    "Win32_UI_WindowsAndMessaging",
] }
```

### 3.2 Linux Wayland 6 项硬性机制（`platform/linux_wayland.rs`）

1. **LayerShell 表面配置**：
   - 使用 `Layer::Top`（默认置顶但不盖住全屏视频/游戏；菜单可切换 `Layer::Overlay` / `Layer::Bottom`）；
   - `Anchor::TOP | Anchor::LEFT`（**禁止四边拉伸**），`set_size(logical_w, logical_h)`，`set_exclusive_zone(0)`，`KeyboardInteractivity::None`（不进任务栏、不进 Alt-Tab、绝不抢键盘焦点）；
   - 初始化位置：优先读取 `config.x / config.y` 并按当前 `wl_output` 逻辑尺寸钳制；缺省落于主屏右下角（留出底栏安全边距 `48px`）。
2. **`wl_shm` 双缓冲直出**：
   - 复用 SCTK `SlotPool`，创建 `Format::Argb8888` buffer；
   - 直接调用 `PetRenderer::render_into_bgra(...)` 写入 buffer 切片，`surface.attach(...)` + `surface.damage_buffer(0, 0, phys_w, phys_h)` + `surface.commit()`。
3. **精准鼠标穿透（`wl_surface.set_input_region`）**：
   - 每次布局变化或渲染出气泡/菜单状态变更时，由 `hit_region::extract_input_rects()` 基于逻辑像素生成紧致矩形列表（宠物主体 + 气泡 + 展开中的右键菜单）；
   - 通过 `compositor.create_region()` 填充矩形，调用 `surface.set_input_region(Some(&region))` 并 `destroy()` + `commit()`；
   - **拖动期间例外**：左键按下拖动中不缩小 `input_region`，利用 Wayland 按键隐式指针抓取确保高速甩鼠标也不丢事件。
4. **无抖动增量拖动（关键防坑）**：
   - 左键按下时记录表面内局部坐标 `(grab_x, grab_y)` 与拖动阈值（移动超过 `4px` 进入 `Pose::Picked` 拎起态，否则松开判定为单击/双击）；
   - `PointerEventKind::Motion` 到达 `(cur_x, cur_y)` 时计算相对按点的**增量** `dx = (cur_x - grab_x).round() as i32`、`dy = (cur_y - grab_y).round() as i32`（**严禁把 `grab_x/y` 改写成 `cur_x/y`**，否则表面随 `set_margin` 移动后会产生剧烈来回震荡）；
   - 将 `(win_x + dx, win_y + dy)` 钳制在 `[0, output_w - win_w] × [0, output_h - win_h]`，按 `wl_surface.frame` 节流每帧最多一次 `layer_surface.set_margin(win_y, 0, 0, win_x)` + `commit()`；
   - 松开左键后落盘 `PetConfig::save()`。
5. **HiDPI / 小数缩放适配（KDE 常见 125% / 150%）**：
   - 优先绑定 `wp_fractional_scale_v1` + `wp_viewport`（按物理像素渲染，`viewport.set_destination(logical_w, logical_h)`）；合成器未提供时退回整数 `surface.set_buffer_scale(scale)`。
6. **`calloop` 零空转事件循环（对齐 `ADR-0057`）**：
   - `WaylandSource`：无 Wayland 事件时阻塞零 CPU；
   - `calloop::channel::Channel<PetEvent>`：供后台 tokio 瞬时唤醒主线程；
   - `calloop::timer::Timer` 动态帧率：
     - 玩像素掌机 / 惊吓弹跳 / 气泡过渡：`33ms`（30fps）；
     - 干活 / 待审批微呼吸：`250ms`；
     - 静止待机 / 打瞌睡：**停止短周期渲染定时器，仅在下次状态跃迁或事件到达时唤醒（闲置 CPU ≈ 0%）**。

### 3.3 自绘跨平台紧凑右键菜单（消灭 Win32/GTK/Qt 菜单差异）

- 在 `canvas.rs` 中用 `tiny-skia` + `cosmic-text` 绘制深色半透明圆角菜单浮层（展开时自动扩展菜单命中区加入 `input_region`，点击菜单外或选中项后立刻收起）：
  - 打开主界面（执行 `qaqh --desktop` 或自定义 `shell_exe`）；
  - 刷新余额 / 开关余额徽章；
  - 姿态切换（自动跟随 / 待机 / 摸鱼掌机 / 干活 / 打瞌睡）；
  - 缩放（80% / 100% / 125% / 150%）/ 置顶层切换（Top / Overlay / Bottom）/ 复位角落；
  - 重载皮肤包 / 退出桌宠。
- 彻底删除原 `win_layered.rs` 里 ~180 行 Win32 `CreatePopupMenu` / `TrackPopupMenu` 样板代码，Linux/Windows 行为与视觉 100% 一致。

### 3.4 纯血 RingingV3 接入（重写 `pets/src/ringing.rs`）

严禁出现任何 V2 类型、SSE 轮询或 `serde_json` 反序列化：

1. **连接发现**：
   - 使用 `qaqh_client::data_dir()` 定位运行期目录；
   - 调用 `qaqh_client::v3::V3Client::connect_local(&data_root, None, "stable", &instance_id, false)`（`launch_if_missing = false`，守护进程未启动时静默退避重连，不擅自拉起后台 daemon）。
2. **会话发现与事件订阅**：
   - 周期查询 `client.call(ControlRequest::Session(SessionRequest::List { .. }))`，挑选最新活跃会话调用 `client.attach_session(session_id, since_seq)` 消费 `SessionEventStream::next_frame()`；
   - 强类型匹配 `qaqh_protocol::SessionEvent`：
     - `SessionEvent::TurnStarted { .. }` → 若正在 `Gaming`，触发 `Startled`（被抓包惊吓 1.2s）后转 `Working`；
     - `SessionEvent::InteractionRequested { .. }` → 切 `WaitingApproval` + 敲玻璃冒泡提醒；
     - `SessionEvent::HandoffSealed { .. }` → 切 `Handoff` 封箱姿态与播报；
     - `SessionEvent::ActivityChanged { .. }` → 驱动 `Working` ↔ `Idle` / `Doze` 切换。
3. **余额查询**：
   - 通过 `client.call(ControlRequest::Account(AccountRequest::DsBalance))` 读取 `AccountResponse::DsBalance(DsBalanceView)`；若未登录或返回无余额则静默隐藏徽章，不报错刷屏。

---

## 四、4 切片接力排期（`P0` → `P3`）

```text
[P0] 底座重建 + 纯血 RingingV3（Cargo.toml / state.rs / pack.rs / ringing.rs）
  │  物理删除 V2 & qaq-winui-reactor；Linux 下 cargo check/test 首绿
  ▼
[P1] 渲染升级 + 命中区纯函数 + 自绘菜单（canvas.rs / hit_region.rs）
  │  Premultiplied BGRA + 逻辑/物理双尺度 + Alpha 矩形合并 + 自绘右键菜单 + 无头单测
  ▼
[P2] Linux Wayland 主力后端落地（platform/mod.rs + platform/linux_wayland.rs）
  │  SCTK wlr-layer-shell + wl_shm + set_input_region + 增量拖动 + calloop 降频 + KDE 实机验收
  ▼
[P3] X11/GNOME 兜底 + Windows 对齐 + 入口收口（linux_x11.rs / windows.rs / README.md / justfile）
     补齐 x11rb 兜底与 windows-sys 0.61 对齐，更新文档与构建命令
```

| 切片 | 负责文件 | 完成标志 |
| :--- | :--- | :--- |
| **`P0`** | `pets/Cargo.toml`、`pets/src/{state,pack,ringing,mcp}.rs` | ① 零 `RingingV2` / `qaq-winui-reactor` / `qaqh-electron` 残留；<br>② `user_qaqh_dir()` 正确支持 Linux (`$HOME/.qaqh`) 与 Windows (`%USERPROFILE%\.qaqh`)；<br>③ `ringing.rs` 编译通过并通过 V3 事件状态机反证单测 |
| **`P1`** | `pets/src/{canvas,hit_region}.rs` | ① `canvas.rs` 支持任意物理缩放因子光栅化与自绘右键菜单；<br>② `hit_region.rs` 覆盖透明画布/气泡/菜单矩形合并与边界钳制单测；<br>③ 无头渲染出图无 panic、透明角 alpha 严格为 `0` |
| **`P2`** | `pets/src/main.rs`、`pets/src/platform/{mod,linux_wayland}.rs` | ① KDE Plasma Wayland 真机跑通：真透明、穿透、拖动零抖动、不进任务栏、不抢焦点；<br>② `qaqh serve` 真实触发回合时自动演绎抓包/干活/待审批/封箱；<br>③ 闲置 CPU ≈ 0%、RSS < 25MB |
| **`P3`** | `pets/src/platform/{linux_x11,windows}.rs`、`pets/README.md`、`justfile` | ① 探测不到 `zwlr_layer_shell_v1` 时自动降级至 `linux_x11.rs`（`x11rb` ARGB + `SHAPE`）；<br>② `windows.rs` 切至 crates.io `windows-sys = "0.61"` 并接入统一 `PlatformBackend`；<br>③ 补齐 `just check-pet` / `just run-pet` |

---

## 五、核心红→绿反证矩阵（宪法 #12，无头 CI 必跑）

| # | 测试用例名 | 验证不变量 | 对应切片 |
| :--- | :--- | :--- | :--- |
| 1 | `v3_turn_started_interrupts_gaming_into_startled_then_working` | `Gaming` 态收到 `SessionEvent::TurnStarted` 先入 `Startled`（带气泡），超时后自动转 `Working`，绝不跳过抓包演出。 | `P0` |
| 2 | `v3_interaction_requested_and_handoff_sealed_drive_poses` | 收到 `InteractionRequested` 进入 `WaitingApproval`，收到 `HandoffSealed` 进入 `Handoff` 并重置待审批提示。 | `P0` |
| 3 | `hit_region_excludes_transparent_corners_and_merges_rects` | 渲染一帧完整桌宠后，`extract_input_rects()` 不包含四角全透明区域，且矩形数量有界（避免生成上千碎片 `wl_region` 矩形）。 | `P1` |
| 4 | `wayland_drag_delta_clamps_to_output_without_oscillation` | 模拟连续 `Motion` 相对固定 `(grab_x, grab_y)` 增量拖动与越界甩鼠，窗口坐标单调收敛且严格落在 `[0, out_w - win_w]` 内。 | `P1` / `P2` |
| 5 | `idle_frame_scheduler_stops_short_timer_when_static` | `Idle` / `Doze` 无气泡无弹跳时，下一帧调度返回 `None` 或长间隔，杜绝 30fps 空转烧电。 | `P1` / `P2` |
| 6 | `backend_selector_falls_back_from_missing_layer_shell_to_x11` | 当合成器未通告 `zwlr_layer_shell_v1` 且存在 `DISPLAY` 时，选择器确定性降级至 X11 后端；两者均无时 Fail-Closed 报明确错误退出。 | `P3` |

---

## 六、越界停机条件（Red Lines）

1. **V2 幽灵回流**：`pets/` 内出现 `RingingV2`、`on_v2_event`、`QueryRequest`、`qaq-winui-reactor` 或在 `ringing.rs` 中引入 `serde_json` → **立即停机返工**；
2. **引入重型 GUI / GPU 栈**：向 `pets/Cargo.toml` 引入 `wgpu`、`vulkan`、`gtk`、`qt`、`winit`、`cpui` 或 `gpui` → **立即停机**（违背 0 显存轻量定位）；
3. **静默吞错与防御性补丁**：`zwlr_layer_shell_v1` 缺失且无 X11 时静默建普通 `xdg_toplevel` 假装桌宠，或吞掉 `wl_shm` 分配失败 → **违反 Fail-Closed，禁止合入**；
4. **单文件膨胀**：`pets/src/` 下任意生产源文件超过 `700` 行 → **拆分后再合入**。

---

## 七、机器验收 + KDE 真机验收清单

### 7.1 机器静态与单测门禁

```bash
set -euo pipefail

# 1. V2 与旧仓外依赖清零检查
! rg -n 'RingingV2|on_v2_event|QueryRequest|qaq-winui-reactor|qaqh-electron' pets/

# 2. 禁止 ringing.rs 触碰 serde_json
! rg -n 'serde_json' pets/src/ringing.rs

# 3. 零告警编译与无头单测（受控 -j2）
cargo check --manifest-path pets/Cargo.toml --all-targets -j2
cargo test --manifest-path pets/Cargo.toml -j2
```

### 7.2 Linux KDE Plasma Wayland 真机验收清单（`P2` 必验）

- [ ] 启动 `cargo run --manifest-path pets/Cargo.toml`，桌宠出现在右下角，**背景完全透明无黑框、中文气泡在 100%/150% 缩放下清晰无锯齿**；
- [ ] **鼠标穿透**：点击桌宠透明空白四角，点击直接穿透激活背后窗口；点击宠物身体触发气泡/弹跳；
- [ ] **无抖动拖动**：左键按住拎起桌宠在屏幕任意拖动、快速甩动至屏幕边缘不抖动不越界，重启后恢复上次保存坐标；
- [ ] **非侵入置顶**：普通窗口切换时桌宠保持置顶；不出现在 KDE 任务栏与 `Alt+Tab`；冒泡时绝不抢走终端/编辑器输入焦点；
- [ ] **右键自绘菜单**：右键弹出紧凑深色菜单，可切换姿态、缩放、层级别、打开 `qaqh --desktop`、安全退出；
- [ ] **RingingV3 实景联动**：连接本机 `qaqh serve`，派发真实回合、触发审批与封箱时，桌宠实时切换 `Startled → Working → WaitingApproval → Handoff`；
- [ ] **资源红线**：静止待机 30s 后 `htop` 观测 CPU ≈ `0.0%`，RSS `< 25 MB`，GPU 进程列表中无 `qaqh-pet`。
- [ ] **跨平台说明**：Windows 后端若在本机 Linux 环境仅做代码整理未实机运行，须在交付记录中如实标注“Windows 真机运行待验证”（宪法 #13）。

---

## 八、执行交付记录（2026-12-06 实施回填）

> **工作树**：`/home/qaqtam/项目/QAQHarness-wt-pet-rewrite`（分支 `feat/pet-linux-wayland-v3`，基于 `main@aebdca6d`）
> **构建产物**：`CARGO_TARGET_DIR=/home/qaqtam/项目/pet-target`（不污染仓内 target）

### 8.1 切片完成状态

| 切片 | 状态 | 实测证据 |
| :--- | :--- | :--- |
| **P0** 底座 + 纯血 V3 | 完成 | 旧 `win_layered.rs` / `qaq-winui-reactor` / `RingingV2` 物理清零（`just verify-pet` 全绿）；`ringing.rs` 零 JSON 值解析；22 项无头单测全绿 |
| **P1** 渲染 + 命中区 + 菜单 | 完成 | `--probe` 出图 300x380、四角 alpha = 0、命中矩形 19~26 个（上限 48）；自绘菜单命中几何与画面统一逻辑单位 |
| **P2** Wayland 主力后端 | 完成（实机） | KDE Plasma Wayland 1920x1080：真透明、右下角落位、气泡/徽章/立绘正确；静止 6s 仅 1 tick ≈ **0.17% CPU** |
| **P3** X11 兜底 + Windows + 文档 | 代码完成 / 未实机 | 两后端均零告警编译（Windows 经 `x86_64-pc-windows-gnu` 类型检查）；README 与 `just` 门禁补齐 |

### 8.2 与蓝图的两处必要偏差（均已落地为代码注释与测试）

1. **拖动模型必须分坐标系**：蓝图 §3.2.4 的 “`dx = cur_x - grab_x`” 只在“表面不动”的前提下成立；
   一旦 `set_margin` 真正搬动表面，Wayland 下的局部坐标会回落到抓取点，若再套
   “按下原点 + 增量” 的绝对公式就会被算回按下原点（回弹）。实现按两种模型分开：
   Wayland 走 **局部增量累加**（`DragFrame::SurfaceLocal`），X11 走 **根坐标绝对**
   （`DragFrame::Root`），两条不变量分别有反证测试。
2. **菜单几何不随宠物缩放**：菜单是 UI chrome，若跟随 `scale` 放大，绘制行高与
   `Menu::row_rect` 的命中行高会失配（点不准）。现统一用逻辑单位。

### 8.3 真机点击验收中修复的三个真实缺陷

1. **`EventLoop::run` 用错导致画面只在首帧绘制**：calloop 0.14 的 `run()` 是「一直跑到
   `LoopSignal::stop`」的内循环，把它包在 `loop { tick(); run() }` 里会让帧调度只执行
   一次 —— 指针事件照常到达（trace 实测 2 次 Press / 2 次 Release），但**再也没有重绘**，
   表现为“桌宠点不动”。已改为 `dispatch()`（单次 poll + 派发）+ 自行 frame gating。
2. **无条件逐帧重绘导致忙循环**：修复上一条后又暴露 `|| configured` 的每轮重绘，
   实测 CPU 99%。已改为 `next_frame_at` 到点才画：静止 6s 仅 1 帧、CPU 0.17%~0.5%。
3. **`wl_region` 代理改为跨帧存活**：提交前 destroy 会让部分合成器把输入区域当空处理；
   同时把点击阈值 4px → 6px，避免真机手抖被误判成拖动。

排查手段已内置：`QAQH_PET_TRACE=1` 会把输入区域矩形数、指针 Enter/Motion/Press/Release
逐条打到 stderr（本轮就是靠它证明“点击确实到达了客户端”）。

### 8.4 已知缺口（如实标注，宪法 #13）

- **RingingV3 真实 daemon 端到端联动未跑通**：本机 daemon 为协议修订 7（来自
  `feat/27.0-alpha.4` 工作树），本仓 HEAD 为修订 6，握手按设计 Fail-Closed
  拒绝并退避重试（日志：`daemon 协议修订 7 与本端 6 不同`）。协议侧事件翻译、
  会话挑选、余额投影已由单测覆盖，但“真实回合触发抓包/审批/封箱演出”需在
  同修订 daemon 上复验。
- **小数缩放（125% / 150%）未实现**：本机 100%，当前仅走整数 `set_buffer_scale`
  回退路径；`wp_fractional_scale_v1 + wp_viewporter` 手动绑定待补。
- **Windows / X11 真机未验证**：仅完成编译期类型检查。
- **RSS 实测 25.3 MB（release + strip + opt-level=z）**，仍略高于蓝图 25 MB 红线约
  0.3 MB：构成为二进制 2.6MB + CJK 字体 mmap 9MB + 字体库元数据堆 7.7MB。
  继续压缩需要自备子集字体或裁剪系统字体库扫描，属产品取舍，待所有者定夺；
  静止 CPU 0.17%（6s / 1 tick）已达“零空转”目标。
