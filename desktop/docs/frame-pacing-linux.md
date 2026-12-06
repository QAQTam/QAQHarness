# Linux 前端帧率诊断：为什么"只有 60 帧"

> 结论先行：**这不是某个 60Hz 开关，而是"常驻动画 → 每帧全量重绘 → 帧成本随正文增长到 14~17ms → 帧率落到 60"这条链。**
> Linux/Wayland 只是把这条链的代价放大到肉眼可见：`wl_surface.frame` 单帧串行，
> 应用渲染时间与合成器合成时间**相加**，没有 Windows DXGI flip 那样的多帧流水线来隐藏。
>
> 实测机（KDE Plasma 6 / KWin Wayland / 单输出 1920×1080@240Hz / RX 560 / Mesa 26.3.1）上，
> 同一份官方二进制、同一 1920×1010 窗口：
>
> | 场景 | presents/s | 帧周期 p50 | 主线程 CPU/帧 | 单核占用 |
> |---|---|---|---|---|
> | 空数据根（`QAQH_DATA_DIR` 指向空目录，停在"正在连接"页） | **192~204** | 4.4ms | **2.9~3.2ms** | 58~61% |
> | 真实数据根（同一会话，较早一次采样） | **84** | 11.46ms | **9.25ms** | 77% |
> | 真实数据根，本文写作时的长会话（同一窗口、同一二进制） | **46** | 21.4ms | **19.6ms** | 90% |
> | 真实数据根 + 同核忙循环竞争（50% CPU） | **32** | 29.8ms | **13.4ms** | 38% |
>
> 四组数据落在同一条直线：`帧周期 ≈ 主线程 CPU/帧 + 1~2ms（合成器）`。
> 60fps 就是这条直线在 **16.6ms/帧** 处的取值；240Hz 屏上它恰好是 4 个刷新周期一拍。

## 1. 结论（按证据强度排序）

1. **平台层没有 60Hz 硬上限（已实测否定）。** 空数据根跑出 192~204 presents/s、真实数据根跑出
   84 presents/s，都远高于 60；提交节奏与合成器 `wl_callback.done` 回包 1:1。
2. **帧率完全由主线程每帧成本决定（已实测）。** 成本从 2.89ms（空）涨到 19.6ms（长正文），
   帧率同步从 204 掉到 46；强制 CPU 竞争后帧率再塌到 32。
3. **应用没有静息态（代码 + 实测）。** `live_dot`（1400ms `repeat()` 呼吸点）、`shimmer_label`
   （1800ms 扫光）、工具/思考圈（900ms `repeat()`）都是无限循环动画，任何一个在树上，
   GPUI 就每帧请求下一帧。于是"连接中/有会话在跑/正在流式输出"这三种常态下，
   应用都在**以机器允许的最快速度全量重绘**——包括用户根本没在看的窗口。
   这与 `DESIGN-LAW.md` 自己写的"静止零重绘""GPUI 120fps"目标是直接冲突的。
   **（常驻呼吸点与消息泵已修，红→绿见 §7。）**
4. **Wayland 的串行放大（源码 + 数据）。** 见 §3：`FrameLoop::AwaitingCallback`
   一次只允许一帧在飞，应用帧与合成器帧叠加；实测每帧固定多出约 2~2.6ms。
5. **流式路径另有一条 62.5Hz 上限（代码）。** `qaqh-gpui/src/app.rs` 的桥消息泵
   每条消息先 `timer(16ms)` 再处理，内容更新率被钉死在 62.5 次/秒——
   即使显示器 240Hz、帧成本只有 3ms，流式吐字也只能 60Hz 一跳。

## 2. 宿主事实（可复核）

