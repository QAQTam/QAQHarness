# 评估报告：`gpui-ohos` 与 `gpui-mobile`（面向未来移动端渲染前端改造）

> **文档性质**：GPUI 平台层源码静态审计与风险评估报告（证据底座）。**后续状态更新（2026-12-31）**：所有者已拍板力推 GPUI 路线（鸿蒙 `gpui-ohos`、Android `gpui-mobile`，**Android 先行铺开**，鸿蒙上游适配由所有者本人负责），并已直接修订 [ADR-0106](../../docs/adr/0106-mobile-autonomous-rust-core-and-bindings.md) 为 **v2**（状态 `已采纳（未实施）`）。本报告 §1/§7 中“先做原生 MVP 壳再决定是否换 GPUI”的建议已被该拍板取代；§2–§5 的源码/依赖/权限/版本审计事实与 §7.1 测试项继续作为实施期红→绿验收门禁使用。
> **评估日期**：2026-12-31
> **验证方式**：通过 `git ls-remote` 锁定分支精确 commit SHA，下载 GitHub `codeload` 源码包在临时目录做静态审查（未写入仓库）；核对 crates.io API/包内归一化 `Cargo.toml` 与源码、Google/Maven 无关项、本机 `desktop/Cargo.lock` 与 `~/.cargo/registry` 中缓存的 `gpui 0.3.0`/`gpui-kit 1.2.0`/`gpui-component 1.2.0`/`gpui-base 1.2.0` 源码。**本轮未运行任何 `cargo`/`ohrs`/`hvigor`/`gradle` 编译或真机测试**。

---

## 1. 一句话结论与总体判断

**GPUI 在手机端“能跑、能做 GPU 渲染”，但目前生态尚未收敛成一个跨“鸿蒙 + Android”的稳定统一平台层；且未来即使切 GPUI，也主要是新写移动专用视图层，而不是把桌面 GPUI 前端搬上手机。**

- 好消息是：**ADR-0106 已经把移动端“大脑”与“渲染 UI”彻底解耦**。`qaqh-mobile-core` 被规定为纯 Rust、不依赖 `gpui`、不依赖 NAPI/UniFFI 宏、系统能力统一走 `PlatformBridge` trait。因此未来从 ArkUI/Compose 切换为 GPUI，**只替换宿主壳和视图层，M2 本机内核、文档处理管道、权限模型和内核测试全部保留复用，不会推倒重来**。
- 困难在于 GPUI 视图层本身的落地成本与不确定性：
  1. **Android 和鸿蒙要用两个不同组织维护的平台后端拼装**：Android（或 iOS）用 `itsbalamurali/gpui-mobile`，鸿蒙用 `ohos-rs/gpui-ohos`。它们今天的 `main` 恰好都锁在官方 `gpui = =0.3.0` 上，但宿主机制、插件桥、构建链完全不同，未来各自升级时可能像 `longbridge` 分叉一样漂走。
  2. **两者的 crates.io 发布包目前都不能直接用**（一个为占名空壳、一个版本依赖错配且全 beta），必须走 **git commit SHA 精确锁定或 fork/vendor**，这与 ADR-0106 §J 当前“crates.io 最新 stable `=x.y.z`”门禁冲突，届时需显式修 ADR 开受控例外。
  3. **三条产品级硬风险必须先真机闯关**：
     - **中文软键盘 IME**（拼音组合态、候选框跟随、Enter 发送/换行）在自绘 GPU UI 上始终是移动端最易翻车的部分；
     - **鸿蒙剪贴板读取 ACL 权限**：GPUI 自绘文本框读剪贴板要求 `ohos.permission.READ_PASTEBOARD` + **ACL 签名 Profile**（普通 ArkUI 原生输入框粘贴体验在此更省心，详见 §4.4）；
     - **鸿蒙桥接栈被迫转向 `ohos-rs`**：`gpui-ohos` 硬绑 `napi-ohos =1.2.0` + `ohrs` + `@ohos-rs/ability` 全家桶（`1.0.0-beta.9`），与 ADR-0106 为纯 ArkUI 方案选定的上游 `napi 3.18.0` 路线不同。

> **注（已被后续拍板取代的历史建议）**：以下“先做原生 MVP 再定 UI”的策略是报告初稿建议，所有者随后已拍板直接力推 GPUI 路线并要求 Android 先行、鸿蒙上游由 Owner 适配，**现行执行策略以 ADR-0106 v2 为准**；下文 §7.1 的测试项保留为验收门禁。

**推荐策略（原报告初稿建议，已被后续拍板取代）**：不要在没有真机 Spike 的情况下把首期 UI 押在 GPUI 上；也不必先把 ArkUI/Compose 精细 UI 全写完再等日后推翻——**采用“极简 MVP 原生壳 + 并行限时 GPUI 真机 Spike”策略**（见 §7），内核照常推进，Spike 结果出来后再决定 Phase 2 精细 UI 写在哪一层。

---

## 2. 先厘清名字：市面上有 4 个极易混淆的 `gpui-mobile` / `gpui-*` 包

| 包 / 仓库 | 精确版本 / 审计 commit | 真实性质（源码实证） | 能否与 QAQHarness 桌面 GPUI 兼容并用 |
|---|---|---|---|
| crates.io 上的 **`gpui-mobile 0.1.0`** | `0.1.0`（2026-03-03 发布） | **占名空壳包**！包内 `[dependencies]` **为 0**，`lib.rs` 只暴露 `momentum`（动量滚动），注释原文："This initial release **reserves the crate name** and exposes the platform-independent momentum scrolling"。当年 Zed `gpui` 尚未发布 crates.io，作者剥掉平台代码占位 | **绝对不能用**。执行 `cargo add gpui-mobile` 会拉到这个 0 依赖、无 GPUI 后端的空壳（也是 §J 新鲜度门禁只看版本号会漏掉的坑） |
| GitHub **`itsbalamurali/gpui-mobile`**（主评估对象 A） | `main` HEAD **`311927178ddaf611a997b2f0db39483d9f093350`**（2026-12-30 有提交） | 社区主力 **Android + iOS GPUI `Platform` 实现**（crate 名 `gpui-mobile`，lib 名 `gpui_mobile`），`gpui_renderer_wgpu` + `wgpu` 渲染。crates.io 上那个 `0.1.0` 不能代表它 | **有条件兼容（推荐作为 Android GPUI 后端候选）**：`main` 锁 `gpui = =0.3.0`（与桌面同源），但必须用 `git` + `rev` 精确锁 SHA，不能用 crates.io `0.1.0` |
| GitHub **`longbridge/gpui-mobile`**（crate 名 **`gpui-pre-mobile`**） | `main` **`7548ebc4b24f00494af9976af8852c7163ded9ce`**（2026-11-03 推送） | Longbridge 另一条实验线（58 星），crate 名 `gpui-pre-mobile`，lib 名仍是 `gpui_mobile` | **不选**：依赖 crate **`gpui-pre =0.3.10`**（注意包名就是 `gpui-pre`）+ `gpui-pre-wgpu =0.3.10` + `wgpu 30.0.1`，与桌面 `gpui 0.3.0` / `wgpu 31.0.1` **类型完全不同源**；README 明写“experimental... does not complete mobile IME composition, accessibility, or the mobile lifecycle hooks”；`offscreen` feature 强制消费者打 `[patch.crates-io]` vendored git 补丁 |
| GitHub **`ohos-rs/gpui-ohos`**（主评估对象 B） | `main` HEAD **`7bf286ddff725b796417e00bf6ef37660c4fdf12`**（2026-12-30 有提交） | OpenHarmony 的 GPUI `Platform` 后端（55 个 `.rs` 文件），`wgpu`（Vulkan/GLES）渲染。crates.io 最新为 **`0.0.1-beta.3`**（2026-12-08） | **有条件兼容（鸿蒙唯一活跃 GPUI 后端候选）**：git `main` 自 12-17 提交 `#32` 起锁 `gpui = =0.3.0`（与桌面同源）；但 **crates.io `0.0.1-beta.3` 依赖的是 `gpui-pre =0.3.12`**，与桌面 `gpui 0.3.0` **不兼容**，必须走 git SHA |

### 两个额外的名字陷阱（务必写进任何后续 ADR）

