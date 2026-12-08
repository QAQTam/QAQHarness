# qaqh-pet —— 跨平台原生桌宠

> 纯血 **RingingV3** 观测 + **tiny-skia 纯 CPU 软光栅**渲染；Linux 主力走
> `wlr-layer-shell`，X11 兜底，Windows 走分层透明窗。零 GPU / 零 Vulkan / 零
> GTK / 零 WebView。

## 它是什么

一块常驻桌面的小桌宠：显示 QAQ-Harness 当前在干什么（抓包惊吓 / 干活 / 待审批 /
封箱交接），点它会有台词，右键有紧凑菜单，透明区域点击直接穿透到背后窗口。

## 架构（渲染 / 状态 / 协议 100% 跨平台）

| 文件 | 职责 |
| :--- | :--- |
| `src/main.rs` | CLI、后台 tokio 装配、UI 交互（点击/双击/拖动/菜单分派）、后端分派 |
| `src/config.rs` | `pet-config.json` 持久化（原子写 + 损坏隔离）、置顶层、数据根 |
| `src/state.rs` | 状态机：`Pose` / `Mood` / `PetEvent` → 姿态跃迁、帧率调度 |
| `src/pack.rs` | 皮肤包发现与加载（`QAQH_DATA_DIR/pet-packs/<id>`、可执行文件旁 `packs/`、`./packs`） |
| `src/canvas.rs` | 布局 + tiny-skia 绘制 + cosmic-text 排版 + 菜单/气泡/徽章 + Premultiplied BGRA 直出 |
| `src/mascot.rs` | 内置矢量形象与轻特效（皮肤缺图时的兜底） |
| `src/menu.rs` | 自绘右键菜单模型与命中几何（Linux/Windows 视觉与行为同一份代码） |
| `src/hit_region.rs` | alpha 网格 → 紧致命中矩形集；两套拖动模型（Wayland 局部增量 / X11 根坐标绝对） |
| `src/ringing.rs` | 纯血 RingingV3 客户端：连接发现、会话发现、事件订阅、余额查询 |
| `src/mcp.rs` | 可选回环 Streamable-HTTP MCP（`127.0.0.1:47832`），供 Agent 查询/调戏 |
| `src/platform/mod.rs` | 后端探测与选择（Fail-Closed）、窗口命令、事件汇 |
| `src/platform/linux_wayland.rs` | SCTK `zwlr_layer_shell_v1` + `wl_shm` + calloop 零空转 |
| `src/platform/linux_x11.rs` | x11rb 32-bit ARGB + SHAPE 输入穿透 + `_NET_WM_STATE_ABOVE` |
| `src/platform/windows.rs` | Win32 分层透明窗（`windows-sys 0.61`） |

## 跑起来

```bash
# 开发态（debug 构建默认连接 dev 频道）
cargo run --manifest-path pets/Cargo.toml

# 无头冒烟：渲染一帧写 PNG（CI 用，不开窗）
cargo run --manifest-path pets/Cargo.toml -- --probe /tmp/pet.png

# 单元测试（全部无头）
cargo test --manifest-path pets/Cargo.toml -j2
```

常用参数：`--pack <id>`、`--scale 0.6~2.0`、`--layer top|overlay|bottom`、
`--mcp-port`、`--shell-exe` / `--shell-arg`（菜单“打开主界面”执行的命令）。

数据根与 daemon 一致：优先 `QAQH_DATA_DIR`，否则 Windows `%USERPROFILE%\.qaqh`、
Linux `$XDG_CONFIG_HOME/qaqh`（默认 `~/.config/qaqh`）。
落盘文件：`pet-config.json`（坐标 / 缩放 / 置顶层 / 皮肤包 / MCP 端口）。

## 六项 Linux Wayland 硬性机制

1. **LayerShell**：`Layer::Top`、`Anchor::TOP | LEFT`、`exclusive_zone = 0`、
   `KeyboardInteractivity::None` —— 不进任务栏、不进 Alt+Tab、绝不抢键盘焦点；
2. **wl_shm 双缓冲直出**：渲染产物就是 `Format::Argb8888`（小端序预乘 BGRA），
   写进 slot 后 `attach + damage_buffer + commit`，零格式转换；