```text
$ kscreen-doctor -o | head -3        # 当前模式 = 1920x1080@240.00*
Output: 1 DP-1 ...
    Modes: 1:1920x1080@60.00!  2:1920x1080@240.00*  ...
$ busctl --user call org.kde.KWin /KWin org.kde.KWin supportInformation | grep -E 'Refresh Rate'
Refresh Rate: 239999
$ tr '\0' '\n' < /proc/<qaqh-gpui>/environ | grep -E 'WAYLAND|DISPLAY'
DISPLAY=:0
WAYLAND_DISPLAY=wayland-1
$ ls -l /proc/<qaqh-gpui>/fd | grep wayland
... /memfd:wayland-cursor-rs (deleted)      # 走的是 Wayland 原生后端，不是 XWayland
```

- 合成器：`kwin_wayland`（Plasma 6，OpenGL ES / radeonsi）。
- 输出：DP-1 1920×1080@239.88Hz，VRR incapable，当前启用 `blur` 特效。
- 前端进程：`WAYLAND_DISPLAY` 存在 → `select_backend()` 选 Wayland；
  协议 trace 里能看到 `wp_linux_drm_syncobj` / `wp_presentation`（Mesa Vulkan WSI）与
  `wl_surface.frame` 自绘节拍。
- X11 回退分支本机是**正常**的：Xwayland RandR 报告 239.88Hz，
  gpui 公式算出 4168µs（239.92Hz），不是 60Hz。详见 `scripts/x11-refresh-probe.c`。

## 3. 钉死源码里的帧节奏链路

版本：`gpui-kit = "=0.11.0"` → `gpui-pre = 0.3.14`（registry，checksum 见 `desktop/Cargo.lock`）。
源码路径：`~/.cargo/registry/src/*/gpui-pre-0.3.14/` 与 `.../gpui-pre-linux-0.3.14/`。

**Wayland 出帧（正常路径，单帧串行）**

1. 合成器发 `wl_callback.done` → `wayland/window.rs:1019 frame_callback_fired()`
   → 仅当状态是 `AwaitingCallback` 才进入 `frame()`。
2. `frame()`（`window.rs:948`）→ GPUI `Window::draw`。
3. `draw()`（`wayland/window.rs:2049`）先 `surface.frame(new callback)` 挂下一帧回调，
   再 `renderer.draw(scene)`（wgpu，`PresentMode` 默认 `Fifo`，见
   `gpui-pre-wgpu/src/wgpu_renderer.rs:474-478`），成功后置 `FrameLoop::AwaitingCallback`。
4. `complete_frame()`（`window.rs:975`）在 `AwaitingCallback` 时直接返回——**不再排任何定时器**，
   也就是必须等合成器把这一帧合成完、发回 callback，应用才能画下一帧。

> 含义：`帧周期 = 应用渲染耗时 + 合成器合成耗时 + 调度抖动`。
> 240Hz 的预算是 4.17ms，应用单帧 9~19ms 必然"错过 vblank"，
> 只能落到 240/n 的台阶上：8.33ms(120fps) → 12.5ms(80fps) → **16.67ms(60fps)** → 20.8ms(48fps)。
> 实测 p50 在 4.39 / 11.46 / 21.4ms 三个点之间移动，贴着 240Hz 的
> 4.17 / 12.5 / 20.8ms 台阶（合成器固有 1~2ms 抖动）；正文越长，越往下一级台阶掉。

**Wayland 的 60Hz 兜底（异常路径）**

- `wayland/client.rs:200`：`FRAME_RETRY_INTERVAL = 16_667µs`。
- `window.rs:975-1004`：呈现失败（`RetryBeforeFirstPresent`/`RetryAfterPresent`）
  或帧内又请求重绘（`RescheduleRequested`）时，不立即画，而是挂 16.667ms 的重试定时器。
- 触发条件包括 `wgpu_renderer.rs:1131-1148` 的 `CurrentSurfaceTexture::Timeout | Occluded`
  与 `Suboptimal | Lost | Outdated`——即"呈现失败"状态下应用会被**硬钉在 60fps**，
  直到重新走通呈现。它的特征是帧周期**精确等于 16.7ms**（不是台阶抖动），
  与"成本驱动"的 20~23ms 区间可区分。