1. **`gpui-pre` 这个单词有两重含义，差一个字就是两套类型**：
   - 在 `gpui-kit 1.2.0` 和 `gpui-component 1.2.0` 的 `Cargo.toml` 里有一个 **feature 名**叫 `"gpui-pre"`，但它的定义是 `'gpui-pre': ['dep:gpui', ...]`——**开启的实际 crate 是 `gpui`（`=0.3.0`）**！这正是本仓桌面 `gpui-kit 1.2.0` 使用的路径。
   - 而 `longbridge/gpui-mobile`（以及 crates.io 旧版 `gpui-ohos beta.3`）依赖的是一个**独立 crate 包名 `gpui-pre`**（版本 `0.3.12`/`0.3.10`）。包名 `gpui-pre` 与包名 `gpui` 编译出的类型（`App`、`Window`、`Entity`、`Element`）在 Rust 中**完全不互通**。
   - 因此评估任何 GPUI 移动端组件库时，必须看它 `Cargo.toml` 依赖表的 `package = "..."` 字段，不能只看 feature 名或文档简写。
2. **顺带排除 `gpui-android` / crates.io `gpui_android 0.9.5`**（`namecallfilter/gpui-android`，Apache-2.0）：名字像，但它 README 明写“using the GPUI programming model and **native Android views**... implements a **subset** of GPUI 0.3.0. Some styles have no visible effect yet”，并要求 `gpui = { package = "gpui-android", ... }` 改名引入。它**不是 GPUI 渲染引擎**，与桌面 GPUI 视图无法通用，且属于给框架起别名的兼容映射壳，不纳入候选。

### 许可证核查（避免被 GitHub 徽标误导）

- GitHub API 对 `itsbalamurali/gpui-mobile` 和 `longbridge/gpui-mobile` 的自动识别结果都显示 `AGPL-3.0`，**但它们的 `Cargo.toml` 和 README 明确写的是三选一许可**：`GPL-3.0-or-later OR AGPL-3.0-or-later OR Apache-2.0`（根目录同时放有 `LICENSE-GPL`、`LICENSE-AGPL`、`LICENSE-APACHE`）。
- 因此**可以合法选择 `Apache-2.0` 条款使用**，与本仓 `core`/`github` workspace 的 `license = "MIT OR Apache-2.0"` 兼容。前提是分发包中保留 `LICENSE-APACHE` 与版权归属，并在 ADR 中明确记录“显式选用 Apache-2.0 分支”（不选 GPL/AGPL）。
- `gpui-ohos` 许可证为 `MIT OR Apache-2.0`（另有 `LICENSE-APACHE`/`LICENSE-MIT` 文件，README License 节写 Apache-2.0 or MIT），同样干净兼容。

---

## 3. 与 QAQHarness 桌面 GPUI 基线的同源性核对

### 3.1 本仓桌面端当前基线（取自 `desktop/Cargo.toml` 与 `desktop/Cargo.lock`）

- `desktop/Cargo.toml`：`gpui-kit = "=1.2.0"`（crates.io 2026-12-28 发布，`default-features` 开启），其注释与 lockfile 锁定：
  - **`gpui = "=0.3.0"`**（官方 `zed-industries/gpui` crates.io 发布包，2026-12-09 发布；不是 git 浮动依赖）；
  - `gpui-base = 1.2.0`、`gpui-component = 1.2.0`、`gpui-kit-assets = 1.2.0`；
  - `gpui_renderer_wgpu = 0.3.0`、`wgpu = 31.0.1`；
  - `gpui_macros` 来自 `package = "gpui-pre-macros"` 版本 `=0.3.16`（同 crate 版本体系）。
- **Zed 官方在 crates.io 上只发布了 `gpui` 核心与部分拆分平台/渲染器 crate**（例如桌面 lock 里有 `gpui_platform_ios 0.3.0`，因为 Zed 有官方 iOS 平台实现），**没有官方 `gpui_platform_android` 也没有 `gpui_platform_ohos`**（crates.io 查询两者均 404）。所以 Android 和鸿蒙必须用社区/第三方平台后端注入 `gpui::Application::with_platform(...)`。

### 3.2 三端 `gpui` / `wgpu` / 文字与渲染器对齐矩阵

| 项目 | 桌面当前（`desktop`） | 对象 A：`itsbalamurali/gpui-mobile`（git `main`） | 对象 B：`gpui-ohos`（git `main`） |
|---|---|---|---|
| 平台范围 | Windows / Linux / macOS（官方 crates 含 iOS crate） | **Android + iOS**（`[target]` 只有 `target_os = "ios"` 与 `"android"`，**零 `ohos` 支持**） | **OpenHarmony / HarmonyOS**（`MIN_API` 阶梯 `api-20` / `api-23` / `api-26`） |
| `gpui` 依赖 | crates.io `gpui = "=0.3.0"`（经 `gpui-kit`） | **`gpui = "=0.3.0"`**（`default-features = false`） | **`gpui = "=0.3.0"`**（`default-features = false`） |
| 渲染器 | `gpui_renderer_wgpu 0.3.0`（`wgpu 31.0.1`） | `gpui_renderer_wgpu = "=0.3.0"`（作为 `gpui_wgpu` 引用）+ **`wgpu 31.0.1`** | 自封装 `wgpu_renderer.rs` + **`wgpu 31.0.1`**（`features = ["std", "gles", "vulkan", "wgsl"]`，Vulkan 与 GLES 都编入运行时自选） |
| 文字系统 | GPUI 平台文字栈 | `gpui_wgpu` 的 `CosmicTextSystem`（lib.rs 说明双端默认），另有 `font-kit` feature 切 iOS CoreText `text_system.rs` | 自写 `text_system.rs`（1,323 行）+ `FontCatalog`，`cosmic-text 0.17.0` + `swash 0.2.10` + `harfrust 0.5.2`（`grid` 特性）+ `zed-font-kit 0.14.1-zed`（带 `source-fontconfig-dlopen`） |
| 与桌面 `gpui 0.3.0` 类型同源？ | 基准 | **是**（只要锁 `gpui = =0.3.0`） | **默认特性下是**（见下方 `fast` 警告） |
| `gpui-fast` 冲突 | 桌面 `gpui-kit 1.2.0` 可选 `gpui-fast = 0.1.25` | 不依赖 `gpui-fast`（走官方 `gpui` + `gpui_renderer_wgpu`） | `fast` feature 会 `extern crate gpui_fast as gpui` 并把 `pub use gpui::*` 切到 **`gpui-fast =0.1.23`**！ |

> **关键警告（`gpui-ohos` 的 `fast` feature 不可乱开）**：
> `gpui-ohos/src/gpui_ohos.rs` 写着 `#[cfg(feature = "fast")] extern crate gpui_fast as gpui;`。开启 `fast` 后，`gpui_ohos` re-export 的类型变成 `gpui-fast 0.1.23` 的类型；而桌面 `gpui-component 1.2.0` 若开 `gpui-fast` 锁定的是 `gpui-fast 0.1.25`（两者版本号不一致 → Rust 视为两套 crate 类型）。
> 而且 `gpui-ohos` 自带的 `tests/renderer` host 测试工程 `default = ["fast"]`（测试 Cargo.toml 里直接依赖 `gpui-fast = =0.1.23`），意味着**上游测试覆盖偏重 `fast` 渲染路径，默认非 `fast` 的官方 `gpui 0.3.0` 路径覆盖相对靠真机 example 手测**。
> **结论**：未来若与桌面 `gpui-kit` 共享代码，两端都应走**默认 `gpui 0.3.0` 路径（`gpui-ohos` 关闭 `fast`）**，并在 `Cargo.toml` 里对 `gpui` 精确锁 `=0.3.0`。

### 3.3 能不能直接复用桌面组件库（`gpui-component`）或桌面 `qaqh-gpui-*` 代码？

**不能指望整搬，只能少量抽取纯展示辅助代码。源码证据如下：**