3. **精准穿透**：alpha 网格每 8 逻辑像素取样，行 run 合并 + 纵向延伸 + 面积增量最小
   合并，矩形数量上限 48；菜单展开 / 气泡出现 / 拖动期间自动重算；
4. **无抖动拖动**：抓取点固定，Wayland 用局部增量累加、X11 用根坐标绝对公式，
   结果永远钳制在 `[0, output - window]`；
5. **HiDPI**：跟随 `wl_output` 的整数缩放（`set_buffer_scale`）按物理像素光栅化，
   逻辑布局不变，因此 100% / 200% 下点击位置与视觉严格一致；
6. **calloop 零空转**：无事件时阻塞（`run(None)`），帧间隔由状态机给出
   （弹跳/抓包/掌机 33ms、干活/待审批/气泡 250ms、静止待机只保留 4.2s 眨眼唤醒、
   打瞌睡彻底停表）。

## 验收与门禁

静态红线与单测一条命令跑完：

@@bash
just verify-pet   # V2 残留清零 / ringing.rs 零 JSON 值解析 / 禁重型 GUI 栈
just check-pet    # 零告警编译（--all-targets）
just test-pet     # 无头单测
just probe-pet    # 无头渲染冒烟（出图 + 命中矩形数）
@@

红→绿反证矩阵（全部已落地为测试）：

| # | 测试 | 不变量 |
| :--- | :--- | :--- |
| 1 | `v3_turn_started_interrupts_gaming_into_startled_then_working` | Gaming 被抓包必须先进 Startled 再转 Working |
| 2 | `v3_interaction_requested_and_handoff_sealed_drive_poses` | 审批 → WaitingApproval；封箱 → Handoff 且清待审批 |
| 3 | `hit_region_excludes_transparent_corners_and_merges_rects` | 命中区不含透明四角、矩形数量有界 |
| 4 | `wayland_drag_delta_clamps_to_output_without_oscillation` / `x11_drag_uses_root_coordinates_idempotently` | 拖动单调收敛、幂等、绝不越界 |
| 5 | `idle_frame_scheduler_stops_short_timer_when_static` | 静止/瞌睡不跑短周期定时器 |
| 6 | `backend_selector_falls_back_from_missing_layer_shell_to_x11` | 无 layer-shell → X11；两者皆无 → Fail-Closed |

## 实测记录（2026-12-06，KDE Plasma Wayland / DP-1 1920x1080@240）

- 后端选择：`zwlr_layer_shell_v1 v5` 命中 → `wayland/wlr-layer-shell`；
- 透明渲染 + 命中区：`--probe` 出图 300x380，四角 alpha = 0，命中矩形 19 个；
- 事件闭环：`/dev/event?kind=waiting-user` → `/state` 回报 `pose: waiting_approval`；
- 静止 CPU：6 秒内 1 个 tick ≈ **0.17%**（release，3 线程）；
- RSS：**25.3 MB**（release + strip + opt-level=z；构成为二进制 2.6MB、CJK 字体
  mmap 9MB、字体库元数据堆 7.7MB），**略高于 25MB 红线约 0.3MB**；
- 首帧透明渲染：~~--probe~~ 出图 300x380、命中矩形 26 个。

## 已知边界（诚实标注，宪法 #13）

- **Windows 后端**：代码已切到 crates.io `windows-sys 0.61` 并对齐统一入口，但本机
  无 Windows 环境，**真机运行未验证**。
- **X11 兜底**：代码完整但本机未启动 X11 会话，**真机未验证**。
- **小数缩放**：本机 100%；当前走整数 `set_buffer_scale`（合成器未提供
  `wp_fractional_scale_v1` 时的规范回退路径），125% / 150% 分数缩放适配待补
  （需手动绑定 `wp_fractional_scale_v1` + `wp_viewporter`）。
- **RingingV3 实景联动**：本机运行中的 daemon 是协议修订 7（来自
  `feat/27.0-alpha.4` 工作树），本仓 HEAD 为修订 6，握手按设计 **Fail-Closed**
  拒绝连接并退避重试；协议侧翻译 / 会话挑选 / 余额投影已由单元测试覆盖，但
  **真实 daemon 端到端联动本机未跑通**，需在同一协议修订的 daemon 上复验。