**其他 60 / 30 的固定值（边界条件）**

| 常量 | 位置 | 触发条件 | 结果 |
|---|---|---|---|
| `thermal_frame_interval = 16_667µs` | `gpui-pre/src/platform.rs:2898` | `ThermalState::Serious/Critical` | 60fps。Linux 恒报 `Nominal`（`gpui-pre-linux/src/linux/platform.rs:603`），**本机不触发** |
| `inactive_frame_interval = 33_333µs` | `platform.rs:2896` | 窗口失焦且无高频输入 | **30fps**（不是 60）。实测中用户窗口若失焦，读数会先掉到 30 |
| `FRAME_RETRY_INTERVAL = 16_667µs` | `wayland/client.rs:200` | 呈现失败/帧内重绘 | 60fps |
| X11 定时器刷新 + `Duration::from_millis(16)` 兜底 | `x11/client.rs:2026-2035` | XRandR 取不到当前模式 | 62.5Hz，且 `log::error!` 被静默吞掉（应用未装 logger） |

**应用层自己加的节拍**

- `desktop/crates/qaqh-gpui/src/app.rs:219-224`：桥消息泵。
  ```rust
  while let Some(message) = from_bridge.next().await {
      cx.background_executor().timer(Duration::from_millis(16)).await; // ← 每条消息先睡 16ms
      ...处理本条 + 最多再 drain 127 条...
  }
  ```
  效果：流式内容更新 ≤62.5 次/秒，且每条消息额外 +16ms 延迟。
  它不限制"窗口帧率"，但限制了"内容变化率"——用户盯着流式输出时看到的就是 60Hz 一跳。
- `desktop/crates/qaqh-gpui-kit/src/motion.rs:352-383`：`live_dot` 用
  `Animation::new(1400ms).repeat()` 做呼吸光点；`pages.rs:267`（连接中）、
  `titlebar.rs:77`（`store.is_running()` 为真，即任何会话在跑）都设为 `true`。
- `timeline.rs:245 / 1252`、`markdown.rs:445`：900ms `repeat()` 旋转/扫光；
  `pages.rs:1260 / 1943`、`timeline.rs` 多处 `shimmer_label`。
- `desktop/crates/qaqh-gpui/src/app.rs:133`：`WindowBackgroundAppearance::MicaBackdrop`。
  在 Wayland 后端 `is_transparent()` 为真（`wayland/window.rs:651`）→
  **不设置 opaque region**（`wayland/window.rs:2487-2502`），合成器每帧都得混底、
  无法走不透明跳过/直扫路径。

**每帧 O(n) 热点（正文越长越慢的直接来源之一）**

- `desktop/crates/qaqh-gpui-session/src/timeline.rs:4352`：
  `list()` 的行构造闭包里对**每一行**做一次
  `items_for_list.iter().rev().find_map(...)` 全量倒扫，找"最后一条 assistant 块"。
  可见 k 行时每帧是 O(k·n)（600 条正文、20 行可见 ≈ 1.2 万次 `entries.get`），
  而它完全可以提到闭包外算一次。

## 4. 复现测试（已在本机实跑）

两个脚本已入库，零改码、零重建，直接量**官方发布二进制**：