1. **`gpui-component 1.2.0` / `gpui-base 1.2.0` 是超大型桌面组件与基础库，且零鸿蒙适配**：
   - 本地缓存源码规模：`gpui-component/src` **164,822 行**（262 个 `.rs`）；`gpui-base/src` **204,751 行**（244 个 `.rs`）。
   - feature 核验（避免误传）：`tree-sitter-*` 与 `syntect` **确实是 optional，不在默认 features 里**（默认只有 `['gpui-pre']`），所以默认不会拉 30 个 C 语法解析器——这一点是好的。
   - 但**非可选依赖**仍包括桌面/编辑器向库：`notify`（文件系统监听）、`lsp-types`（语言服务器协议类型）、`ropey`（文本 rope）、`gpui-base` 里的 `sys-locale`（平台 locale 读取）、`html5ever`/`markdown` 等。
   - 跨平台条件编译适配：在 `gpui-component/src` 全库搜索，`target_os = "android"` **仅 1 处**，`target_env = "ohos"` **为 0 处**；`gpui-base/src` 中 `android` 为 10 处，`ohos` 为 0 处。
   - **结论**：它们在 `aarch64-linux-android` 与 `aarch64-unknown-linux-ohos` 上**能否原样编译通过，本轮未验证**（受限于宿主内存未跑 cargo，静态看 `sys-locale`、`notify`、字体/系统菜单等路径存在编译或行为风险）。即使编过，它们面向桌面鼠标/键盘悬停/桌面小控件与代码编辑弹层设计，直接搬到手机触摸端 UX 会很差。
   - 另外，`itsbalamurali/gpui-mobile` 自带了面向触摸的组件集：`src/components/material`（**16,587 行**）+ `glass`（1,188 行）+ `shared`（950 行），风格偏 Material/Apple Glass，与桌面 `gpui-component` 是两套组件体系，不能混着用而不改 import。
2. **QAQHarness 桌面自有 GPUI UI（`desktop/crates/qaqh-gpui-*`）语义上就不属于本机自治手机**：
   - 代码规模：`qaqh-gpui-session` **50,487 行**、`qaqh-gpui-shell` **25,245 行**、`qaqh-gpui-kit` **6,072 行**、`qaqh-gpui` **2,429 行**、`qaqh-gpui-wire` **2,101 行**、`qaqh-gpui-render` **1,045 行**（合计约 **8.7 万行**）。
   - 依赖实证：`qaqh-gpui-session/Cargo.toml` 直接依赖 **`qaqh-github`**、`alacritty_terminal`（桌面终端模拟器）、**`qaqh-gpui-wire`**（连接远端 daemon 的 V3 客户端桥）和 `qaqh-protocol`。
   - 这与 ADR-0106 首期移动端“本机大脑、独立运行、不连 PC”的产品形态**根本不同源**。即便未来桌面和移动端都用 GPUI，手机视图也必须**围绕 `qaqh-mobile-core` 重写轻量界面**（顶多是把颜色 token、圆角规范、个别时间格式化/Markdown 辅助函数抽成共享小 crate），不可能把桌面 `qaqh-gpui-session` 搬过来跑。

---

## 4. `gpui-ohos`（`ohos-rs/gpui-ohos`）深度评估

### 4.1 实现范围与代码成熟度

- **仓库指标**：创建于 2026-09-22（约 3 个月前的新项目），约 15 stars，open issues 1；最近一次推送 **2026-12-30**（非常活跃）。近期主要提交集中在作者 `richerfu`（bus factor 约 1–2 人）。
- **代码规模**：`src/` **23,252 行**（55 个 `.rs`），其中 `src/ohos/window.rs` **5,245 行**、`platform.rs` **3,340 行**、`wgpu_renderer.rs` **1,996 行**、`text_system.rs` **1,323 行**、`touch_scroll.rs` **556 行**。多个文件超过本仓 1,000 行红线，如果作为 vendored 内部代码维护会触碰 HS 规则；作为外部 git 依赖则不受本仓文件行数门禁约束。
- **能力覆盖（较完整，明显面向鸿蒙真机打磨过）**：
  - 窗口、触摸 + 鼠标 + 拖拽 + 键盘快捷键（含 `Ctrl+Shift` 与系统 IME 抢键拦截处理 `registerWindowKeyPreImeInterceptor`）；
  - **触摸滚动真机适配**（`docs/touch-input.md` 详述）：用 ArkUI 系统 `Pan` 手势提供物理像素位移与速度、`LongPress` 相位供控件认领拖拽、未认领触点取消、长触停 fling、XComponent 帧回调按需注册/空闲 12 帧后注销，或用可选 `native-vsync`（NativeVSync）统一帧源；
  - 文字 IME、剪贴板、文件选择与访问、URL、系统通知、系统菜单（`MenuPlugin`）、窗口与屏幕状态插件；剪贴板读失败显式报错不回退伪造数据；
  - 无障碍：`accesskit_ohos`（包名 `accesskit_ohos_pre 0.0.2`，`api-20` feature，随 `api-23`/`api-26` 启用 API 23/24 无障碍特性）+ `ohos-accessibility-binding 0.2.1`；
  - 资产读取优化：`RawFileAssets` 直接读 HAP `resources/rawfile`（配 ArkTS 侧 `ResourcePlugin`），避免中间 FFI 缓冲拷贝；
  - **真机 GPU 兼容性实战痕迹**：提交记录有 `fix(ohos): omit VK_EXT_robustness2 on Huawei Maleoon Vulkan devices (#30)`——证明作者已经在华为自研 **Maleoon（马良）GPU** 上踩过 Vulkan 扩展坑并修了，但也反过来证明**华为不同机型 GPU 驱动差异是真实存在的，模拟器测绿不等于真机稳**。
- **测试与 CI（明显短板）**：
  - 优点：它**没有**在根 crate 上套 `#![cfg(target_env = "ohos")]` 来让宿主编出空壳，所有 `src/ohos/*.rs` 在宿主也能被编译检查；`src/ohos/fast/layers/tests.rs`（1,345 行）和 `dynamic_texture_tests.rs`（434 行）有 ~1.8k 行内部单元测试，另有一个独立 `tests/renderer` host harness（自带独立 `Cargo.lock` 和 `[workspace]`，默认开 `fast`）在宿主编译渲染管线模块跑测试。
  - 短板：仓库 `.github` 下**没有任何 CI workflow 文件（0 个）**——没有自动跑 `cargo test`、交叉编译或 HAP 构建的持续集成；真机能力主要靠 `example/`（示例逻辑约 1,557 行 Rust，演示窗口、文本输入、滚动、菜单、文件选择器、剪贴板、凭据、截屏、通知和生命周期）人工验证。

### 4.2 宿主与 ArkTS 集成模型（源码实证）

看 `example/ohos/entry/src/main/ets/`：

1. **`EntryAbility.ets` 继承的不是标准 `UIAbility`，而是 `NativeAbility`**（来自 ohpm 包 **`@ohos-rs/ability`**），并声明 `moduleName` 与 `bridgePlugins` 数组（示例注册了 9 个 `@ohos-rs/ability-plugin-*` 插件 HAR：`AppControl`、`Clipboard`、`Files`、`Menu`、`Notification`、`Permission`、`SystemState`、`Url`、`Window`）。
2. **`pages/Index.ets` 页面里放一个 ArkUI 组件 `DefaultXComponent({ moduleName: "gpui_demo" })`**，宽高 `100%` 铺满，GPUI 的渲染 surface 就跑在这个 XComponent 里（`gpui_ohos::current_platform(openharmony_app, false)` 接收 `OpenHarmonyApp`）。
   - 相对 Android 全屏 `NativeActivity` 的优点：因为入口是 ArkUI 页面里的 `XComponent`，理论上可以在它外围用 ArkUI 叠加少量原生系统组件（例如非全屏覆盖层、系统安全控件），但 GPUI 自身的 `Window`/多窗口模型仍以窗口 surface 为中心，实际混排自由度需在 Spike 中验证，不要默认它能像普通 View 一样随意塞进复杂 ArkUI 布局树而不踩焦点/IME 坑。
3. **构建链是 `ohrs` 而不是上游 `@napi-rs/cli`**：
   - `example/scripts/build-native.sh` 全文核心只有 4 步：
     ```sh
     ohrs build --arch arm64 "$@"
     mkdir -p ohos/entry/libs/arm64-v8a
     cp dist/arm64-v8a/libgpui_demo.so dist/arm64-v8a/libc++_shared.so ohos/entry/libs/arm64-v8a/
     sed -e '${/^$/d;}' dist/index.d.ts > ohos/entry/src/main/ets/types/libgpui_demo/Index.d.ts
     ```
   - `example/Cargo.toml` 显式依赖 `napi-ohos = "=1.2.0"`、`napi-derive-ohos = "=1.2.0"`、build-dependencies `napi-build-ohos = "=1.2.0"`，并用 `#[napi_derive_ohos::napi]` 导出函数（示例导出 `init`、`setCountShortcutPressed` 等）。
   - HAP 侧：`ohpm install --all` 后用 DevEco 或 `signingConfigs` 配好签名跑 `hvigorw assembleHap` 产出签名 HAP。
   - **`.so` 代码签名核查点**：它的官方脚本用 `ohrs` 构建 `.so` 后靠 HAP 整体 `hvigor` 签名，脚本本身没有像上游 `@napi-rs/cli` 那样显式注入 `.codesign` fs-verity 段（是否能被目标真机加载取决于设备安全策略/签名类型）。这必须在 Phase 0 用真实目标设备验证一次，不能想当然。

### 4.3 对 ADR-0106 桥接选型与版本门禁的冲击

1. **NAPI 绑定家族冲突（必须在架构上二选一统一）**：
   - ADR-0106 当前为 ArkUI 方案选的是上游 `napi 3.18.0`（`qaqh-mobile-napi`）。
   - `gpui-ohos` 强依赖 **`napi-ohos = =1.2.0` + `napi-derive-ohos = =1.2.0`**。
   - 如果未来在鸿蒙采用 GPUI：**同一个 `.so` 里绝对不能混用上游 `napi` 与 `napi-ohos` 两套 `#[napi]` 宏**（两套过程宏生成的 NAPI 模块注册入口/符号与模块初始化环境会冲突，且 `napi_env`/`napi_value` 不能跨两套实现混传）。
   - 干净做法（若未来走 GPUI）：把鸿蒙产物做成**一个 GPUI 宿主 `cdylib`**，`qaqh-mobile-core` 以 **纯 Rust `path` 依赖**链接进它内部（同进程 Rust 函数/通道调用，UI 事件根本不过 NAPI！），只有 `gpui-ohos`/`openharmony-ability` 需要的平台桥 NAPI 导出由这一个 crate 统一用 `napi-ohos` 导出。这样**不需要 `qaqh-mobile-napi` 那个每方法一层 NAPI 包装的中间层**，业务代码完全在 Rust 内闭环。ADR-0106 的 `napi 3.18.0` 选型只需在“纯 ArkUI 路线”语境下理解，未来换 GPUI 时随专项 ADR 替换鸿蒙宿主绑定 crate 即可。
2. **`beta` 依赖家族与 `rc == stable` 的直接冲突**：
   - `gpui-ohos` 自身版本号是 `0.0.1-beta.3`（`main` 上 `Cargo.toml` 版本仍是它），crates.io 上没有 stable。
   - `Cargo.toml` 非可选 Rust 依赖里有 **`openharmony-ability = 1.0.0-beta.9`** 加 **9 个非音频 `openharmony-ability-plugin-*` 包**（`menu`、`notification`、`resource`、`system-state`、`app-control`、`clipboard`、`files`、`url`、`window`），全部是 **`1.0.0-beta.*`**（`audio` 插件为 optional）；另有 `accesskit_ohos` 包名带 `_pre`（`accesskit_ohos_pre 0.0.2`）。
   - ohpm 侧示例依赖 **`@ohos-rs/ability: 1.0.0-beta.9` + 9 个 `@ohos-rs/ability-plugin-*: 1.0.0-beta.9`**（10 个 ohpm beta 包）。注意根目录 `example/ohos/oh-package-lock.json5` 只锁了 `@ohos/hypium`/`@ohos/hamock`（devDependencies），`entry/oh-package.json5` 的依赖在 `entry/oh-package-lock.json5`（若未提交子 lockfile 则 ohpm 侧要靠精确版本号+integrity 锁定，CI 必须检查）。
   - 这些 **`beta` 版本直接违反 ADR-0106 §J“严禁 `-beta`/`-rc`”规则**。若未来选它，只有两条合规出路：
     - (a) 新 ADR 明确给 `gpui-ohos` + `openharmony-ability*` 家族**开一个有版本号精确锁定清单的临时豁免**（标注清理条件：上游发布 `1.0.0` stable 后切回 stable），git 依赖用完整 40 位 commit SHA 锁死；或
     - (b) **fork 到 QAQHarness 组织或 vendor 进仓库固定目录**作为一方源码维护（这样才能自主删不需要的插件依赖、收编超千行大文件并纳入自己的 CI 门禁）。
     按用户“最新版库、不引老库”的强诉求，**fork 固定快照 + 定期跟随上游 merge** 往往比长期背着散装的 git SHA 依赖更好控（尤其是上游没有 CI、自己仓库有 CI 的情况下）。

### 4.4 权限、上架审核与系统交互风险（选 GPUI 鸿蒙最重要的产品风险）

`gpui-ohos` README 和 `example/README.md` 明确写出以下系统权限硬要求：

1. **剪贴板读取 `ohos.permission.READ_PASTEBOARD`（P0 风险）**：
   - 原文：“Clipboard reads require `ohos.permission.READ_PASTEBOARD` in the module manifest, **a signing profile whose ACL grants it**, and runtime permission.”
   - 示例 `module.json5` 已声明该权限，文档强调“Clipboard buttons explicitly request read permission and report denial **without continuing with an own-write fallback**”（即没有权限就明确拒绝读，不会偷偷用缓存兜底——安全上诚实，但用户体验上就是粘贴功能不可用）。
   - **为什么对聊天/文档类 App 致命**：AI 助手的核心交互就是“复制一段文字/代码进输入框”。鸿蒙为保护隐私把应用直接读剪贴板列为 ACL 受限权限（防止静默偷读用户复制的密码/验证码），调试证书可以在 DevEco 手动配 ACL，但**正式上架分发给普通用户时，`READ_PASTEBOARD` ACL 是否容易获批取决于开发者资质与使用场景审核**。而 ArkUI 原生 `TextInput`/`TextArea` 自带系统级粘贴菜单/安全粘贴交互，一般不要求开发者应用去申请这个 ACL。
   - **若未来选 GPUI 的替代缓冲**：必须在 GPUI 输入框旁或长按位置嵌入鸿蒙原生安全 `PasteButton`（或验证 `DefaultXComponent` 下叠 ArkUI `PasteButton` 的命中/位置同步），用户点一次 `PasteButton` 由系统授权临时读取。这增加了 GPUI 与 ArkUI 混合布局的复杂度。**这是决定能否切 GPUI 的必须提前验证项（先用真实 AGC 账号确认 ACL 政策，再做方案）。**
2. **持久文件访问 `ohos.permission.FILE_ACCESS_PERSIST` 与窗口透明权限**：
   - README 指出 `PlatformOptions.persist_file_access: true` 需要 `FILE_ACCESS_PERSIST`，透明主窗口可能需要 `SET_WINDOW_TRANSPARENT`。首期默认 `persist_file_access: false`（按 ADR-0106 导入即拷沙箱即可规避），主窗口不透明，可避免这两个权限。
3. **API 层级与 `musl` `dlopen` 强约束**：
   - README 专门警告：OpenHarmony 的 `musl` 动态加载器在 `dlopen` 时会**立即解析未定义符号（eager binding）**，所以编译的 feature tier 的 `MIN_API` 必须与 HAP 的 `compatibleSdkVersion` 严格一致，绝不能把高 tier 编出的 `.so` 装进低 `compatibleSdkVersion` 的包里。
   - `api-26` tier 对应表格写的字符串是 **`compatibleSdkVersion: "26.0.0"`**（`targetSdkVersion: "26.0.0"`），示例 `modelVersion` 为 `"6.0.0"`（满足本机 CLT hvigor `>= 6.0.0` 规则）。这旁证了 API 26 字符串版本格式是 `"26.0.0"` 形式（不是旧版 `'6.1.1(24)'` 括号写法）；本机 SDK `platformVersion` 是 `26.0.1`，两者搭配需在 Phase 0 用本机 `hvigorw` 实跑一次确认。
4. **IME 已知边界（官方 README 自述）**：
   - “Native IME configuration does not expose autocorrection, capitalization, or suggestion controls”——不支持向系统输入法暴露自动纠错/首字母大写/候选建议配置；
   - 未映射到的硬件键键码回退为 US 美式键盘布局；
   - `ime-consume-key-events` 特性文档明确警告：“Leave this off for normal text input. Some IMEs suppress both the hardware Enter event and the confirm callback when enabled.”——开启后某些输入法会同时吞掉 Enter 事件和确认回调。**默认必须保持关闭**，且要在小艺输入法/搜狗/百度上实测中文候选上屏与 Enter 发送。

### 4.5 运行时与线程/内存开销

`docs/ohos-performance.md` 披露了它的调度器实现：