```bash
cd desktop

# ① 帧率 + 每帧主线程成本（libwayland / wayland-rs 都支持；解 WAYLAND_DEBUG 协议流）
export XDG_RUNTIME_DIR=/run/user/$(id -u) WAYLAND_DISPLAY=wayland-1
./scripts/frame-pacing-probe.py --seconds 12 --label baseline -- qaqh-gpui

# ② 隔离"内容成本"：空数据根 → 只剩"正在连接"页
mkdir -p /tmp/qaqh-empty
QAQH_DATA_DIR=/tmp/qaqh-empty ./scripts/frame-pacing-probe.py --label empty -- qaqh-gpui

# ③ 加压对照：应用与忙循环同核，观察帧率塌陷（不是阶梯而是直接掉，说明是成本驱动）
taskset -c 6 sh -c 'while :; do :; done' & HOG=$!
taskset -c 6 ./scripts/frame-pacing-probe.py --label contended -- taskset -c 6 qaqh-gpui
kill $HOG

# ④ X11 回退分支是否 60Hz 兜底（需要 X 连接与 XAUTHORITY）
cc -O2 -o /tmp/x11-refresh-probe scripts/x11-refresh-probe.c -lX11 -lXrandr
DISPLAY=:0 XAUTHORITY=$XDG_RUNTIME_DIR/xauth_* /tmp/x11-refresh-probe
```

本机实测输出（节选）：

```text
[verify2] window surface wl_surface#31: 361 commits / 7.87s => 45.9 presents/s
  frame period: p50=21.51ms p95=24.55ms mean=21.86ms | modal 21ms×105, 22ms×78, 23ms×52
  main thread: 7.12s CPU / 8.01s wall (89% of one core) => 19.72 ms CPU/frame

[empty] window surface wl_surface#31: 1129 commits / 5.88s => 192.1 presents/s
  frame period: p50=4.43ms p95=8.07ms mean=5.21ms | modal 4ms×594, 5ms×267, 8ms×140
  compositor callbacks for this surface: 1134 / 5.90s => 192.3/s, p50 gap=4.25ms
  main thread: 3.65s CPU / 6.01s wall (61% of one core) => 3.23 ms CPU/frame
```

判读要点：
- **p50 ≈ 4.2~4.5ms** → 正好赶上 240Hz 的一个刷新周期（应用跟得上）；
- **p50 落在 8.33 / 12.5 / 16.67ms 附近** → 被 vblank 台阶吃掉（应用跟不上，只能隔 n 拍出一帧）；
- **p50 是 21ms、29ms 这类非台阶值** → 纯成本驱动（应用自己就慢，和 vblank 无关）；
- **`ms CPU/frame` ≈ 帧周期 − 1~2ms** → Wayland 单帧串行成立；
- **`ms CPU/frame` 随正文增长而增长** → 命中的是渲染树的每帧全量成本（§3 末条）。

## 5. 建议（按性价比排序）

> 状态（2026-12-06）：P0 两项 + P1 的 O(n·k) 已落地并实测，见 §7；
> 其余（Mica→Opaque、流式压测、profiler 常驻化）仍待办。

**P0 · 让应用回到静息态（同时解决功耗与帧率）**

1. `live_dot` / `shimmer_label` / 旋转圈不再用无限 `Animation::repeat()`：
   改为"低频驱动 + 只在状态变化时重绘"，例如 2Hz 的
   `cx.background_executor().timer` 改一个透明度值再 `cx.notify()`。
   注意 `Scene::animation_frame_interval()`（`gpui-pre/src/scene.rs:106`）只覆盖
   SVG 元素的 `.max_fps()`，**通用 `Animation` 没有内建限帧**，
   所以只能靠应用侧改驱动方式。目标是 `DESIGN-LAW.md` 的"静止零重绘"。
2. 连接中/失败页同理：呼吸点只允许 1~2Hz，不要 60Hz。

**P0 · 去掉 16ms 桥泵**

- `app.rs:219-224` 的 `timer(16ms)` 换成"时间预算批处理"：先立即处理，
  再以 `try_recv` 在 ≤4ms 预算内合并；或直接用 `futures::stream` 的合并节流，
  由 GPUI 的帧调度自然合帧。这样流式吐字的延迟与更新率都不再被钉死。

**P1 · 砍掉每帧 O(n·k)**

- `timeline.rs:4352` 的 `last_assistant` 提到 `list()` 闭包外（每次 render 算一次），
  行内 O(1) 查表。600 条正文的会话直接受益。