- `OhosDispatcher` 复用 **2–8 个基础 worker**，队列工作停滞 10ms 且系统调度状态显示容量不足时扩线程，**硬上限 64 个存活 worker**（空闲 1 秒回收额外线程）；有独立 realtime 线程和 1 个定时器线程，UI 线程每轮最多处理 64 个任务或 2ms。
- 内部异步执行器基于 **`smol 2.0`**（其 `Cargo.toml` 依赖 `smol = 2.0`），而 ADR-0106 的 `qaqh-mobile-core` / `qaqh-llm` 跑在 **`tokio` multi-thread runtime** 上。
- **风险评估**：手机端同时存在“GPUI `smol`/worker 线程池（极端可涨到数十线程）+ tokio 多线程运行时（默认 worker 数 = CPU 核数）+ SQLite/文档解析线程”，线程栈虚拟内存与调度开销不小；虽然 `gpui-ohos` 空闲帧回调会注销（OnDemand），但流式输出 + 列表滚动时如何限制 worker 扩张、避免跨 executor 阻塞 UI 线程（前端任务只允许 spawn 到 tokio 并回投结果，禁止在 GPUI 前台 UI 任务里阻塞等 tokio），必须在 Spike 中实测线程峰值和 RSS。

---

## 5. `itsbalamurali/gpui-mobile`（对象 A）深度评估

### 5.1 实现范围与社区活跃度

- **仓库指标**：创建于 2026-03-03，**663 stars**（社区关注度明显高于 `gpui-ohos` 与 `longbridge` 同名项目），`main` 最近提交在 **2026-12-30**，合并了多名外部贡献者的 PR（最近记录含 `#111` 软键盘就绪后弹出、`#113` 输入聚焦开关软键盘、`#124` iOS 窗口启动回调、`#125` Android 双指捏合 `Pinch` 手势、`#129` 加载系统符号字体）——说明仍在高频修补真实手机交互细节，尚未进入稳定冻结期。
- **代码规模与结构**：
  - `src/` 共 **52,274 行**（175 个 `.rs` 文件），`todo!()`/`unimplemented!()` 宏为 0；`crate-type = ["staticlib", "cdylib", "rlib"]`（`rlib` 可直接被我们的应用 `cdylib` crate 静态链接）。
  - 结构分为 4 块：`android/`（窗口/JNI/platform，`window.rs` 2,598 行、`jni.rs` 2,296 行、`platform.rs` 1,848 行，多个文件超本仓千行红线）、`ios/`、`components/`（Material 16,587 行 + Glass 1,188 行 + shared 950 行）、`packages/`（30 个插件模块）。
- **平台后端**：Android `ANativeWindow` + `gpui_wgpu`（Vulkan 优先，GL ES 3.0 兜底），最低 API 26（README 平台表）；iOS `UIWindow`/`CAMetalLayer` + Metal，最低 iOS 13.0。
- **上游 CI 与测试实情（`ci.yml` 已读）**：
  - Host（macOS Apple Silicon）：`cargo check --all-targets`、`cargo test --lib`、`cargo fmt --all -- --check`，以及 **`cargo clippy --all-targets -- -D warnings || true`**（**clippy 失败不会红**——以 `|| true` 放行，不符合本仓 `CARGO_BUILD_WARNINGS=deny` 与 fail-closed CI 纪律）。
  - iOS：只做 **`cargo check --target ...`**（不跑 Xcode 编译/模拟器启动）。
  - Android：一个 job 做 `cargo check`，另一个 job 用 `cargo ndk` 编 `.so` 并跑 `./gradlew assembleDebug` 出 debug APK；**没有任何模拟器/真机 instrumentation 或 UI 自动化测试步骤**（无 `adb` / emulator 启动测试）。
  - README 平台表明确写：Android `arm64` ✅（真机 Motorola Edge 50 Pro 截图 + demo.mp4），**`armv7/x86_64 ⚠️ Untested`**（上游自己标注 `x86_64` 未测试！这与我们 ADR-0106 打算用 x86_64 模拟器跑测试的计划有冲突，选 GPUI 则模拟器支持需自己先验证）。

### 5.2 必须知道的“坑”与半成品区域

1. **crates.io `0.1.0` 是空壳，仓库又不提交 `Cargo.lock`**：
   - 只能 `gpui-mobile = { git = "https://github.com/itsbalamurali/gpui-mobile", rev = "<40位SHA>" }`（或 fork/vendor）。库的 `Cargo.lock` 不在版本库中（tarball 内无根 `Cargo.lock`），消费方必须提交自己的 `Cargo.lock` 把 `jni`、`ndk`、`wgpu`、`cosmic-text` 等传递版本全部锁死（否则每次 fresh build 传递依赖会漂）。
2. **默认 features 全开 30 个插件（含 `webview`）——必须关默认特性**：
   - 其 `Cargo.toml` 的 `default` 数组包含 `webview`、`maps`、`camera`、`location`、`contacts`、`microphone`、`audio`、`video_player`、`media_session`、`in_app_review` 等 30 项（`src/packages/mod.rs` 确实按 `#[cfg(feature = ...)]` 门控模块，所以关默认能减掉编译体积）。
   - **`webview` 默认开启与 ADR-0046（无 WebView 原生可视化）冲突**：插件本身是在原生 View 层嵌 WebView 的桥（见 `GpuiPlatformView`），如果模型/聊天 UI 不启用这个 feature 就不用它，但必须显式 `default-features = false` 并配白名单，防止默认带进 WebView 及一堆不需要的权限/声明。
3. **`packages/` 插件存在不少未做完的桩（不要被 0 个 `todo!()` 宏骗了）**：
   - 代码用**普通注释 TODO 和返回 `Err("... not supported")`** 代替 `todo!()` 宏。实测扫描 `src/` 有 **48 行**这类 `not supported`/`TODO` 记录，集中包括：
     - `src/packages/maps/`（`android.rs`/`ios.rs`）：`setCenter`、缩放级别、地图类型、添加/移除标记点全是 `// TODO` 注释占位，注释写 `when Maps SDK is integrated`（地图 SDK 尚未集成）；
     - `audio/mod.rs`：18 处 `"Audio not supported on this platform"` 分支；`video_player` 多处 `Err("not supported")`；`shared_preferences/mod.rs` 5 处 `Err("Not supported")`；`location/mod.rs` 非平台分支 `Location not supported`；`webview/ios.rs` 注释 `TODO: Store a reference to the WKWebView for runtime JS evaluation`（iOS WebView JS 求值未闭环）。
   - 仓库根有 **`TODO.md`** 和 **`PACKAGES-TO-IMPL.md`**（其 `PACKAGES-TO-IMPL.md` 读起来还是给 AI/贡献者的任务说明草稿，引用 Flutter `pub.dev` 包逐批仿写）。`TODO.md` 自列未完成项：无障碍辅助技术（读屏/语音控制体验）、深链、内置路由/导航方案、Maps、应用内购买、资产管理、Google Fonts，以及：
     - “**Update the text inputs with all the functionality from** `zed/crates/gpui/examples/input.rs`”（文本输入框功能尚未对齐 Zed 官方完整示例）；
     - “**Use the new Component View System from GPUI once its merged and rewrite the UI and packages using the new system**”（上游 Zed PR `51030` 的新组件视图系统合并后还要重写一遍组件与 packages）；
     - “Texture-based composition mode (future)”。
   - **结论**：`gpui-mobile` 的底层 `Platform`/`Window`/GPU/IME 是认真实现的，但它的 `components/` 和 `packages/` 更像一个**快速演进中的移动脚手架而非稳定 UI 组件库**。如果我们用它，应当**只用它的平台后端层 + 少量经过验证的基础控件，不依赖它的 30 个 `packages` 插件**。
4. **宿主模型：全屏 `NativeActivity`，不是能塞进 Compose 页面的局部组件**：
   - Android 入口 Activity 继承链：`GpuiActivity`（带 SplashScreen/深链/音量键/媒体键处理）→ `GpuiInputActivity`（带 IME）→ **`android.app.NativeActivity`**。
   - 窗口生命周期（`src/lib.rs` 注释说明得很清楚）：Android 上**不能在启动时直接 `cx.open_window`**，必须等系统发 `MainEvent::InitWindow`（native surface 就绪）后才在 `Application::run` 回调里开窗，整个 `Application` 生命周期由 Android native 事件循环持有。意味着 surface 销毁/重建（切后台、旋转、锁屏）与 GPUI 窗口句柄的映射是核心脆弱点。
   - `GpuiPlatformView.java` 的机制是把原生 Android `View`（如 WebView/相机）放进一个覆盖在 `NativeActivity` 内容区之上的根 `FrameLayout`，由 GPUI 通过 JNI 告诉它绝对位置和可见性——方向是“GPUI 上面盖原生 View”，**反过来“在现有 Kotlin/Compose 页面里嵌一小块 GPUI”不受其架构原生支持**。
   - 选它就意味着 **Android 端 Compose 界面整体退场**：Kotlin 退到只写 Java/Activity 生命周期壳（和必要的系统能力桥），Android 上不能既保留现在的大部分 Compose 页面又顺便用上 `gpui-mobile`。
5. **Java 源码与 JNI 接入的工程摩擦（CI  reproducibility 风险）**：
   - README 要求把 crate 里的 `src/android/java` 以及每个启用插件目录下的 `src/packages/<name>/java` **手工添加进 App 的 `android { sourceSets { main { java.directories.add(...) } } }`**，且清单 `meta-data android.app.lib_name` 要配对。
   - 用 git 依赖时，crate 源文件位于 Cargo 的 `$CARGO_HOME/git/checkouts/...` 哈希子目录下，路径跨机器/CI 缓存会变化，手写相对路径很容易在 CI 上断。必须用我们自己的构建脚本把需要的固定 Java 源集**拷到项目内固定生成目录**（或直接 vendor 这十几个 Java 文件进我们的 `android/` 源集并定期与上游 SHA 对账），并补齐 Java 文件 import 的 AndroidX 依赖（例如 `GpuiActivity.java` import 了 `androidx.core.splashscreen.SplashScreen`；媒体控制涉及 `MediaSessionCompat` 等——具体清单以 Phase 0 Gradle 编译实际报错补齐并固定版本，全部过最新 stable 门禁）。

### 5.3 IME 与无障碍的实证状态

- **中文多阶段 IME 组合输入是实现了的**（这一点比 `longbridge` fork 强）：
  - `GpuiInputActivity.java`（315 行）内定义私有内部类 **`InputProxy extends EditText`** 作为输入代理，覆写了 `setComposingText`、`finishComposingText`、`commitText`、`deleteSurroundingText`、`deleteSurroundingTextInCodePoints` 和 Enter 换行处理，通过 `private static native void nativeIme(long session, int kind, String text, int start, int end)` 传回 Rust。
  - 但是提交记录显示 **12 月 21 日还在修“input proxy ready 之后才弹软键盘”的焦点时序问题**，`TODO.md` 又写明还要对齐 Zed 完整 `input.rs` 输入框功能——因此**组合态光标/选区位置、候选词窗跟随、联想词上屏、三方输入法差异仍属于活跃施工区**，必须真机测，不能只看“支持 IME”四个字。
- **Android 无障碍**：接入 `accesskit_android = =0.7.5`（`embedded-dex` feature，把 Java dex 字节码嵌进 Rust 资产里运行——跨平台 dex 嵌入机制，打包和 ProGuard/R8 混淆规则要注意不要被 release `minifyEnabled` 剥掉！`app/build.gradle.kts` 当前 release 开着 `isMinifyEnabled = true`，需配 keep 规则），通过 Java `gpuiA11yHost()` View 与 `AccessibilityManager` 监听在无障碍客户端连接时才构建树（平时零开销，设计合理）。iOS 侧无障碍在 `TODO.md` 里仍列为待完善项（我们主要做鸿蒙+Android，影响有限）。

### 5.4 字体与包体积注意点

- `gpui-ohos` 源码包内**无内嵌 `.ttf`/`.otf` 字体文件**（0 MB 字体），依赖系统字体目录或应用 `rawfile` 字体资源（配合 `RawFileAssets`）；我们已有 Cascadia Mono 字体资产可经 `FontCatalog`/rawfile 注册，中英文回退需真机核对。
- `itsbalamurali/gpui-mobile` 核心 crate `src/` 也未内嵌字体，但它的 **example 在 Android `assets/fonts/` 里放了一个 `10.1 MB` 的 `NotoColorEmoji.ttf`** 来保证彩色 emoji 显示（近期提交也在改加载系统符号/emoji 字体）。
  - 若我们不打包字体而指望系统字体路径：部分 Android 机型 emoji 字体格式（CBDT/CBLC 或 COLRv1）或系统字体访问权限可能导致 emoji 显示为方框/黑白；
  - 若照搬打包 `NotoColorEmoji.ttf`：**安装包仅 emoji 字体就 +10.1 MB**（未压缩存储 `noCompress` 时体积膨胀更直观，CBDT 字体通常压缩比也有限）。这必须计入 GPUI 方案与原生 Compose/ArkUI（系统直接处理 emoji）之间的包体积对比。

---

## 6. 如果未来渲染前端全面切 GPUI：目标架构长什么样？

如果未来所有者拍板“鸿蒙 + Android 都用 GPUI 做渲染，不再写 ArkUI/Compose 业务页面”，**干净的落地架构不是把两套平台插件体系揉在一起，而是下面这种四层结构**：

```text
┌─────────────────────────────────────────────────────────────┐
│  qaqh-mobile-ui-gpui（新写、两端共享的纯 Rust GPUI 视图层）     │
│  - 只用 gpui = "=0.3.0" 的公开 API（外加经验证可跨平台的小组件） │
│  - 订阅 qaqh-mobile-core 的同进程强类型视图流 / 发送 Rust 命令   │
│  - 不碰 NAPI/UniFFI，不直接调任何一方平台的插件包 API           │
└──────────────────────────────┬──────────────────────────────┘
                               │ 纯 Rust 同进程调用（无序列化！）
┌──────────────────────────────▼──────────────────────────────┐
│  qaqh-mobile-core（ADR-0106 已定的纯 Rust 本机大脑，零改动）    │
│  - 会话循环 / 文档处理 / 工具运行时 / 权限裁决 / SQLite / Blob  │
│  - 定义 PlatformBridge trait（文件、权限、分享、通知、安全存储） │
└──────────────┬───────────────────────────────┬──────────────┘
               │ Rust path 内链                │ Rust path 内链
┌──────────────▼─────────────────┐  ┌──────────▼───────────────────┐
│ 鸿蒙宿主 crate（单个 cdylib）    │  │ Android 宿主 crate（cdylib）  │
│ - gpui-ohos（git pin，关 fast） │  │ - itsbalamurali/gpui-mobile   │
│ - NAPI 宏统一只用 napi-ohos 1.2 │  │   （git pin，default-features│
│   导出极少量生命周期入口（或零   │  │    = false，按需精挑 feature）│
│   业务 NAPI，全走 Rust）        │  │ - android-activity 0.6 / jni │
│ - ArkTS：NativeAbility +       │  │ - Java：GpuiInputActivity +  │
│   DefaultXComponent + GPUI     │  │   少量 PlatformBridge Java   │
│   必需的 Resource 等桥插件      │  │   辅助类（SAF/Keystore/分享） │
└────────────────────────────────┘  └──────────────────────────────┘
```

### 保证两端共享同一套 GPUI 视图代码的 4 条铁律（未来专项 ADR 应照此写）

1. **共享视图层只依赖 `gpui = "=0.3.0"`，不分别依赖两个宿主 crate 的同名类型**：
   - 虽然 `itsbalamurali` 的 lib 叫 `gpui_mobile`、`gpui-ohos` 的 lib 叫 `gpui_ohos`，但两者内部都 `pub use gpui::*`（官方 `gpui 0.3.0`）。共享 UI crate 直接声明 `gpui = { version = "=0.3.0", default-features = false }`，两端宿主 crate 在 `Cargo.lock` 中解析到**同一个** `gpui 0.3.0` 包实例，类型完全一致。
   - 只有平台初始化（`current_platform`）在各自宿主入口调用，视图组件全部写 `use gpui::...`。