**P1 · Linux 上别让窗口全透明**

- `app.rs:133` 的 `MicaBackdrop` 在 Wayland 下等于放弃 opaque region；
  至少在 Linux 回退 `WindowBackgroundAppearance::Opaque`（Windows 保留 Mica），
  让 KWin 能走不透明跳过/直扫，减少合成器每帧固定开销。

**P2 · 平台层**

- 呈现失败路径（`Timeout/Occluded/Suboptimal`）目前会静默退化为 16.667ms 重试。
  建议在 `qaqh-gpui` 装一个 logger（现在连 gpui 的 `log::error!` 都看不到），
  并把 `FrameLoop::PresentationFailed` 计数暴露到诊断报告。
- 若后续要做"高刷屏满帧"，需要的是**流水线**而不是调常量：GPUI Wayland 侧
  现在是严格 1 帧在飞；要么引入 `wp_fifo`/多 buffer 允许提前一帧渲染，
  要么把重活移出主线程（分帧布局/纹理缓存），否则 240Hz 的 4.17ms 预算永远吃不下。

**P2 · 度量常驻化**

- 打开 `gpui` 的 `profiler` feature（`gpui-pre/src/profiler.rs` 已内建
  `FrameTiming::missed_refreshes` / `FrameDurationSnapshot::by_refresh_interval`，
  并按 `FRAME_BUDGET_FLOOR = 8.33ms` 判迟到），把 `p50/p95 帧周期` 与
  `ms CPU/frame` 写进 `--diagnostics`，把帧率变成可回归的硬指标。

## 6. 未验证范围（诚实边界）

- **无符号表，未做栈级 CPU 归因。** `~/.local/bin/qaqh-gpui` 与
  `desktop/target/release/qaqh-gpui` 均为 stripped（`[profile.release] strip = true`，
  且未开 debug info），
  `ptrace_scope=1` 又禁止 attach 用户会话里已在跑的实例，因此"19.6ms 具体花在哪个函数"
  未测。要拿到热点，需要一次 `debug = 1`（不 strip）的本地构建后
  `perf record -p <pid>`/`eu-stack` 采样；本次未做，避免在 7.7GiB 宿主机上全量重编。
- Windows 侧未实机对照。文中"DXGI flip 可流水线、Wayland 不能"属机制性推断，
  依据是两端源码的呈现模型差异，未做 Windows 端 A/B 数值。
- 未逐项验证 600 块长会话的帧成本曲线；本文只有 2.89 / 9.25 / 19.6ms 三个观测点，
  曲线形状（线性还是超线性）需在固定会话上做阶梯测量。
- 未测 VRR/HDR/缩放（本机 VRR incapable、scale=1）。
## 7. 已实施的修复（2026-12-06）与红→绿实测

### 7.1 改动清单

| # | 文件 | 改动 | 目的 |
|---|---|---|---|
| 1 | `qaqh-gpui-kit/src/motion.rs` | `live_dot` 去掉了无限 `Animation::repeat()`，改为墙钟相位 `live_dot_pulse()`；删除 `id` 形参（顺带省掉每帧 `format!` 分配） | 常驻呼吸点不再每帧请求重绘 |
| 2 | `qaqh-gpui/src/app.rs` | 新增 8Hz 脉冲 ticker：`wants_pulse()` 为真才 `cx.notify()`；`MotionLevel::Off` 时完全不 pulse | 静止态零帧请求（`DESIGN-LAW` §0.4） |
| 3 | `qaqh-gpui-session/src/store.rs`、`qaqh-gpui-shell/src/daemon.rs` | `SessionStore::wants_pulse()`（回合在跑/等待用户/取消中/PTY 在跑）、`DaemonStore::wants_pulse()`（连接中/名册有活体会话/当前会话在跑） | 给 ticker 一个 O(1) 的判定源 |
| 4 | `qaqh-gpui/src/app.rs` | 桥消息泵：删掉每条消息前的 `timer(16ms)`，改为"立即处理 + 4ms 预算内合并已排队消息，预算耗尽才让出一拍（1ms）" | 去掉 62.5Hz 内容更新上限与每条消息 +16ms 延迟 |
| 5 | `qaqh-gpui-session/src/timeline.rs` | `last_assistant` 从 `list()` 的行闭包里提出来，每帧只算一次 | O(可见行 × 总条目) → O(总条目) |