2. **系统能力严禁直接调 `gpui-mobile::packages::*` 或 `gpui-ohos` 的插件客户端 API**：
   - 否则 Android 走一套 `packages/location|file_selector` 逻辑、鸿蒙走另一套 `openharmony-ability-plugin-*` 逻辑，两端权限行为和失败模式立刻分叉（`packages` 里还有大量 `Err("not supported")` 桩）。
   - 正确做法：所有系统能力统一在 `qaqh-mobile-core` 的 `PlatformBridge` 接口后实现——Android 在 Java/Kotlin 桥里用 SAF/Keystore/系统 Intent，鸿蒙在 ArkTS 桥里用 Picker/Asset Store/系统 Want。这样第 21 条 R0–R3 移动权限审批矩阵在两种 UI 下**一行不改**。
   - 鸿蒙侧**仍需保留 `gpui-ohos` 平台内部硬依赖和必需注册的桥插件**（例如字体/资产读取的 `ResourcePlugin`、窗口/系统状态等 `OhosPlatform` 内部查询的插件；未注册部分插件时 `gpui-ohos` 部分功能如剪贴板缓存会 `warn` 降级而非崩溃）。所以鸿蒙 ArkTS 壳里 `@ohos-rs/ability` 与少量必需插件 HAR 省不掉，但**业务自定义系统功能**应该放在我们自己的桥函数里，避免被 `@ohos-rs` 插件 beta 生命周期绑死。
3. **文本与输入体验不能假设两端度量一致**：
   - Android（`gpui-mobile`）用 `gpui_wgpu` `CosmicTextSystem`；鸿蒙（`gpui-ohos`）用自研 `text_system.rs`（`cosmic-text 0.17` + `harfrust` + `FontCatalog`）——**两套文字排版器对同一行中文/英文/emoji 的行高和换行位置可能有亚像素到整行的差异**。UI 代码必须用 GPUI 布局测量结果自适应高度，严禁按桌面固定像素高度写死文本容器。
   - 中文输入法组合态展示、候选窗锚点、Enter 行为必须抽象进 Spike 验收项逐端验证。
4. **本仓 `qaqh-mobile-core` 现在就该做的一个零成本保护**（与 UI 选型无关）：
   - 视图 DTO 和富文本内容保持**纯 Rust 结构化数据**（标题、段落、行内样式、代码块、表格、工具调用卡、审批卡的结构化 AST），由 `qaqh-mobile-core` 统一把 Markdown/文档解析成结构块；
   - 无论后面用 ArkUI 原生组件、Compose `Text` 还是 GPUI `div().child(Text)` 去画这些块，**核心的解析、状态管理、分页和权限逻辑都不重写**，UI 只换最后那一层控件映射（几百到一两千行视图代码，而非上万行）。

---

## 7. 决策建议：现在换 GPUI，还是先做内核、后定前端？

给两个现实选项，利弊摊开：

### 选项 A（推荐）：首期按 ADR-0106 做内核 + 极简原生 MVP 壳，同时并行一个限时 GPUI 真机 Spike

- **怎么做**：
  1. `qaqh-mobile-core`（文档、工具、权限、模型网关、存储）按 ADR-0106 全速开发，内核 Rust 测试拉满——这部分在任何 UI 路线下都不浪费。
  2. UI 第一期只做**能用但不精修的极简 MVP 壳**（列表 + 输入框 + 流式文本 + 简单代码块 + 审批按钮 + 文档导入按钮），**不在此时自研大型 ArkUI Markdown 排版引擎或复杂动画组件库**。
  3. 抽出 2–4 个聚焦工作日（在内存充足的构建机/CI 或有真机的环境）做下面 §7.1 的 **GPUI 双端真机 Spike**。
  4. 按 Spike 结果做一次性决断：
     - **Spike 全过**：Phase 2 正式 UI **直接写共享的 `qaqh-mobile-ui-gpui`**，极简原生壳一次性废弃（只写一遍精细 UI），同步另立 ADR 修订 ADR-0106 §C/§D 和 §J（git SHA pin + 鸿蒙 beta 家族豁免/vendor 策略），Android 宿主改为 `GpuiInputActivity`（或 fork 支持内嵌），鸿蒙改为 `NativeAbility` + `DefaultXComponent`；
     - **Spike 卡死（如中文 IME 不过关、剪贴板 ACL 走不通、或 `gpui-base` 编译/体积不可接受）**：及时止损，按 ADR-0106 原方案把 ArkUI/Compose 原生体验打磨到位——因为前期只写了极简壳且核心视图模型是纯 Rust AST，沉没成本很小。
- **为什么推荐**：你既然说“未来可能需要连同渲染前端改动”，最大的成本就是**把两套原生 UI 都精修完再推翻**；用“极简 MVP 壳 + 提前 Spike 拍板”把返工窗口压到最小，同时不拿未经验证的 GPUI beta 生态去赌首期交付。

### 选项 B：现在立即拍板移动端全面 GPUI（原生 UI 只做系统宿主壳）

- 适合情况：团队把“桌面/移动统一 Rust GPUI 技术栈、同一份界面代码未来跨桌面与手机”看得比首期 2–4 周交付和上架审核稳妥性更重。
- 必须接受的前提（写进新 ADR）：
  - 修订 ADR-0106 §C/§D：废弃 ArkUI/Compose 业务 UI 路线（`qaqh-mobile-napi` 和 `qaqh-mobile-ffi` 不再承担业务方法逐接口桥接，改为极薄平台宿主内链 Rust 内核）；
  - 修订 ADR-0106 §J：允许 **git 40 位 commit SHA 锁定（或 vendored/fork）** `gpui-ohos` 与 `itsbalamurali/gpui-mobile`，并给 `gpui-ohos` 及 `openharmony-ability*` / `@ohos-rs/ability*` 的 `1.0.0-beta.*` 家族开**带明确退出条件**（上游发布 `1.0.0` stable 后切换）的版本豁免；
  - 承认首期要花额外时间解决中文 IME 细节、Android Java 源集/ProGuard 打包、鸿蒙剪贴板 ACL 或 `PasteButton` 混合叠加；
  - **仍然强烈建议**：即便选 B，也**先跑完 §7.1 Spike 的第 1–5 项硬关再大规模写界面代码**（也就是把 Spike 当成 Phase 0 的组成部分，红灯就停下重新拍板，不硬扛）。

### 不建议的做法

- 不建议选 `longbridge/gpui-mobile`（`gpui-pre-mobile`）或 crates.io 的 `gpui-mobile 0.1.0` / `gpui-ohos 0.0.1-beta.3` 直接加到 `Cargo.toml`——前面已用依赖字段证明它们与桌面 `gpui 0.3.0` 不同源或为占名空壳。
- 不建议为了复用桌面组件库而在手机上硬编 `gpui-component` 全库并开启 `fast`——除了类型版本冲突风险，还会带来桌面组件交互错位和不可控包体积。
- 不建议让 UI 业务逻辑同时写进 ArkUI/Compose 状态层和 Rust GPUI `Entity` 里形成双份 UI 状态机——切 GPUI 时应当**整体替换视图层**，保持单一事实源。

### 7.1 GPUI 真机 Spike 验收清单（8 道硬门，全部红→绿实测，不过就亮红灯）