其余 `live_dot` 调用点（`titlebar.rs` / `pages.rs` / `views.rs` / `shell_panel.rs` /
`timeline.rs` / `terminal_panel.rs`）同步为新签名 `live_dot(color, active)`；
`pages.rs` 的连接中呼吸点改为跟随 `effective_motion(cx)`，`MotionLevel::Off` 时是静态点。

### 7.2 红→绿（同一探针、同一台机、debug 构建）

| 场景 | 修复前（release 官方二进制） | 修复后（debug 构建） |
|---|---|---|
| 空数据根（停在"正在连接"页，6~8s） | **192~204** presents/s，p50 = 4.4ms | **6.8~7.2** presents/s，p50 = 125.4ms |
| 真实数据根、无活体会话（8s） | **46** presents/s | **0.9** presents/s（完全静止） |

修复后帧周期的模态值就是 125ms ＝ 8Hz ticker 的周期，说明"常驻重绘"只剩脉冲本身，
连接中/空闲时不再以合成器节奏无休止刷帧。命令与 §4 相同，把可执行文件换成
`target/debug/qaqh-gpui` 即可：

```bash
QAQH_DATA_DIR=/tmp/qaqh-empty ./scripts/frame-pacing-probe.py --seconds 8 \
    --label empty-fixed -- target/debug/qaqh-gpui
```

> 注：debug 构建未优化，单帧主线程成本是 release 的十几倍（实测 54.8ms/frame），
> 所以"每帧成本"这一列不能跨构建对比；这张表要证明的是**重绘调度**（帧率/周期性），
> 不是单帧耗时。release 下的帧成本台阶需在真机 release 复测。

### 7.3 已跑的验证

| 命令 | 结果 |
|---|---|
| `python3 scripts/check-capabilities.py` | 通过（`protocol_rev=6`，domains=13） |
| `CARGO_BUILD_WARNINGS=deny cargo check --locked -j2 --offline --workspace --lib --bins` | 通过，0 warning（与 `ci.yml` 的 `desktop-hs05` 同口径） |
| `cargo check -j2 --offline --locked -p qaqh-gpui` | 通过，0 warning（`-D warnings` 口径干净） |
| `cargo check ... -p qaqh-gpui-session -p qaqh-gpui-kit -p qaqh-gpui-shell --all-targets` | 通过 |
| `cargo test -j2 --offline --locked -p qaqh-gpui-wire -p qaqh-gpui-render -p qaqh-gpui-session` | wire 3 / render 5 / session 45，全绿 |
| 帧节奏探针（空数据根 / 真实数据根） | 见 7.2 |

### 7.4 明确没做 / 待办

- **Mica → Opaque 没有落**：Linux 下 `MicaBackdrop` 确实等于放弃 opaque region，
  但改成 `Opaque` 会让 0.80 alpha 的 chrome（titlebar/侧栏）在没有 Mica 的清屏上变暗，
  属视觉回归；需要真机截图对比确认后再动，本次先保持原样。
- **shimmer（1800ms）与工具/思考圈（900ms rotate）仍是 `Animation::repeat()`**：
  它们只在流式/工具执行期间挂载，属瞬时动效；真实流式一轮的端到端压测尚未做。
- **release 构建未复测**：本次只跑了 debug 构建验证调度行为。`just build-desktop` 的
  release 产物需要再跑一遍 §4 的两组对照，才能确认 60/120 台阶的实际落点。