| # | 验收项 | 通过标准（量化） | 失败即说明的问题 |
|---|---|---|---|
| 1 | **同版本源码与链接** | 鸿蒙、Android 两端 Cargo.lock 中 `gpui` 解析为**唯一的 `0.3.0`**；`gpui-ohos` 关 `fast`；两个平台后端用精确 git commit SHA（本轮基线：`7bf286d...`、`3119271...` 或经复核更新的 commit）编译链接成功；`qaqh-mobile-core` 以纯 Rust 链接进同一 `.so` 后，OHOS target `cargo tree` 仍无 `aws-lc-sys`/`qaqh-core`/`qaqh-engine` | 证明 `gpui 0.3.0` 生态对齐成立、不会拖回桌面运行时与 aws-lc |
| 2 | **鸿蒙真机 `.so` 加载与首帧** | 在 `io.qaqharness.ohos` 真实签名 HAP 中于**华为真机**安装运行（同时验证 `ohrs`/`napi-ohos` 构建产物与目标设备签名策略兼容；若零售签名校验拦截无 `.codesign` 的 `.so`，需验证补 `.codesign` 段的构建方案）；`DefaultXComponent` 首帧正常渲染，记录冷启动到首帧毫秒数 | 直接决定鸿蒙 GPUI 能否过最基本的打包加载关 |
| 3 | **中文 IME 生死关** | 真机安装小艺输入法 + 至少一款三方主流中文输入法：连续拼音组合、候选翻页上屏、组合中删字、中英文切换、emoji 插入、光标处插入/删除文本各 20 轮**无错字/丢字/卡死/重复提交**；Enter 键严格按“发送/换行”设置执行；候选条不遮挡输入行 | 自绘 UI 最常见的致命伤，不过关就不能切 |
| 4 | **剪贴板合规路径** | 在**不申请 `READ_PASTEBOARD` ACL** 的前提下验证原生 `PasteButton`/系统粘贴入口与 GPUI 输入框协同粘贴可用；若技术上绕不开 ACL 读剪贴板，则用真实 AGC 开发者账号书面/工单确认正式分发 ACL 可申请且获批 | 决定普通用户聊天场景“粘贴文字”能否合法上架 |
| 5 | **生命周期鲁棒性** | 连续 30 次切后台/回前台、锁屏/解锁、横竖屏旋转、平板分屏缩放/折叠屏展开收起，无一次 crash/黑屏永久卡死/重复创建窗口句柄；退后台 30 秒内无持续满帧 GPU 绘制与空转线程烧 CPU（实测帧回调停止） | 验证 `MainEvent::InitWindow`/surface 重建与 OHOS `FrameDemand` 在移动真实使用下可靠 |
| 6 | **流式性能、线程与内存** | 模拟模型流式输出（每秒 60–120 次 delta，连续 60 秒）+ 长列表快速滑动：无肉眼卡顿（记录帧时间分布 P95），内存 RSS 峰值稳定不持续上涨（泄漏检查），**记录总线程数峰值**（验证 GPUI worker 池扩张 + tokio runtime 叠加是否超标，必要时调小 tokio worker 或限制 GPUI 线程），机身温度无明显异常发烫 | 防止聊天流式输出时手机发烫/掉帧/内存爆 |
| 7 | **安装包体积与字体** | 测量仅 `arm64-v8a` release HAP 与 release APK（`minifyEnabled` 开）的体积；确认 emoji 显示方案（系统字体直读 vs 打包 ~10.1MB NotoColorEmoji）效果与体积取舍；确认 `minifyEnabled`/R8 不破坏 `accesskit_android` `embedded-dex` 与 JNI 回调（真机 release 包跑无障碍与 IME） | debug 能跑 release 崩（R8 剥类/未签名/缺 so）是移动端高频坑 |
| 8 | **共享视图 crate 可编译与宿主可测** | 一个最小的共享 `qaqh-mobile-ui-gpui`（会话列表、消息气泡、输入框、审批卡）不依赖 `gpui-component` 桌面库、只依赖 `gpui 0.3.0`，在 ohos 和 android target 交叉编译通过；用 GPUI `test-support`（注意 `gpui 0.3.0` 的 `test-support` feature 在 `Cargo.toml` 里依赖 `wayland`/`x11` feature 与 `postage` 等，Windows 宿主能否开启需实测）在宿主跑通视图状态/点击 reducer 测试（若 `test-support` 在 Windows/OHOS 受限，则把视图状态 reducer 保持为纯函数/纯 struct 单测在宿主覆盖，视图只做纯渲染映射） | 确保切换后前端逻辑仍然机器可测，不退回纯手测 |

> 关于第 8 条 `test-support` 的补充说明：本机缓存的 `gpui 0.3.0/Cargo.toml` 显示 `test-support` feature 包含 `"wayland", "x11", "proptest", ...`（会拉 Linux wayland/x11 依赖特征），Windows 宿主或 OHOS 交叉 target 直接开启 `gpui/test-support` 可能有依赖副作用，Spike 第 8 条必须实测；这也是坚持“视图 reducer 逻辑下沉到 `qaqh-mobile-core` 做纯 Rust 单测”的重要理由。

---

## 8. 对比总表（一眼看清选什么）

| 维度 | ADR-0106 当前方案：ArkUI + Compose + 纯 Rust 内核 | 未来切 GPUI：`gpui-ohos`（鸿蒙）+ `itsbalamurali/gpui-mobile`（Android） |
|---|---|---|
| 本机 Rust 大脑 `qaqh-mobile-core` | 原样保留 | **同样原样保留**（同进程 Rust 直调，连序列化都省了） |
| 视图代码跨平台共享度 | 低（ArkTS/ArkUI 一套、Kotlin/Compose 一套） | **高（同一份 Rust `gpui` 视图代码两端跑）**，前提是只用共同子集 API 且两端 `gpui` 锁死 `=0.3.0` |
| 与桌面 GPUI 代码共享度 | 无（跨框架） | **低-中**：`gpui 0.3.0` 核心类型同源，但桌面 `gpui-component`（16.5 万行桌面组件）与 `qaqh-gpui-*`（8.7 万行 daemon 客户端界面）不适合直接搬手机；只能共享少量 token/纯展示函数或极窄组件子集 |
| 输入框/中文 IME 成熟度 | **最高**（系统原生控件） | 中（已实现组合态 IME 桥，但处于高频修 bug 期，需真机严测） |
| 文件导入/导出/权限 Picker | **原生 API 最直接**，ACL 风险最小 | 要经自研 `PlatformBridge` 桥回 Kotlin/ArkTS 调系统 Picker（不要依赖 `gpui-mobile` 半成品 `packages`） |
| 鸿蒙剪贴板粘贴 | 原生输入框系统粘贴路径省心 | **需过 ACL `READ_PASTEBOARD` 或额外桥 `PasteButton`**（P0 风险） |
| 第三方依赖新鲜度与 `rc == stable` | **完全符合**（上游 `napi 3.18.0` stable、UniFFI `0.33.0` stable） | **冲突**：需 git SHA 锁或 vendor；鸿蒙拖 `gpui-ohos` beta + `openharmony-ability*` 10 余个 `beta` crate/ohpm 包，需修 ADR 开豁免 |
| 鸿蒙 NAPI 家族 | 上游 `napi 3.18.0`（干净） | 平台层被 `gpui-ohos` 绑到 `napi-ohos 1.2.0`；必须用单一 `cdylib` + `napi-ohos` 统一导出或纯 Rust 内链，不能两套混用 |
| Android 宿主形态 | Kotlin `ComponentActivity` + Compose 灵活页面 | Java `GpuiInputActivity`（继承 `NativeActivity`）全屏 GPUI + 手工接入 Java 源文件；Compose 业务页面退场 |
| 测试与 CI 成熟度 | 内核 Rust 单测强；原生 UI 用 Hypium/Robolectric/Roborazzi 常规方案 | 内核单测不变；GPUI 视图状态需靠纯 Rust reducer 测试补；两个平台后端上游 CI 都弱（一个无 GitHub Actions，一个无设备测试且 clippy `\|\| true`），质量责任主要落在我们自己 CI |
| 性能与包体积 | 原生渲染内存占用相对低、无额外引擎字体负担 | GPU 自绘列表流畅潜力好，但多一套 wgpu + 文字栈 + 运行时线程（需实测），Android emoji 字体可能 +10MB |
| 上架审核风险 | 低（常规权限模型） | 中-高（剪贴板 ACL、自绘控件无障碍与内容描述审核、非标准 Ability/Activity 形态下系统交互合规） |

---

## 9. 本次评估未验证项声明（诚实边界）

- 本轮所有结论基于**源码、依赖表、lockfile、提交记录与官方文档的静态审查**（审计 commit SHA 见第 2 节表格）；tarball 下载到本机系统临时目录做只读分析，未把外部源码拷入仓库、未改动任何 Cargo/Hvigor/Gradle 文件。
- **未运行任何 `cargo check`/`cargo build`/`cargo test`、`ohrs build`、`hvigorw`、`gradle assemble`**；未在 Android 真机/模拟器或鸿蒙真机/模拟器上启动任何 GPUI 应用。
- 以下具体结论**属于待实跑验证项**，文中已标明，请勿当成实测结果：
  1. `gpui-component 1.2.0` / `gpui-base 1.2.0`（含其非可选 `notify`/`lsp-types`/`sys-locale`）在 `aarch64-linux-android` 与 `aarch64-unknown-linux-ohos` 下能否原样编译通过；
  2. `gpui-ohos` 官方 `ohrs` 构建出的 `.so`（无上游 CLI 的 `.codesign` 段时）在各签名类型鸿蒙真机上的加载行为；
  3. 两个后端混跑 `qaqh-llm`（`tokio` 运行时）时的线程峰值、RSS、GPU 驱动兼容（特别是非马良/其他芯片鸿蒙设备）与长时温度表现；
  4. `READ_PASTEBOARD` 在自有 AGC 账号下的正式分发 ACL 审批可行性。
